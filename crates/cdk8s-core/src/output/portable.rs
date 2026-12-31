//! File system access for the writer where directory descriptors are not
//! available (Windows): path-based, with every component checked with
//! `symlink_metadata` immediately before each operation.
//!
//! This narrows, but does not close, the window in which a directory could
//! be replaced by a link between the check and the operation. See
//! `docs/ARCHITECTURE.md`, section "Output writer".

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use super::{Found, Opened};

pub(super) struct Root {
    path: PathBuf,
}

pub(super) struct Created {
    path: PathBuf,
}

impl Created {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn remove(&self) -> io::Result<()> {
        fs::remove_dir(&self.path)
    }

    pub(super) fn sync_parent(&self) -> io::Result<()> {
        Ok(())
    }
}

fn not_a_dir(meta: &fs::Metadata) -> Option<&'static str> {
    if meta.file_type().is_symlink() {
        Some("is a symbolic link; synth never follows links")
    } else if !meta.is_dir() {
        Some("is not a directory")
    } else {
        None
    }
}

fn refused(path: &Path, message: &str) -> io::Error {
    io::Error::other(format!("{}: {message}", path.display()))
}

/// Every prefix of `path`: `a`, `a/b`, `a/b/c`.
fn prefixes(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        out.push(current.clone());
    }
    out
}

/// Fails unless every component of `dir` is an existing real directory.
fn check_dirs(dir: &Path) -> io::Result<()> {
    for prefix in prefixes(dir) {
        if prefix.parent().is_none() {
            continue; // a root or prefix such as `C:\`
        }
        let meta = fs::symlink_metadata(&prefix)?;
        if let Some(message) = not_a_dir(&meta) {
            return Err(refused(&prefix, message));
        }
    }
    Ok(())
}

impl Root {
    pub(super) fn open(outdir: &Path) -> io::Result<Opened<Self>> {
        for prefix in prefixes(outdir) {
            if prefix.parent().is_none() {
                continue;
            }
            match fs::symlink_metadata(&prefix) {
                Ok(meta) => {
                    if let Some(message) = not_a_dir(&meta) {
                        return Ok(Opened::Problem(prefix, message));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Opened::Missing),
                Err(e) => return Err(e),
            }
        }
        Ok(Opened::Root(Self { path: outdir.to_path_buf() }))
    }

    pub(super) fn create(
        outdir: &Path,
        step: &mut dyn FnMut() -> io::Result<()>,
        created: &mut Vec<Created>,
    ) -> io::Result<Self> {
        for prefix in prefixes(outdir) {
            if prefix.parent().is_none() {
                continue;
            }
            match fs::symlink_metadata(&prefix) {
                Ok(meta) => {
                    if let Some(message) = not_a_dir(&meta) {
                        return Err(refused(&prefix, message));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    step()?;
                    fs::create_dir(&prefix)?;
                    created.push(Created { path: prefix });
                }
                Err(e) => return Err(e),
            }
        }
        Ok(Self { path: outdir.to_path_buf() })
    }

    pub(super) fn path(&self, rel: &str) -> PathBuf {
        rel.split('/').filter(|c| !c.is_empty()).fold(self.path.clone(), |path, c| path.join(c))
    }

    /// Checks the directories leading to `rel`, then returns its path.
    fn checked(&self, rel: &str) -> io::Result<PathBuf> {
        let path = self.path(rel);
        check_dirs(path.parent().unwrap_or(&self.path))?;
        Ok(path)
    }

    pub(super) fn inspect(&self, rel: &str) -> io::Result<Found> {
        let mut done = String::new();
        let mut components = rel.split('/').peekable();
        while let Some(name) = components.next() {
            done.push_str(if done.is_empty() { "" } else { "/" });
            done.push_str(name);
            let path = self.path(&done);
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Found::Absent),
                Err(e) => return Err(e),
            };
            if components.peek().is_some() {
                if let Some(message) = not_a_dir(&meta) {
                    return Ok(Found::Problem(path, message));
                }
                continue;
            }
            if meta.file_type().is_symlink() {
                return Ok(Found::Problem(path, "is a symbolic link; synth never follows links"));
            }
            if !meta.is_file() {
                return Ok(Found::Problem(path, "is not a regular file"));
            }
            return Ok(Found::File(fs::read(&path)?, meta.permissions()));
        }
        unreachable!("relative paths have at least one component")
    }

    pub(super) fn create_file(&self, rel: &str, reuse: bool) -> io::Result<File> {
        let path = self.checked(rel)?;
        if reuse && fs::symlink_metadata(&path).is_ok_and(|meta| !meta.is_file()) {
            return Err(refused(&path, "is not a regular file"));
        }
        let mut options = OpenOptions::new();
        options.write(true);
        if reuse {
            options.create(true).truncate(true);
        } else {
            options.create_new(true);
        }
        options.open(path)
    }

    pub(super) fn create_dir(&self, rel: &str) -> io::Result<()> {
        fs::create_dir(self.checked(rel)?)
    }

    pub(super) fn remove_dir(&self, rel: &str) -> io::Result<()> {
        fs::remove_dir(self.checked(rel)?)
    }

    pub(super) fn remove_file(&self, rel: &str) -> io::Result<()> {
        fs::remove_file(self.checked(rel)?)
    }

    pub(super) fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        fs::rename(self.checked(from)?, self.checked(to)?)
    }

    /// Directories cannot be flushed on Windows.
    pub(super) fn sync_dir(&self, _rel: &str) -> io::Result<()> {
        Ok(())
    }
}
