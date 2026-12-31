//! The process layer: Helm run as a child process, synchronously, on
//! `std::process::Command`, and nothing else.
//!
//! - [`locate()`]: the executable as an absolute path, a bare name found
//!   in the caller's `PATH`, once, when a handle is built.
//! - [`run()`]: one process with its stdin written and its stdout and stderr
//!   read on threads, so no pipe can block; a deadline, an output cap per
//!   stream, and on expiry the whole process group killed.
//! - [`Sandbox`]: a private `0700` directory, removed on drop, and the only
//!   environment Helm gets: `env_clear`, then `HOME` and Helm's directories
//!   in the sandbox, no plugins, no kubeconfig, and `TZ`.
//! - [`helm`]: `helm version` checked against the exact version expected,
//!   and `helm template` built from validated, typed arguments.
//! - [`values`]: values serialized as JSON for stdin, refused when Helm
//!   would change them.
//! - [`stderr`]: Helm's stderr read as `log/slog` records and plain lines.
//!
//! Every failure is a [`HelmError`], whose message never quotes values nor
//! Helm's own messages; a failed run keeps its stderr as a sensitive
//! diagnostic, shown only on request.

mod error;
pub(crate) mod helm;
mod locate;
mod run;
mod sandbox;
pub(crate) mod stderr;
pub(crate) mod values;

pub(crate) use error::HelmError;
pub(crate) use locate::locate;
#[cfg(all(test, unix))]
pub(crate) use locate::locate_in;
pub(crate) use run::{Invocation, Limits, Output, run};
pub(crate) use sandbox::Sandbox;

#[cfg(all(test, unix))]
mod tests;
