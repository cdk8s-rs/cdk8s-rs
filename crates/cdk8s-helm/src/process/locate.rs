//! The executable a handle runs, as an absolute path, found once when the
//! handle is built.
//!
//! Helm runs with an empty environment, in its private directory: a bare
//! name like `helm` would be looked up in no `PATH`, and a relative path
//! like `bin/helm` would be read from the private directory. So both are
//! resolved here, in the caller's terms: a bare name in the caller's `PATH`,
//! as a shell does; a relative path from the caller's current directory.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use super::HelmError;

/// `executable` as an absolute path.
pub(crate) fn locate(executable: &Path) -> Result<PathBuf, HelmError> {
    let cwd = std::env::current_dir().map_err(HelmError::CurrentDir)?;
    locate_in(executable, std::env::var_os("PATH").as_deref(), &cwd)
}

/// [`locate`] with the caller's `PATH` and current directory given.
pub(crate) fn locate_in(executable: &Path, path: Option<&OsStr>, cwd: &Path) -> Result<PathBuf, HelmError> {
    if !is_bare_name(executable) {
        return Ok(cwd.join(executable));
    }
    // An empty entry is the current directory, as in a shell.
    let found = path
        .into_iter()
        .flat_map(std::env::split_paths)
        .flat_map(|dir| candidates(&cwd.join(dir), executable))
        .find(|candidate| is_executable(candidate));
    found.ok_or_else(|| HelmError::NotInPath(executable.to_owned()))
}

/// One normal component, without a separator: `helm`, not `./helm` or `helm/`.
fn is_bare_name(executable: &Path) -> bool {
    let mut components = executable.components();
    matches!((components.next(), components.next()), (Some(Component::Normal(_)), None))
        && !executable.as_os_str().as_encoded_bytes().iter().any(|b| std::path::is_separator(char::from(*b)))
}

fn candidates(dir: &Path, name: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![dir.join(name)];
    if !std::env::consts::EXE_SUFFIX.is_empty() && name.extension().is_none() {
        candidates.push(dir.join(name).with_extension(std::env::consts::EXE_EXTENSION));
    }
    candidates
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}
