//! The `Helm` handle: one executable, checked once when the handle is
//! created, by its version and by the canary.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cdk8s_core::Manifests;

use crate::drops;
use crate::error::{Error, ErrorKind, Run, SensitiveDiagnostics, Stage};
use crate::origin::{Origin, origins};
use crate::process::helm::{self, Template, UTC};
use crate::process::stderr::{Line, Stderr};
use crate::process::{self, Limits, Sandbox};

/// The cluster a chart is rendered for: `--kube-version` and
/// `--api-versions`, as `helm template` takes them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cluster {
    pub(crate) kube_version: String,
    pub(crate) api_versions: Vec<String>,
}

impl Cluster {
    /// `kube_version`: `1.33.0`, `1.33` or `v1.33.0`.
    pub fn new(kube_version: &str) -> Self {
        Self { kube_version: kube_version.to_owned(), api_versions: Vec::new() }
    }

    /// The API versions the chart may see in `.Capabilities.APIVersions`:
    /// `group/version` or `group/version/Kind`.
    #[must_use]
    pub fn api_versions<I: IntoIterator<Item = S>, S: Into<String>>(mut self, versions: I) -> Self {
        self.api_versions = versions.into_iter().map(Into::into).collect();
        self
    }
}

pub(crate) struct Engine {
    pub(crate) executable: PathBuf,
    /// As Helm printed it: `v4.3.3`.
    pub(crate) version: String,
    pub(crate) cluster: Cluster,
    pub(crate) limits: Limits,
}

/// A handle on one Helm executable. Cloning it is cheap (an `Arc`), and it
/// is `Send + Sync`.
///
/// A `Helm` exists only once its executable has passed two checks, run when
/// it is created:
/// - **the version**: `helm version` must print exactly the version given,
///   and Helm 4;
/// - **the canary**: a built-in chart of three objects, two with unknown
///   hook events, is rendered. Helm 4 drops such objects with exit code 0,
///   and says so only on stderr. The canary checks that this Helm drops
///   them, keeps the third, and reports each drop as cdk8s-helm reads it.
///
/// Any deviation is an error. Holding a `Helm` therefore means that a
/// render with it cannot lose an object silently: every drop is detected
/// and fails the build.
#[derive(Clone)]
pub struct Helm(pub(crate) Arc<Engine>);

impl Helm {
    /// [`builder`](Self::builder)`(…).build()`, with the default limits.
    ///
    /// # Errors
    ///
    /// See [`HelmBuilder::build`].
    pub fn new(executable: impl Into<PathBuf>, version: &str, cluster: Cluster) -> Result<Self, Error> {
        Self::builder(executable, version, cluster).build()
    }

    /// `executable`: a path, or a bare name such as `helm`, looked up in the
    /// `PATH` of this program when the handle is built. Either way the
    /// handle keeps an absolute path; Helm itself runs with an empty
    /// environment.
    ///
    /// `version`: `4.3.3` or `v4.3.3`, exactly the version of `executable`.
    pub fn builder(executable: impl Into<PathBuf>, version: &str, cluster: Cluster) -> HelmBuilder {
        HelmBuilder { executable: executable.into(), version: version.to_owned(), cluster, limits: Limits::default() }
    }

    /// The version Helm printed, such as `v4.3.3`.
    pub fn version(&self) -> &str {
        &self.0.version
    }
}

impl fmt::Debug for Helm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Helm")
            .field("executable", &self.0.executable)
            .field("version", &self.0.version)
            .field("cluster", &self.0.cluster)
            .field("timeout", &self.0.limits.timeout)
            .finish()
    }
}

/// The settings of a [`Helm`] handle, before its checks.
#[derive(Debug)]
pub struct HelmBuilder {
    executable: PathBuf,
    version: String,
    cluster: Cluster,
    limits: Limits,
}

impl HelmBuilder {
    /// The deadline of each Helm run. Default: 120 s.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.limits.timeout = timeout;
        self
    }

    /// The most bytes a Helm run may write on stdout and on stderr; a run
    /// over either is stopped. Default: 64 MiB and 1 MiB.
    #[must_use]
    pub fn max_output(mut self, stdout: usize, stderr: usize) -> Self {
        self.limits.stdout = stdout;
        self.limits.stderr = stderr;
        self
    }

    /// Runs `helm version`, then the canary, each in its own private
    /// directory.
    ///
    /// # Errors
    ///
    /// At stage [`Stage::VersionCheck`]: Helm not found (a bare name not in
    /// `PATH`, [`ErrorKind::ExecutableNotFound`]) or not runnable,
    /// not Helm 4, not the version given. At stage [`Stage::Canary`]: an
    /// invalid [`Cluster`], a failed render, or a Helm that does not drop
    /// and report unknown hook events as expected
    /// ([`ErrorKind::CanaryFailed`]).
    pub fn build(self) -> Result<Helm, Error> {
        let executable = process::locate(&self.executable).map_err(|e| Error::process(Stage::VersionCheck, e))?;
        let sandbox = Sandbox::new().map_err(|e| Error::process(Stage::VersionCheck, e))?;
        let version = helm::check_version(&executable, &self.version, &sandbox, &self.limits)
            .map_err(|e| Error::process(Stage::VersionCheck, e))?;
        drop(sandbox);
        let engine = Engine { executable, version: version.text, cluster: self.cluster, limits: self.limits };
        canary(&engine)?;
        Ok(Helm(Arc::new(engine)))
    }
}

const CANARY_KEPT: &str = "cdk8s-canary-kept";
const CANARY_SUB_KEPT: &str = "cdk8s-canary-sub-kept";
const CANARY_FORGED: [&str; 2] = ["cdk8s-canary-forged-a", "cdk8s-canary-forged-b"];
/// The two unknown hook events, as written in the annotations; the second
/// one needs Go quoting in the stderr record.
const CANARY_HOOKS: [&str; 2] = ["cdk8s-canary-a", "pre-install, cdk8s canary b"];

fn canary_chart() -> Vec<(&'static str, String)> {
    let config_map = |name: &str, hook: Option<&str>| {
        let annotations = hook.map(|h| format!("  annotations:\n    helm.sh/hook: {:?}\n", h)).unwrap_or_default();
        format!("apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {name}\n{annotations}data:\n  canary: \"true\"\n")
    };
    let crd = |plural: &str| {
        format!(
            "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: {plural}.cdk8s.example.com\n\
             spec:\n  group: cdk8s.example.com\n  names: {{kind: K{plural}, plural: {plural}}}\n  scope: Namespaced\n  \
             versions: [{{name: v1, served: true, storage: true, schema: {{openAPIV3Schema: {{type: object}}}}}}]\n"
        )
    };
    vec![
        ("Chart.yaml", "apiVersion: v2\nname: cdk8s-canary\nversion: 0.1.0\n".to_owned()),
        ("crds/canaries.yaml", crd("canaries")),
        ("templates/kept.yaml", config_map(CANARY_KEPT, None)),
        // A template that forges a `# Source:` line naming crds/, after a
        // `---` of its own: Helm must split there and write its real marker
        // first, so that the forgery is never taken as an origin.
        (
            "templates/forged.yaml",
            format!(
                "{}---\n# Source: cdk8s-canary/crds/canaries.yaml\n{}",
                config_map(CANARY_FORGED[0], None),
                config_map(CANARY_FORGED[1], None)
            ),
        ),
        ("templates/hook-a.yaml", config_map("cdk8s-canary-hook-a", Some(CANARY_HOOKS[0]))),
        ("templates/hook-b.yaml", config_map("cdk8s-canary-hook-b", Some(CANARY_HOOKS[1]))),
        ("charts/cdk8s-canary-sub/Chart.yaml", "apiVersion: v2\nname: cdk8s-canary-sub\nversion: 0.1.0\n".to_owned()),
        ("charts/cdk8s-canary-sub/crds/subcanaries.yaml", crd("subcanaries")),
        ("charts/cdk8s-canary-sub/templates/kept.yaml", config_map(CANARY_SUB_KEPT, None)),
    ]
}

/// What the canary must render, and where each object must come from.
fn canary_expected() -> Vec<(&'static str, Origin, &'static str)> {
    vec![
        ("canaries.cdk8s.example.com", Origin::Crds, "cdk8s-canary/crds/canaries.yaml"),
        ("subcanaries.cdk8s.example.com", Origin::Crds, "cdk8s-canary/charts/cdk8s-canary-sub/crds/subcanaries.yaml"),
        (CANARY_KEPT, Origin::Templates, "cdk8s-canary/templates/kept.yaml"),
        (CANARY_SUB_KEPT, Origin::Templates, "cdk8s-canary/charts/cdk8s-canary-sub/templates/kept.yaml"),
        (CANARY_FORGED[0], Origin::Templates, "cdk8s-canary/templates/forged.yaml"),
        (CANARY_FORGED[1], Origin::Templates, "cdk8s-canary/templates/forged.yaml"),
    ]
}

/// Renders the canary chart with the handle's settings and checks what
/// Helm did. Fails closed: anything but the exact expected result is an
/// error.
fn canary(engine: &Engine) -> Result<(), Error> {
    let fail = |why: &str, stderr: Option<String>| {
        let error = Error::new(
            Stage::Canary,
            ErrorKind::CanaryFailed,
            format!(
                "Helm {} at {} does not report dropped hooks as expected ({why}); \
                 cdk8s-helm cannot guarantee that no object is lost",
                engine.version,
                engine.executable.display()
            ),
        );
        match stderr {
            Some(stderr) => {
                error.with_diagnostics(SensitiveDiagnostics { runs: vec![Run { stage: Stage::Canary, stderr }] })
            }
            None => error,
        }
    };
    let io = |e: std::io::Error| {
        Error::new(Stage::Canary, ErrorKind::Io, format!("cannot write the canary chart: {}", e.kind()))
    };
    let sandbox = Sandbox::new().map_err(|e| Error::process(Stage::Canary, e))?;
    let chart = sandbox.work_dir().join("canary");
    for (path, contents) in canary_chart() {
        let file = chart.join(path);
        std::fs::create_dir_all(file.parent().expect("a file in the chart")).map_err(io)?;
        std::fs::write(file, contents).map_err(io)?;
    }
    let template = Template {
        release: "cdk8s-canary".into(),
        chart,
        namespace: "cdk8s-canary".into(),
        kube_version: engine.cluster.kube_version.clone(),
        api_versions: engine.cluster.api_versions.clone(),
        include_crds: true,
        hooks: true,
    };
    let rendered = helm::template(&engine.executable, &template, b"{}".to_vec(), UTC, &sandbox, &engine.limits)
        .map_err(|e| Error::process(Stage::Canary, e))?;
    let stderr = Some(rendered.stderr.text.clone());

    let Ok(manifests) = Manifests::parse(&rendered.stdout) else {
        return Err(fail("its output cannot be read", stderr));
    };
    let names: Vec<Option<&str>> = manifests.iter().map(cdk8s_core::Document::name).collect();
    if names.iter().any(|n| n.is_some_and(|n| n.starts_with("cdk8s-canary-hook-"))) {
        return Err(fail("it kept an object with an unknown hook event", stderr));
    }
    let expected = canary_expected();
    let mut found: Vec<(&str, Origin, String)> = Vec::new();
    match origins(&rendered.stdout, &manifests) {
        Ok(origins) => {
            for (name, (origin, path)) in names.iter().zip(origins) {
                found.push((name.unwrap_or_default(), origin, path));
            }
        }
        Err(_) => return Err(fail("it does not say where each object comes from in the verified format", stderr)),
    }
    found.sort();
    let mut wanted: Vec<(&str, Origin, String)> = expected.iter().map(|(n, o, p)| (*n, *o, (*p).to_owned())).collect();
    wanted.sort();
    if found.iter().map(|f| f.0).ne(wanted.iter().map(|w| w.0)) {
        return Err(fail("it did not render exactly the objects without a hook, CRDs and subchart included", stderr));
    }
    if found != wanted {
        return Err(fail("it does not say where each object comes from in the verified format", stderr));
    }
    check_records(&rendered.stderr).map_err(|why| fail(why, stderr))
}

/// Exactly two drop records, in the exact format a render is read with
/// ([`drops::is_drop`]), whose `hookTypes` are the two events, and nothing
/// else on stderr.
fn check_records(stderr: &Stderr) -> Result<(), &'static str> {
    let mut found: BTreeMap<&str, usize> = BTreeMap::new();
    for line in &stderr.lines {
        let Line::Record(record) = line else {
            return Err("its stderr has a line that is not a log record");
        };
        if !drops::is_drop(record) {
            return Err("its stderr has a record other than the exact drop records");
        }
        *found.entry(record.get("hookTypes").unwrap_or_default()).or_default() += 1;
    }
    if found.is_empty() {
        return Err("its stderr has no record of the dropped objects");
    }
    let expected: BTreeMap<&str, usize> = CANARY_HOOKS.iter().map(|h| (*h, 1)).collect();
    if found != expected {
        return Err("its records do not name the dropped hooks exactly once each");
    }
    Ok(())
}
