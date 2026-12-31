//! Comparison of a [`Batch`] with the directory it is written to, and
//! writing it there.
//!
//! [`plan`] tells what writing a batch into a directory would change,
//! without writing anything, and [`Plan::apply`] writes it. The directory is
//! dedicated to the batch. Each [`Difference`] is one of:
//!
//! | Found | Kind |
//! |---|---|
//! | no entry where a file of the batch goes (or its directory is missing) | [`Missing`](DifferenceKind::Missing) |
//! | a regular file there, with other bytes | [`Modified`](DifferenceKind::Modified) |
//! | `kinds.rs` not in the batch, a regular file starting with the header of generated files | [`Stale`](DifferenceKind::Stale) |
//! | a CRD directory not in the batch holding exactly one entry, `mod.rs`, a regular file starting with that header: the file | [`Stale`](DifferenceKind::Stale) |
//! | a CRD directory not in the batch, empty | [`Stale`](DifferenceKind::Stale) (the directory) |
//! | a CRD directory not in the batch holding anything else: the directory, as a whole | [`Unexpected`](DifferenceKind::Unexpected) |
//! | any other file or directory, or a directory where a file of the batch goes and the reverse | [`Unexpected`](DifferenceKind::Unexpected) |
//! | a symbolic link, FIFO, socket or device, in the output directory or a CRD directory of the batch | [`Refused`](DifferenceKind::Refused) |
//!
//! A CRD directory is a name the batch's layout gives for an identity
//! Kubernetes accepts (`widgets.example.com`, `_con.example.com`),
//! recognised by its exact inverse. Each path is reported at most once: an
//! entry in the way of a file of the batch is reported, not the file.
//!
//! # Example
//!
//! A test of the crate that commits a batch in `src/crds/`, which fails
//! when that directory differs from what the generator gives, as
//! `cdk8s-crdgen crds/*.yaml --out-dir src/crds --registry --check` does:
//!
//! ```no_run
//! use std::path::Path;
//!
//! use cdk8s_crdgen::{BatchOptions, Input, generate_batch, output};
//!
//! let widgets = std::fs::read_to_string("crds/widgets.yaml")?;
//! // The source names and options of the command: it names each input by
//! // its file name, which the header of its module shows.
//! let inputs = [Input::new("widgets.yaml", &widgets)];
//! let batch = generate_batch(&inputs, &BatchOptions::new().registry(true))?;
//! // A relative path: `cargo test` runs a test in its package's directory.
//! // An absolute one, such as `env!("CARGO_MANIFEST_DIR")`, is refused when
//! // it goes through a symbolic link (see Paths).
//! let plan = output::plan(&batch, Path::new("src/crds"))?;
//! let differences: Vec<String> = plan.differences().iter().map(|d| d.to_string()).collect();
//! assert!(plan.is_up_to_date(), "src/crds is stale: {differences:?}");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Writing
//!
//! [`Plan::apply`] creates each missing file and replaces each modified
//! one, and does nothing else. It never removes or overwrites an entry that
//! is not a file of the batch: when the plan holds a stale, unexpected or
//! refused entry, it is refused as a whole before anything is written
//! ([`Error::Blocked`]). So when it succeeds, the directory holds exactly
//! the files of the batch, and planning it again finds no difference, unless
//! another process changed it meanwhile.
//!
//! Nothing read from the directory decides what is written: the batch gives
//! the paths and the bytes, and the caller the directory. What is read only
//! decides whether anything is written, and fails closed: any entry other
//! than a missing or modified file of the batch refuses the write.
//!
//! What was planned is not trusted at write time:
//!
//! - Before the first write, the directory is planned again, through the
//!   descriptor [`plan`] opened. Its path must still name that directory,
//!   and the new plan must be the same, down to the identity of each
//!   modified file. Otherwise [`Error::Changed`], and nothing is written.
//! - Each file is written to a temporary file, created exclusively in its
//!   directory, and flushed. A missing file is then put at its path by one
//!   operation that fails if anything is there: a rename with
//!   `RENAME_NOREPLACE` (`RENAME_EXCL` on Apple systems), or, where the
//!   system or the file system lacks it, a hard link, after which the
//!   temporary file is removed. Never a check followed by a rename. Where
//!   neither exists, the write fails with [`Error::Unsupported`], and nothing
//!   is put at that path. A modified file is replaced by a rename, only if it
//!   is still the regular file planned.
//! - Once the file is in place, what is at its path must be the file this
//!   call wrote, and of the batch's size: otherwise [`Error::Changed`], for
//!   instance when another file replaced the temporary one.
//! - The modules are written first, then the registry, then the index.
//!
//! The identity of a file is its device, inode, size, and modification and
//! change times on Unix; elsewhere (Windows), its size and modification
//! time only, and the identity of a temporary file is not checked.
//!
//! The temporary file of `<dir>/<name>` is `<dir>/.<name>.cdk8s-crdgen-tmp`,
//! a name no file of a batch has. It is removed after a hard link, and when a
//! step after its exclusive creation fails, if it is still the file this
//! call created (same device and inode, on Unix). A temporary file left by
//! an interrupted process is reported as unexpected, like any other entry,
//! and refuses the next write until it is removed by hand: nothing tells it
//! apart from a file someone else made under that name.
//!
//! ## Atomicity, consistency, durability
//!
//! These hold on Unix, for a local file system. On Linux, atomicity and the
//! absence of a transaction are tested, by failing and interrupting every
//! step; durability follows from the flushes and the file system, and is not
//! tested: no crash of the machine is simulated. On Windows and macOS, the
//! same operations are made, but none of this was verified, and none is
//! claimed.
//!
//! - **Each file, atomically.** A path goes in one operation from no entry,
//!   or the old file, to the complete new file: a reader that opens it finds
//!   the old bytes or the new ones, never part of them.
//! - **The batch, not.** There is no transaction: when writing fails or is
//!   interrupted, the files already written stay written, and the directory
//!   holds files of both batches. The order of the writes is no consistency
//!   either: such a directory may not compile. Planning reports every file
//!   that differs, and writing again completes the batch. A directory created
//!   for the batch is kept, empty or not.
//! - **Durability.** Each temporary file is flushed (`fsync`) before it is put
//!   in place, and each directory whose entries changed is flushed after.
//!   On a file system that honours `fsync`, after a crash each file is its
//!   old or its new version, and once [`Plan::apply`] returns `Ok`, every
//!   file is on disk. A crash can leave a temporary file, partly written,
//!   which is then unexpected. When flushing fails, the write fails with
//!   [`Error::Io`], and what is on disk is not known: plan again. On macOS,
//!   flushing a directory is a plain `fsync`, which does not flush the
//!   drive's cache; on Windows, directories are not flushed.
//!
//! ## Concurrency
//!
//! Another process that changes the directory while it is written is
//! outside the threat model (below). Writing narrows the windows in which
//! such a change goes unseen, and these remain:
//!
//! - between the check of a modified file and the rename over it, an entry
//!   put there by another process is replaced;
//! - between the check of a temporary file and its removal, an entry put
//!   there by another process is removed;
//! - after the check that follows a file's placing, the file can be
//!   changed again.
//!
//! On Unix, no such window exists for a missing file: its path is never
//! replaced.
//! Outside these windows, writing replaces only the modified files of the
//! batch, and removes only its own temporary files.
//!
//! ## Permissions
//!
//! Every file and directory written is new. On Unix, a file is created with
//! the mode `0o666` and a directory with `0o777`, which the umask masks, as
//! for any new entry (in a directory with a default ACL, the ACL instead);
//! the mode is never changed afterwards. No special bit (setuid, setgid,
//! sticky) is ever asked for, and nothing of a replaced file is kept:
//! neither its permissions, special bits included, nor its owner, group,
//! ACL or extended attributes. A read-only file is replaced like any other:
//! renaming depends on the directory's permissions. Its other hard links
//! keep their old bytes. Owner and group are those the system gives any new
//! entry: on Linux, in a directory with the setgid bit, the directory's
//! group, and a new directory also gets the bit. So what is written depends
//! on the batch and the caller's environment, never on a file of the
//! repository. On Windows, where this was never run, a new file gets the
//! ACL it inherits from its directory, and replacing a read-only file may
//! fail.
//!
//! # What is stale
//!
//! Many unusual names are CRD directories: `kinds.rs.bak/`, `foo.tar.gz/`
//! or `mod.rs.old/` are `<plural>.<group>` with a group holding a dot. The
//! name is therefore never enough: a directory not in the batch is stale
//! only with exactly the structure cdk8s-crdgen generates, its module and
//! nothing else, or nothing at all. So each [`Stale`](DifferenceKind::Stale)
//! difference is one of:
//!
//! - a regular file `kinds.rs` in the output directory, starting with the
//!   header;
//! - a regular file `<CRD directory>/mod.rs`, starting with the header, the
//!   only entry of its directory;
//! - an empty CRD directory.
//!
//! Anything else in a directory not in the batch makes the whole directory
//! unexpected, and its content is neither read nor reported.
//!
//! Stale is an observation, never proof of provenance: the header is bytes
//! that anyone who can write the directory can put in a file, or keep in one
//! on purpose. So cdk8s-crdgen never removes a stale entry: writing is
//! refused until it is gone, and [`Difference::manual_removal`] gives the
//! commands that remove it by hand. They remove one regular file and then
//! its directory if it is empty, or one empty directory, never anything
//! recursively. Stale and unexpected entries lead to the same decisions;
//! the kind only changes the diagnostic.
//!
//! # Paths
//!
//! The output directory's path is opened one component at a time from `/`
//! (an absolute path) or from the current directory (a relative path), and a
//! symbolic link in any of those components is refused, as by the core
//! writer. The current directory itself and its ancestors are not checked.
//! So a path through a system link is refused: on macOS, `/tmp` and `/var`
//! are links to `/private/…`, and `std::env::temp_dir()` is under
//! `/var/folders`. The safe ways to plan there are a path relative to the
//! current directory, or the resolved path of a directory that is trusted,
//! joined with the rest: `std::fs::canonicalize(base)?.join("src/crds")`.
//! Never resolve the output directory's whole path: that would follow the
//! links the planner refuses, in the part of the path a pull request
//! controls.
//!
//! Guarantees:
//!
//! - **Planning reads only.** [`plan`] creates, writes, renames or removes
//!   nothing and changes no permission or time, whatever the outcome. Files
//!   are read, which may update their access time.
//! - **Writing removes nothing** but its own temporary files, and replaces
//!   only the batch's modified files, except in the windows of
//!   [Concurrency](self#concurrency). It writes only the paths of the
//!   batch's missing and modified files, their temporary files, and the
//!   missing directories of the output directory's path and of the batch.
//!   An up-to-date directory is not written at all.
//! - **Links.** A symbolic link is never followed: neither in the output
//!   directory's path, which fails with [`Error::Link`], nor below it. A
//!   FIFO, socket or device is never read, and never written.
//! - **Bounded reads.** A file of the batch is read up to one byte more than
//!   its expected size; a stale candidate, up to the size of the header. A
//!   file that is neither is never opened, and a directory that is neither
//!   the output directory nor a CRD directory is never listed.
//! - **Listing, not lookup.** Names are compared as the directory lists
//!   them, byte for byte, so on a case-insensitive file system
//!   `Widgets.example.com/` is unexpected, and does not stand for
//!   `widgets.example.com/`.
//! - **Determinism.** Differences are sorted by path, bytewise, whatever the
//!   order of the listing.
//! - **No content.** `Display` and `Debug` show kinds and paths, never the
//!   contents of a file. A name cdk8s-crdgen does not generate is shown in
//!   quotes, escaped byte for byte: `\\`, `\"`, control and other
//!   non-printable characters as `\n` or `\u{…}`, and bytes that are not
//!   UTF-8 as `\xNN`. Distinct names are always shown differently.
//!
//! On Unix, every operation goes through directory descriptors opened with
//! `O_NOFOLLOW`, one component at a time, so an entry replaced by a link
//! while planning or writing runs is not followed either: the operation
//! fails. Files are opened with `O_NONBLOCK` and read only if `fstat` shows
//! a regular file; temporary files are created with `O_CREAT | O_EXCL |
//! O_NOFOLLOW`, and renamed or linked within their directory. Elsewhere
//! (Windows), each entry is checked with `symlink_metadata` just before it
//! is used: this narrows, but does not close, the window in which a
//! concurrent process could replace it by a link. There, the standard
//! library has no rename that never replaces, so a missing file is always
//! put in place by a hard link (`CreateHardLinkW`), which needs a file
//! system with hard links, such as NTFS. That access is tested on Linux
//! only, and compiled for Windows, never run there.
//!
//! Threat model: the output directory is content of the repository, and in
//! CI on a pull request an attacker controls it, links included. A process
//! that changes the directory while planning or writing runs is outside it,
//! beyond the links above: it has the rights of the caller. See
//! [Concurrency](self#concurrency) for what writing does about it.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{File, Metadata};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::GENERATED_BY;
use crate::batch::{Batch, GeneratedFile};
use crate::layout::{self, INDEX, MODULE_FILE, REGISTRY};

#[cfg(any(not(unix), test))]
mod portable;
#[cfg(unix)]
mod unix;

#[cfg(not(unix))]
use portable::Dir as Native;
#[cfg(unix)]
use unix::Dir as Native;

/// Compares `batch` with the directory `dir`, without writing anything.
///
/// A missing `dir`, or a missing directory of its path, is not an error:
/// every file of the batch is then [`Missing`](DifferenceKind::Missing).
/// A symbolic link in `dir`'s path is refused, including a system one such
/// as macOS's `/tmp`: see [Paths](self#paths).
///
/// The plan borrows `batch` and keeps `dir` open, for [`Plan::apply`].
///
/// # Errors
///
/// [`Error::Link`] or [`Error::NotADirectory`] when `dir` or a directory of
/// its path is a symbolic link or not a directory, and [`Error::Io`] when
/// the file system fails, or with [`io::ErrorKind::InvalidInput`] when `dir`
/// is empty: an empty path names no directory, not the current one.
pub fn plan<'b>(batch: &'b Batch, dir: &Path) -> Result<Plan<'b>, Error> {
    let root = Native::open(dir)?;
    let planned = plan_in(batch, dir, root.as_ref())?;
    Ok(Plan { batch, dir: dir.to_path_buf(), root, planned })
}

/// What writing a batch into a directory would change, and what writing
/// it takes: the batch, and the directory as opened when planning.
pub struct Plan<'b> {
    batch: &'b Batch,
    dir: PathBuf,
    /// `None`: the directory was missing.
    root: Option<Native>,
    planned: Planned<'b>,
}

impl Plan<'_> {
    /// Every difference, sorted by path, bytewise.
    pub fn differences(&self) -> &[Difference] {
        &self.planned.differences
    }

    /// No difference: the directory holds exactly the files of the batch.
    pub fn is_up_to_date(&self) -> bool {
        self.planned.differences.is_empty()
    }

    /// Writes the batch: creates each missing file and replaces each
    /// modified one, as described in [Writing](self#writing). Removes
    /// nothing but its own temporary files, except in the windows of
    /// [Concurrency](self#concurrency). An up-to-date directory is not
    /// written.
    ///
    /// # Errors
    ///
    /// Nothing has been written when it fails with:
    ///
    /// - [`Error::Blocked`]: the plan holds a stale, unexpected or refused
    ///   entry;
    /// - [`Error::Changed`] for the output directory itself: it changed
    ///   since it was planned, or its path no longer names it.
    ///
    /// Otherwise, the files written before the failure stay written:
    /// [`Error::Changed`] for a file or directory of the batch that changed
    /// since it was planned (that file is not written, or not as planned),
    /// [`Error::Unsupported`] for a missing file the file system cannot
    /// create without the risk of replacing an entry (nothing is put at its
    /// path), [`Error::Link`], [`Error::NotADirectory`] or [`Error::Changed`]
    /// for the path of an output directory planned missing, and
    /// [`Error::Io`].
    pub fn apply(self) -> Result<(), Error> {
        apply_in(self.batch, &self.dir, &self.planned, self.root, &mut Faults::none())
    }
}

impl fmt::Debug for Plan<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plan").field("differences", &self.planned.differences).finish()
    }
}

/// An entry of the directory, or a file of the batch, that differs.
#[derive(Clone, PartialEq, Eq)]
pub struct Difference {
    kind: DifferenceKind,
    /// The part of the path made of names cdk8s-crdgen generates: from the
    /// batch, or recognised by the layout.
    known: String,
    /// A name read from the directory that cdk8s-crdgen does not generate,
    /// in the directory `known`.
    found: Option<OsString>,
    is_dir: bool,
}

impl Difference {
    /// What differs.
    pub fn kind(&self) -> DifferenceKind {
        self.kind
    }

    /// The path, relative to the output directory, with `/` separators,
    /// when each of its components is a name cdk8s-crdgen generates;
    /// `None` when its last component is a name read from the directory,
    /// which `Display` shows quoted and escaped, whether it is UTF-8 or not.
    pub fn path(&self) -> Option<&str> {
        self.found.is_none().then_some(self.known.as_str())
    }

    /// The entry is a directory.
    pub fn is_dir(&self) -> bool {
        self.is_dir
    }

    /// For a stale entry, the shell commands that remove it by hand, run
    /// from the output directory: `rm kinds.rs`, `rm old.example.com/mod.rs
    /// && rmdir old.example.com`, or `rmdir old.example.com`. cdk8s-crdgen
    /// never runs them. They remove that regular file and then its directory
    /// if it is empty, or that empty directory, and nothing else: `rmdir`
    /// fails on a directory that is not empty. The path is made of names
    /// cdk8s-crdgen generates, `[a-z0-9._-]` and never starting with `-`,
    /// so it needs no quoting.
    ///
    /// `None` for any other kind.
    pub fn manual_removal(&self) -> Option<String> {
        if self.kind != DifferenceKind::Stale {
            return None;
        }
        let path = &self.known;
        Some(match (self.is_dir, path.rsplit_once('/')) {
            (true, _) => format!("rmdir {path}"),
            (false, None) => format!("rm {path}"),
            (false, Some((dir, _))) => format!("rm {path} && rmdir {dir}"),
        })
    }

    /// The path, as `Display` shows it: names read from the directory
    /// escaped, and a directory ending with `/`.
    fn shown_path(&self) -> String {
        let mut path = self.known.clone();
        if let Some(found) = &self.found {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(&escaped(found));
        }
        if self.is_dir {
            path.push('/');
        }
        path
    }

    /// The order of the report: by path, bytewise.
    fn sort_key(&self) -> (Vec<u8>, DifferenceKind) {
        let mut path = self.known.as_bytes().to_vec();
        if let Some(found) = &self.found {
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend_from_slice(found.as_encoded_bytes());
        }
        (path, self.kind)
    }
}

/// `<path>: <kind>`, the path relative to the output directory. A stale
/// entry also says what was observed: a file starting with the header, or
/// an empty directory.
impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.shown_path(), self.kind)?;
        match (self.kind, self.is_dir) {
            (DifferenceKind::Stale, false) => f.write_str(", and starts with the header of cdk8s-crdgen's files"),
            (DifferenceKind::Stale, true) => f.write_str(", and empty"),
            _ => Ok(()),
        }
    }
}

impl fmt::Debug for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Difference").field("kind", &self.kind).field("path", &self.shown_path()).finish()
    }
}

/// What differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum DifferenceKind {
    /// A file of the batch is absent.
    Missing,
    /// A file of the batch has other bytes.
    Modified,
    /// Not in the batch, and either `kinds.rs` or the only file of a CRD
    /// directory, starting with the header of generated files, or an empty
    /// CRD directory: see [What is stale](self#what-is-stale). An
    /// observation, not proof that cdk8s-crdgen made it; never removed.
    Stale,
    /// Neither a file of the batch nor stale: never read, written or
    /// removed. Includes a CRD directory not in the batch that holds
    /// anything but its module.
    Unexpected,
    /// An entry that is never followed or opened.
    Refused(Refusal),
}

/// Why an entry is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Refusal {
    /// A symbolic link (on Windows, also a junction).
    Link,
    /// A FIFO, socket or device: neither a regular file nor a directory.
    Special,
}

impl fmt::Display for DifferenceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            DifferenceKind::Missing => "missing",
            DifferenceKind::Modified => "modified",
            DifferenceKind::Stale => "stale: not in this batch",
            DifferenceKind::Unexpected => "unexpected: neither a file of this batch nor stale",
            DifferenceKind::Refused(Refusal::Link) => "refused, a symbolic link is never followed",
            DifferenceKind::Refused(Refusal::Special) => "refused, neither a regular file nor a directory",
        })
    }
}

/// A failure to plan or to write. Paths are the output directory, the
/// directories of its path, and below it names cdk8s-crdgen generates or
/// chooses (a temporary file): never a name only read from the directory.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The output directory, or a directory of its path, is a symbolic link.
    #[error("{}: is a symbolic link; cdk8s-crdgen never follows links", path.display())]
    Link {
        /// The link.
        path: PathBuf,
    },
    /// The output directory, or a directory of its path, is something else
    /// than a directory.
    #[error("{}: is not a directory", path.display())]
    NotADirectory {
        /// What is in the way.
        path: PathBuf,
    },
    /// The file system failed, or `InvalidInput` for an empty output
    /// directory path.
    #[error("{}: {source}", path.display())]
    Io {
        /// The file or directory being read or written.
        path: PathBuf,
        /// The operating system's error.
        source: io::Error,
    },
    /// Writing refused before anything was written: the output directory
    /// holds entries that cdk8s-crdgen neither removes nor overwrites.
    #[error(
        "{}: nothing written: {stale} stale, {unexpected} unexpected and {refused} refused entries; \
         cdk8s-crdgen never removes or overwrites them",
        path.display()
    )]
    Blocked {
        /// The output directory.
        path: PathBuf,
        /// How many stale entries.
        stale: usize,
        /// How many unexpected entries.
        unexpected: usize,
        /// How many refused entries.
        refused: usize,
    },
    /// The output directory, or a file or directory of the batch, is not as
    /// it was planned.
    #[error("{}: changed since it was planned", path.display())]
    Changed {
        /// What changed.
        path: PathBuf,
    },
    /// A missing file of the batch could not be created without the risk of
    /// replacing an entry that appears meanwhile: the system or the file
    /// system has neither `RENAME_NOREPLACE` nor hard links. Nothing was
    /// put at that path.
    #[error(
        "{}: not written: this file system can neither rename without replacing nor make hard links, \
         and cdk8s-crdgen never risks replacing an entry",
        path.display()
    )]
    Unsupported {
        /// The file that was not written.
        path: PathBuf,
    },
}

/// Refuses an empty output directory path, which would otherwise be the
/// current directory through descriptors and no directory through paths.
/// Both accesses call it first, when opening and when creating.
fn non_empty(outdir: &Path) -> Result<(), Error> {
    if outdir.as_os_str().is_empty() {
        let source = io::Error::new(io::ErrorKind::InvalidInput, "the path of the output directory is empty");
        return Err(Error::Io { path: PathBuf::new(), source });
    }
    Ok(())
}

/// What an entry is, from its own metadata: a link is not followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    Link,
    Special,
}

/// What identifies the state of a regular file: on Unix, device, inode,
/// size, modification and change times; elsewhere, size and modification
/// time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Stamp {
    id: (u64, u64),
    len: u64,
    modified: Option<SystemTime>,
    changed: Option<(i64, i64)>,
}

impl Stamp {
    fn of(meta: &Metadata) -> Self {
        #[cfg(unix)]
        let (id, changed) = {
            use std::os::unix::fs::MetadataExt;
            ((meta.dev(), meta.ino()), Some((meta.ctime(), meta.ctime_nsec())))
        };
        #[cfg(not(unix))]
        let (id, changed) = ((0, 0), None);
        Self { id, len: meta.len(), modified: meta.modified().ok(), changed }
    }
}

/// What is at a name, when writing checks it again.
#[derive(Debug, PartialEq, Eq)]
enum Current {
    Absent,
    File(Stamp),
    /// Anything but a regular file.
    Other,
}

/// An opened directory, and the only file system operations planning uses.
trait Dir: Sized {
    /// Every entry but `.` and `..`, with its kind, in any order.
    fn entries(&self) -> io::Result<Vec<(OsString, Kind)>>;

    /// Opens the directory `name`, listed as a directory. Fails rather than
    /// follow a link that replaced it.
    fn open_dir(&self, name: &str) -> io::Result<Self>;

    /// At most `limit` bytes of `name`, listed as a regular file, and its
    /// stamp, or `None` if, once opened, it is not one. Never through a
    /// link, never blocks.
    fn read(&self, name: &str, limit: usize) -> io::Result<Option<(Vec<u8>, Stamp)>>;
}

/// The operations writing adds. None follows a link.
trait Writable: Dir {
    /// Opens `outdir`, refusing a link or a non-directory in any component
    /// of its path. `None` when a component is missing.
    fn open(outdir: &Path) -> Result<Option<Self>, Error>;

    /// Creates `outdir`, which must not exist, and its missing ancestors,
    /// refusing a link or a non-directory in any component of its path.
    fn create(outdir: &Path, faults: &mut Faults) -> Result<Self, Error>;

    /// `self` and `other` are the same directory.
    fn is_same(&self, other: &Self) -> io::Result<bool>;

    /// Creates the directory `name`, which must not exist, and opens it.
    fn create_dir(&self, name: &str) -> io::Result<Self>;

    /// Creates the regular file `name` for writing; fails if anything, a
    /// dangling link included, is there.
    fn create_temp(&self, name: &str) -> io::Result<File>;

    fn current(&self, name: &str) -> io::Result<Current>;

    /// Renames `from` to `to` in one operation that fails, with
    /// [`io::ErrorKind::AlreadyExists`], if anything is at `to`
    /// (`RENAME_NOREPLACE`). [`io::ErrorKind::Unsupported`] when the
    /// system or the file system does not have it: nothing was done.
    fn rename_noreplace(&self, from: &str, to: &str) -> io::Result<()>;

    /// Makes `to` a hard link to `from`, in one operation that fails, with
    /// [`io::ErrorKind::AlreadyExists`], if anything is at `to`.
    /// [`io::ErrorKind::Unsupported`] when the file system has no hard
    /// links: nothing was done.
    fn link(&self, from: &str, to: &str) -> io::Result<()>;

    /// Renames `from` to `to`, replacing what is there without following it.
    fn rename_over(&self, from: &str, to: &str) -> io::Result<()>;

    /// Removes the regular file `name` if it is `ours` (same device and
    /// inode, where the system tells them), and leaves anything else.
    fn remove_temp(&self, name: &str, ours: &Stamp) -> io::Result<()>;

    /// Flushes the directory's entries to disk, where the system can.
    fn sync(&self) -> io::Result<()>;
}

/// The files of the batch: directory (`""` for the output directory) →
/// file name → file.
type Expected<'b> = BTreeMap<&'b str, BTreeMap<&'b str, &'b GeneratedFile>>;

/// The differences, and the writes that resolve them when nothing blocks.
#[derive(Debug, PartialEq, Eq)]
struct Planned<'b> {
    differences: Vec<Difference>,
    writes: Vec<Write<'b>>,
}

/// A file of the batch to write.
#[derive(Debug, PartialEq, Eq)]
struct Write<'b> {
    file: &'b GeneratedFile,
    action: Action,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Its path is free; with `new_dir`, so is its directory, below the
    /// output directory.
    Create { new_dir: bool },
    /// The regular file there, as planned.
    Replace(Stamp),
}

/// [`plan`], with the output directory already opened (`None`: missing).
fn plan_in<'b, D: Dir>(batch: &'b Batch, dir: &Path, root: Option<&D>) -> Result<Planned<'b>, Error> {
    let mut expected = Expected::new();
    for file in batch.files() {
        let (parent, name) = file.path().rsplit_once('/').unwrap_or(("", file.path()));
        expected.entry(parent).or_default().insert(name, file);
    }
    let mut planner = Planner { dir, differences: Vec::new(), writes: Vec::new() };
    match root {
        None => {
            for (parent, files) in &expected {
                planner.missing(files.values().copied(), !parent.is_empty());
            }
        }
        Some(root) => planner.root(root, &expected)?,
    }
    let Planner { mut differences, mut writes, .. } = planner;
    differences.sort_by_cached_key(Difference::sort_key);
    writes.sort_by_key(|write| write.file.path());
    Ok(Planned { differences, writes })
}

struct Planner<'a, 'b> {
    dir: &'a Path,
    differences: Vec<Difference>,
    writes: Vec<Write<'b>>,
}

impl<'b> Planner<'_, 'b> {
    fn known(&mut self, kind: DifferenceKind, path: String, is_dir: bool) {
        self.differences.push(Difference { kind, known: path, found: None, is_dir });
    }

    /// An entry whose name cdk8s-crdgen does not generate, in `parent`.
    fn found(&mut self, parent: &str, name: OsString, kind: Kind) {
        let is_dir = kind == Kind::Dir;
        let kind = match kind {
            Kind::Link => DifferenceKind::Refused(Refusal::Link),
            Kind::Special => DifferenceKind::Refused(Refusal::Special),
            Kind::File | Kind::Dir => DifferenceKind::Unexpected,
        };
        let is_dir = kind == DifferenceKind::Unexpected && is_dir;
        self.differences.push(Difference { kind, known: parent.to_owned(), found: Some(name), is_dir });
    }

    /// Files of the batch with nothing at their path; with `new_dir`,
    /// nothing at their directory's either.
    fn missing(&mut self, files: impl IntoIterator<Item = &'b GeneratedFile>, new_dir: bool) {
        for file in files {
            self.known(DifferenceKind::Missing, file.path().to_owned(), false);
            self.writes.push(Write { file, action: Action::Create { new_dir } });
        }
    }

    fn io(&self, rel: &str) -> impl FnOnce(io::Error) -> Error + use<> {
        let path = full_path(self.dir, rel);
        move |source| Error::Io { path, source }
    }

    /// The output directory: its files, and one level of each CRD directory.
    fn root<D: Dir>(&mut self, root: &D, expected: &Expected<'b>) -> Result<(), Error> {
        let none = BTreeMap::new();
        let files = expected.get("").unwrap_or(&none);
        let mut seen = BTreeSet::new();
        for (name, kind) in root.entries().map_err(self.io(""))? {
            let Some(name) = name.to_str().filter(|n| is_generated_name(n, expected)) else {
                self.found("", name, kind);
                continue;
            };
            seen.insert(name.to_owned());
            match kind {
                Kind::Link => self.known(DifferenceKind::Refused(Refusal::Link), name.to_owned(), false),
                Kind::Special => self.known(DifferenceKind::Refused(Refusal::Special), name.to_owned(), false),
                Kind::File => match files.get(name) {
                    Some(file) => self.compare(root, name, file)?,
                    None if expected.contains_key(name) || layout::crd_name(name).is_some() => {
                        self.known(DifferenceKind::Unexpected, name.to_owned(), false);
                    }
                    None => self.stale_candidate(root, "", name)?,
                },
                Kind::Dir => {
                    if files.contains_key(name) || layout::crd_name(name).is_none() {
                        self.known(DifferenceKind::Unexpected, name.to_owned(), true);
                    } else {
                        let crd_dir = root.open_dir(name).map_err(self.io(name))?;
                        self.crd_dir(&crd_dir, name, expected.get(name))?;
                    }
                }
            }
        }
        self.missing(files.iter().filter(|(name, _)| !seen.contains(**name)).map(|(_, file)| *file), false);
        for (_, files) in expected.iter().filter(|(parent, _)| !parent.is_empty() && !seen.contains(**parent)) {
            self.missing(files.values().copied(), true);
        }
        Ok(())
    }

    /// A CRD directory, of the batch (`expected`) or not: never deeper.
    /// In a directory of the batch, only its files are expected.
    fn crd_dir<D: Dir>(
        &mut self,
        dir: &D,
        rel: &str,
        expected: Option<&BTreeMap<&'b str, &'b GeneratedFile>>,
    ) -> Result<(), Error> {
        let entries = dir.entries().map_err(self.io(rel))?;
        let Some(expected) = expected else { return self.stale_dir(dir, rel, &entries) };
        let mut seen = BTreeSet::new();
        for (name, kind) in entries {
            let Some(name) = name.to_str().filter(|n| *n == MODULE_FILE) else {
                self.found(rel, name, kind);
                continue;
            };
            seen.insert(MODULE_FILE);
            let path = join(rel, name);
            match kind {
                Kind::Link => self.known(DifferenceKind::Refused(Refusal::Link), path, false),
                Kind::Special => self.known(DifferenceKind::Refused(Refusal::Special), path, false),
                Kind::Dir => self.known(DifferenceKind::Unexpected, path, true),
                Kind::File => match expected.get(name) {
                    Some(file) => self.compare(dir, name, file)?,
                    None => self.known(DifferenceKind::Unexpected, path, false),
                },
            }
        }
        self.missing(expected.iter().filter(|(name, _)| !seen.contains(**name)).map(|(_, file)| *file), false);
        Ok(())
    }

    /// A CRD directory not in the batch: stale only with exactly the
    /// structure cdk8s-crdgen generates, nothing or its module alone, and
    /// otherwise unexpected as a whole.
    fn stale_dir<D: Dir>(&mut self, dir: &D, rel: &str, entries: &[(OsString, Kind)]) -> Result<(), Error> {
        match entries {
            [] => self.known(DifferenceKind::Stale, rel.to_owned(), true),
            [(name, Kind::File)] if name == MODULE_FILE => {
                let path = join(rel, MODULE_FILE);
                match dir.read(MODULE_FILE, GENERATED_BY.len()).map_err(self.io(&path))? {
                    Some((bytes, _)) if bytes == GENERATED_BY.as_bytes() => {
                        self.known(DifferenceKind::Stale, path, false);
                    }
                    Some(_) => self.known(DifferenceKind::Unexpected, rel.to_owned(), true),
                    None => self.known(DifferenceKind::Refused(Refusal::Special), path, false),
                }
            }
            _ => self.known(DifferenceKind::Unexpected, rel.to_owned(), true),
        }
        Ok(())
    }

    /// A file of the batch, listed as the regular file `name` in `dir`.
    fn compare<D: Dir>(&mut self, dir: &D, name: &str, file: &'b GeneratedFile) -> Result<(), Error> {
        let path = file.path();
        match dir.read(name, file.contents().len() + 1).map_err(self.io(path))? {
            Some((bytes, _)) if bytes == file.contents().as_bytes() => {}
            Some((_, stamp)) => {
                self.known(DifferenceKind::Modified, path.to_owned(), false);
                self.writes.push(Write { file, action: Action::Replace(stamp) });
            }
            None => self.known(DifferenceKind::Refused(Refusal::Special), path.to_owned(), false),
        }
        Ok(())
    }

    /// A file with a generated name that is not in the batch: stale if it
    /// starts with the header of generated files.
    fn stale_candidate<D: Dir>(&mut self, dir: &D, rel: &str, name: &str) -> Result<(), Error> {
        let path = join(rel, name);
        match dir.read(name, GENERATED_BY.len()).map_err(self.io(&path))? {
            Some((bytes, _)) if bytes == GENERATED_BY.as_bytes() => self.known(DifferenceKind::Stale, path, false),
            Some(_) => self.known(DifferenceKind::Unexpected, path, false),
            None => self.known(DifferenceKind::Refused(Refusal::Special), path, false),
        }
        Ok(())
    }
}

/// A way of putting a file at a free path that the system may not have.
#[derive(Clone, Copy)]
enum Mechanism {
    RenameNoReplace,
    Link,
}

/// Outside the tests, nothing: no step fails, nothing is interrupted, and
/// every mechanism the system has is used.
#[cfg(not(test))]
#[derive(Default)]
struct Faults;

#[cfg(not(test))]
impl Faults {
    fn none() -> Self {
        Self
    }

    fn step(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn crashed(&self) -> bool {
        false
    }

    fn lacks(&self, _: Mechanism) -> bool {
        false
    }
}

/// Failures injected by the tests before each step of writing that
/// changes the file system, numbered from 0, and mechanisms the system is
/// made to lack.
#[cfg(test)]
#[derive(Default)]
struct Faults {
    /// The step that fails.
    fail_at: Option<usize>,
    /// The failure is an interruption: nothing runs after it, not even the
    /// removal of a temporary file.
    crash: bool,
    /// Runs before the given step, as a concurrent process would.
    hook: Option<(usize, Hook)>,
    /// As if `RENAME_NOREPLACE` were not supported.
    no_rename_noreplace: bool,
    /// As if hard links were not supported.
    no_link: bool,
    count: usize,
}

#[cfg(test)]
type Hook = Box<dyn FnMut()>;

#[cfg(test)]
impl Faults {
    fn none() -> Self {
        Self::default()
    }

    fn step(&mut self) -> io::Result<()> {
        let this = self.count;
        self.count += 1;
        if let Some((at, hook)) = &mut self.hook
            && *at == this
        {
            hook();
        }
        if self.fail_at == Some(this) { Err(io::Error::other("injected fault")) } else { Ok(()) }
    }

    fn crashed(&self) -> bool {
        self.crash
    }

    fn lacks(&self, mechanism: Mechanism) -> bool {
        match mechanism {
            Mechanism::RenameNoReplace => self.no_rename_noreplace,
            Mechanism::Link => self.no_link,
        }
    }
}

/// [`Plan::apply`], with the output directory as opened when planning.
fn apply_in<D: Writable>(
    batch: &Batch,
    dir: &Path,
    planned: &Planned<'_>,
    root: Option<D>,
    faults: &mut Faults,
) -> Result<(), Error> {
    blocked(dir, &planned.differences)?;
    let root = match root {
        Some(root) => {
            let same = match D::open(dir)? {
                Some(now) => now.is_same(&root).map_err(|source| Error::Io { path: dir.to_path_buf(), source })?,
                None => false,
            };
            if !same || plan_in(batch, dir, Some(&root))? != *planned {
                return Err(Error::Changed { path: dir.to_path_buf() });
            }
            root
        }
        // Planned missing: creating it fails if it exists now.
        None => D::create(dir, faults)?,
    };
    let mut writes: Vec<&Write<'_>> = planned.writes.iter().collect();
    writes.sort_by_key(|write| write_order(write.file.path()));
    for write in writes {
        write_file(&root, dir, write, faults)?;
    }
    Ok(())
}

/// Refuses a plan holding anything but missing and modified files.
fn blocked(dir: &Path, differences: &[Difference]) -> Result<(), Error> {
    if differences.iter().all(|d| matches!(d.kind, DifferenceKind::Missing | DifferenceKind::Modified)) {
        return Ok(());
    }
    let count = |wanted: fn(DifferenceKind) -> bool| differences.iter().filter(|d| wanted(d.kind)).count();
    Err(Error::Blocked {
        path: dir.to_path_buf(),
        stale: count(|kind| kind == DifferenceKind::Stale),
        unexpected: count(|kind| kind == DifferenceKind::Unexpected),
        refused: count(|kind| matches!(kind, DifferenceKind::Refused(_))),
    })
}

/// The modules first, then the registry, then the index.
fn write_order(path: &str) -> (u8, &str) {
    let rank = match path {
        REGISTRY => 1,
        INDEX => 2,
        _ => 0,
    };
    (rank, path)
}

/// Writes one file of the batch through a temporary file in its directory.
fn write_file<D: Writable>(root: &D, dir: &Path, write: &Write<'_>, faults: &mut Faults) -> Result<(), Error> {
    let rel = write.file.path();
    let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    let io = |rel: &str| {
        let path = full_path(dir, rel);
        move |source| Error::Io { path, source }
    };
    let opened;
    let target = if parent.is_empty() {
        root
    } else {
        opened = match write.action {
            Action::Create { new_dir: true } => {
                faults.step().map_err(io(parent))?;
                let created = root.create_dir(parent).map_err(changed_or(dir, parent))?;
                faults.step().and_then(|()| root.sync()).map_err(io(""))?;
                created
            }
            _ => root.open_dir(parent).map_err(io(parent))?,
        };
        &opened
    };
    let temp = temp_name(name);
    let temp_rel = join(parent, &temp);
    faults.step().map_err(io(&temp_rel))?;
    let file = target.create_temp(&temp).map_err(changed_or(dir, &temp_rel))?;
    // Left in place, unidentified, if this fails.
    let ours = Stamp::of(&file.metadata().map_err(io(&temp_rel))?);
    let contents = write.file.contents();
    let written = fill(file, contents, faults).map_err(io(&temp_rel)).and_then(|()| {
        faults.step().map_err(io(rel))?;
        match write.action {
            Action::Create { .. } => place_new(target, dir, rel, &temp, &ours, faults)?,
            Action::Replace(stamp) => match target.current(name).map_err(io(rel))? {
                Current::File(now) if now == stamp => target.rename_over(&temp, name).map_err(io(rel))?,
                _ => return Err(Error::Changed { path: full_path(dir, rel) }),
            },
        }
        // What is at the path now must be the file this call wrote: not, for
        // instance, a file that replaced the temporary one before the rename.
        match target.current(name).map_err(io(rel))? {
            Current::File(now) if now.id == ours.id && now.len == contents.len() as u64 => Ok(()),
            _ => Err(Error::Changed { path: full_path(dir, rel) }),
        }
    });
    if let Err(error) = written {
        // Created exclusively above; left as it is after an interruption.
        if !faults.crashed() {
            let _ = target.remove_temp(&temp, &ours);
        }
        return Err(error);
    }
    faults.step().and_then(|()| target.sync()).map_err(io(parent))
}

/// Puts the temporary file `temp` at the free path `rel` without ever
/// replacing what may have appeared there: renamed with `RENAME_NOREPLACE`,
/// or, where the system or the file system lacks it, hard linked, and then
/// the temporary file removed if it is still `ours`. Never a check followed
/// by a rename. Where neither exists, [`Error::Unsupported`], and nothing
/// was placed.
fn place_new<D: Writable>(
    target: &D,
    dir: &Path,
    rel: &str,
    temp: &str,
    ours: &Stamp,
    faults: &mut Faults,
) -> Result<(), Error> {
    let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    let unsupported = || io::Error::from(io::ErrorKind::Unsupported);
    let renamed =
        if faults.lacks(Mechanism::RenameNoReplace) { Err(unsupported()) } else { target.rename_noreplace(temp, name) };
    match renamed {
        Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
        renamed => return renamed.map_err(changed_or(dir, rel)),
    }
    let linked = if faults.lacks(Mechanism::Link) { Err(unsupported()) } else { target.link(temp, name) };
    match linked {
        Err(e) if e.kind() == io::ErrorKind::Unsupported => {
            return Err(Error::Unsupported { path: full_path(dir, rel) });
        }
        linked => linked.map_err(changed_or(dir, rel))?,
    }
    // The file has two names; the temporary one goes only if it is still
    // the file this call created.
    let temp_rel = join(parent, temp);
    let io = |source| Error::Io { path: full_path(dir, &temp_rel), source };
    faults.step().map_err(io)?;
    target.remove_temp(temp, ours).map_err(io)
}

/// Writes `contents` to the new temporary file, flushes it, and closes it.
fn fill(mut file: File, contents: &str, faults: &mut Faults) -> io::Result<()> {
    faults.step()?;
    file.write_all(contents.as_bytes())?;
    faults.step()?;
    file.sync_all()
}

/// An error for `rel`: [`Error::Changed`] when what was planned free no
/// longer is.
fn changed_or(dir: &Path, rel: &str) -> impl FnOnce(io::Error) -> Error + use<> {
    let path = full_path(dir, rel);
    move |source| {
        if source.kind() == io::ErrorKind::AlreadyExists { Error::Changed { path } } else { Error::Io { path, source } }
    }
}

/// The temporary file of `name`, in the same directory: a hidden name that
/// no file of a batch has, so planning reports one left behind as
/// unexpected.
fn temp_name(name: &str) -> String {
    format!(".{name}.cdk8s-crdgen-tmp")
}

/// A name the output directory may hold: a file or directory of the batch,
/// the index or the registry, or a CRD directory.
fn is_generated_name(name: &str, expected: &Expected<'_>) -> bool {
    expected.contains_key(name)
        || expected.get("").is_some_and(|files| files.contains_key(name))
        || [INDEX, REGISTRY].contains(&name)
        || layout::crd_name(name).is_some()
}

/// A name read from the directory, in quotes, escaped so that distinct
/// names are always shown differently: valid UTF-8 as `str::escape_debug`
/// gives it (`\` written `\\`, `"` written `\"`, and never a `\x`), every other
/// byte as `\xNN`. On Windows, the bytes are the WTF-8 encoding of the name,
/// so an unpaired surrogate is shown as its three bytes.
fn escaped(name: &OsStr) -> String {
    let mut shown = String::from("\"");
    for chunk in name.as_encoded_bytes().utf8_chunks() {
        shown.extend(chunk.valid().escape_debug());
        for byte in chunk.invalid() {
            shown.push_str(&format!("\\x{byte:02x}"));
        }
    }
    shown.push('"');
    shown
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() { name.to_owned() } else { format!("{parent}/{name}") }
}

/// `rel`, `/`-separated, below `dir`.
fn full_path(dir: &Path, rel: &str) -> PathBuf {
    rel.split('/').filter(|c| !c.is_empty()).fold(dir.to_path_buf(), |path, c| path.join(c))
}

#[cfg(test)]
mod tests;
