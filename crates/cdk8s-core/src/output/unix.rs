//! File system access for the writer on Unix: every operation goes through
//! directory file descriptors and never follows a symbolic link.
//!
//! The output directory is opened once, one component at a time from `/` or
//! the current directory, each with `O_NOFOLLOW`. Every later operation
//! starts from that descriptor and opens each directory below it with
//! `O_NOFOLLOW` again, so replacing a directory by a link at any time, even
//! after planning, makes the operation fail instead of escaping.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, mkdirat, openat, renameat, statat, unlinkat};

use super::{Found, Opened};

const DIR: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// The opened output directory.
pub(super) struct Root {
    fd: OwnedFd,
    path: PathBuf,
}

/// A directory created while opening the output directory, removable later
/// through its parent's descriptor.
pub(super) struct Created {
    parent: OwnedFd,
    name: PathBuf,
    path: PathBuf,
}

impl Created {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn remove(&self) -> io::Result<()> {
        Ok(unlinkat(&self.parent, &self.name, AtFlags::REMOVEDIR)?)
    }

    pub(super) fn sync_parent(&self) -> io::Result<()> {
        Ok(rustix::fs::fsync(&self.parent)?)
    }
}

/// What is at `name` in `dir`, without following it.
fn kind(dir: impl AsFd, name: impl AsRef<Path>) -> io::Result<Option<FileType>> {
    match statat(dir, name.as_ref(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn not_a_dir(kind: FileType) -> Option<&'static str> {
    if kind.is_symlink() {
        Some("is a symbolic link; synth never follows links")
    } else if !kind.is_dir() {
        Some("is not a directory")
    } else {
        None
    }
}

/// The steps from `/` or the current directory to `outdir`.
fn walk(outdir: &Path) -> io::Result<(OwnedFd, Vec<&OsStr>)> {
    let start = if outdir.has_root() { "/" } else { "." };
    let fd = openat(CWD, start, DIR, Mode::empty())?;
    let names = outdir
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name),
            Component::ParentDir => Some(OsStr::new("..")),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        })
        .collect();
    Ok((fd, names))
}

impl Root {
    /// Opens `outdir`, refusing a symbolic link in any component of its path.
    pub(super) fn open(outdir: &Path) -> io::Result<Opened<Self>> {
        let (mut fd, names) = walk(outdir)?;
        let mut path = PathBuf::new();
        if outdir.has_root() {
            path.push("/");
        }
        for name in names {
            path.push(name);
            match kind(&fd, name)? {
                None => return Ok(Opened::Missing),
                Some(kind) => {
                    if let Some(message) = not_a_dir(kind) {
                        return Ok(Opened::Problem(path, message));
                    }
                }
            }
            fd = openat(&fd, name, DIR, Mode::empty())?;
        }
        Ok(Opened::Root(Self { fd, path: outdir.to_path_buf() }))
    }

    /// Opens `outdir`, creating its missing components. `step` runs before
    /// each creation, which is recorded in `created`.
    pub(super) fn create(
        outdir: &Path,
        step: &mut dyn FnMut() -> io::Result<()>,
        created: &mut Vec<Created>,
    ) -> io::Result<Self> {
        let (mut fd, names) = walk(outdir)?;
        let mut path = PathBuf::new();
        if outdir.has_root() {
            path.push("/");
        }
        for name in names {
            path.push(name);
            if kind(&fd, name)?.is_none() {
                step()?;
                mkdirat(&fd, name, Mode::from_raw_mode(0o777))?;
                let parent = openat(&fd, ".", DIR, Mode::empty())?;
                created.push(Created { parent, name: name.into(), path: path.clone() });
            }
            fd = openat(&fd, name, DIR, Mode::empty())?;
        }
        Ok(Self { fd, path: outdir.to_path_buf() })
    }

    pub(super) fn path(&self, rel: &str) -> PathBuf {
        rel.split('/').filter(|c| !c.is_empty()).fold(self.path.clone(), |path, c| path.join(c))
    }

    /// Opens the directory `rel` (`""`: the output directory) below the root.
    fn dir(&self, rel: &str) -> io::Result<OwnedFd> {
        let mut fd = openat(&self.fd, ".", DIR, Mode::empty())?;
        for name in rel.split('/').filter(|c| !c.is_empty()) {
            fd = openat(&fd, name, DIR, Mode::empty())?;
        }
        Ok(fd)
    }

    /// The parent directory of `rel`, and its last component.
    fn parent<'a>(&self, rel: &'a str) -> io::Result<(OwnedFd, &'a str)> {
        let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        Ok((self.dir(dir)?, name))
    }

    pub(super) fn inspect(&self, rel: &str) -> io::Result<Found> {
        let mut fd = openat(&self.fd, ".", DIR, Mode::empty())?;
        let mut done = String::new();
        let mut components = rel.split('/').peekable();
        while let Some(name) = components.next() {
            done.push_str(if done.is_empty() { "" } else { "/" });
            done.push_str(name);
            let Some(kind) = kind(&fd, name)? else { return Ok(Found::Absent) };
            if components.peek().is_some() {
                if let Some(message) = not_a_dir(kind) {
                    return Ok(Found::Problem(self.path(&done), message));
                }
                fd = openat(&fd, name, DIR, Mode::empty())?;
                continue;
            }
            if kind.is_symlink() {
                return Ok(Found::Problem(self.path(&done), "is a symbolic link; synth never follows links"));
            }
            if !kind.is_file() {
                return Ok(Found::Problem(self.path(&done), "is not a regular file"));
            }
            // `O_NONBLOCK`: never hang on a FIFO swapped in after `statat`.
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            let mut file = File::from(openat(&fd, name, flags, Mode::empty())?);
            let metadata = file.metadata()?;
            if !metadata.is_file() {
                return Ok(Found::Problem(self.path(&done), "is not a regular file"));
            }
            let mut contents = Vec::new();
            io::Read::read_to_end(&mut file, &mut contents)?;
            return Ok(Found::File(contents, metadata.permissions()));
        }
        unreachable!("relative paths have at least one component")
    }

    /// Opens `rel` for writing. Without `reuse`, fails if anything exists
    /// there; with it, replaces a regular file. Never through a link.
    pub(super) fn create_file(&self, rel: &str, reuse: bool) -> io::Result<File> {
        let (dir, name) = self.parent(rel)?;
        let mut flags = OFlags::WRONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        flags |= if reuse { OFlags::TRUNC } else { OFlags::EXCL };
        Ok(File::from(openat(&dir, name, flags, Mode::from_raw_mode(0o666))?))
    }

    pub(super) fn create_dir(&self, rel: &str) -> io::Result<()> {
        let (dir, name) = self.parent(rel)?;
        Ok(mkdirat(&dir, name, Mode::from_raw_mode(0o777))?)
    }

    pub(super) fn remove_dir(&self, rel: &str) -> io::Result<()> {
        let (dir, name) = self.parent(rel)?;
        Ok(unlinkat(&dir, name, AtFlags::REMOVEDIR)?)
    }

    /// Removes the directory entry `rel`: a link is removed, not followed.
    pub(super) fn remove_file(&self, rel: &str) -> io::Result<()> {
        let (dir, name) = self.parent(rel)?;
        Ok(unlinkat(&dir, name, AtFlags::empty())?)
    }

    /// Renames within the output directory; a link at `to` is replaced, not followed.
    pub(super) fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let ((from_dir, from_name), (to_dir, to_name)) = (self.parent(from)?, self.parent(to)?);
        Ok(renameat(&from_dir, from_name, &to_dir, to_name)?)
    }

    pub(super) fn sync_dir(&self, rel: &str) -> io::Result<()> {
        Ok(rustix::fs::fsync(self.dir(rel)?)?)
    }
}
