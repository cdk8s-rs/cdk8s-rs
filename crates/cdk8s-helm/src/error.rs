//! Public errors: safe by default, with Helm's stderr behind an explicit,
//! sensitive accessor.

use std::fmt;

use crate::diagnose::{self, ChartFacts, RenderFailure};
use crate::process::HelmError;
use crate::tree::Tree;

/// The end of the message of a failed Helm run: the start of the message is
/// the command and its exit status.
pub(crate) const NOT_SHOWN: &str = "; Helm's messages are not shown, since they may contain values";

/// The step of a build, or of creating a [`Helm`](crate::Helm) handle,
/// where an error happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stage {
    /// Checking the configuration: release name, namespace, kinds, values.
    Setup,
    /// `helm version`, when the handle is created.
    VersionCheck,
    /// The canary, when the handle is created.
    Canary,
    /// Reading the chart and copying it into the private directory.
    ChartCopy,
    /// The static checks of the chart, before Helm runs.
    StaticCheck,
    /// `helm template`.
    Render,
    /// Reading Helm's output as Kubernetes would.
    Import,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Stage::Setup => "setup",
            Stage::VersionCheck => "version check",
            Stage::Canary => "canary",
            Stage::ChartCopy => "chart copy",
            Stage::StaticCheck => "static check",
            Stage::Render => "render",
            Stage::Import => "import",
        })
    }
}

/// What went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The Helm executable given to [`Helm::new`](crate::Helm::new) does not
    /// exist, or a bare name was not found in `PATH`.
    ExecutableNotFound,
    /// The Helm executable could not be started (permissions, format…).
    CannotRun,
    /// A file system or pipe operation of cdk8s-helm failed: the private
    /// directory, the copy of the chart, Helm's stdin or outputs.
    Io,
    /// Helm ran longer than the timeout of the handle
    /// ([`HelmBuilder::timeout`](crate::HelmBuilder::timeout)) and was
    /// stopped, with its whole process group.
    Timeout,
    /// Helm wrote more than the limit of the handle on stdout or stderr
    /// ([`HelmBuilder::max_output`](crate::HelmBuilder::max_output)) and was
    /// stopped.
    OutputTooLarge,
    /// Helm exited with a failure. When `helm template` failed,
    /// [`Error::render_failure`] may tell what Helm reported.
    Failed,
    /// Helm wrote something that is not UTF-8 on stdout.
    NotUtf8,
    /// The executable is not Helm 4.
    NotHelm4,
    /// The executable is Helm 4, but not the exact version given to
    /// [`Helm::new`](crate::Helm::new).
    VersionMismatch,
    /// `helm version` did not print a version cdk8s-helm can read.
    UnknownVersion,
    /// This Helm does not report dropped hooks as cdk8s-helm expects.
    CanaryFailed,
    /// An argument cdk8s-helm would pass to Helm is invalid: the expected
    /// version, the Kubernetes version or an API version of the
    /// [`Cluster`](crate::Cluster), the release name or the namespace. Or
    /// the reason given to
    /// [`HelmChart::skip_determinism_check`](crate::HelmChart::skip_determinism_check)
    /// is empty, or only spaces. Helm was not run.
    InvalidArgument,
    /// The values cannot be sent to Helm: they do not serialize to JSON, nor
    /// to a mapping, or hold an integer Helm would change (beyond 2⁵³).
    Values,
    /// No `Kinds` given, and the `k8s-openapi` feature is off.
    NoKinds,
    /// An entry of the chart was refused (a link, a device…), or the chart
    /// is not a directory.
    ChartRefused,
    /// The chart's `Chart.yaml` has no version, or not the one given to
    /// [`HelmChart::expect_version`](crate::HelmChart::expect_version).
    ChartVersion,
    /// The chart's digest is not the one given to
    /// [`HelmChart::expect_digest`](crate::HelmChart::expect_digest): a file
    /// of the chart changed.
    ChartDigest,
    /// The static checks found problems in the chart (a library chart, a
    /// missing dependency, an unknown literal hook event, a `crds/` file
    /// that is not only CRDs…); the problems name them. Helm was not run.
    InvalidChart,
    /// Helm dropped an object with an unknown hook event.
    UnknownHookEvent,
    /// Helm's stderr has a line in a format the canary did not verify: it
    /// cannot be told whether an object was dropped.
    UnexpectedStderr,
    /// Helm's output cannot be read as Kubernetes would read it, or does not
    /// say where a document comes from.
    InvalidOutput,
    /// Documents of the output were refused by the hook or CRD policies, or
    /// cannot be imported (a kind not registered, a collision…); the
    /// problems name them. Nothing was imported.
    RefusedObjects,
    /// An exclusion is invalid (stage [`Stage::Setup`]: a namespace given
    /// for a cluster-scoped kind, an empty name or namespace, the same
    /// object excluded twice; Helm was not run), or does not match exactly
    /// one document of Helm's output (stage [`Stage::Import`]: none, or
    /// several; nothing was imported). The problems name them.
    Exclusion,
    /// Stage [`Stage::Render`]: the determinism check found that the chart
    /// does not render the same twice. Rendered again in the time
    /// zone Pacific/Kiritimati, Helm's output cannot be read, has another
    /// number of documents, or has another object, or other contents, at the
    /// place of a document the first render keeps. The problems give each
    /// document of the first render concerned, its line, its identity and
    /// how many places differ, never what differs. Nothing was imported. See
    /// the crate documentation, "Determinism", and
    /// [`HelmChart::skip_determinism_check`](crate::HelmChart::skip_determinism_check).
    ///
    /// A failure of the second Helm run itself is not this: it has the kind
    /// of any failed run ([`Failed`](Self::Failed), [`Timeout`](Self::Timeout)…).
    NotDeterministic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    Code(i32),
    #[cfg_attr(not(unix), expect(dead_code))]
    Signal(i32),
}

/// A failure of a build, or of creating a [`Helm`](crate::Helm) handle.
///
/// `Display` and `Debug` are safe to show and log. Their text is assembled
/// from a closed list of facts (the stage, the kind, an exit code, versions,
/// paths, object identities, counts), never from Helm's output, which can
/// quote values. Helm's stderr is kept, for a diagnostic asked for
/// explicitly, in [`sensitive_diagnostics`](Self::sensitive_diagnostics).
pub struct Error {
    stage: Stage,
    kind: ErrorKind,
    exit: Option<Exit>,
    message: String,
    diagnostics: Option<SensitiveDiagnostics>,
    render_failure: Option<RenderFailure>,
}

impl Error {
    /// `message` must be built from the closed list only.
    pub(crate) fn new(stage: Stage, kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { stage, kind, exit: None, message: message.into(), diagnostics: None, render_failure: None }
    }

    pub(crate) fn with_diagnostics(mut self, diagnostics: SensitiveDiagnostics) -> Self {
        self.diagnostics = Some(diagnostics);
        self
    }

    /// The process layer's error. Its messages are fixed sentences over
    /// typed fields; Helm's stderr moves into the sensitive diagnostics.
    pub(crate) fn process(stage: Stage, error: HelmError) -> Self {
        let kind = match &error {
            HelmError::NotFound(_) | HelmError::NotInPath(_) => ErrorKind::ExecutableNotFound,
            HelmError::Spawn { .. } => ErrorKind::CannotRun,
            HelmError::Sandbox(_) | HelmError::Pipe { .. } | HelmError::CurrentDir(_) => ErrorKind::Io,
            HelmError::Timeout(_) => ErrorKind::Timeout,
            HelmError::OutputTooLarge { .. } => ErrorKind::OutputTooLarge,
            HelmError::Failed { .. } => ErrorKind::Failed,
            HelmError::NotUtf8(_) => ErrorKind::NotUtf8,
            HelmError::UnknownVersion => ErrorKind::UnknownVersion,
            HelmError::NotHelm4 { .. } => ErrorKind::NotHelm4,
            HelmError::VersionMismatch { .. } => ErrorKind::VersionMismatch,
            HelmError::InvalidArgument { .. } => ErrorKind::InvalidArgument,
            HelmError::Values(_) => ErrorKind::Values,
        };
        let message = error.to_string();
        let (exit, diagnostics) = match error {
            HelmError::Failed { exit, diagnostic, .. } => {
                (exit, Some(SensitiveDiagnostics { runs: vec![Run { stage, stderr: diagnostic.0.text }] }))
            }
            _ => (None, None),
        };
        Self { stage, kind, exit, message, diagnostics, render_failure: None }
    }

    /// For a failed `helm template`: what Helm reported, classified against
    /// the chart that was rendered, added to the message when it could be.
    pub(crate) fn classified(mut self, tree: &Tree) -> Self {
        if (self.stage, self.kind) != (Stage::Render, ErrorKind::Failed) {
            return self;
        }
        let Some(stderr) = self.diagnostics.as_ref().and_then(|d| d.runs.first()).map(|run| run.stderr.as_str()) else {
            return self;
        };
        if let Some(failure) = diagnose::classify(stderr, &ChartFacts::of(tree))
            && let Some(head) = self.message.strip_suffix(NOT_SHOWN)
        {
            self.message = format!("{head}: {failure}{NOT_SHOWN}");
            self.render_failure = Some(failure);
        }
        self
    }

    /// The step where the error happened.
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// What went wrong. With the stage, the way to tell errors apart in
    /// code: the message is for people, and may gain detail.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Helm's exit code, when it exited with a failure.
    pub fn exit_code(&self) -> Option<i32> {
        match self.exit {
            Some(Exit::Code(code)) => Some(code),
            _ => None,
        }
    }

    /// The signal that killed Helm (unix).
    pub fn signal(&self) -> Option<i32> {
        match self.exit {
            Some(Exit::Signal(signal)) => Some(signal),
            _ => None,
        }
    }

    /// Helm's stderr for this failure. **It may contain values, which may
    /// be secrets**: see [`SensitiveDiagnostics`].
    pub fn sensitive_diagnostics(&self) -> Option<&SensitiveDiagnostics> {
        self.diagnostics.as_ref()
    }

    /// When `helm template` failed ([`Stage::Render`], [`ErrorKind::Failed`]):
    /// what Helm reported, classified without quoting it, if cdk8s-helm
    /// recognised it. `None` otherwise, and whenever Helm's stderr is not in
    /// a form verified with Helm 4.3.3 or does not check against the chart.
    ///
    /// The classification is also in the message (`Display`). It is an
    /// indication of what to look at, never a proof: a chart's templates and
    /// the values partly choose Helm's stderr. Like the message, it is safe
    /// to show, even when they do: it
    /// holds only template paths that are files of the chart, line and
    /// column numbers, and pointers into the values made of the property
    /// names the chart's `values.schema.json` declares.
    ///
    /// ```no_run
    /// # fn show(rendered: &cdk8s_helm::Rendered) {
    /// use cdk8s_helm::RenderFailure;
    ///
    /// if let Some(RenderFailure::ValuesSchema(violations)) = rendered.error().and_then(|e| e.render_failure()) {
    ///     for pointer in violations.pointers() {
    ///         eprintln!("check the value at {pointer:?} against {}'s values.schema.json", violations.chart());
    ///     }
    /// }
    /// # }
    /// ```
    pub fn render_failure(&self) -> Option<&RenderFailure> {
        self.render_failure.as_ref()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.stage, self.message)
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Error")
            .field("stage", &self.stage)
            .field("kind", &self.kind)
            .field("exit", &self.exit)
            .field("message", &self.message)
            .field("diagnostics", &self.diagnostics)
            .field("render_failure", &self.render_failure)
            .finish()
    }
}

impl std::error::Error for Error {}

/// One Helm run of a build, and its stderr.
pub(crate) struct Run {
    pub(crate) stage: Stage,
    pub(crate) stderr: String,
}

/// Helm's stderr, from every run of a build or of a failed check, kept in
/// memory within the stderr cap.
///
/// **It may contain values, which may be secrets.** Helm quotes them in
/// template errors and in warnings, even when it succeeds. Nothing in it is
/// ever shown or logged unless the code asks for it: it has no `Display`,
/// its `Debug` shows only sizes, it is not `Clone`, and every accessor to
/// its text ends in `_sensitive`, so that each use is a visible choice.
///
/// ```no_run
/// # fn show(error: &cdk8s_helm::Error) {
/// eprintln!("{error}"); // safe
/// if std::env::var_os("MY_APP_HELM_DEBUG").is_some() {
///     // A choice made here, on purpose: this may print secrets.
///     if let Some(diagnostics) = error.sensitive_diagnostics() {
///         eprintln!("{}", diagnostics.stderr_sensitive());
///     }
/// }
/// # }
/// ```
pub struct SensitiveDiagnostics {
    pub(crate) runs: Vec<Run>,
}

impl SensitiveDiagnostics {
    /// How many Helm runs this holds. Safe.
    pub fn runs(&self) -> usize {
        self.runs.len()
    }

    /// How many lines Helm wrote on stderr, over every run. Safe.
    pub fn lines(&self) -> usize {
        self.runs.iter().map(|r| r.stderr.lines().count()).sum()
    }

    /// Every run's stderr, as Helm wrote it, each after a `[stage]` line.
    /// **May contain secrets.**
    pub fn stderr_sensitive(&self) -> String {
        self.runs.iter().map(|r| format!("[{}]\n{}", r.stage, r.stderr)).collect::<Vec<_>>().join("\n")
    }

    /// Helm's `Error: ` lines, without the prefix. **May contain secrets.**
    pub fn error_lines_sensitive(&self) -> Vec<String> {
        self.runs
            .iter()
            .flat_map(|r| r.stderr.lines())
            .filter_map(|l| l.strip_prefix("Error: "))
            .map(str::to_owned)
            .collect()
    }
}

impl fmt::Debug for SensitiveDiagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SensitiveDiagnostics({} runs, {} lines, not shown: they may contain values)",
            self.runs(),
            self.lines()
        )
    }
}
