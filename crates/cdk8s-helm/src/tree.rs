//! A chart read into memory without following links, its digest, and its
//! private copy: Helm only ever reads the copy.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::{Error, ErrorKind, Stage};

/// The digest format, the prefix of every digest.
pub(crate) const DIGEST_FORMAT: &str = "cdk8s-helm-tree-v1";

/// At most this many refused entries are named in the error.
const REFUSED_SHOWN: usize = 10;

/// One entry of a chart, by its path relative to the chart's root
/// (`templates/deployment.yaml`).
pub(crate) enum Entry {
    Dir(String),
    File(String, Vec<u8>),
}

impl Entry {
    fn path(&self) -> &str {
        match self {
            Entry::Dir(path) | Entry::File(path, _) => path,
        }
    }
}

/// A chart's directories and regular files, sorted by path.
pub(crate) struct Tree {
    entries: Vec<Entry>,
}

impl Tree {
    /// Reads the chart at `root`, a directory. Symbolic links and anything
    /// that is neither a regular file nor a directory are refused, as are
    /// names that are not UTF-8 or hold a line break. On unix, every entry
    /// is opened relative to its directory without following links, and
    /// its type is checked again after the open.
    pub(crate) fn read(root: &Path) -> Result<Self, Error> {
        let mut entries = Vec::new();
        let mut refused = Vec::new();
        walk::read(root, &mut entries, &mut refused)?;
        if !refused.is_empty() {
            let mut shown: Vec<String> =
                refused.iter().take(REFUSED_SHOWN).map(|(path, why)| format!("{path} {why}")).collect();
            if refused.len() > REFUSED_SHOWN {
                shown.push(format!("and {} more", refused.len() - REFUSED_SHOWN));
            }
            return Err(Error::new(
                Stage::ChartCopy,
                ErrorKind::ChartRefused,
                format!("the chart {} is refused: {}", root.display(), shown.join("; ")),
            ));
        }
        entries.sort_by(|a, b| a.path().cmp(b.path()));
        Ok(Self { entries })
    }

    /// `cdk8s-helm-tree-v1:<sha256>`: the SHA-256 of the entries in path
    /// order, `D <path>\n` for a directory, `F <path> <size>\n` then the
    /// bytes for a file. Modes and dates are left out: Helm does not use
    /// them.
    pub(crate) fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        for entry in &self.entries {
            match entry {
                Entry::Dir(path) => hasher.update(format!("D {path}\n")),
                Entry::File(path, bytes) => {
                    hasher.update(format!("F {path} {}\n", bytes.len()));
                    hasher.update(bytes);
                }
            }
        }
        let mut hex = String::with_capacity(64);
        for byte in hasher.finalize() {
            let _ = write!(hex, "{byte:02x}");
        }
        format!("{DIGEST_FORMAT}:{hex}")
    }

    /// Every entry, in path order: its path, and its bytes for a file
    /// (`None` for a directory).
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, Option<&[u8]>)> {
        self.entries.iter().map(|e| match e {
            Entry::Dir(path) => (path.as_str(), None),
            Entry::File(path, bytes) => (path.as_str(), Some(bytes.as_slice())),
        })
    }

    /// The bytes of the file at `path`, relative to the root.
    pub(crate) fn file(&self, path: &str) -> Option<&[u8]> {
        self.entries.iter().find_map(|e| match e {
            Entry::File(p, bytes) if p == path => Some(bytes.as_slice()),
            _ => None,
        })
    }

    /// Writes the chart under `destination`, which must not exist:
    /// directories `0700`, files `0600` created new.
    pub(crate) fn write_to(&self, destination: &Path) -> std::io::Result<()> {
        private_dir(destination)?;
        for entry in &self.entries {
            match entry {
                Entry::Dir(path) => private_dir(&destination.join(path))?,
                Entry::File(path, bytes) => {
                    let mut options = std::fs::OpenOptions::new();
                    options.write(true).create_new(true);
                    #[cfg(unix)]
                    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
                    options.open(destination.join(path))?.write_all(bytes)?;
                }
            }
        }
        Ok(())
    }
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg_attr(not(unix), expect(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// A name the copy can carry, joined to its parent's path; or why not.
fn child_path(prefix: &str, name: &[u8]) -> Result<String, String> {
    let shown = String::from_utf8_lossy(name);
    let Ok(name) = std::str::from_utf8(name) else {
        return Err(format!("{prefix}{shown}"));
    };
    if name.contains(['\n', '\r']) {
        return Err(format!("{prefix}{}", name.escape_default()));
    }
    Ok(format!("{prefix}{name}"))
}

fn io_error(root: &Path, error: &std::io::Error) -> Error {
    Error::new(
        Stage::ChartCopy,
        if error.kind() == std::io::ErrorKind::NotFound { ErrorKind::ChartRefused } else { ErrorKind::Io },
        format!("cannot read the chart {}: {}", root.display(), error.kind()),
    )
}

#[cfg(unix)]
mod walk {
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::OwnedFd;
    use std::path::Path;

    use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, fstat, open, openat, statat};
    use rustix::io::Errno;

    use super::{Entry, Error, ErrorKind, Stage, child_path, io_error};

    type Refused = Vec<(String, &'static str)>;

    #[cfg(test)]
    pub(super) type Hook = Option<Box<dyn Fn(&str)>>;

    #[cfg(test)]
    thread_local! {
        /// Runs between the type check of an entry and its open: the tests
        /// replace the entry there.
        pub(super) static BEFORE_OPEN: std::cell::RefCell<Hook> = const { std::cell::RefCell::new(None) };
    }

    fn before_open(_path: &str) {
        #[cfg(test)]
        BEFORE_OPEN.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook(_path);
            }
        });
    }

    pub(super) fn read(root: &Path, entries: &mut Vec<Entry>, refused: &mut Refused) -> Result<(), Error> {
        let fd = open(root, OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK, Mode::empty())
            .map_err(|e| io_error(root, &e.into()))?;
        let stat = fstat(&fd).map_err(|e| io_error(root, &e.into()))?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Err(Error::new(
                Stage::ChartCopy,
                ErrorKind::ChartRefused,
                format!(
                    "the chart {} is not a directory; a .tgz chart is not supported yet: unpack it",
                    root.display()
                ),
            ));
        }
        walk(root, &fd, "", entries, refused)
    }

    fn walk(
        root: &Path,
        dir: &OwnedFd,
        prefix: &str,
        entries: &mut Vec<Entry>,
        refused: &mut Refused,
    ) -> Result<(), Error> {
        let io = |e: Errno| io_error(root, &e.into());
        let mut names = Vec::new();
        for entry in Dir::read_from(dir).map_err(io)? {
            let name = entry.map_err(io)?.file_name().to_bytes().to_vec();
            if name != b"." && name != b".." {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            let path = match child_path(prefix, &name) {
                Ok(path) => path,
                Err(shown) => {
                    refused.push((shown, "has a name that is not UTF-8 or holds a line break"));
                    continue;
                }
            };
            let stat = statat(dir, name.as_slice(), AtFlags::SYMLINK_NOFOLLOW).map_err(io)?;
            before_open(&path);
            match FileType::from_raw_mode(stat.st_mode) {
                FileType::Symlink => refused.push((path, "is a symbolic link")),
                FileType::Directory => {
                    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                    match openat(dir, name.as_slice(), flags, Mode::empty()) {
                        Ok(child) if is(&child, FileType::Directory) => {
                            entries.push(Entry::Dir(path.clone()));
                            walk(root, &child, &format!("{path}/"), entries, refused)?;
                        }
                        Ok(_) | Err(Errno::LOOP | Errno::NOTDIR) => refused.push((path, "changed while it was read")),
                        Err(e) => return Err(io(e)),
                    }
                }
                FileType::RegularFile => {
                    // NONBLOCK: a file replaced by a FIFO cannot block the open.
                    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
                    match openat(dir, name.as_slice(), flags, Mode::empty()) {
                        Ok(file) if is(&file, FileType::RegularFile) => {
                            let mut bytes = Vec::new();
                            File::from(file).read_to_end(&mut bytes).map_err(|e| io_error(root, &e))?;
                            entries.push(Entry::File(path, bytes));
                        }
                        Ok(_) | Err(Errno::LOOP) => refused.push((path, "changed while it was read")),
                        Err(e) => return Err(io(e)),
                    }
                }
                _ => refused.push((path, "is not a regular file or a directory")),
            }
        }
        Ok(())
    }

    fn is(fd: &OwnedFd, expected: FileType) -> bool {
        fstat(fd).is_ok_and(|s| FileType::from_raw_mode(s.st_mode) == expected)
    }
}

/// Without unix's `openat`, the checks use `symlink_metadata`: an entry
/// replaced between the check and the read is not detected.
#[cfg(not(unix))]
mod walk {
    use std::path::Path;

    use super::{Entry, Error, ErrorKind, Stage, child_path, io_error};

    type Refused = Vec<(String, &'static str)>;

    pub(super) fn read(root: &Path, entries: &mut Vec<Entry>, refused: &mut Refused) -> Result<(), Error> {
        let metadata = std::fs::metadata(root).map_err(|e| io_error(root, &e))?;
        if !metadata.is_dir() {
            return Err(Error::new(
                Stage::ChartCopy,
                ErrorKind::ChartRefused,
                format!(
                    "the chart {} is not a directory; a .tgz chart is not supported yet: unpack it",
                    root.display()
                ),
            ));
        }
        walk(root, root, "", entries, refused)
    }

    fn walk(
        root: &Path,
        dir: &Path,
        prefix: &str,
        entries: &mut Vec<Entry>,
        refused: &mut Refused,
    ) -> Result<(), Error> {
        let mut children: Vec<_> =
            std::fs::read_dir(dir).and_then(|it| it.collect::<Result<Vec<_>, _>>()).map_err(|e| io_error(root, &e))?;
        children.sort_by_key(std::fs::DirEntry::file_name);
        for child in children {
            let name = child.file_name();
            let path = match child_path(prefix, name.to_string_lossy().as_bytes()) {
                Ok(path) if name.to_str().is_some() => path,
                Ok(shown) | Err(shown) => {
                    refused.push((shown, "has a name that is not UTF-8 or holds a line break"));
                    continue;
                }
            };
            let kind = std::fs::symlink_metadata(child.path()).map_err(|e| io_error(root, &e))?.file_type();
            if kind.is_symlink() {
                refused.push((path, "is a symbolic link"));
            } else if kind.is_dir() {
                entries.push(Entry::Dir(path.clone()));
                walk(root, &child.path(), &format!("{path}/"), entries, refused)?;
            } else if kind.is_file() {
                entries.push(Entry::File(path, std::fs::read(child.path()).map_err(|e| io_error(root, &e))?));
            } else {
                refused.push((path, "is not a regular file or a directory"));
            }
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("cdk8s-helm-tree-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(path.join("templates")).unwrap();
            std::fs::write(path.join("Chart.yaml"), "name: x\n").unwrap();
            std::fs::write(path.join("templates/a.yaml"), "a: 1\n").unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Replaces `target` by a link to `/etc` when the walk reaches it.
    fn replace_on_open(root: &Path, target: &'static str) {
        let root = root.to_owned();
        walk::BEFORE_OPEN.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |path: &str| {
                if path == target {
                    let full = root.join(path);
                    if full.is_dir() {
                        std::fs::remove_dir_all(&full).unwrap();
                    } else {
                        std::fs::remove_file(&full).unwrap();
                    }
                    std::os::unix::fs::symlink("/etc", &full).unwrap();
                }
            }));
        });
    }

    #[test]
    fn an_entry_replaced_by_a_link_after_its_check_is_refused() {
        for target in ["templates/a.yaml", "templates"] {
            let chart = TempDir::new(&target.replace('/', "-"));
            replace_on_open(&chart.0, target);
            let error = Tree::read(&chart.0).err().expect("refused");
            walk::BEFORE_OPEN.with(|hook| *hook.borrow_mut() = None);
            assert_eq!(error.kind(), ErrorKind::ChartRefused);
            assert!(error.to_string().contains(&format!("{target} changed while it was read")), "{error}");
        }
    }

    #[test]
    fn the_digest_covers_paths_kinds_sizes_and_bytes() {
        let chart = TempDir::new("digest");
        let tree = Tree::read(&chart.0).unwrap();
        // Recomputed by hand: the format is part of the contract.
        let mut hasher = Sha256::new();
        hasher.update("F Chart.yaml 8\nname: x\nD templates\nF templates/a.yaml 5\na: 1\n");
        let expected: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(tree.digest(), format!("{DIGEST_FORMAT}:{expected}"));
        std::fs::create_dir(chart.0.join("empty")).unwrap();
        assert_ne!(Tree::read(&chart.0).unwrap().digest(), tree.digest(), "an empty directory counts");
    }
}
