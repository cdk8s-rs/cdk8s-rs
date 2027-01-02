//! `HelmChart`: a vendored chart rendered by Helm and imported as typed
//! objects.

use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;

use cdk8s_core::{Construct, Document, Include, Kinds, Manifests, Objects, Resource, Scope};
use serde::Serialize;

use crate::determinism::{self, Finding};
use crate::error::{Error, ErrorKind, Run, SensitiveDiagnostics, Stage};
use crate::exclude::{self, Exclusion};
use crate::handle::Helm;
use crate::origin::{Origin, origins};
use crate::policy::{Crds, Decision, HOOK_ANNOTATIONS, Hooks, Omitted, Policy};
use crate::process::helm::{self, KIRITIMATI, Template, UTC};
use crate::process::{Sandbox, values};
use crate::tree::Tree;
use crate::{drops, precheck};

/// A Helm chart rendered with `helm template` when the construct is built,
/// and added as typed objects, as [`Include`] adds them.
///
/// ```no_run
/// use cdk8s_core::{App, Chart};
/// use cdk8s_helm::{Cluster, Helm, HelmChart};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let helm = Helm::new("/usr/local/bin/helm", "4.3.3", Cluster::new("1.33.0"))?;
/// let mut chart = Chart::new("monitoring");
/// let rendered = chart.construct(
///     "metrics",
///     HelmChart::new(&helm, "vendor/metrics-server", "kube-system", serde_json::json!({"replicas": 2}))
///         .expect_version("3.12.2")
///         .expect_digest("cdk8s-helm-tree-v1:…"),
/// );
/// if let Some(error) = rendered.error() {
///     eprintln!("{error}"); // safe; also a problem of the synthesis
/// }
/// # Ok(()) }
/// ```
///
/// The build, in order:
/// 1. the release name (default: the construct id), the namespace, the
///    kinds and the values are checked;
/// 2. the chart directory is read without following links, refusing links
///    and special files; its version and digest are compared with the
///    expected ones; the static checks look at the files Helm loads
///    (`.helmignore` applied): the top chart is not a library chart, its
///    dependencies are vendored, literal hook events are known, `crds/`
///    holds only CRDs. Then the chart is copied into a private directory;
/// 3. Helm renders the copy, with the values on stdin (never on disk), the
///    handle's [`Cluster`](crate::Cluster), `--include-crds` or
///    `--skip-crds` ([`Crds`]), and `--no-hooks` with [`Hooks::Omit`];
/// 4. Helm's stderr is read against the format the canary verified: any
///    object Helm dropped for an unknown hook event fails the build, and so
///    does any line in another format;
/// 5. the output is read as Kubernetes reads it, and each document's origin
///    (`crds/` or `templates/`, of the chart or a subchart) from Helm's
///    `# Source:` lines; an unknown origin fails the build;
/// 6. each exclusion ([`exclude`](Self::exclude),
///    [`exclude_in`](Self::exclude_in)) must match exactly one document;
///    then each document is kept, left out on purpose
///    ([`Rendered::omitted`]) or refused, by the invariants of the output,
///    the exclusions and the [`Hooks`] and [`Crds`] policies, in that
///    order; any refusal, or any exclusion that matches no document or
///    several, fails the build;
/// 7. unless [`skip_determinism_check`](Self::skip_determinism_check) turns
///    it off, Helm renders the same copy again, in the time zone
///    Pacific/Kiritimati instead of UTC; a second output that cannot be
///    read, has another number of documents, or another object or other
///    contents at the place of a kept document, fails the build
///    ([`ErrorKind::NotDeterministic`](crate::ErrorKind::NotDeterministic));
///    see the crate documentation, "Determinism";
/// 8. the kept documents are added with [`Include`], all or nothing: a
///    document that cannot be read as its type, or that collides with
///    another or with an object of the chart, fails the build, and nothing
///    is added.
///
/// Every failure is reported as a problem of the synthesis, with a safe
/// message, and returned in [`Rendered::error`]; the construct then adds no
/// object.
///
/// `Debug` never shows the values, and `V` need not implement `Debug`.
pub struct HelmChart<V> {
    helm: Helm,
    chart: PathBuf,
    namespace: String,
    values: V,
    release: Option<String>,
    kinds: Option<Kinds>,
    expect_version: Option<String>,
    expect_digest: Option<String>,
    policy: Policy,
    exclusions: Vec<Exclusion>,
    /// The reason given to [`skip_determinism_check`](Self::skip_determinism_check).
    skip_determinism_check: Option<String>,
}

impl<V: Serialize> HelmChart<V> {
    /// `chart`: a vendored chart directory. `namespace` is Helm's
    /// `--namespace` and the namespace of the objects that set none.
    /// `values`: any `Serialize`, a mapping (or `()` for none).
    ///
    /// A NaN or infinite number in `values` fails the build, with its path:
    /// JSON has none, and the `null` Helm would receive removes the chart's
    /// own value. One already in a `serde_json::Value` (`json!(ratio)`) is a
    /// `null` before it gets here, and is sent as such.
    ///
    /// The serialization of `values` must be stable: `Serialize` can be
    /// called several times, and every call must give the same result. A type
    /// whose serialization changes or consumes a state (a counter in a
    /// `Cell`, an iterator in a `RefCell`) may not. Helm can then receive
    /// incomplete values, such as an empty list, or a `null` in place of a
    /// NaN that was not seen, without an error.
    pub fn new(helm: &Helm, chart: impl Into<PathBuf>, namespace: &str, values: V) -> Self {
        Self {
            helm: helm.clone(),
            chart: chart.into(),
            namespace: namespace.to_owned(),
            values,
            release: None,
            kinds: None,
            expect_version: None,
            expect_digest: None,
            policy: Policy { hooks: Hooks::Reject, crds: Crds::Include, omit_tests: false },
            exclusions: Vec::new(),
            skip_determinism_check: None,
        }
    }

    /// What to do with Helm hooks. Default: [`Hooks::Reject`].
    #[must_use]
    pub fn hooks(mut self, hooks: Hooks) -> Self {
        self.policy.hooks = hooks;
        self
    }

    /// What to do with the chart's `crds/` directories. Default:
    /// [`Crds::Include`].
    #[must_use]
    pub fn crds(mut self, crds: Crds) -> Self {
        self.policy.crds = crds;
        self
    }

    /// Leaves out the hooks whose events are all `test` or `test-success`,
    /// such as a chart's test pods, under every hook policy. They are listed
    /// in [`Rendered::omitted`]. A hook with a test event and another one
    /// is never left out: the hook policy decides, and both
    /// [`Hooks::Reject`] and [`Hooks::KeepInstallUpgrade`] refuse it.
    #[must_use]
    pub fn omit_tests(mut self) -> Self {
        self.policy.omit_tests = true;
        self
    }

    /// The release name. Default: the construct id. It must follow Helm's
    /// rule; it is never adjusted.
    #[must_use]
    pub fn release_name(mut self, name: &str) -> Self {
        self.release = Some(name.to_owned());
        self
    }

    /// The Rust type of each kind. Default, with the `k8s-openapi` feature:
    /// `Kinds::kubernetes()`. Without it, this is required.
    #[must_use]
    pub fn kinds(mut self, kinds: Kinds) -> Self {
        self.kinds = Some(kinds);
        self
    }

    /// The `version` of the chart's `Chart.yaml`.
    #[must_use]
    pub fn expect_version(mut self, version: &str) -> Self {
        self.expect_version = Some(version.to_owned());
        self
    }

    /// Leaves out the rendered object of type `R` named `name`: in the
    /// release namespace (the `namespace` of [`new`](Self::new)) when `R`
    /// is namespaced, without a namespace otherwise.
    ///
    /// The object is matched by its identity (API group, kind, namespace,
    /// name) as the import computes it
    /// ([`Document::identity`](cdk8s_core::Document::identity)): a
    /// namespaced document without a namespace is in the release
    /// namespace, and the version is not compared. Exactly one document of
    /// Helm's output must match, or the build fails; so does the same
    /// object excluded twice. The document is never read as `R`, which
    /// need not be registered in [`Kinds`]. It is listed in
    /// [`Rendered::omitted`] ([`OmitReason::Excluded`](crate::OmitReason::Excluded)).
    ///
    /// An exclusion prevails over the hook and CRD policies (a hook that
    /// [`Hooks::Reject`] would refuse can be excluded), never over an
    /// anomaly of the render: a hook under [`Hooks::Omit`], an unknown or
    /// malformed hook event, a `crds/` object that is not a CRD or has a
    /// hook annotation, is still refused. The order of the calls does not
    /// matter.
    ///
    /// ```no_run
    /// # use cdk8s_core::Chart;
    /// # use cdk8s_helm::{Cluster, Helm, HelmChart};
    /// # cdk8s_core::untyped_resource!(Secret, "v1", "Secret", namespaced);
    /// # let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();
    /// # let mut chart = Chart::new("lb");
    /// // An empty Secret its controller fills at run time.
    /// chart.construct(
    ///     "metallb",
    ///     HelmChart::new(&helm, "vendor/metallb", "metallb-system", ()).exclude::<Secret>("metallb-webhook-cert"),
    /// );
    /// ```
    #[must_use]
    pub fn exclude<R: Resource>(mut self, name: &str) -> Self {
        self.exclusions.push(Exclusion::of::<R>(None, name));
        self
    }

    /// Leaves out the rendered object of type `R` named `name` in
    /// `namespace`, for an object the chart places outside the release
    /// namespace. `R` must be namespaced. Otherwise as
    /// [`exclude`](Self::exclude).
    #[must_use]
    pub fn exclude_in<R: Resource>(mut self, namespace: &str, name: &str) -> Self {
        self.exclusions.push(Exclusion::of::<R>(Some(namespace), name));
        self
    }

    /// The chart's digest, as [`chart_digest`](crate::chart_digest) gives
    /// it: any change to any file of the chart is then an error.
    #[must_use]
    pub fn expect_digest(mut self, digest: &str) -> Self {
        self.expect_digest = Some(digest.to_owned());
        self
    }

    /// Turns the determinism check off for this chart: Helm renders it once,
    /// and its output is used even if it would differ on the next run.
    ///
    /// The check, on by default, renders the chart a second time, in the
    /// time zone Pacific/Kiritimati instead of UTC, and fails the build when
    /// the second output differs from the first in the documents the first
    /// keeps, or in their number
    /// ([`ErrorKind::NotDeterministic`](crate::ErrorKind::NotDeterministic)).
    /// It detects a render that varies, it does not prove one that does not:
    /// the crate documentation, "Determinism", lists what it cannot see, and
    /// its false positive (a fixed instant formatted in the render's time
    /// zone).
    ///
    /// Prefer the values that remove the randomness, or
    /// [`exclude`](Self::exclude) for an object that varies and that you
    /// replace. `reason` says why the chart may render differently; it is
    /// required, for review, and shown by `Debug`, never written to the
    /// output. An empty reason, or only spaces, fails the build before Helm
    /// runs ([`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)).
    #[must_use]
    pub fn skip_determinism_check(mut self, reason: &str) -> Self {
        self.skip_determinism_check = Some(reason.to_owned());
        self
    }
}

impl<V> fmt::Debug for HelmChart<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HelmChart")
            .field("helm", &self.helm)
            .field("chart", &self.chart)
            .field("namespace", &self.namespace)
            .field("release", &self.release)
            .field("kinds", &self.kinds)
            .field("expect_version", &self.expect_version)
            .field("expect_digest", &self.expect_digest)
            .field("hooks", &self.policy.hooks)
            .field("crds", &self.policy.crds)
            .field("omit_tests", &self.policy.omit_tests)
            .field("exclusions", &self.exclusions)
            .field("skip_determinism_check", &self.skip_determinism_check)
            .field("values", &format_args!("<not shown>"))
            .finish()
    }
}

/// What a [`HelmChart`] build produced: its objects, or the error that
/// stopped it.
///
/// `Debug` shows the objects' paths, the error and sizes; never a manifest,
/// a value or Helm's stderr.
pub struct Rendered {
    objects: Objects,
    error: Option<Error>,
    diagnostics: Option<SensitiveDiagnostics>,
    omitted: Vec<Omitted>,
}

impl Rendered {
    /// The objects added. Empty when the build failed.
    pub fn objects(&self) -> &Objects {
        &self.objects
    }

    /// The error that stopped the build; it is also a problem of the
    /// synthesis. Problems of single objects (a refused hook, a kind not
    /// registered) are problems only.
    pub fn error(&self) -> Option<&Error> {
        self.error.as_ref()
    }

    /// The documents left out on purpose ([`HelmChart::omit_tests`],
    /// [`Crds::Only`], [`HelmChart::exclude`]), with their identity and
    /// origin. They are never
    /// problems. When the build failed because of another document, they
    /// are still listed: the ones decided before the failure, which is
    /// every document when a policy or the import refused one.
    pub fn omitted(&self) -> &[Omitted] {
        &self.omitted
    }

    /// How many lines Helm wrote on stderr during this build. Safe.
    pub fn stderr_lines(&self) -> usize {
        self.sensitive_diagnostics().map_or(0, SensitiveDiagnostics::lines)
    }

    /// Helm's stderr during this build, on success as on failure. **It may
    /// contain values, which may be secrets**: Helm quotes them even in the
    /// warnings of a successful render.
    pub fn sensitive_diagnostics(&self) -> Option<&SensitiveDiagnostics> {
        self.diagnostics.as_ref().or_else(|| self.error.as_ref()?.sensitive_diagnostics())
    }
}

impl fmt::Debug for Rendered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rendered")
            .field("objects", &self.objects)
            .field("error", &self.error)
            .field("omitted", &self.omitted.len())
            .field("stderr_lines", &self.stderr_lines())
            .finish()
    }
}

impl<V: Serialize> Construct for HelmChart<V> {
    type Output = Rendered;

    fn build(self, scope: &mut Scope<'_>) -> Rendered {
        // Filled as documents are decided, and kept if another fails.
        let mut omitted = Vec::new();
        match self.render(scope, &mut omitted) {
            Ok(rendered) => Rendered { omitted, ..rendered },
            Err(error) => {
                scope.report(error.to_string());
                Rendered { objects: Objects::default(), error: Some(error), diagnostics: None, omitted }
            }
        }
    }
}

impl<V: Serialize> HelmChart<V> {
    fn render(self, scope: &mut Scope<'_>, omitted: &mut Vec<Omitted>) -> Result<Rendered, Error> {
        let engine = &self.helm.0;
        let kinds = match self.kinds {
            Some(kinds) => kinds,
            None => default_kinds()?,
        };
        let values = values::encode(&self.values).map_err(|e| Error::process(Stage::Setup, e))?;
        let sandbox = Sandbox::new().map_err(|e| Error::process(Stage::Setup, e))?;
        let template = Template {
            release: self.release.unwrap_or_else(|| scope.id().to_owned()),
            chart: sandbox.work_dir().join("chart"),
            namespace: self.namespace.clone(),
            kube_version: engine.cluster.kube_version.clone(),
            api_versions: engine.cluster.api_versions.clone(),
            include_crds: self.policy.crds != Crds::Omit,
            hooks: self.policy.hooks != Hooks::Omit,
        };
        // Every argument is checked before the chart is read.
        template.args().map_err(|e| Error::process(Stage::Setup, e))?;
        if self.skip_determinism_check.as_deref().is_some_and(|reason| reason.trim().is_empty()) {
            return Err(Error::new(
                Stage::Setup,
                ErrorKind::InvalidArgument,
                "the reason given to skip_determinism_check is empty; say why the chart may render differently",
            ));
        }
        let exclusions = match exclude::resolve(&self.exclusions, &self.namespace) {
            Ok(exclusions) => exclusions,
            Err(problems) => {
                let count = problems.len();
                for problem in problems {
                    scope.report(problem);
                }
                return Err(Error::new(
                    Stage::Setup,
                    ErrorKind::Exclusion,
                    format!("{count} problem(s) with the exclusions; Helm was not run"),
                ));
            }
        };

        let tree = Tree::read(&self.chart)?;
        check_identity(&tree, self.expect_version.as_deref(), self.expect_digest.as_deref())?;
        let problems = precheck::check(&tree, self.policy.crds);
        if !problems.is_empty() {
            let count = problems.len();
            for problem in problems {
                scope.report(problem);
            }
            return Err(Error::new(
                Stage::StaticCheck,
                ErrorKind::InvalidChart,
                format!("{count} problem(s) found in the chart; Helm was not run"),
            ));
        }
        tree.write_to(&template.chart)
            .map_err(|e| Error::new(Stage::ChartCopy, ErrorKind::Io, format!("cannot copy the chart: {}", e.kind())))?;

        // The determinism check renders the same copy again, with the same
        // values and limits: the private directory stays until then.
        let second_values = self.skip_determinism_check.is_none().then(|| values.clone());
        let output = helm::template(&engine.executable, &template, values, UTC, &sandbox, &engine.limits)
            .map_err(|e| Error::process(Stage::Render, e).classified(&tree))?;
        let second_render = match second_values {
            Some(values) => Some((values, sandbox)),
            None => {
                drop(sandbox);
                None
            }
        };
        let scanned = drops::scan(&output.stderr);
        let diagnostics = SensitiveDiagnostics { runs: vec![Run { stage: Stage::Render, stderr: output.stderr.text }] };
        let dropped = match scanned {
            Ok(dropped) => dropped,
            Err((line, why)) => {
                return Err(Error::new(
                    Stage::Render,
                    ErrorKind::UnexpectedStderr,
                    format!(
                        "line {line} of Helm's stderr is {}; cdk8s-helm cannot tell whether Helm dropped objects",
                        why.phrase()
                    ),
                )
                .with_diagnostics(diagnostics));
            }
        };
        if dropped > 0 {
            return Err(Error::new(
                Stage::Render,
                ErrorKind::UnknownHookEvent,
                format!(
                    "Helm dropped {dropped} object(s) with an unknown hook event, which would be missing from \
                     the output; fix the chart's helm.sh/hook annotations"
                ),
            )
            .with_diagnostics(diagnostics));
        }

        let mut manifests = match Manifests::parse(&output.stdout) {
            Ok(manifests) => manifests,
            Err(problems) => {
                for problem in &problems {
                    scope.report(format!("Helm's output: {problem}"));
                }
                return Err(Error::new(
                    Stage::Import,
                    ErrorKind::InvalidOutput,
                    format!("Helm's output cannot be read as Kubernetes reads it ({} problem(s))", problems.len()),
                )
                .with_diagnostics(diagnostics));
            }
        };
        let Ok(origins) = origins(&output.stdout, &manifests) else {
            let unknown = origins(&output.stdout, &manifests).err().unwrap_or_default();
            return Err(Error::new(
                Stage::Import,
                ErrorKind::InvalidOutput,
                format!(
                    "document {unknown} of Helm's output does not say where it comes from \
                     (no `# Source:` line in the format the canary verified)"
                ),
            )
            .with_diagnostics(diagnostics));
        };

        // Every document is decided before any is changed or added: `kept`
        // holds, for each document, whether its hook annotations go
        // (`Some(strip_hook)`), or `None` when it is left out or refused.
        let (excluded, unmatched) = exclude::apply(&exclusions, &manifests, &self.namespace);
        let mut kept = Vec::with_capacity(origins.len());
        let mut refused = Vec::new();
        // The refused documents of `templates/`: hooks.
        let mut refused_hooks = Vec::new();
        for (index, ((document, (origin, source)), excluded)) in manifests.iter().zip(origins).zip(excluded).enumerate()
        {
            match self.policy.decide(origin, document, excluded) {
                Decision::Keep { strip_hook } => kept.push(Some(strip_hook)),
                Decision::Omit(reason) => {
                    omitted.push(Omitted::new(document, reason, origin, &source, index + 1));
                    kept.push(None);
                }
                Decision::Refuse(why) => {
                    if origin == Origin::Templates {
                        refused_hooks.push(document);
                    }
                    refused.push(format!(
                        "document {} (line {}, from {source}): {} {why}",
                        index + 1,
                        document.line(),
                        identity(document)
                    ));
                    kept.push(None);
                }
            }
        }
        if !unmatched.is_empty() {
            let count = unmatched.len();
            for problem in unmatched.into_iter().chain(refused) {
                scope.report(problem);
            }
            return Err(Error::new(
                Stage::Import,
                ErrorKind::Exclusion,
                format!("{count} exclusion(s) do not match exactly one document of Helm's output; nothing is imported"),
            )
            .with_diagnostics(diagnostics));
        }
        if !refused.is_empty() {
            let count = refused.len();
            for problem in refused {
                scope.report(problem);
            }
            let advice = self.policy.advice(&refused_hooks).map(|advice| format!(". {advice}")).unwrap_or_default();
            return Err(Error::new(
                Stage::Import,
                ErrorKind::RefusedObjects,
                format!("{count} document(s) of Helm's output refused; nothing is imported{advice}"),
            )
            .with_diagnostics(diagnostics));
        }
        // Only a render that would be imported is rendered again.
        if let Some((values, sandbox)) = second_render {
            let second = helm::template(&engine.executable, &template, values, KIRITIMATI, &sandbox, &engine.limits)
                .map_err(|e| Error::process(Stage::Render, e).classified(&tree))?;
            drop(sandbox);
            let keep: Vec<bool> = kept.iter().map(Option::is_some).collect();
            let findings = determinism::compare(&output.stdout, &manifests, &keep, &second.stdout);
            if !findings.is_empty() {
                let count = findings.len();
                for finding in findings {
                    scope.report(describe(&finding, &manifests));
                }
                return Err(Error::new(
                    Stage::Render,
                    ErrorKind::NotDeterministic,
                    format!(
                        "the chart does not render the same twice (TZ=UTC, then TZ={KIRITIMATI}): {count} \
                         difference(s) found; nothing is imported. Set the values that remove the randomness or \
                         the dates, exclude the objects that vary, or call skip_determinism_check with the reason"
                    ),
                )
                .with_diagnostics(diagnostics));
            }
        }
        for (document, keep) in manifests.iter_mut().zip(&kept) {
            if *keep == Some(true) {
                for annotation in HOOK_ANNOTATIONS {
                    document.remove_annotation(annotation);
                }
            }
        }
        let mut kept = kept.into_iter();
        manifests.retain(|_| kept.next().flatten().is_some());
        let objects = Include::from_manifests(manifests, kinds).namespace(self.namespace).all_or_nothing().build(scope);
        if objects.refused() {
            return Err(Error::new(
                Stage::Import,
                ErrorKind::RefusedObjects,
                "Helm's output cannot be imported as a whole; nothing is imported",
            )
            .with_diagnostics(diagnostics));
        }
        Ok(Rendered { objects, error: None, diagnostics: Some(diagnostics), omitted: Vec::new() })
    }
}

#[cfg(feature = "k8s-openapi")]
#[allow(clippy::unnecessary_wraps)]
fn default_kinds() -> Result<Kinds, Error> {
    Ok(Kinds::kubernetes())
}

#[cfg(not(feature = "k8s-openapi"))]
fn default_kinds() -> Result<Kinds, Error> {
    Err(Error::new(
        Stage::Setup,
        ErrorKind::NoKinds,
        "no Kinds: call .kinds(…), or enable the k8s-openapi feature of cdk8s-helm for Kinds::kubernetes()",
    ))
}

fn check_identity(tree: &Tree, version: Option<&str>, digest: Option<&str>) -> Result<(), Error> {
    if let Some(expected) = version {
        let found = chart_version(tree).ok_or_else(|| {
            Error::new(Stage::ChartCopy, ErrorKind::ChartVersion, "the chart's Chart.yaml has no version")
        })?;
        if found != expected {
            return Err(Error::new(
                Stage::ChartCopy,
                ErrorKind::ChartVersion,
                format!("the chart is version {found}, and {expected} is expected"),
            ));
        }
    }
    if let Some(expected) = digest {
        let found = tree.digest();
        if found != expected {
            return Err(Error::new(
                Stage::ChartCopy,
                ErrorKind::ChartDigest,
                format!("the chart's digest is {found}, and {expected} is expected: the chart changed"),
            ));
        }
    }
    Ok(())
}

/// `version` of `Chart.yaml`, when it is a string of version characters.
fn chart_version(tree: &Tree) -> Option<String> {
    let text = std::str::from_utf8(tree.file("Chart.yaml")?).ok()?;
    let manifests = Manifests::parse(text).ok()?;
    let version = match manifests.iter().next()?.body_sensitive().get("version")? {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let valid = !version.is_empty()
        && version.len() <= 64
        && version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
    valid.then_some(version)
}

/// A finding of the determinism check, as a problem: positions, counts and
/// the first render's identities only, never anything of the second.
fn describe(finding: &Finding, first: &Manifests) -> String {
    let document = |index: usize| match first.iter().nth(index) {
        Some(document) => format!("document {} (line {}): {}", index + 1, document.line(), identity(document)),
        None => format!("document {}", index + 1),
    };
    match *finding {
        Finding::Unreadable(problems) => {
            format!("the second render cannot be read as Kubernetes reads it ({problems} problem(s))")
        }
        Finding::Count { first, second } => {
            format!("the first render has {first} document(s), the second {second}")
        }
        Finding::Identity(index) => format!("{}: the second render has another object in its place", document(index)),
        Finding::Body { index, differences } => {
            format!("{}: {differences} difference(s) in the second render", document(index))
        }
    }
}

/// `Kind namespace/name`, from the document's identity fields, which are
/// not validated yet (a refused document never reaches the import): each is
/// shown through [`unvalidated`].
fn identity(document: &Document) -> String {
    let kind = document.kind().map_or(Cow::Borrowed("an object"), unvalidated);
    match (document.namespace().map(unvalidated), document.name().map(unvalidated)) {
        (Some(ns), Some(name)) => format!("{kind} {ns}/{name}"),
        (None, Some(name)) => format!("{kind} {name}"),
        _ => kind.into_owned(),
    }
}

/// An identity field not validated yet: as is when it holds only the
/// characters identities use, ASCII letters, digits and `-._/:`; otherwise
/// quoted and escaped (`{:?}`), so that it cannot forge a line or a
/// sentence of a message. The same rule as the core's import messages.
pub(crate) fn unvalidated(text: &str) -> Cow<'_, str> {
    let plain = !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-._/:".contains(c));
    if plain { Cow::Borrowed(text) } else { Cow::Owned(format!("{text:?}")) }
}
