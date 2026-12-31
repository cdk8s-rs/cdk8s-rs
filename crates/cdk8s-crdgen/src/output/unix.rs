//! File system access on Unix: every operation goes through directory file
//! descriptors and never follows a symbolic link.
//!
//! The output directory is opened one component at a time from `/` or the
//! current directory, each with `O_NOFOLLOW`. Every later operation starts
//! from a directory descriptor and opens or creates one name with
//! `O_NOFOLLOW` again, so replacing a directory or a file by a link at any
//! time makes it fail instead of escaping. Files are opened for reading with
//! `O_NONBLOCK` and `O_NOCTTY`, and read only if `fstat` shows a regular
//! file: a FIFO or a device swapped in after the listing is never read and
//! never blocks. Temporary files are created with `O_EXCL`, and renamed or
//! linked within the directory that holds them. A file goes onto a free path
//! with `renameat2(RENAME_NOREPLACE)` (`renameatx_np(RENAME_EXCL)` on Apple
//! systems), or `linkat` where that is missing: both fail if anything is
//! there.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, fstat, fsync, linkat, mkdirat, openat, renameat, statat, unlinkat,
};
use rustix::io::Errno;

use super::{Current, Error, Faults, Kind, Stamp};

const DIR: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
const FILE: OFlags =
    OFlags::RDONLY.union(OFlags::NOFOLLOW).union(OFlags::NONBLOCK).union(OFlags::NOCTTY).union(OFlags::CLOEXEC);
const TEMP: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

pub(super) struct Dir {
    fd: OwnedFd,
}

/// What is at `name` in `dir`, without following it.
fn kind(dir: impl AsFd, name: &OsStr) -> io::Result<Option<Kind>> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => Kind::File,
            FileType::Directory => Kind::Dir,
            FileType::Symlink => Kind::Link,
            _ => Kind::Special,
        })),
        Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// A name to open from a directory, and the path it leads to.
type Step<'a> = (&'a OsStr, PathBuf);

/// The steps from `/` or the current directory to `outdir`: the descriptor
/// to start from, and each name with the path it leads to.
fn walk(outdir: &Path) -> Result<(OwnedFd, Vec<Step<'_>>), Error> {
    let start = PathBuf::from(if outdir.has_root() { "/" } else { "." });
    let fd = openat(CWD, &start, DIR, Mode::empty()).map_err(|e| Error::Io { path: start, source: e.into() })?;
    let mut path = PathBuf::new();
    if outdir.has_root() {
        path.push("/");
    }
    let mut steps = Vec::new();
    for component in outdir.components() {
        let name = match component {
            Component::Normal(name) => name,
            Component::ParentDir => OsStr::new(".."),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => continue,
        };
        path.push(name);
        steps.push((name, path.clone()));
    }
    Ok((fd, steps))
}

fn io(path: &Path) -> impl FnOnce(Errno) -> Error + use<> {
    let path = path.to_path_buf();
    move |e| Error::Io { path, source: e.into() }
}

impl Dir {
    /// The regular file `name`, opened for reading, or `None` if, once
    /// opened, it is not one.
    fn open_file(&self, name: &str) -> io::Result<Option<File>> {
        let file = File::from(openat(&self.fd, name, FILE, Mode::empty())?);
        Ok(file.metadata()?.is_file().then_some(file))
    }
}

impl super::Dir for Dir {
    fn entries(&self) -> io::Result<Vec<(OsString, Kind)>> {
        let mut entries = Vec::new();
        for entry in rustix::fs::Dir::read_from(&self.fd)? {
            let entry = entry?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if name == "." || name == ".." {
                continue;
            }
            // `d_type` may be unknown: the entry's own metadata instead. An
            // entry removed since it was listed is absent.
            if let Some(kind) = kind(&self.fd, name)? {
                entries.push((name.to_owned(), kind));
            }
        }
        Ok(entries)
    }

    fn open_dir(&self, name: &str) -> io::Result<Self> {
        Ok(Self { fd: openat(&self.fd, name, DIR, Mode::empty())? })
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
        let (mut fd, steps) = walk(outdir)?;
        for (name, path) in steps {
            match kind(&fd, name).map_err(|source| Error::Io { path: path.clone(), source })? {
                None => return Ok(None),
                Some(Kind::Dir) => {}
                Some(Kind::Link) => return Err(Error::Link { path }),
                Some(Kind::File | Kind::Special) => return Err(Error::NotADirectory { path }),
            }
            fd = openat(&fd, name, DIR, Mode::empty()).map_err(io(&path))?;
        }
        Ok(Some(Self { fd }))
    }

    fn create(outdir: &Path, faults: &mut Faults) -> Result<Self, Error> {
        super::non_empty(outdir)?;
        let (mut fd, steps) = walk(outdir)?;
        let last = steps.len().saturating_sub(1);
        for (i, (name, path)) in steps.into_iter().enumerate() {
            match kind(&fd, name).map_err(|source| Error::Io { path: path.clone(), source })? {
                Some(Kind::Dir) if i < last => {}
                // Planned missing: it appeared since.
                Some(Kind::Dir) => return Err(Error::Changed { path }),
                Some(Kind::Link) => return Err(Error::Link { path }),
                Some(Kind::File | Kind::Special) => return Err(Error::NotADirectory { path }),
                None => {
                    faults.step().map_err(|source| Error::Io { path: path.clone(), source })?;
                    match mkdirat(&fd, name, Mode::from_raw_mode(0o777)) {
                        Err(Errno::EXIST) => return Err(Error::Changed { path }),
                        created => created.map_err(io(&path))?,
                    }
                    faults.step().map_err(|source| Error::Io { path: path.clone(), source })?;
                    fsync(&fd).map_err(io(&path))?;
                }
            }
            fd = openat(&fd, name, DIR, Mode::empty()).map_err(io(&path))?;
        }
        Ok(Self { fd })
    }

    fn is_same(&self, other: &Self) -> io::Result<bool> {
        let (this, other) = (fstat(&self.fd)?, fstat(&other.fd)?);
        Ok((this.st_dev, this.st_ino) == (other.st_dev, other.st_ino))
    }

    fn create_dir(&self, name: &str) -> io::Result<Self> {
        mkdirat(&self.fd, name, Mode::from_raw_mode(0o777))?;
        super::Dir::open_dir(self, name)
    }

    fn create_temp(&self, name: &str) -> io::Result<File> {
        Ok(File::from(openat(&self.fd, name, TEMP, Mode::from_raw_mode(0o666))?))
    }

    fn current(&self, name: &str) -> io::Result<Current> {
        match kind(&self.fd, OsStr::new(name))? {
            None => Ok(Current::Absent),
            Some(Kind::File) => match self.open_file(name)? {
                Some(file) => Ok(Current::File(Stamp::of(&file.metadata()?))),
                None => Ok(Current::Other),
            },
            Some(_) => Ok(Current::Other),
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    fn rename_noreplace(&self, from: &str, to: &str) -> io::Result<()> {
        use rustix::fs::{RenameFlags, renameat_with};
        renameat_with(&self.fd, from, &self.fd, to, RenameFlags::NOREPLACE).map_err(rename_error)
    }

    /// No such rename on other systems.
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    fn rename_noreplace(&self, _: &str, _: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn link(&self, from: &str, to: &str) -> io::Result<()> {
        // No `AT_SYMLINK_FOLLOW`: a link at `from` would be linked, not
        // followed; the check after placing the file refuses it.
        linkat(&self.fd, from, &self.fd, to, AtFlags::empty()).map_err(link_error)
    }

    fn rename_over(&self, from: &str, to: &str) -> io::Result<()> {
        Ok(renameat(&self.fd, from, &self.fd, to)?)
    }

    fn remove_temp(&self, name: &str, ours: &Stamp) -> io::Result<()> {
        match self.current(name)? {
            Current::File(now) if now.id == ours.id => Ok(unlinkat(&self.fd, name, AtFlags::empty())?),
            _ => Ok(()),
        }
    }

    fn sync(&self) -> io::Result<()> {
        Ok(fsync(&self.fd)?)
    }
}

/// `renameat2` or `renameatx_np` lacking `RENAME_NOREPLACE`: the kernel or
/// the C library has no such call (`ENOSYS`), or the file system refuses
/// the flag (`EINVAL`, `EOPNOTSUPP`, `ENOTSUP`).
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
pub(super) fn rename_error(e: Errno) -> io::Error {
    if [Errno::INVAL, Errno::NOSYS, Errno::OPNOTSUPP, Errno::NOTSUP].contains(&e) {
        io::ErrorKind::Unsupported.into()
    } else {
        e.into()
    }
}

/// `linkat` on a file system without hard links: `EPERM` (Linux, for
/// instance FAT), `EOPNOTSUPP` or `ENOTSUP` (macOS, FUSE), `ENOSYS`.
pub(super) fn link_error(e: Errno) -> io::Error {
    if [Errno::PERM, Errno::OPNOTSUPP, Errno::NOTSUP, Errno::NOSYS].contains(&e) {
        io::ErrorKind::Unsupported.into()
    } else {
        e.into()
    }
}
