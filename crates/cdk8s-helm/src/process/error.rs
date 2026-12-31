use std::path::PathBuf;
use std::time::Duration;

use super::stderr::Stderr;

/// A failure of the process layer. Messages give paths, versions, exit
/// codes or signals and a general description, never Helm's own messages:
/// those can quote values, which may be secrets. They are kept for an
/// explicit diagnostic ([`HelmError::sensitive_diagnostic`]).
#[derive(Debug, thiserror::Error)]
pub(crate) enum HelmError {
    #[error("the Helm executable {} was not found", .0.display())]
    NotFound(PathBuf),
    #[error("the Helm executable {} was not found in PATH", .0.display())]
    NotInPath(PathBuf),
    #[error("cannot read the current directory: {}", .0.kind())]
    CurrentDir(std::io::Error),
    #[error("cannot run the Helm executable {}: {}", .executable.display(), .error.kind())]
    Spawn { executable: PathBuf, error: std::io::Error },
    #[error("cannot create the private directory for Helm: {}", .0.kind())]
    Sandbox(std::io::Error),
    #[error("cannot talk to Helm through its {stream}: {}", .error.kind())]
    Pipe { stream: &'static str, error: std::io::Error },

    #[error("Helm did not finish within {} s and was stopped", .0.as_secs_f64())]
    Timeout(Duration),
    #[error("Helm wrote more than {limit} bytes on {stream} and was stopped")]
    OutputTooLarge { stream: &'static str, limit: usize },
    #[error("`helm {command}` failed ({status}); Helm's messages are not shown, since they may contain values")]
    Failed { command: &'static str, status: String, exit: Option<crate::error::Exit>, diagnostic: Diagnostic },
    #[error("Helm wrote something that is not UTF-8 on {0}")]
    NotUtf8(&'static str),

    #[error("`helm version` did not print a Helm version")]
    UnknownVersion,
    #[error("cdk8s-helm needs Helm 4, and {executable} is Helm {found}", executable = .executable.display())]
    NotHelm4 { executable: PathBuf, found: String },
    #[error("Helm {expected} is expected, and {executable} is Helm {found}", executable = .executable.display())]
    VersionMismatch { executable: PathBuf, expected: String, found: String },

    #[error("invalid {what} {value:?}: {reason}")]
    InvalidArgument { what: &'static str, value: String, reason: &'static str },
    #[error("values: {0}")]
    Values(String),
}

#[cfg(all(test, unix))]
impl HelmError {
    /// Helm's stderr when it failed, for a diagnostic the user asks for.
    /// **It may contain values, which may be secrets**: never log or show it
    /// without that choice being made explicitly.
    pub(crate) fn sensitive_diagnostic(&self) -> Option<&Diagnostic> {
        match self {
            HelmError::Failed { diagnostic, .. } => Some(diagnostic),
            _ => None,
        }
    }
}

/// Helm's stderr of a failed run, kept in memory within the stderr cap.
/// It has no `Display`, and its `Debug` shows only its size, so that it
/// cannot reach a message, a log or a panic by accident.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Diagnostic(pub(crate) Stderr);

#[cfg(all(test, unix))]
impl Diagnostic {
    /// Helm's `Error:` lines: control characters escaped, bounded. **May
    /// contain values.**
    pub(crate) fn error_lines(&self) -> Option<String> {
        self.0.error_message()
    }

    /// Every line of stderr, records and text. **May contain values.**
    pub(crate) fn stderr(&self) -> &Stderr {
        &self.0
    }
}

impl std::fmt::Debug for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Diagnostic({} lines, not shown: they may contain values)", self.0.lines.len())
    }
}
