//! The process layer against a fake `helm` (a shell script written by each
//! test) and, in `#[ignore]` tests, the real Helm 4.3.3 named by
//! `CDK8S_HELM`.
//!
//! The environment of Helm is cleared, so the scripts set their own `PATH`
//! without exporting it, and write what they see under `{log}`.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};
use std::time::{Duration, Instant};

use super::helm::{self, KIRITIMATI, Template, UTC};
use super::stderr::Line;
use super::*;

/// Scripts are written under the write lock and run under the read lock:
/// a fork from another test's thread while a script is still open for
/// writing would make its `exec` fail with "Text file busy".
static SPAWN: RwLock<()> = RwLock::new(());

fn write_script(path: &Path, script: &str, mode: u32) {
    let _guard = SPAWN.write().unwrap_or_else(PoisonError::into_inner);
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn run_template(
    executable: &Path,
    t: &Template,
    values: Vec<u8>,
    tz: &str,
    sandbox: &Sandbox,
    limits: &Limits,
) -> Result<helm::Rendered, HelmError> {
    let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
    helm::template(executable, t, values, tz, sandbox, limits)
}

fn run_check_version(
    executable: &Path,
    expected: &str,
    sandbox: &Sandbox,
    limits: &Limits,
) -> Result<helm::Version, HelmError> {
    let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
    helm::check_version(executable, expected, sandbox, limits)
}

struct Fake {
    helm: PathBuf,
    log: PathBuf,
    _dir: Sandbox,
}

impl Fake {
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.log.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }
}

/// A fake `helm` running `body` (`{log}` is a directory for its records).
fn fake(body: &str) -> Fake {
    let dir = Sandbox::new().unwrap();
    let log = dir.path().join("log");
    std::fs::create_dir(&log).unwrap();
    let helm = dir.path().join("helm");
    let script = format!("#!/bin/sh\nPATH=/usr/bin:/bin\n{}\n", body.replace("{log}", log.to_str().unwrap()));
    write_script(&helm, &script, 0o755);
    Fake { helm, log, _dir: dir }
}

fn chart(sandbox: &Sandbox) -> Template {
    Template {
        release: "web".into(),
        chart: sandbox.work_dir().join("chart"),
        namespace: "prod".into(),
        kube_version: "1.33.0".into(),
        api_versions: vec!["monitoring.coreos.com/v1".into()],
        include_crds: false,
        hooks: true,
    }
}

fn limits(timeout_ms: u64) -> Limits {
    Limits { timeout: Duration::from_millis(timeout_ms), ..Limits::default() }
}

fn render(fake: &Fake, values: &[u8], limits: &Limits) -> Result<helm::Rendered, HelmError> {
    let sandbox = Sandbox::new().unwrap();
    run_template(&fake.helm, &chart(&sandbox), values.to_vec(), UTC, &sandbox, limits)
}

fn version(fake: &Fake, expected: &str) -> Result<helm::Version, HelmError> {
    run_check_version(&fake.helm, expected, &Sandbox::new().unwrap(), &Limits::default())
}

// Version check.

#[test]
fn the_version_must_be_exactly_the_expected_helm_4() {
    let helm = fake(r#"printf '%s\n' "$@" > {log}/argv; printf v4.3.3"#);
    assert_eq!(version(&helm, "4.3.3").unwrap().text, "v4.3.3");
    assert_eq!(version(&helm, "v4.3.3").unwrap().text, "v4.3.3");
    assert_eq!(helm.read("argv"), "version\n--template\n{{.Version}}\n");

    let error = version(&helm, "4.3.2").unwrap_err().to_string();
    assert!(error.starts_with("Helm v4.3.2 is expected, and ") && error.ends_with(" is Helm v4.3.3"), "{error}");
    assert!(version(&helm, "latest").unwrap_err().to_string().contains("invalid expected Helm version"));
}

#[test]
fn helm_3_and_unknown_output_are_refused() {
    let error = version(&fake("echo v3.17.0"), "4.3.3").unwrap_err().to_string();
    assert!(error.starts_with("cdk8s-helm needs Helm 4, and ") && error.ends_with(" is Helm v3.17.0"), "{error}");
    assert_eq!(
        version(&fake("echo 'version.BuildInfo{Version:\"v3.2.0\"}'"), "4.3.3").unwrap_err().to_string(),
        "`helm version` did not print a Helm version"
    );
    assert!(matches!(version(&fake("exit 3"), "4.3.3"), Err(HelmError::Failed { .. })));
}

// Process errors.

#[test]
fn a_missing_or_unrunnable_executable_is_an_error() {
    let sandbox = Sandbox::new().unwrap();
    let missing = sandbox.path().join("no-helm");
    assert_eq!(
        run_check_version(&missing, "4.3.3", &sandbox, &Limits::default()).unwrap_err().to_string(),
        format!("the Helm executable {} was not found", missing.display())
    );
    let not_executable = sandbox.path().join("helm");
    write_script(&not_executable, "#!/bin/sh\n", 0o644);
    let error = run_check_version(&not_executable, "4.3.3", &sandbox, &Limits::default()).unwrap_err();
    assert!(matches!(error, HelmError::Spawn { .. }), "{error}");
    let error = run_check_version(sandbox.path(), "4.3.3", &sandbox, &Limits::default()).unwrap_err();
    assert!(matches!(error, HelmError::Spawn { .. }), "{error}");
}

#[test]
fn a_bare_name_is_found_in_the_caller_s_path_and_a_relative_path_in_its_directory() {
    let sandbox = Sandbox::new().unwrap();
    let (empty, plain, script, bin) = (
        sandbox.path().join("empty"),
        sandbox.path().join("plain"),
        sandbox.path().join("script"),
        sandbox.path().join("bin"),
    );
    for dir in [&empty, &plain, &script, &bin] {
        std::fs::create_dir(dir).unwrap();
    }
    // Skipped: a file that is not executable, and a directory.
    write_script(&plain.join("helm"), "#!/bin/sh\n", 0o644);
    std::fs::create_dir(bin.join("helm")).unwrap();
    write_script(&script.join("helm"), "#!/bin/sh\n", 0o755);
    let path = std::env::join_paths([&empty, &plain, &bin, &script]).unwrap();
    let cwd = Path::new("/caller");

    assert_eq!(locate_in(Path::new("helm"), Some(&path), cwd).unwrap(), script.join("helm"));
    // Not bare: taken from the caller's directory, never searched.
    assert_eq!(locate_in(Path::new("bin/helm"), Some(&path), cwd).unwrap(), Path::new("/caller/bin/helm"));
    assert_eq!(locate_in(Path::new("./helm"), Some(&path), cwd).unwrap(), Path::new("/caller/./helm"));
    assert_eq!(locate_in(&script.join("helm"), Some(&path), cwd).unwrap(), script.join("helm"));
    // An entry relative to the caller, the empty one included, as in a shell.
    let relative = std::env::join_paths([Path::new(""), Path::new("script")]).unwrap();
    assert_eq!(locate_in(Path::new("helm"), Some(&relative), sandbox.path()).unwrap(), script.join("helm"));

    for path in [None, Some(std::env::join_paths([&empty, &plain, &bin]).unwrap())] {
        let error = locate_in(Path::new("helm"), path.as_deref(), cwd).unwrap_err();
        assert_eq!(error.to_string(), "the Helm executable helm was not found in PATH");
    }
    // A trailing separator makes it a path.
    assert_eq!(locate_in(Path::new("helm/"), Some(&path), cwd).unwrap(), Path::new("/caller/helm/"));
}

const NOT_SHOWN: &str = "Helm's messages are not shown, since they may contain values";

#[test]
fn a_failure_gives_the_exit_status_and_never_helm_s_messages() {
    // A chart's `fail` can quote a value.
    let helm = fake(
        "cat > /dev/null; printf 'level=ERROR msg=\"render failed\" error=\"password s3cr3t\"\\nError: template: wrong password s3cr3t\\n' >&2; exit 1",
    );
    let error = render(&helm, b"{}", &Limits::default()).unwrap_err();
    assert_eq!(error.to_string(), format!("`helm template` failed (exit code 1); {NOT_SHOWN}"));
    // `Error::classified` puts a classification in front of this ending.
    assert!(error.to_string().ends_with(crate::error::NOT_SHOWN));
    assert!(!format!("{error:?}").contains("s3cr3t"), "{error:?}");
    assert!(!format!("{error:#?}").contains("s3cr3t"));

    // Only on explicit request.
    let diagnostic = error.sensitive_diagnostic().unwrap();
    assert_eq!(diagnostic.error_lines().as_deref(), Some("template: wrong password s3cr3t"));
    assert_eq!(diagnostic.stderr().records().next().unwrap().get("error"), Some("password s3cr3t"));
    assert_eq!(format!("{diagnostic:?}"), "Diagnostic(2 lines, not shown: they may contain values)");

    assert_eq!(
        render(&fake("exit 2"), b"{}", &Limits::default()).unwrap_err().to_string(),
        format!("`helm template` failed (exit code 2); {NOT_SHOWN}")
    );
    assert_eq!(
        render(&fake("kill -9 $$"), b"{}", &Limits::default()).unwrap_err().to_string(),
        format!("`helm template` failed (killed by signal 9); {NOT_SHOWN}")
    );
    let error = version(&fake("echo 'Error: boom' >&2; exit 3"), "4.3.3").unwrap_err();
    assert_eq!(error.to_string(), format!("`helm version` failed (exit code 3); {NOT_SHOWN}"));
    assert!(render(&fake("exit 4"), b"{}", &Limits::default()).unwrap_err().sensitive_diagnostic().is_some());
    assert!(render(&fake("sleep 30"), b"{}", &limits(100)).unwrap_err().sensitive_diagnostic().is_none());
}

#[test]
fn stdout_must_be_utf8() {
    assert!(matches!(render(&fake(r"printf '\377'"), b"{}", &Limits::default()), Err(HelmError::NotUtf8("stdout"))));
}

// `helm template`: arguments, environment, values.

#[test]
fn template_runs_with_exact_arguments_in_the_sandbox() {
    let helm = fake(r#"printf '%s\n' "$@" > {log}/argv; pwd > {log}/pwd; cat > /dev/null; printf 'kind: X\n'"#);
    let sandbox = Sandbox::new().unwrap();
    let template = chart(&sandbox);
    let rendered = run_template(&helm.helm, &template, b"{}".to_vec(), UTC, &sandbox, &Limits::default()).unwrap();
    assert_eq!(rendered.stdout, "kind: X\n");
    let expected: Vec<String> = template.args().unwrap().into_iter().map(|a| a.into_string().unwrap() + "\n").collect();
    assert_eq!(helm.read("argv"), expected.concat());
    // `pwd` resolves the links of the temporary directory, such as macOS's `/var`.
    let work_dir = std::fs::canonicalize(sandbox.work_dir()).unwrap();
    assert_eq!(helm.read("pwd").trim_end(), work_dir.to_str().unwrap());
}

#[test]
fn invalid_arguments_never_start_helm() {
    let helm = fake("touch {log}/ran");
    let sandbox = Sandbox::new().unwrap();
    let template = Template { api_versions: vec!["a/v1,b/v1".into()], ..chart(&sandbox) };
    let error = run_template(&helm.helm, &template, b"{}".to_vec(), UTC, &sandbox, &Limits::default());
    assert!(matches!(error, Err(HelmError::InvalidArgument { .. })));
    assert!(!helm.log.join("ran").exists());
}

#[test]
fn the_environment_is_cleared_then_points_into_the_sandbox() {
    let helm = fake("env > {log}/env; cat > /dev/null");
    let sandbox = Sandbox::new().unwrap();
    run_template(&helm.helm, &chart(&sandbox), b"{}".to_vec(), KIRITIMATI, &sandbox, &Limits::default()).unwrap();
    let env: BTreeMap<String, String> = helm
        .read("env")
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .filter(|(k, _)| k != "PWD") // set by sh itself
        // macOS's sh is bash, which sets these too. Not ignored elsewhere: that could hide a leak.
        .filter(|(k, _)| !(cfg!(target_os = "macos") && ["SHLVL", "_"].contains(&k.as_str())))
        .collect();
    let root = sandbox.path().to_str().unwrap();
    let expected: BTreeMap<String, String> = [
        ("HOME", format!("{root}/home")),
        ("HELM_CACHE_HOME", format!("{root}/cache")),
        ("HELM_CONFIG_HOME", format!("{root}/config")),
        ("HELM_DATA_HOME", format!("{root}/data")),
        ("HELM_PLUGINS", format!("{root}/plugins")),
        ("KUBECONFIG", "/dev/null".to_owned()),
        ("TZ", format!("{root}/zoneinfo/Pacific/Kiritimati")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    // Nothing inherited: no PATH, USER, the test's HOME or any HELM_* of the user.
    assert_eq!(env, expected);
}

/// The second render's time zone does not depend on the system's files: `TZ`
/// is the path of a file of the sandbox, which the process can read, and
/// which goes with it. That Helm understands it is
/// `real_helm_renders_with_values_on_stdin_and_tz`.
#[test]
fn the_second_time_zone_is_a_file_of_the_sandbox() {
    let helm = fake("cat > /dev/null; printf %s \"$TZ\" > {log}/tz; [ \"$TZ\" = UTC ] || cat \"$TZ\" > {log}/zone");
    let sandbox = Sandbox::new().unwrap();
    let run = |tz: &str| {
        run_template(&helm.helm, &chart(&sandbox), b"{}".to_vec(), tz, &sandbox, &Limits::default()).unwrap();
        helm.read("tz")
    };
    assert_eq!(run(UTC), "UTC");
    assert!(!helm.log.join("zone").exists());
    let path = PathBuf::from(run(KIRITIMATI));
    assert!(path.is_absolute() && path.starts_with(sandbox.path()), "{}", path.display());
    for dir in path.ancestors().skip(1).take_while(|dir| dir.starts_with(sandbox.path())) {
        assert_eq!(std::fs::metadata(dir).unwrap().permissions().mode() & 0o777, 0o700, "{}", dir.display());
    }

    // What the process read, by the layout of RFC 9636: a header of 44
    // bytes, then one type of local time and its abbreviation.
    let zone = std::fs::read(helm.log.join("zone")).unwrap();
    assert_eq!((&zone[..4], zone.len()), (&b"TZif"[..], 54));
    let number = |at: usize| i32::from_be_bytes(zone[at..at + 4].try_into().unwrap());
    let counts: Vec<i32> = (20..44).step_by(4).map(number).collect();
    assert_eq!(counts, [0, 0, 0, 0, 1, 4]);
    assert_eq!(number(44), 14 * 3600, "seconds from UTC");
    assert_eq!(zone[48..], *b"\0\0+14\0");

    drop(sandbox);
    assert!(!path.exists() && !path.ancestors().nth(3).unwrap().exists(), "{}", path.display());
}

#[test]
fn the_sandbox_is_private_and_removed_even_on_panic() {
    let sandbox = Sandbox::new().unwrap();
    let root = sandbox.path().to_owned();
    for dir in [root.clone(), root.join("home"), root.join("plugins"), sandbox.work_dir()] {
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700, "{}", dir.display());
    }
    assert_eq!(std::fs::read_dir(root.join("plugins")).unwrap().count(), 0);
    std::fs::write(sandbox.work_dir().join("file"), "x").unwrap();
    drop(sandbox);
    assert!(!root.exists());

    let root = std::panic::catch_unwind(|| {
        let sandbox = Sandbox::new().unwrap();
        let root = sandbox.path().to_owned();
        std::panic::panic_any(root);
    })
    .unwrap_err()
    .downcast::<PathBuf>()
    .unwrap();
    assert!(!root.exists(), "{}", root.display());
}

#[test]
fn values_arrive_on_stdin_and_never_on_disk() {
    let values = br#"{"password":"s3cr3t-marker","replicas":3}"#;
    let helm = fake(
        r#"cat > {log}/stdin
grep -rl s3cr3t-marker "$HOME/.." > {log}/found
echo done"#,
    );
    let rendered = render(&helm, values, &Limits::default()).unwrap();
    assert_eq!(rendered.stdout, "done\n");
    assert_eq!(helm.read("stdin").as_bytes(), values);
    assert_eq!(helm.read("found"), "", "values written in the sandbox");
}

#[test]
fn large_values_and_large_outputs_do_not_deadlock() {
    // Helm writes 1 MB on each stream before reading 4 MB of values.
    let helm = fake(
        r"head -c 1000000 /dev/zero | tr '\0' a
head -c 1000000 /dev/zero | tr '\0' b >&2
wc -c > {log}/count",
    );
    let values = vec![b' '; 4 << 20];
    let rendered = render(&helm, &values, &Limits::default()).unwrap();
    assert_eq!(rendered.stdout.len(), 1_000_000);
    assert_eq!(helm.read("count").trim(), (4 << 20).to_string());
}

// Timeout and output limits.

fn assert_quick(start: Instant) {
    assert!(start.elapsed() < Duration::from_secs(5), "took {:?}", start.elapsed());
}

#[test]
fn a_run_over_its_deadline_is_killed() {
    let start = Instant::now();
    let error = render(&fake("sleep 30"), b"{}", &limits(300)).unwrap_err();
    assert_eq!(error.to_string(), "Helm did not finish within 0.3 s and was stopped");
    assert_quick(start);

    // Values Helm never reads, larger than a pipe: the writer is not stuck.
    let start = Instant::now();
    assert!(matches!(render(&fake("sleep 30"), &vec![b' '; 8 << 20], &limits(300)), Err(HelmError::Timeout(_))));
    assert_quick(start);
}

#[test]
fn a_run_lasts_until_a_grandchild_closes_the_pipes() {
    // The grandchild writes "late" once the direct child is gone, reaped
    // by the run (`kill -0` succeeds on a zombie): after the run has seen
    // the exit status. A run that ended there would not see "late". The
    // loop is bounded (60 s), so that a failure leaks no process.
    let helm = fake(
        "cat > /dev/null; parent=$$; \
         (n=0; while kill -0 $parent 2> /dev/null && [ $n -lt 6000 ]; do sleep 0.01; n=$((n + 1)); done; echo late) & \
         echo out; exit 0",
    );
    let rendered = render(&helm, b"{}", &limits(120_000)).unwrap();
    assert_eq!(rendered.stdout, "out\nlate\n");
}

/// The processes of process group `group` that are neither zombies nor
/// dead, as (pid, state). A pid reused by another process has another group.
#[cfg(target_os = "linux")]
fn running_in_group(group: &str) -> Vec<(String, char)> {
    let mut running = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else { continue };
        // pid (comm) state ppid pgrp ...; comm may hold anything but ") ".
        let Some((_, rest)) = stat.rsplit_once(") ") else { continue };
        let fields: Vec<&str> = rest.split(' ').collect();
        let state = fields[0].chars().next().unwrap_or('?');
        if fields.get(2) == Some(&group) && !matches!(state, 'Z' | 'X') {
            running.push((entry.file_name().to_string_lossy().into_owned(), state));
        }
    }
    running
}

/// When a test fails, kills what is left of the group recorded in the
/// file it names (`<group> <pid>`), so that a failure leaks no process.
#[cfg(target_os = "linux")]
struct KillGroupOnFailure(PathBuf);

#[cfg(target_os = "linux")]
impl Drop for KillGroupOnFailure {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let Ok(ids) = std::fs::read_to_string(&self.0) else { return };
        let Some((group, _)) = ids.trim().split_once(' ') else { return };
        // Only a group that still runs: its id cannot have been reused.
        if running_in_group(group).is_empty() {
            return;
        }
        if let Some(group) = group.parse().ok().and_then(rustix::process::Pid::from_raw) {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_grandchild_holding_the_pipes_is_a_timeout_and_is_killed() {
    // The deadline covers the start of the fake, by design: the fake must
    // start its grandchild and exit within it. The files below show
    // whether it did; `ids` is written whole, under its final name.
    const TIMEOUT: Duration = Duration::from_secs(3);
    let helm = fake(
        "cat > /dev/null; sleep 30 & echo \"$$ $!\" > {log}/ids.tmp; mv {log}/ids.tmp {log}/ids; \
         echo out; : > {log}/exited; exit 0",
    );
    // Dropped before `helm`, which removes the files.
    let _cleanup = KillGroupOnFailure(helm.log.join("ids"));
    let start = Instant::now();
    let error = render(&helm, b"{}", &Limits { timeout: TIMEOUT, ..Limits::default() }).unwrap_err();
    assert!(matches!(error, HelmError::Timeout(_)), "{error}");
    // Not when the grandchild's `sleep 30` ends.
    assert!(start.elapsed() < Duration::from_secs(25), "took {:?}", start.elapsed());

    let ids = std::fs::read_to_string(helm.log.join("ids")).unwrap_or_else(|e| {
        panic!(
            "ids: {e}: the fake did not start its grandchild within the {TIMEOUT:?} deadline, \
             which covers its start; the machine is too slow for this test, which proves nothing then"
        )
    });
    let (group, grandchild) = ids.trim().split_once(' ').unwrap_or_else(|| panic!("ids: {ids:?}"));
    // The direct child exited before the deadline: the timeout came from
    // the grandchild holding the pipes, not from the child.
    assert!(
        helm.log.join("exited").exists(),
        "the fake did not reach its exit within the {TIMEOUT:?} deadline; the test proves nothing then"
    );

    // SIGKILL is delivered asynchronously: wait for the group to be gone,
    // for at most 10 s.
    let killed = Instant::now();
    let mut running = running_in_group(group);
    while !running.is_empty() && killed.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
        running = running_in_group(group);
    }
    assert!(
        running.is_empty(),
        "still running 10 s after the timeout, in group {group} (grandchild {grandchild}): {running:?}"
    );
}

#[test]
fn an_exit_without_reading_the_values_is_the_exit_status() {
    let helm = fake("echo 'Error: no values for you' >&2; exit 1");
    let start = Instant::now();
    let error = render(&helm, &vec![b' '; 8 << 20], &Limits::default()).unwrap_err();
    assert_eq!(error.to_string(), format!("`helm template` failed (exit code 1); {NOT_SHOWN}"));
    assert_eq!(error.sensitive_diagnostic().unwrap().error_lines().as_deref(), Some("no values for you"));
    assert_quick(start);
}

#[test]
fn output_over_its_cap_is_stopped() {
    let small = Limits { stdout: 1024, stderr: 1024, ..Limits::default() };
    let start = Instant::now();
    assert_eq!(
        render(&fake("cat > /dev/null; yes"), b"{}", &small).unwrap_err().to_string(),
        "Helm wrote more than 1024 bytes on stdout and was stopped"
    );
    assert_eq!(
        render(&fake("cat > /dev/null; yes >&2"), b"{}", &small).unwrap_err().to_string(),
        "Helm wrote more than 1024 bytes on stderr and was stopped"
    );
    assert_quick(start);
    let exact = render(&fake(r"cat > /dev/null; head -c 1024 /dev/zero | tr '\0' a"), b"{}", &small).unwrap();
    assert_eq!(exact.stdout.len(), 1024);
}

// Stderr.

#[test]
fn stderr_of_a_success_is_kept_as_records_and_text() {
    let helm = fake(
        r#"cat > /dev/null
echo 'level=INFO msg="skipping unknown hooks" hookTypes="pre-install, foo"' >&2
echo 'WARNING: This chart is deprecated' >&2
echo ok"#,
    );
    let rendered = render(&helm, b"{}", &Limits::default()).unwrap();
    let records: Vec<_> = rendered.stderr.records().collect();
    assert_eq!(records.len(), 1);
    assert_eq!((records[0].level(), records[0].msg()), ("INFO", "skipping unknown hooks"));
    assert_eq!(records[0].get("hookTypes"), Some("pre-install, foo"));
    assert_eq!(rendered.stderr.lines[1], Line::Text("WARNING: This chart is deprecated".into()));
}

// The real Helm.

fn real_helm() -> PathBuf {
    PathBuf::from(std::env::var("CDK8S_HELM").expect("CDK8S_HELM names the Helm 4.3.3 executable"))
}

fn minimal_chart() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/charts/minimal")
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_version_is_checked() {
    let sandbox = Sandbox::new().unwrap();
    assert_eq!(run_check_version(&real_helm(), "4.3.3", &sandbox, &Limits::default()).unwrap().text, "v4.3.3");
    assert!(matches!(
        run_check_version(&real_helm(), "4.3.2", &sandbox, &Limits::default()),
        Err(HelmError::VersionMismatch { .. })
    ));
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_renders_with_values_on_stdin_and_tz() {
    let sandbox = Sandbox::new().unwrap();
    let template = Template { chart: minimal_chart(), ..chart(&sandbox) };
    let values = values::encode(&serde_json::json!({"greeting": "hi", "replicas": 3})).unwrap();
    let golden = |new_year: &str| {
        format!(
            "---\n# Source: minimal/templates/configmap.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  \
             name: web-settings\n  namespace: prod\ndata:\n  greeting: \"hi\"\n  replicas: \"3\"\n  \
             kubeVersion: \"v1.33.0\"\n  monitoring: \"true\"\n  \
             # The same instant in the time zone of the render (TZ), with its offset\n  \
             # from UTC as a number: the zone's abbreviation is only a label.\n  newYear: \"{new_year}\"\n"
        )
    };
    let utc = run_template(&real_helm(), &template, values.clone(), UTC, &sandbox, &Limits::default()).unwrap();
    assert_eq!(utc.stdout, golden("00:00 +00:00"));
    assert!(utc.stderr.lines.is_empty(), "{:?}", utc.stderr);
    let kiritimati = run_template(&real_helm(), &template, values, KIRITIMATI, &sandbox, &Limits::default()).unwrap();
    assert_eq!(kiritimati.stdout, golden("14:00 +14:00"));
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_failures_keep_its_error_line_as_a_sensitive_diagnostic() {
    let sandbox = Sandbox::new().unwrap();
    let template = Template { chart: sandbox.work_dir().join("missing"), ..chart(&sandbox) };
    let error = run_template(&real_helm(), &template, b"{}".to_vec(), UTC, &sandbox, &Limits::default()).unwrap_err();
    assert_eq!(error.to_string(), format!("`helm template` failed (exit code 1); {NOT_SHOWN}"));
    let lines = error.sensitive_diagnostic().unwrap().error_lines().unwrap();
    assert!(lines.starts_with("path \"") && lines.ends_with("/missing\" not found"), "{lines}");
}
