//! File system access where directory descriptors are not available
//! (Windows): paths, each entry checked with `symlink_metadata` immediately
//! before it is used.
//!
//! This narrows, but does not close, the window in which an entry could be
//! replaced by a link between the check and its use (see the docs of
//! `output`). Compiled on Unix too, for the tests, which compare it with the
//! descriptor-based access.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::{Current, Error, Faults, Kind, Stamp};

pub(super) struct Dir {
    path: PathBuf,
}

fn kind(meta: &fs::Metadata) -> Kind {
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        Kind::Link
    } else if file_type.is_dir() {
        Kind::Dir
    } else if file_type.is_file() {
        Kind::File
    } else {
        Kind::Special
    }
}

/// `symlink_metadata`, `None` when absent.
fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Every component of `outdir` below a root or a prefix such as `C:\`, with
/// its path.
fn steps(outdir: &Path) -> Vec<PathBuf> {
    let mut path = PathBuf::new();
    let mut steps = Vec::new();
    for component in outdir.components() {
        path.push(component);
        if path.parent().is_some() {
            steps.push(path.clone());
        }
    }
    steps
}

impl Dir {
    /// The path of `name`, checked to be of `expected` kind just before use.
    fn checked(&self, name: &str, expected: Kind) -> io::Result<Option<PathBuf>> {
        let path = self.path.join(name);
        match metadata(&path)? {
            Some(meta) if kind(&meta) == expected => Ok(Some(path)),
            Some(_) => Ok(None),
            None => Err(io::ErrorKind::NotFound.into()),
        }
    }

    /// The regular file `name`, opened for reading, or `None` if it is not
    /// one.
    fn open_file(&self, name: &str) -> io::Result<Option<File>> {
        let Some(path) = self.checked(name, Kind::File)? else { return Ok(None) };
        let file = File::open(path)?;
        Ok(file.metadata()?.is_file().then_some(file))
    }
}

impl super::Dir for Dir {
    fn entries(&self) -> io::Result<Vec<(OsString, Kind)>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            // The entry's own metadata: a link is not followed.
            if let Some(meta) = metadata(&entry.path())? {
                entries.push((entry.file_name(), kind(&meta)));
            }
        }
        Ok(entries)
    }

    fn open_dir(&self, name: &str) -> io::Result<Self> {
        match self.checked(name, Kind::Dir)? {
            Some(path) => Ok(Self { path }),
            None => Err(io::Error::other("is no longer a directory")),
        }
    }

    fn read(&self, name: &str, limit: usize) -> io::Result<Option<(Vec<u8>, Stamp)>> {
        let Some(file) = self.open_file(name)? else { return Ok(None) };
        let stamp = Stamp::of(&file.metadata()?);
        let mut bytes = Vec::new();
        file.take(limit as u64).read_to_end(&mut bytes)?;
        Ok(Some((bytes, stamp)))
    }
}

impl super::Writable for Dir {
    fn open(outdir: &Path) -> Result<Option<Self>, Error> {
        super::non_empty(outdir)?;
        for path in steps(outdir) {
            let meta = metadata(&path).map_err(|source| Error::Io { path: path.clone(), source })?;
            match meta.as_ref().map(kind) {
                None => return Ok(None),
                Some(Kind::Dir) => {}
                Some(Kind::Link) => return Err(Error::Link { path }),
                Some(Kind::File | Kind::Special) => return Err(Error::NotADirectory { path }),
            }
        }
        Ok(Some(Self { path: outdir.to_path_buf() }))
    }

    fn create(outdir: &Path, faults: &mut Faults) -> Result<Self, Error> {
        super::non_empty(outdir)?;
        let steps = steps(outdir);
        let last = steps.len().saturating_sub(1);
        for (i, path) in steps.into_iter().enumerate() {
            let io = |path: &Path| {
                let path = path.to_path_buf();
                move |source| Error::Io { path, source }
            };
            match metadata(&path).map_err(io(&path))?.as_ref().map(kind) {
                Some(Kind::Dir) if i < last => {}
                // Planned missing: it appeared since.
                Some(Kind::Dir) => return Err(Error::Changed { path }),
                Some(Kind::Link) => return Err(Error::Link { path }),
                Some(Kind::File | Kind::Special) => return Err(Error::NotADirectory { path }),
                None => {
                    faults.step().map_err(io(&path))?;
                    match fs::create_dir(&path) {
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(Error::Changed { path }),
                        created => created.map_err(io(&path))?,
                    }
                    faults.step().map_err(io(&path))?;
                }
            }
        }
        Ok(Self { path: outdir.to_path_buf() })
    }

    fn is_same(&self, other: &Self) -> io::Result<bool> {
        Ok(self.path == other.path)
    }

    fn create_dir(&self, name: &str) -> io::Result<Self> {
        fs::create_dir(self.path.join(name))?;
        super::Dir::open_dir(self, name)
    }

    fn create_temp(&self, name: &str) -> io::Result<File> {
        OpenOptions::new().write(true).create_new(true).open(self.path.join(name))
    }

    fn current(&self, name: &str) -> io::Result<Current> {
        match metadata(&self.path.join(name))?.as_ref().map(kind) {
            None => Ok(Current::Absent),
            Some(Kind::File) => match self.open_file(name)? {
                Some(file) => Ok(Current::File(Stamp::of(&file.metadata()?))),
                None => Ok(Current::Other),
            },
            Some(_) => Ok(Current::Other),
        }
    }

    /// The standard library has no rename that never replaces.
    fn rename_noreplace(&self, _: &str, _: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// `CreateHardLinkW` on Windows, which fails if anything is at `to`.
    fn link(&self, from: &str, to: &str) -> io::Result<()> {
        fs::hard_link(self.path.join(from), self.path.join(to)).map_err(link_error)
    }

    fn rename_over(&self, from: &str, to: &str) -> io::Result<()> {
        fs::rename(self.path.join(from), self.path.join(to))
    }

    fn remove_temp(&self, name: &str, ours: &Stamp) -> io::Result<()> {
        match self.current(name)? {
            Current::File(now) if now.id == ours.id => fs::remove_file(self.path.join(name)),
            _ => Ok(()),
        }
    }

    /// Directories cannot be flushed on Windows.
    fn sync(&self) -> io::Result<()> {
        Ok(())
    }
}

/// A file system without hard links: on Windows, `ERROR_INVALID_FUNCTION`,
/// `ERROR_NOT_SUPPORTED` or `ERROR_CALL_NOT_IMPLEMENTED`; on Unix (where
/// this access only runs in the tests), what the descriptor-based access
/// recognises.
pub(super) fn link_error(e: io::Error) -> io::Error {
    #[cfg(windows)]
    let unsupported = matches!(e.raw_os_error(), Some(1 | 50 | 120));
    #[cfg(unix)]
    let unsupported = e.raw_os_error().is_some_and(|code| {
        super::unix::link_error(rustix::io::Errno::from_raw_os_error(code)).kind() == io::ErrorKind::Unsupported
    });
    #[cfg(not(any(windows, unix)))]
    let unsupported = false;
    if unsupported || e.kind() == io::ErrorKind::Unsupported { io::ErrorKind::Unsupported.into() } else { e }
}
