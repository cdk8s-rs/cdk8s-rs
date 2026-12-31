//! The two Helm commands cdk8s-helm runs: `helm version` and
//! `helm template`, with typed arguments only.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::error::Diagnostic;
use super::stderr::Stderr;
use super::{HelmError, Invocation, Limits, Output, Sandbox, run};
use crate::error::Exit;

/// The time zone of every Helm run but the second render of the
/// determinism check.
pub(crate) const UTC: &str = "UTC";

/// The time zone of the second render of the determinism check, UTC+14:
/// a date formatted in the local time zone differs from the first render's,
/// even within the same second. Helm gets it as a file of the sandbox, since
/// the system may have no time zone files (`Sandbox::environment`).
pub(crate) const KIRITIMATI: &str = "Pacific/Kiritimati";

/// A Helm version: `v4.3.3`, with an optional `-pre` or `+build` suffix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Version {
    pub(crate) major: u64,
    /// As Helm prints it, with its `v`.
    pub(crate) text: String,
}

impl Version {
    /// `v4.3.3` or `4.3.3`; `None` for anything else.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let bare = text.strip_prefix('v').unwrap_or(text);
        let core = bare.split(['-', '+']).next().unwrap_or_default();
        let parts: Vec<&str> = core.split('.').collect();
        let numeric = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        if parts.len() != 3 || !parts.iter().all(numeric) {
            return None;
        }
        let suffix = &bare[core.len()..];
        if !suffix.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '+' | '.')) {
            return None;
        }
        Some(Self { major: parts[0].parse().ok()?, text: format!("v{bare}") })
    }
}

/// Runs `helm version --template '{{.Version}}'` and checks that it is
/// Helm 4 and exactly `expected` (`4.3.3` or `v4.3.3`).
pub(crate) fn check_version(
    executable: &Path,
    expected: &str,
    sandbox: &Sandbox,
    limits: &Limits,
) -> Result<Version, HelmError> {
    let expected = Version::parse(expected).ok_or_else(|| HelmError::InvalidArgument {
        what: "expected Helm version",
        value: expected.to_owned(),
        reason: "write it as 4.3.3 or v4.3.3",
    })?;
    let output = run(
        &Invocation {
            executable: executable.to_owned(),
            args: ["version", "--template", "{{.Version}}"].map(OsString::from).to_vec(),
            env: sandbox.environment(UTC),
            current_dir: sandbox.work_dir(),
            stdin: Vec::new(),
        },
        limits,
    )?;
    let stdout = succeeded("version", output)?.stdout;
    let printed = stdout.trim();
    let found = Version::parse(printed).ok_or(HelmError::UnknownVersion)?;
    if found.major != 4 {
        return Err(HelmError::NotHelm4 { executable: executable.to_owned(), found: found.text });
    }
    if found != expected {
        return Err(HelmError::VersionMismatch {
            executable: executable.to_owned(),
            expected: expected.text,
            found: found.text,
        });
    }
    Ok(found)
}

/// The arguments of `helm template`. Nothing else can be passed: no
/// `--repo`, `--enable-dns`, `--post-renderer` or free-form flag. Nor
/// `--skip-tests`: Helm 4.3.3 then drops every object with a `test` event,
/// a mixed `pre-install,test` one included, without a word; test hooks are
/// handled by the hook policy instead.
#[derive(Clone, Debug)]
pub(crate) struct Template {
    pub(crate) release: String,
    /// An absolute path: the private copy of the chart.
    pub(crate) chart: PathBuf,
    pub(crate) namespace: String,
    pub(crate) kube_version: String,
    pub(crate) api_versions: Vec<String>,
    pub(crate) include_crds: bool,
    pub(crate) hooks: bool,
}

impl Template {
    /// The command line, after validating every argument. Flags take their
    /// value after `=`, and `--` ends the flags, so no argument can be read
    /// as another flag.
    pub(crate) fn args(&self) -> Result<Vec<OsString>, HelmError> {
        let invalid = |what, value: &str, reason| HelmError::InvalidArgument { what, value: value.to_owned(), reason };
        if !is_release_name(&self.release) {
            return Err(invalid("release name", &self.release, RELEASE_RULE));
        }
        if !is_dns_label(&self.namespace) {
            return Err(invalid(
                "namespace",
                &self.namespace,
                "it must be a DNS label (RFC 1123): [a-z0-9-], 63 at most",
            ));
        }
        if !is_kube_version(&self.kube_version) {
            return Err(invalid("Kubernetes version", &self.kube_version, "write it as 1.33.0, 1.33 or v1.33.0"));
        }
        for api in &self.api_versions {
            if !is_api_version(api) {
                // Helm splits `--api-versions` on commas.
                return Err(invalid(
                    "API version",
                    api,
                    "it must be group/version or group/version/Kind, without a comma",
                ));
            }
        }
        if !self.chart.is_absolute() {
            return Err(invalid("chart path", &self.chart.display().to_string(), "it must be absolute"));
        }
        let mut args: Vec<OsString> = vec![
            "template".into(),
            format!("--namespace={}", self.namespace).into(),
            format!("--kube-version={}", self.kube_version).into(),
        ];
        args.extend(self.api_versions.iter().map(|a| format!("--api-versions={a}").into()));
        args.push(if self.include_crds { "--include-crds" } else { "--skip-crds" }.into());
        if !self.hooks {
            args.push("--no-hooks".into());
        }
        args.extend(["-f", "-", "--"].map(OsString::from));
        args.push(self.release.clone().into());
        args.push(self.chart.clone().into_os_string());
        Ok(args)
    }
}

/// What a successful `helm template` printed.
#[derive(Debug)]
pub(crate) struct Rendered {
    pub(crate) stdout: String,
    pub(crate) stderr: Stderr,
}

/// Runs `helm template` in `sandbox`, with `values` (JSON, from
/// [`values::encode`](super::values::encode)) on stdin, in the time zone
/// `tz`: [`UTC`] or [`KIRITIMATI`].
pub(crate) fn template(
    executable: &Path,
    template: &Template,
    values: Vec<u8>,
    tz: &str,
    sandbox: &Sandbox,
    limits: &Limits,
) -> Result<Rendered, HelmError> {
    let args = template.args()?;
    let output = run(
        &Invocation {
            executable: executable.to_owned(),
            args,
            env: sandbox.environment(tz),
            current_dir: sandbox.work_dir(),
            stdin: values,
        },
        limits,
    )?;
    let Succeeded { stdout, stderr } = succeeded("template", output)?;
    Ok(Rendered { stdout, stderr })
}

struct Succeeded {
    stdout: String,
    stderr: Stderr,
}

/// The output of a process that exited with 0, or the failure, with stderr
/// kept as a sensitive diagnostic. Stderr is read in both cases: Helm
/// reports some problems with exit code 0.
fn succeeded(command: &'static str, output: Output) -> Result<Succeeded, HelmError> {
    let stderr = Stderr::parse(&String::from_utf8_lossy(&output.stderr));
    if !output.status.success() {
        let (status, exit) = describe(output.status);
        return Err(HelmError::Failed { command, status, exit, diagnostic: Diagnostic(stderr) });
    }
    let stdout = String::from_utf8(output.stdout).map_err(|_| HelmError::NotUtf8("stdout"))?;
    Ok(Succeeded { stdout, stderr })
}

fn describe(status: std::process::ExitStatus) -> (String, Option<Exit>) {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return (format!("killed by signal {signal}"), Some(Exit::Signal(signal)));
    }
    match status.code() {
        Some(code) => (format!("exit code {code}"), Some(Exit::Code(code))),
        None => ("no exit code".to_owned(), None),
    }
}

const RELEASE_RULE: &str = "it must match Helm's rule ^[a-z0-9]([-a-z0-9]*[a-z0-9])?(\\.[a-z0-9]([-a-z0-9]*[a-z0-9])?)*$, \
                            53 characters at most";

/// Helm's release name rule.
pub(crate) fn is_release_name(name: &str) -> bool {
    name.len() <= 53 && !name.is_empty() && name.split('.').all(is_label)
}

fn is_dns_label(name: &str) -> bool {
    name.len() <= 63 && is_label(name)
}

/// `[a-z0-9]([-a-z0-9]*[a-z0-9])?`
fn is_label(s: &str) -> bool {
    let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && alnum(bytes[0])
        && alnum(bytes[bytes.len() - 1])
        && bytes.iter().all(|&b| alnum(b) || b == b'-')
}

fn is_kube_version(v: &str) -> bool {
    let parts: Vec<&str> = v.strip_prefix('v').unwrap_or(v).split('.').collect();
    (2..=3).contains(&parts.len()) && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_api_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('/').collect();
    (1..=3).contains(&parts.len())
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
                && !p.starts_with('-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Absolute on the platform the tests run on.
    const CHART: &str = if cfg!(windows) { r"C:\sandbox\work\chart" } else { "/sandbox/work/chart" };

    fn template() -> Template {
        Template {
            release: "web".into(),
            chart: CHART.into(),
            namespace: "prod".into(),
            kube_version: "1.33.0".into(),
            api_versions: vec!["monitoring.coreos.com/v1".into(), "policy/v1/PodDisruptionBudget".into()],
            include_crds: true,
            hooks: true,
        }
    }

    fn strings(args: Vec<OsString>) -> Vec<String> {
        args.into_iter().map(|a| a.into_string().unwrap()).collect()
    }

    #[test]
    fn template_arguments_are_exact() {
        assert_eq!(
            strings(template().args().unwrap()),
            [
                "template",
                "--namespace=prod",
                "--kube-version=1.33.0",
                "--api-versions=monitoring.coreos.com/v1",
                "--api-versions=policy/v1/PodDisruptionBudget",
                "--include-crds",
                "-f",
                "-",
                "--",
                "web",
                CHART,
            ]
        );
        let t = Template { include_crds: false, hooks: false, api_versions: vec![], ..template() };
        let args = strings(t.args().unwrap());
        assert!(args.contains(&"--skip-crds".to_owned()) && args.contains(&"--no-hooks".to_owned()));
        assert!(!args.iter().any(|a| a.starts_with("--api-versions")));
    }

    #[test]
    fn invalid_arguments_are_refused() {
        let cases: Vec<(Template, &str)> = vec![
            (Template { release: "-web".into(), ..template() }, "invalid release name \"-web\""),
            (Template { release: "Web".into(), ..template() }, "invalid release name"),
            (Template { release: "a".repeat(54), ..template() }, "invalid release name"),
            (Template { release: String::new(), ..template() }, "invalid release name"),
            (Template { namespace: "prod.eu".into(), ..template() }, "invalid namespace"),
            (Template { namespace: "--all".into(), ..template() }, "invalid namespace"),
            (Template { kube_version: "banana".into(), ..template() }, "invalid Kubernetes version"),
            (Template { kube_version: "1.33.0 --repo=x".into(), ..template() }, "invalid Kubernetes version"),
            (Template { api_versions: vec!["a/v1,b/v1".into()], ..template() }, "without a comma"),
            (Template { api_versions: vec!["-x".into()], ..template() }, "invalid API version"),
            (Template { chart: "chart".into(), ..template() }, "it must be absolute"),
        ];
        for (t, expected) in cases {
            let error = t.args().unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
        assert!(is_release_name(&"a".repeat(53)));
        assert!(is_release_name("web.v2"));
    }

    #[test]
    fn versions() {
        assert_eq!(Version::parse("v4.3.3"), Some(Version { major: 4, text: "v4.3.3".into() }));
        assert_eq!(Version::parse("4.3.3").unwrap().text, "v4.3.3");
        assert_eq!(Version::parse("v4.4.0-rc.1+abc").unwrap().text, "v4.4.0-rc.1+abc");
        for bad in ["", "v4", "v4.3", "4.3.x", "v4.3.3 extra", "Helm v4.3.3", "v4.3.3\n"] {
            assert_eq!(Version::parse(bad), None, "{bad:?}");
        }
    }
}
