//! Writes synthesized manifests into the output directory.
//!
//! The design, its guarantees and their limits are in `docs/ARCHITECTURE.md`,
//! section "Output writer". In short: open the output directory without
//! following links, plan every change read-only against the index, refuse
//! anything the writer cannot prove it owns, then apply the plan with per-file
//! atomic writes and roll it back on error. The index is restored last, so
//! that it keeps describing every file until the rollback is complete.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::Permissions;
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::app::Manifest;
use crate::names::FILE_NAME_MAX;
use crate::{Error, Problem};

#[cfg(unix)]
#[path = "output/unix.rs"]
mod sys;

#[cfg(not(unix))]
#[path = "output/portable.rs"]
mod sys;

use sys::{Created, Root};

/// Name of the index, inside the output directory.
pub const GENERATED_FILES_INDEX: &str = ".generated-files";
const INDEX_HEADER: &str =
    "# cdk8s-rs generated files, format 1. Do not edit: synth() uses it to tell its files from yours.";
const TMP_SUFFIX: &str = ".cdk8s-tmp";
/// Hash field of a temporary file in a transaction index: any content.
const ANY: &str = "*";

/// Output-directory-relative, `/`-separated path.
type Rel = String;

/// Result of opening the output directory.
enum Opened<R> {
    Root(R),
    Missing,
    /// A component of its path is a link or not a directory.
    Problem(PathBuf, &'static str),
}

/// What is at a path below the output directory, links not followed.
enum Found {
    Absent,
    File(Vec<u8>, Permissions),
    /// A link, or a file where a directory is expected, or the reverse.
    Problem(PathBuf, &'static str),
}

/// Path → hashes of the contents the writer may have left there.
#[derive(Clone, Debug, Default)]
struct Index(BTreeMap<Rel, BTreeSet<String>>);

impl Index {
    fn add(&mut self, rel: &str, hash: impl Into<String>) {
        self.0.entry(rel.to_owned()).or_default().insert(hash.into());
    }

    fn owns(&self, rel: &str, contents: &[u8]) -> bool {
        self.0.get(rel).is_some_and(|hashes| hashes.contains(&sha256(contents)))
    }

    fn is_temporary(&self, rel: &str) -> bool {
        self.0.get(rel).is_some_and(|hashes| hashes.contains(ANY))
    }

    fn render(&self) -> String {
        let mut out = format!("{INDEX_HEADER}\n");
        for (rel, hashes) in &self.0 {
            for hash in hashes {
                out.push_str(&format!("{hash}  {rel}\n"));
            }
        }
        out
    }

    /// Accepts only paths the writer can generate: see [`is_generated_rel`].
    fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();
        if lines.next() != Some(INDEX_HEADER) {
            return Err(if text.lines().all(is_generated_rel) {
                "was written by an older version, without checksums. Check that the files it lists are unmodified, \
                 delete it, and run synth again: files whose content is already the generated one are adopted, the \
                 others are reported"
                    .to_owned()
            } else {
                format!("is not a cdk8s-rs index (its first line must be {INDEX_HEADER:?})")
            });
        }
        let mut index = Self::default();
        for (number, line) in lines.enumerate() {
            let entry = line.split_once("  ").filter(|(hash, rel)| {
                if *hash == ANY { is_tmp_rel(rel) } else { is_sha256(hash) && is_generated_rel(rel) }
            });
            match entry {
                Some((hash, rel)) => index.add(rel, hash),
                None => {
                    return Err(format!(
                        "line {} is malformed or names a file synth cannot generate: {line:?}",
                        number + 2
                    ));
                }
            }
        }
        Ok(index)
    }
}

/// What the plan found at a path.
struct Existing {
    contents: Vec<u8>,
    permissions: Permissions,
}

struct Write {
    rel: Rel,
    contents: Vec<u8>,
    previous: Option<Existing>,
}

struct Delete {
    rel: Rel,
    previous: Existing,
}

#[derive(Default)]
struct Plan {
    /// Temporary files left by a crashed run.
    leftovers: Vec<Delete>,
    writes: Vec<Write>,
    stale: Vec<Delete>,
    /// The index on disk, if any, and its entries.
    previous_index: Option<Vec<u8>>,
    previous: Index,
    /// The index's temporary file, left by a crashed run. Writing the index
    /// replaces it.
    index_tmp_leftover: bool,
    final_index: Index,
}

impl Plan {
    fn changes_files(&self) -> bool {
        !self.leftovers.is_empty() || !self.writes.is_empty() || !self.stale.is_empty()
    }
}

/// Test hooks: the `fail_at`-th mutating operation fails, and with `crash`
/// nothing is rolled back, as if the process had been killed. During a
/// rollback, the `rollback_fail_at`-th operation fails. `hook` runs just
/// before the given operation, to change the directory under the writer's
/// feet.
#[derive(Default)]
pub(crate) struct Faults {
    pub(crate) fail_at: Option<usize>,
    pub(crate) crash: bool,
    pub(crate) rollback_fail_at: Option<usize>,
    #[allow(clippy::type_complexity)]
    pub(crate) hook: Option<(usize, Box<dyn FnMut()>)>,
    count: usize,
    rollback_count: usize,
    rolling_back: bool,
}

impl Faults {
    fn step(&mut self) -> io::Result<()> {
        let (counter, fail_at) = if self.rolling_back {
            (&mut self.rollback_count, self.rollback_fail_at)
        } else {
            (&mut self.count, self.fail_at)
        };
        let this = *counter;
        *counter += 1;
        if !self.rolling_back
            && let Some((at, hook)) = &mut self.hook
            && *at == this
        {
            hook();
        }
        if fail_at == Some(this) { Err(io::Error::other("injected fault")) } else { Ok(()) }
    }
}

type Failure = (PathBuf, io::Error);

/// Writes `manifests` into `outdir`. See the module documentation.
pub(crate) fn write(outdir: &Path, manifests: &[Manifest], faults: &mut Faults) -> Result<(), Error> {
    let root = match Root::open(outdir).map_err(|e| io_error(outdir, e))? {
        Opened::Root(root) => Some(root),
        Opened::Missing => None,
        Opened::Problem(path, message) => return Err(Error::Output(vec![problem(&path, message)])),
    };
    let plan = plan(outdir, root.as_ref(), manifests)?;
    let new_index = plan.final_index.render();
    if !plan.changes_files() && !plan.index_tmp_leftover && plan.previous_index.as_deref() == Some(new_index.as_bytes())
    {
        return Ok(());
    }

    // Opened before any change, and kept: everything below happens in this
    // directory, even if its path is redirected meanwhile.
    let mut created = Vec::new();
    let root = match root {
        Some(root) => root,
        None => match create_root(outdir, faults, &mut created) {
            Ok(root) => root,
            Err(failure) if faults.crash => return Err(Error::Io { path: failure.0, source: failure.1 }),
            Err(failure) => return finish_rollback(Vec::new(), &created, failure),
        },
    };

    let mut tx = Transaction { root: &root, log: Vec::new(), index: IndexState::Previous, journal: None };
    let Err(failure) = tx.apply(&plan, &new_index, faults) else { return Ok(()) };
    if faults.crash {
        return Err(Error::Io { path: failure.0, source: failure.1 });
    }
    faults.rolling_back = true;
    let failures = tx.rollback(&plan, faults);
    finish_rollback(failures, &created, failure)
}

/// Once the rollback succeeded, removes the directories created for the
/// output directory itself. Builds the error.
fn finish_rollback(mut failures: Vec<Failure>, created: &[Created], (path, source): Failure) -> Result<(), Error> {
    if failures.is_empty() {
        for dir in created.iter().rev() {
            if let Err(e) = dir.remove().and_then(|()| dir.sync_parent()) {
                failures.push((dir.path().to_path_buf(), e));
                break;
            }
        }
    }
    if failures.is_empty() {
        Err(Error::Io { path, source })
    } else {
        Err(Error::Incomplete { path, source, rollback: failures })
    }
}

fn create_root(outdir: &Path, faults: &mut Faults, created: &mut Vec<Created>) -> Result<Root, Failure> {
    let root = Root::create(outdir, &mut || faults.step(), created).map_err(|e| (outdir.to_path_buf(), e))?;
    // The output directory's own entry must be durable before the index in it.
    for dir in created.iter() {
        faults.step().and_then(|()| dir.sync_parent()).map_err(|e| (dir.path().to_path_buf(), e))?;
    }
    Ok(root)
}

// ---------------------------------------------------------------------------
// Planning: read only.

fn plan(outdir: &Path, root: Option<&Root>, manifests: &[Manifest]) -> Result<Plan, Error> {
    let mut problems = Vec::new();
    let mut plan = Plan::default();
    let path_of = |rel: &str| root.map(|r| r.path(rel)).unwrap_or_else(|| outdir.join(rel));

    let previous = match inspect(root, GENERATED_FILES_INDEX, &mut problems)? {
        Some(Some(existing)) => {
            let parsed = std::str::from_utf8(&existing.contents)
                .map_err(|_| "is not UTF-8".to_owned())
                .and_then(Index::parse)
                .unwrap_or_else(|message| {
                    problems.push(problem(&path_of(GENERATED_FILES_INDEX), message));
                    Index::default()
                });
            plan.previous_index = Some(existing.contents);
            parsed
        }
        _ => Index::default(),
    };
    // The index temporary file belongs to the writer, but must be a plain file.
    plan.index_tmp_leftover = matches!(inspect(root, &index_tmp_rel(), &mut problems)?, Some(Some(_)));
    if !problems.is_empty() {
        return Err(Error::Output(problems));
    }

    let mut targets = BTreeMap::new();
    for manifest in manifests {
        match manifest_rel(&manifest.path) {
            Some(rel) => {
                targets.insert(rel, manifest.contents.as_bytes());
            }
            None => problems.push(problem(&manifest.path, "is not a valid generated file name")),
        }
    }

    // Names a case-insensitive file system (macOS, Windows) would take for one
    // entry: between two new files, or between a new file and a file synth
    // wrote before and that is still there. There, writing one would replace
    // the other, and deleting the stale one would delete the new one.
    for (first, second) in case_conflicts(targets.keys().map(String::as_str)) {
        problems.push(problem(
            &path_of(&second),
            format!("differs only in case from {first}, which a case-insensitive file system takes for the same entry"),
        ));
    }
    let mut written_before = Vec::new();
    for rel in previous.0.keys().filter(|rel| !targets.contains_key(*rel) && !previous.is_temporary(rel)) {
        if let Some(Some(_)) = inspect(root, rel, &mut problems)? {
            written_before.push(rel.as_str());
        }
    }
    for (first, second) in case_conflicts(targets.keys().map(String::as_str).chain(written_before.iter().copied())) {
        let is_new = |rel: &str| targets.keys().any(|t| t == rel || t.starts_with(&format!("{rel}/")));
        let (new, old) = match (is_new(&first), is_new(&second)) {
            (true, false) => (first, second),
            (false, true) => (second, first),
            _ => continue, // two new paths, reported above, or two old ones
        };
        problems.push(problem(
            &path_of(&new),
            format!(
                "differs only in case from {old}, which synth wrote before and which a case-insensitive file system \
                 takes for the same entry; delete {old}, then run synth again"
            ),
        ));
    }

    // Leftover temporary files first: a new temporary file may need their path.
    for rel in previous.0.keys().filter(|rel| previous.is_temporary(rel)) {
        if let Some(Some(existing)) = inspect(root, rel, &mut problems)? {
            plan.leftovers.push(Delete { rel: rel.clone(), previous: existing });
        }
    }

    // Writing a file, or restoring a deleted one on error, goes through its
    // temporary file, which must be free or the writer's own.
    let in_the_way = |rel: &str, problems: &mut Vec<Problem>| -> Result<(), Error> {
        let tmp = tmp_rel(rel);
        if let Some(Some(_)) = inspect(root, &tmp, problems)?
            && !previous.is_temporary(&tmp)
        {
            problems.push(problem(&path_of(&tmp), "is in the way of a temporary file, and synth did not create it"));
        }
        Ok(())
    };

    for (rel, &contents) in &targets {
        plan.final_index.add(rel, sha256(contents));
        in_the_way(rel, &mut problems)?;
        match inspect(root, rel, &mut problems)? {
            None => {}
            Some(None) => plan.writes.push(Write { rel: rel.clone(), contents: contents.to_vec(), previous: None }),
            Some(Some(existing)) if existing.contents == contents => {}
            Some(Some(existing)) if previous.owns(rel, &existing.contents) => {
                plan.writes.push(Write { rel: rel.clone(), contents: contents.to_vec(), previous: Some(existing) });
            }
            Some(Some(_)) if previous.0.contains_key(rel) => problems.push(problem(
                &path_of(rel),
                "was modified since synth wrote it; refusing to overwrite it. Restore it, or delete it to regenerate it",
            )),
            Some(Some(_)) => problems.push(problem(
                &path_of(rel),
                "exists and was not written by synth; refusing to overwrite it. Move it away, or delete it",
            )),
        }
    }

    for rel in previous.0.keys().filter(|rel| !targets.contains_key(*rel) && !previous.is_temporary(rel)) {
        match inspect(root, rel, &mut problems)? {
            None | Some(None) => {}
            Some(Some(existing)) if previous.owns(rel, &existing.contents) => {
                in_the_way(rel, &mut problems)?;
                plan.stale.push(Delete { rel: rel.clone(), previous: existing });
            }
            Some(Some(_)) => problems.push(problem(
                &path_of(rel),
                "is no longer generated but was modified since synth wrote it; refusing to delete it. Delete it \
                 yourself, or restore it",
            )),
        }
    }

    if problems.is_empty() {
        plan.previous = previous;
        Ok(plan)
    } else {
        // A symbolic link on a shared directory is found once per file below it.
        problems.sort_by(|a, b| (&a.path, &a.message).cmp(&(&b.path, &b.message)));
        problems.dedup_by(|a, b| (&a.path, &a.message) == (&b.path, &b.message));
        Err(Error::Output(problems))
    }
}

/// `Some(None)`: absent. `Some(Some(_))`: a regular file. `None`: a problem
/// was recorded. Without a root (the output directory does not exist yet),
/// everything is absent.
fn inspect(root: Option<&Root>, rel: &str, problems: &mut Vec<Problem>) -> Result<Option<Option<Existing>>, Error> {
    let Some(root) = root else { return Ok(Some(None)) };
    match root.inspect(rel).map_err(|e| io_error(&root.path(rel), e))? {
        Found::Absent => Ok(Some(None)),
        Found::File(contents, permissions) => Ok(Some(Some(Existing { contents, permissions }))),
        Found::Problem(path, message) => {
            problems.push(problem(&path, message));
            Ok(None)
        }
    }
}

// ---------------------------------------------------------------------------
// Applying: every change to a file or directory is logged so that it can be
// undone. The index is handled apart, because it is restored last.

enum Undo {
    RemoveDir(Rel),
    RemoveFile(Rel),
    /// Put back a file the writer replaced or deleted, atomically.
    Restore(Rel, Vec<u8>, Permissions),
    /// Put back a leftover temporary file. Its index entry accepts any
    /// content, so a plain write is enough.
    RestoreLeftover(Rel, Vec<u8>, Permissions),
    /// Recreate a directory the writer removed because it was left empty.
    CreateDir(Rel),
}

impl Undo {
    fn rel(&self) -> &str {
        match self {
            Self::RemoveDir(rel)
            | Self::RemoveFile(rel)
            | Self::Restore(rel, ..)
            | Self::RestoreLeftover(rel, ..)
            | Self::CreateDir(rel) => rel,
        }
    }
}

/// Which index is on disk.
#[derive(Clone, Copy, PartialEq)]
enum IndexState {
    Previous,
    Journal,
    Final,
}

struct Transaction<'a> {
    root: &'a Root,
    log: Vec<Undo>,
    index: IndexState,
    /// The transaction index, once written.
    journal: Option<String>,
}

impl Transaction<'_> {
    fn apply(&mut self, plan: &Plan, new_index: &str, faults: &mut Faults) -> Result<(), Failure> {
        let root = self.root;
        let mut touched = BTreeSet::from([String::new()]);

        // From here on, every file on disk that the writer created or may
        // replace, including the temporary files of a rollback, is listed in
        // the index on disk, whatever happens.
        if plan.changes_files() {
            let mut journal = plan.previous.clone();
            for write in &plan.writes {
                journal.add(&write.rel, sha256(&write.contents));
                journal.add(&tmp_rel(&write.rel), ANY);
            }
            for delete in &plan.stale {
                journal.add(&tmp_rel(&delete.rel), ANY);
            }
            let journal = journal.render();
            self.replace_index(&journal, IndexState::Journal, faults)?;
            self.journal = Some(journal);
        }

        for leftover in &plan.leftovers {
            faults.step().and_then(|()| root.remove_file(&leftover.rel)).map_err(|e| (root.path(&leftover.rel), e))?;
            let (contents, permissions) = (leftover.previous.contents.clone(), leftover.previous.permissions.clone());
            self.log.push(Undo::RestoreLeftover(leftover.rel.clone(), contents, permissions));
            touched.insert(parent(&leftover.rel).to_owned());
        }

        for write in &plan.writes {
            self.create_dirs(parent(&write.rel), &mut touched, faults)?;
            let tmp = tmp_rel(&write.rel);
            let permissions = write.previous.as_ref().map(|p| &p.permissions);
            write_file(root, &tmp, &write.contents, permissions, false, faults).map_err(|e| (root.path(&tmp), e))?;
            self.log.push(Undo::RemoveFile(tmp));
        }

        for write in &plan.writes {
            let tmp = tmp_rel(&write.rel);
            faults.step().and_then(|()| root.rename(&tmp, &write.rel)).map_err(|e| (root.path(&write.rel), e))?;
            self.log.push(match &write.previous {
                Some(previous) => {
                    Undo::Restore(write.rel.clone(), previous.contents.clone(), previous.permissions.clone())
                }
                None => Undo::RemoveFile(write.rel.clone()),
            });
            touched.insert(parent(&write.rel).to_owned());
        }

        for delete in &plan.stale {
            faults.step().and_then(|()| root.remove_file(&delete.rel)).map_err(|e| (root.path(&delete.rel), e))?;
            let (contents, permissions) = (delete.previous.contents.clone(), delete.previous.permissions.clone());
            self.log.push(Undo::Restore(delete.rel.clone(), contents, permissions));
            touched.insert(parent(&delete.rel).to_owned());
        }

        // Directories left empty by files no longer listed, including those a
        // crashed run created for files it never wrote. Before the final
        // index, which no longer names those files.
        // `rmdir` only removes an empty directory, and never follows a link.
        for rel in plan.previous.0.keys().filter(|rel| !plan.final_index.0.contains_key(*rel)) {
            let mut dir = parent(rel);
            while !dir.is_empty() {
                faults.step().map_err(|e| (root.path(dir), e))?;
                if root.remove_dir(dir).is_err() {
                    break;
                }
                self.log.push(Undo::CreateDir(dir.to_owned()));
                touched.remove(dir);
                touched.insert(parent(dir).to_owned());
                dir = parent(dir);
            }
        }

        // The final index must not reach the disk before the changes it describes.
        for dir in &touched {
            faults.step().and_then(|()| root.sync_dir(dir)).map_err(|e| (root.path(dir), e))?;
        }
        self.replace_index(new_index, IndexState::Final, faults)
    }

    /// Creates `dir` and its missing ancestors below the root, logging each.
    fn create_dirs(&mut self, dir: &str, touched: &mut BTreeSet<Rel>, faults: &mut Faults) -> Result<(), Failure> {
        let mut prefix = String::new();
        for component in dir.split('/').filter(|c| !c.is_empty()) {
            let parent = prefix.clone();
            prefix.push_str(if prefix.is_empty() { "" } else { "/" });
            prefix.push_str(component);
            // Anything else already there (a link, a file) makes the next
            // operation below it fail, since none follows links.
            if matches!(self.root.inspect(&prefix), Ok(Found::Absent)) {
                faults.step().and_then(|()| self.root.create_dir(&prefix)).map_err(|e| (self.root.path(&prefix), e))?;
                self.log.push(Undo::RemoveDir(prefix.clone()));
                touched.insert(parent);
                touched.insert(prefix.clone());
            }
        }
        Ok(())
    }

    /// Replaces the index atomically and records which one is on disk.
    fn replace_index(&mut self, contents: &str, state: IndexState, faults: &mut Faults) -> Result<(), Failure> {
        let root = self.root;
        let tmp = index_tmp_rel();
        write_file(root, &tmp, contents.as_bytes(), None, true, faults).map_err(|e| (root.path(&tmp), e))?;
        if let Err(e) = faults.step().and_then(|()| root.rename(&tmp, GENERATED_FILES_INDEX)) {
            if !faults.crash {
                let _ = root.remove_file(&tmp);
            }
            return Err((root.path(GENERATED_FILES_INDEX), e));
        }
        self.index = state;
        faults.step().and_then(|()| root.sync_dir("")).map_err(|e| (root.path(""), e))
    }

    /// Undoes the logged changes backwards and flushes them, then restores
    /// the previous index, last. If anything could not be undone, the
    /// transaction index stays on disk instead, so that the next run can
    /// finish the job, and the failures are returned.
    fn rollback(&mut self, plan: &Plan, faults: &mut Faults) -> Vec<Failure> {
        let root = self.root;
        // The final index no longer lists the old contents about to be put
        // back: bring the journal back first. If that fails, nothing is
        // undone, and the files still match the final index.
        if self.index == IndexState::Final
            && let Some(journal) = self.journal.clone()
            && let Err(failure) = self.replace_index(&journal, IndexState::Journal, faults)
        {
            return vec![failure];
        }
        let mut failures = Vec::new();
        let mut touched = BTreeSet::new();
        for undo in std::mem::take(&mut self.log).into_iter().rev() {
            let result = match &undo {
                Undo::RemoveDir(rel) => faults.step().and_then(|()| root.remove_dir(rel)).or_else(ignore_not_found),
                Undo::RemoveFile(rel) => faults.step().and_then(|()| root.remove_file(rel)).or_else(ignore_not_found),
                Undo::Restore(rel, contents, permissions) => {
                    write_atomically(root, rel, contents, Some(permissions), faults)
                }
                Undo::RestoreLeftover(rel, contents, permissions) => {
                    write_file(root, rel, contents, Some(permissions), false, faults)
                }
                Undo::CreateDir(rel) => faults.step().and_then(|()| root.create_dir(rel)),
            };
            touched.insert(parent(undo.rel()).to_owned());
            if let Err(e) = result {
                failures.push((root.path(undo.rel()), e));
            }
        }
        // Make the restored state durable before the index stops describing
        // the changes. A parent of a removed directory is in `touched` too.
        for dir in touched.iter().filter(|dir| dir.is_empty() || !matches!(root.inspect(dir), Ok(Found::Absent))) {
            if let Err(e) = faults.step().and_then(|()| root.sync_dir(dir)) {
                failures.push((root.path(dir), e));
            }
        }

        if failures.is_empty() {
            let restored = match &plan.previous_index {
                Some(previous) => write_atomically(root, GENERATED_FILES_INDEX, previous, None, faults),
                None => faults
                    .step()
                    .and_then(|()| root.remove_file(GENERATED_FILES_INDEX))
                    .or_else(ignore_not_found)
                    .and_then(|()| faults.step())
                    .and_then(|()| root.sync_dir("")),
            };
            if let Err(e) = restored {
                failures.push((root.path(GENERATED_FILES_INDEX), e));
            }
        }
        failures
    }
}

fn ignore_not_found(e: io::Error) -> io::Result<()> {
    if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) }
}

/// Temporary file, flush, rename, flush the directory. For restoring a file
/// during a rollback: its temporary file is listed in the journal.
fn write_atomically(
    root: &Root,
    rel: &str,
    contents: &[u8],
    permissions: Option<&Permissions>,
    faults: &mut Faults,
) -> io::Result<()> {
    let tmp = tmp_rel(rel);
    // The index's temporary file always belongs to the writer.
    write_file(root, &tmp, contents, permissions, rel == GENERATED_FILES_INDEX, faults)?;
    faults.step().and_then(|()| root.rename(&tmp, rel)).inspect_err(|_| {
        let _ = root.remove_file(&tmp);
    })?;
    faults.step().and_then(|()| root.sync_dir(parent(rel)))
}

/// Creates and flushes `rel`. Without `reuse`, fails if anything exists
/// there. Removes what it created if a later step fails, never a file it did
/// not create.
fn write_file(
    root: &Root,
    rel: &str,
    contents: &[u8],
    permissions: Option<&Permissions>,
    reuse: bool,
    faults: &mut Faults,
) -> io::Result<()> {
    faults.step()?;
    let mut file = root.create_file(rel, reuse)?;
    let written = (|| {
        file.write_all(contents)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions.clone())?;
        }
        faults.step()?;
        file.sync_all()
    })();
    if written.is_err() && !faults.crash {
        let _ = root.remove_file(rel);
    }
    written
}

// ---------------------------------------------------------------------------
// Paths and hashes.

/// `shop/web.yaml` → `shop`, `web.yaml` → `""`.
fn parent(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// `shop/web.yaml` → `shop/.web.yaml.cdk8s-tmp`, `.generated-files` →
/// `.generated-files.cdk8s-tmp`.
fn tmp_rel(rel: &str) -> Rel {
    let (dir, name) = rel.rsplit_once('/').map_or(("", rel), |(dir, name)| (dir, name));
    let dot = if name.starts_with('.') { "" } else { "." };
    let separator = if dir.is_empty() { "" } else { "/" };
    format!("{dir}{separator}{dot}{name}{TMP_SUFFIX}")
}

fn index_tmp_rel() -> Rel {
    tmp_rel(GENERATED_FILES_INDEX)
}

/// Why `component` cannot be one component of a generated path, if it
/// cannot. Allowed: `[A-Za-z0-9._-]` and `%XX` (uppercase hex), not starting
/// with `.`, 1 to [`FILE_NAME_MAX`] bytes. So never `.`, `..`, a hidden file
/// (the index, a temporary file), a separator (`/`, `\`) or a drive (`C:`).
/// `names::path_safe` always produces such a component.
pub(crate) fn component_problem(component: &str) -> Option<&'static str> {
    let bytes = component.as_bytes();
    if bytes.is_empty() {
        return Some("has an empty path component");
    }
    if bytes.len() > FILE_NAME_MAX {
        return Some("has a path component longer than 244 bytes");
    }
    if bytes[0] == b'.' {
        return Some("has a path component starting with '.' ('.', '..' or a hidden file)");
    }
    let hex = |b: &u8| matches!(b, b'0'..=b'9' | b'A'..=b'F');
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => i += 1,
            b'%' if bytes.get(i + 1..i + 3).is_some_and(|pair| pair.iter().all(hex)) => i += 3,
            b'/' | b'\\' => return Some("has a path separator inside a component"),
            _ => return Some("has a path component with a character outside [A-Za-z0-9._-] and %XX"),
        }
    }
    None
}

/// Why `components` cannot be a generated path, if they cannot: one rule for
/// the paths layouts produce, the manifests the writer is given and the
/// lines of the index. `<file>.yaml` or `<dir>/<file>.yaml`, each component
/// valid ([`component_problem`]). `.git/config`, `src/main.rs` or
/// `a/b/c.yaml` are therefore never the writer's.
pub(crate) fn rel_problem(components: &[&str]) -> Option<&'static str> {
    let Some((name, dirs)) = components.split_last() else { return Some("is an empty path") };
    if dirs.len() > 1 {
        return Some("is more than two levels deep (<file>.yaml or <dir>/<file>.yaml)");
    }
    if let Some(problem) = components.iter().find_map(|c| component_problem(c)) {
        return Some(problem);
    }
    (!(name.ends_with(".yaml") && name.len() > ".yaml".len())).then_some("does not name a <file>.yaml")
}

/// The paths every layout produces, and the only ones the index may name.
fn is_generated_rel(rel: &str) -> bool {
    rel_problem(&rel.split('/').collect::<Vec<_>>()).is_none()
}

/// Pairs of paths a case-insensitive file system (macOS, Windows) would take
/// for the same file or directory, though they differ: `a/Web.yaml` and
/// `a/web.yaml`, or `Shop/a.yaml` and `shop/b.yaml`. Each pair is reported
/// once, `(first, second)` in sorted order.
pub(crate) fn case_conflicts<'a>(rels: impl IntoIterator<Item = &'a str>) -> Vec<(String, String)> {
    let mut seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for rel in rels {
        // The path itself and its directory: both are entries of the file system.
        let dir = rel.rsplit_once('/').map(|(dir, _)| dir);
        for entry in std::iter::once(rel).chain(dir) {
            seen.entry(entry.to_ascii_lowercase()).or_default().insert(entry.to_owned());
        }
    }
    let mut out = Vec::new();
    for spellings in seen.values().filter(|s| s.len() > 1) {
        let mut spellings = spellings.iter();
        let first = spellings.next().unwrap();
        out.extend(spellings.map(|other| (first.clone(), other.clone())));
    }
    out
}

/// The temporary file of a generated path.
fn is_tmp_rel(rel: &str) -> bool {
    let (dir, name) = rel.rsplit_once('/').map_or(("", rel), |(dir, name)| (dir, name));
    let separator = if dir.is_empty() { "" } else { "/" };
    name.strip_prefix('.')
        .and_then(|name| name.strip_suffix(TMP_SUFFIX))
        .is_some_and(|target| is_generated_rel(&format!("{dir}{separator}{target}")))
}

/// Generated paths, held to the same rule as index entries.
fn manifest_rel(path: &Path) -> Option<Rel> {
    let components = path
        .components()
        .map(|c| match c {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(components.join("/")).filter(|rel| is_generated_rel(rel))
}

fn is_sha256(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn sha256(contents: &[u8]) -> String {
    Sha256::digest(contents).iter().map(|b| format!("{b:02x}")).collect()
}

fn problem(path: &Path, message: impl Into<String>) -> Problem {
    Problem::new(path.display().to_string(), message)
}

fn io_error(path: &Path, source: io::Error) -> Error {
    Error::Io { path: path.to_path_buf(), source }
}

#[cfg(test)]
mod tests {
    //! Fault injection: the writer is run with the N-th mutating operation
    //! failing, for every N, and with directories swapped for links under its
    //! feet. The public behaviour is tested in `tests/writer.rs`.

    use std::fs;

    use super::*;

    #[derive(Debug, PartialEq)]
    enum Node {
        Dir,
        File(Vec<u8>),
        Link(PathBuf),
    }

    fn snapshot(root: &Path) -> BTreeMap<PathBuf, Node> {
        let mut out = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path.strip_prefix(root).unwrap().to_path_buf();
                let meta = fs::symlink_metadata(&path).unwrap();
                let node = if meta.file_type().is_symlink() {
                    Node::Link(fs::read_link(&path).unwrap())
                } else if meta.is_dir() {
                    stack.push(path);
                    Node::Dir
                } else {
                    Node::File(fs::read(&path).unwrap())
                };
                out.insert(rel, node);
            }
        }
        out
    }

    fn restore_snapshot(root: &Path, snapshot: &BTreeMap<PathBuf, Node>) {
        let _ = fs::remove_dir_all(root);
        fs::create_dir_all(root).unwrap();
        for (rel, node) in snapshot {
            match node {
                Node::Dir => fs::create_dir_all(root.join(rel)).unwrap(),
                Node::File(contents) => fs::write(root.join(rel), contents).unwrap(),
                Node::Link(_) => unreachable!("the scenarios start without links"),
            }
        }
    }

    fn manifests(files: &[(&str, &str)]) -> Vec<Manifest> {
        files.iter().map(|(path, contents)| Manifest { path: path.into(), contents: (*contents).into() }).collect()
    }

    fn scratch(name: &str) -> PathBuf {
        // Resolved: the writer refuses a link in the path, such as macOS's `/var`.
        let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
        let dir = temp.join(format!("cdk8s-output-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// Before: two charts and a user file. After: `a.yaml` updated,
    /// `b.yaml` unchanged, `c.yaml` stale, `db/` and `db-crds/` added and
    /// `web/` gone. Some names are those of a custom layout (uppercase, `_`).
    fn scenario() -> (Vec<Manifest>, Vec<Manifest>) {
        let before = manifests(&[
            ("shop/a.yaml", "a: 1\n"),
            ("shop/b.yaml", "b: 1\n"),
            ("shop/c.yaml", "c: 1\n"),
            ("web/w.yaml", "w: 1\n"),
            ("web/ClusterRole.system_web.k8s.yaml", "r: 1\n"),
        ]);
        let after = manifests(&[
            ("db/d.yaml", "d: 2\n"),
            ("db-crds/CustomResourceDefinition.d_x.k8s.yaml", "x: 2\n"),
            ("shop/a.yaml", "a: 2\n"),
            ("shop/b.yaml", "b: 1\n"),
        ]);
        (before, after)
    }

    fn initial_state(outdir: &Path, before: &[Manifest]) -> BTreeMap<PathBuf, Node> {
        write(outdir, before, &mut Faults::default()).unwrap();
        fs::write(outdir.join("README.md"), "user file\n").unwrap();
        fs::write(outdir.join("shop/notes.txt"), "user file in a generated directory\n").unwrap();
        snapshot(outdir)
    }

    fn ops_count(outdir: &Path, initial: &BTreeMap<PathBuf, Node>, after: &[Manifest]) -> usize {
        restore_snapshot(outdir, initial);
        let mut faults = Faults::default();
        write(outdir, after, &mut faults).unwrap();
        faults.count
    }

    #[test]
    fn an_error_at_any_step_leaves_the_directory_as_it_was() {
        let outdir = scratch("rollback");
        let (before, after) = scenario();
        let initial = initial_state(&outdir, &before);
        let ops = ops_count(&outdir, &initial, &after);
        assert!(ops > 10, "{ops}");

        for n in 0..ops {
            restore_snapshot(&outdir, &initial);
            let mut faults = Faults { fail_at: Some(n), ..Faults::default() };
            let error = write(&outdir, &after, &mut faults).unwrap_err();
            assert!(matches!(error, Error::Io { .. }), "step {n}: {error}");
            assert!(snapshot(&outdir) == initial, "step {n}: the directory changed after {error}");
        }
        fs::remove_dir_all(&outdir).unwrap();
    }

    #[test]
    fn a_failed_rollback_keeps_a_journal_the_next_run_recovers_from() {
        let outdir = scratch("failed-rollback");
        let (before, after) = scenario();
        let initial = initial_state(&outdir, &before);
        let ops = ops_count(&outdir, &initial, &after);
        let expected = snapshot(&outdir);

        let mut incomplete = 0;
        for n in 0..ops {
            for k in 0.. {
                let fail = |outdir: &Path| {
                    restore_snapshot(outdir, &initial);
                    let mut faults = Faults { fail_at: Some(n), rollback_fail_at: Some(k), ..Faults::default() };
                    write(outdir, &after, &mut faults).unwrap_err()
                };
                let error = fail(&outdir);
                if matches!(error, Error::Io { .. }) {
                    // `k` is past the last rollback operation: the rollback succeeded.
                    assert!(snapshot(&outdir) == initial, "steps {n}, {k}: {error}");
                    break;
                }
                assert!(matches!(error, Error::Incomplete { .. }), "steps {n}, {k}: {error}");
                incomplete += 1;

                // The index on disk is still a usable journal…
                let index = fs::read_to_string(outdir.join(GENERATED_FILES_INDEX)).unwrap();
                Index::parse(&index).unwrap_or_else(|e| panic!("steps {n}, {k}: {e}"));
                // …from which a rerun reaches either version of the app.
                write(&outdir, &after, &mut Faults::default()).unwrap_or_else(|e| panic!("steps {n}, {k}: {e}"));
                assert!(snapshot(&outdir) == expected, "steps {n}, {k}: the rerun did not converge");
                fail(&outdir);
                write(&outdir, &before, &mut Faults::default()).unwrap_or_else(|e| panic!("steps {n}, {k}: {e}"));
                assert!(snapshot(&outdir) == initial, "steps {n}, {k}: going back did not converge");
            }
        }
        assert!(incomplete > ops, "{incomplete}");
        fs::remove_dir_all(&outdir).unwrap();
    }

    #[test]
    fn a_crash_at_any_step_is_repaired_by_the_next_run() {
        let outdir = scratch("crash");
        let (before, after) = scenario();
        let initial = initial_state(&outdir, &before);
        let ops = ops_count(&outdir, &initial, &after);
        let expected = snapshot(&outdir);

        for n in 0..ops {
            // Killed at step n, then run again with the same app.
            restore_snapshot(&outdir, &initial);
            let mut faults = Faults { fail_at: Some(n), crash: true, ..Faults::default() };
            write(&outdir, &after, &mut faults).unwrap_err();
            write(&outdir, &after, &mut Faults::default()).unwrap_or_else(|e| panic!("step {n}: {e}"));
            assert!(snapshot(&outdir) == expected, "step {n}: the rerun did not converge");

            // Killed at step n, then run again with the previous app: every
            // file the crashed run touched must be recognised.
            restore_snapshot(&outdir, &initial);
            let mut faults = Faults { fail_at: Some(n), crash: true, ..Faults::default() };
            write(&outdir, &after, &mut faults).unwrap_err();
            write(&outdir, &before, &mut Faults::default()).unwrap_or_else(|e| panic!("step {n}, back: {e}"));
            assert!(snapshot(&outdir) == initial, "step {n}: going back did not converge");
        }
        fs::remove_dir_all(&outdir).unwrap();
    }

    #[test]
    fn two_crashes_in_a_row_are_repaired_by_the_next_run() {
        let outdir = scratch("double-crash");
        let (before, after) = scenario();
        let initial = initial_state(&outdir, &before);
        let ops = ops_count(&outdir, &initial, &after);
        let expected = snapshot(&outdir);

        for n in 0..ops {
            for m in 0..ops {
                restore_snapshot(&outdir, &initial);
                for fail_at in [n, m] {
                    let mut faults = Faults { fail_at: Some(fail_at), crash: true, ..Faults::default() };
                    let _ = write(&outdir, &after, &mut faults);
                }
                write(&outdir, &after, &mut Faults::default()).unwrap_or_else(|e| panic!("steps {n}, {m}: {e}"));
                assert!(snapshot(&outdir) == expected, "steps {n}, {m}: the rerun did not converge");
            }
        }
        fs::remove_dir_all(&outdir).unwrap();
    }

    #[test]
    fn a_crash_while_creating_the_output_directory_is_repaired() {
        let root = scratch("fresh");
        let outdir = root.join("deep/dist");
        let (_, after) = scenario();
        let mut faults = Faults::default();
        write(&outdir, &after, &mut faults).unwrap();
        let (ops, expected) = (faults.count, snapshot(&root));

        for n in 0..ops {
            let _ = fs::remove_dir_all(&root);
            let mut faults = Faults { fail_at: Some(n), ..Faults::default() };
            write(&outdir, &after, &mut faults).unwrap_err();
            assert!(!root.exists() || snapshot(&root).is_empty(), "step {n}: {:?}", snapshot(&root));

            let _ = fs::remove_dir_all(&root);
            let mut faults = Faults { fail_at: Some(n), crash: true, ..Faults::default() };
            write(&outdir, &after, &mut faults).unwrap_err();
            write(&outdir, &after, &mut Faults::default()).unwrap_or_else(|e| panic!("step {n}: {e}"));
            assert!(snapshot(&root) == expected, "step {n}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_swapped_for_a_link_at_any_step_is_never_followed() {
        use std::os::unix::fs::symlink;

        let root = scratch("swap");
        let (outdir, outside) = (root.join("dist"), root.join("outside"));
        let (before, after) = scenario();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("c.yaml"), "c: 1\n").unwrap();
        fs::write(outside.join("a.yaml"), "a: 1\n").unwrap();
        initial_state(&outdir, &before);
        let initial = snapshot(&root);
        let ops = ops_count(&outdir, &snapshot(&outdir), &after);
        let outside_before = snapshot(&outside);

        for n in 0..ops {
            for (dir, target) in [("shop", "../outside"), ("db", "../outside")] {
                restore_snapshot(&root, &initial);
                let (outdir2, dir_path) = (outdir.clone(), outdir.join(dir));
                let swap = move || {
                    if dir_path.exists() {
                        fs::rename(&dir_path, outdir2.join(format!("{dir}-moved"))).unwrap();
                    }
                    symlink(target, &dir_path).unwrap();
                };
                let mut faults = Faults { hook: Some((n, Box::new(swap))), ..Faults::default() };
                let _ = write(&outdir, &after, &mut faults);
                assert!(snapshot(&outside) == outside_before, "step {n}, {dir}: written through the link");
            }
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_of_the_output_directory_swapped_for_a_link_is_never_followed() {
        use std::os::unix::fs::symlink;

        let root = scratch("swap-parent");
        let (outdir, outside) = (root.join("parent/dist"), root.join("outside"));
        let (before, after) = scenario();
        fs::create_dir_all(outside.join("dist/shop")).unwrap();
        fs::write(outside.join("dist/shop/c.yaml"), "c: 1\n").unwrap();
        initial_state(&outdir, &before);
        let initial = snapshot(&root);
        let ops = ops_count(&outdir, &snapshot(&outdir), &after);
        let outside_before = snapshot(&outside);

        for n in 0..ops {
            restore_snapshot(&root, &initial);
            let root2 = root.clone();
            let swap = move || {
                fs::rename(root2.join("parent"), root2.join("moved")).unwrap();
                symlink("outside", root2.join("parent")).unwrap();
            };
            let mut faults = Faults { hook: Some((n, Box::new(swap))), ..Faults::default() };
            // The directory opened at the start is the one written, wherever it now is.
            write(&outdir, &after, &mut faults).unwrap_or_else(|e| panic!("step {n}: {e}"));
            assert!(snapshot(&outside) == outside_before, "step {n}: written through the link");
            assert_eq!(fs::read_to_string(root.join("moved/dist/shop/a.yaml")).unwrap(), "a: 2\n", "step {n}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn index_round_trip_and_strict_parsing() {
        let mut index = Index::default();
        index.add("shop/a.yaml", sha256(b"a"));
        index.add("shop/.a.yaml.cdk8s-tmp", ANY);
        let text = index.render();
        assert_eq!(Index::parse(&text).unwrap().render(), text);

        let hash = sha256(b"a");
        for bad in [
            format!("{hash}  ../escape.yaml"),
            format!("{hash}  /etc/passwd"),
            format!("{hash}  shop//a.yaml"),
            format!("{hash}  shop/./a.yaml"),
            format!("{hash}  {GENERATED_FILES_INDEX}"),
            format!("{hash}  shop/.a.yaml.cdk8s-tmp"),
            format!("{hash}  .git/config"),
            format!("{hash}  src/main.rs"),
            format!("{hash}  a/b/c.yaml"),
            format!("{hash}  shop/a b.yaml"),
            format!("{hash}  shop\\a.yaml"),
            format!("{hash}  C:/a.yaml"),
            format!("{hash}  shop/notes.txt"),
            format!("{hash}  shop/.yaml"),
            format!("{hash}  shop/a%2.yaml"),
            format!("{hash}  shop/a%2f.yaml"),
            "*  shop/a.yaml".to_owned(),
            "*  .git/.config.cdk8s-tmp".to_owned(),
            format!("{}  shop/a.yaml", hash.to_uppercase()),
            format!("{hash} shop/a.yaml"),
            "shop/a.yaml".to_owned(),
        ] {
            let error = Index::parse(&format!("{INDEX_HEADER}\n{bad}\n")).err();
            assert!(error.as_deref().is_some_and(|e| e.contains("line 2 is malformed")), "{bad:?}: {error:?}");
        }
        assert!(Index::parse("shop/a.yaml\n").unwrap_err().contains("older version"));
        assert!(Index::parse("../a.yaml\n").unwrap_err().contains("not a cdk8s-rs index"));
    }

    #[test]
    fn generated_paths_follow_one_rule() {
        for good in [
            "manifests.yaml",
            "shop.yaml",
            "shop/config-map-%2E.%2Fx.yaml",
            "shop/config-map-...yaml",
            "Shop/ClusterRole.system_x.k8s.yaml",
        ] {
            assert!(is_generated_rel(good), "{good}");
            assert_eq!(manifest_rel(Path::new(good)).as_deref(), Some(good));
        }
        for bad in [
            "../a.yaml",
            "/a.yaml",
            "shop/.a.yaml",
            ".generated-files",
            "",
            "a/b/c.yaml",
            "shop/a.yml",
            "shop/a b.yaml",
            "C:/a.yaml",
            "shop\\a.yaml",
            "shop/a:b.yaml",
        ] {
            assert!(!is_generated_rel(bad), "{bad}");
            // On Windows, `\` separates components: this path is `shop/a.yaml`.
            if !(cfg!(windows) && bad == "shop\\a.yaml") {
                assert_eq!(manifest_rel(Path::new(bad)), None, "{bad}");
            }
        }
        assert!(!is_generated_rel(&format!("{}.yaml", "x".repeat(FILE_NAME_MAX))));
    }

    #[test]
    fn case_conflicts_cover_files_and_directories() {
        assert_eq!(
            case_conflicts(["a/Web.yaml", "a/web.yaml", "b/x.yaml"]),
            [("a/Web.yaml".into(), "a/web.yaml".into())]
        );
        assert_eq!(case_conflicts(["Shop/a.yaml", "shop/b.yaml"]), [("Shop".into(), "shop".into())]);
        assert_eq!(case_conflicts(["Web.yaml", "WEB.yaml", "web.yaml"]).len(), 2);
        assert!(case_conflicts(["shop/a.yaml", "shop/b.yaml", "Shop.yaml"]).is_empty(), "a file and a directory");
    }

    #[test]
    fn rel_problems_name_the_rule_broken() {
        assert_eq!(rel_problem(&[]), Some("is an empty path"));
        assert_eq!(
            rel_problem(&["a", "b", "c.yaml"]),
            Some("is more than two levels deep (<file>.yaml or <dir>/<file>.yaml)")
        );
        assert_eq!(rel_problem(&["a.yaml"]), None);
        assert_eq!(rel_problem(&["A_b", "C.d_E.k8s.yaml"]), None);
        assert_eq!(
            rel_problem(&[".yaml"]),
            Some("has a path component starting with '.' ('.', '..' or a hidden file)")
        );
        assert_eq!(
            rel_problem(&["x", ".yaml"]),
            Some("has a path component starting with '.' ('.', '..' or a hidden file)")
        );
        assert_eq!(rel_problem(&["a/b.yaml"]), Some("has a path separator inside a component"));
        assert_eq!(rel_problem(&["a.json"]), Some("does not name a <file>.yaml"));
    }

    #[test]
    fn the_writer_refuses_new_paths_differing_only_in_case() {
        // `App::synthesize` refuses them first; the writer does not rely on it.
        let outdir = scratch("case-new");
        let error = write(&outdir, &manifests(&[("a/Web.yaml", "x\n"), ("a/web.yaml", "y\n")]), &mut Faults::default())
            .unwrap_err();
        let Error::Output(problems) = error else { panic!("{error:?}") };
        assert_eq!(problems.len(), 1);
        assert!(Path::new(&problems[0].path).ends_with("a/web.yaml"), "{}", problems[0]);
        assert_eq!(
            problems[0].message,
            "differs only in case from a/Web.yaml, which a case-insensitive file system takes for the same entry"
        );
        assert!(!outdir.exists(), "nothing is created");
    }

    #[test]
    fn temporary_names() {
        assert_eq!(tmp_rel("shop/a.yaml"), "shop/.a.yaml.cdk8s-tmp");
        assert_eq!(tmp_rel("a.yaml"), ".a.yaml.cdk8s-tmp");
        assert_eq!(index_tmp_rel(), ".generated-files.cdk8s-tmp");
        assert!(is_tmp_rel("shop/.a.yaml.cdk8s-tmp"));
        assert!(is_tmp_rel(".a.yaml.cdk8s-tmp"));
        assert!(!is_tmp_rel("shop/a.yaml"));
        assert!(!is_tmp_rel(".generated-files.cdk8s-tmp"));
    }
}
