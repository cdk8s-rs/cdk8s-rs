//! `output::plan` and `Plan::apply`: each kind of difference, refused
//! entries and output directories, names read from the directory never
//! shown raw, nothing changed on disk by planning, and writing only what
//! the batch needs or nothing at all. Every plan is made through [`plan`],
//! which compares a snapshot of the whole temporary directory before and
//! after.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use cdk8s_crdgen::output::{self, DifferenceKind, Error, Plan};
use cdk8s_crdgen::{Batch, BatchOptions, Input, generate_batch};

const WIDGETS: &str = include_str!("fixtures/widgets.yaml");
const CON: &str = include_str!("fixtures/batch-inputs/console.yaml");
const KEYWORDS: &str = include_str!("fixtures/keywords.yaml");

/// widgets.example.com, widgetclasses.example.com, con.example.com (in
/// `_con.example.com/`) and keywords.example.com.
fn batch(registry: bool) -> Batch {
    let inputs =
        [Input::new("widgets.yaml", WIDGETS), Input::new("console.yaml", CON), Input::new("keywords.yaml", KEYWORDS)];
    generate_batch(&inputs, &BatchOptions::new().registry(registry)).unwrap()
}

/// The batch without keywords.example.com.
fn smaller(registry: bool) -> Batch {
    let inputs = [Input::new("widgets.yaml", WIDGETS), Input::new("console.yaml", CON)];
    generate_batch(&inputs, &BatchOptions::new().registry(registry)).unwrap()
}

/// A temporary directory, removed when the test ends. The output directory
/// is `crds/` in it.
struct Temp(PathBuf);

impl Temp {
    fn new(test: &str) -> Self {
        // Resolved, as `Paths` in the docs of `output` recommends: the
        // directory may be below a link, such as `/tmp` on macOS.
        let base = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let path = base.join(format!("output-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn crds(&self) -> PathBuf {
        self.0.join("crds")
    }

    /// `crds/` holding exactly the files of `batch`.
    fn written(test: &str, batch: &Batch) -> Self {
        let temp = Self::new(test);
        for file in batch.files() {
            let path = temp.crds().join(file.path());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file.contents()).unwrap();
        }
        temp
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.crds().join(rel)
    }

    fn write(&self, rel: &str, contents: impl AsRef<[u8]>) {
        fs::write(self.path(rel), contents).unwrap();
    }

    fn mkdir(&self, rel: &str) {
        fs::create_dir_all(self.path(rel)).unwrap();
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Everything about an entry that planning must not change: type, size,
/// contents, link target, permissions, modification and change times.
#[derive(Debug, PartialEq, Eq)]
struct Entry {
    file_type: String,
    len: u64,
    contents: Option<Vec<u8>>,
    target: Option<PathBuf>,
    permissions: fs::Permissions,
    modified: std::time::SystemTime,
    changed: Option<(i64, i64)>,
}

fn snapshot(dir: &Path, found: &mut BTreeMap<OsString, Entry>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        #[cfg(unix)]
        let changed = {
            use std::os::unix::fs::MetadataExt;
            Some((meta.ctime(), meta.ctime_nsec()))
        };
        #[cfg(not(unix))]
        let changed = None;
        let file_type = meta.file_type();
        found.insert(
            path.clone().into_os_string(),
            Entry {
                file_type: format!("{file_type:?}"),
                len: meta.len(),
                contents: file_type.is_file().then(|| fs::read(&path).unwrap()),
                target: file_type.is_symlink().then(|| fs::read_link(&path).unwrap()),
                permissions: meta.permissions(),
                modified: meta.modified().unwrap(),
                changed,
            },
        );
        if file_type.is_dir() {
            snapshot(&path, found);
        }
    }
}

fn tree(temp: &Temp) -> BTreeMap<OsString, Entry> {
    let mut found = BTreeMap::new();
    snapshot(&temp.0, &mut found);
    found
}

/// `output::plan` of `temp`'s `crds/` (or `dir`), asserting that nothing in
/// the temporary directory changed, whatever the result, and that the
/// manual removal proposed for each stale entry is safe.
fn plan_in<'b>(temp: &Temp, dir: &Path, batch: &'b Batch) -> Result<Plan<'b>, Error> {
    let before = tree(temp);
    let plan = output::plan(batch, dir);
    assert!(tree(temp) == before, "planning changed the directory");
    if let Ok(plan) = &plan {
        manual_removal_is_safe(dir, plan);
    }
    plan
}

/// The manual removal proposed for each stale entry removes what was
/// observed and nothing else, never recursively: an empty directory, or a
/// regular file with the header, `kinds.rs` at the root or the only entry
/// of its directory, `mod.rs`, and then that directory. cdk8s-crdgen never
/// removes them itself; this checks the commands it proposes.
fn manual_removal_is_safe(dir: &Path, plan: &Plan<'_>) {
    for difference in plan.differences() {
        let Some(commands) = difference.manual_removal() else {
            assert_ne!(difference.kind(), DifferenceKind::Stale, "{difference}");
            continue;
        };
        assert_eq!(difference.kind(), DifferenceKind::Stale, "{difference}");
        assert!(
            commands.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-_/ &".contains(&b)),
            "{commands}"
        );
        let path = difference.path().unwrap_or_else(|| panic!("{difference}"));
        assert!(!path.starts_with('-') && !path.contains("..") && !path.contains("//"), "{difference}");
        let full = dir.join(path);
        let meta = fs::symlink_metadata(&full).unwrap();
        if difference.is_dir() {
            assert!(meta.is_dir() && fs::read_dir(&full).unwrap().next().is_none(), "{difference}");
            assert_eq!(commands, format!("rmdir {path}"));
            continue;
        }
        assert!(meta.is_file(), "{difference}");
        assert!(fs::read(&full).unwrap().starts_with(b"// @generated by cdk8s-crdgen "), "{difference}");
        match path.split_once('/') {
            None => {
                assert_eq!(path, "kinds.rs", "{difference}");
                assert_eq!(commands, "rm kinds.rs");
            }
            Some((parent, "mod.rs")) => {
                assert!(fs::symlink_metadata(dir.join(parent)).unwrap().is_dir(), "{difference}");
                let entries: Vec<_> = fs::read_dir(dir.join(parent)).unwrap().map(|e| e.unwrap().file_name()).collect();
                assert_eq!(entries, ["mod.rs"], "{difference}");
                assert_eq!(commands, format!("rm {path} && rmdir {parent}"));
            }
            Some(_) => panic!("{difference}"),
        }
    }
}

fn plan<'b>(temp: &Temp, batch: &'b Batch) -> Plan<'b> {
    plan_in(temp, &temp.crds(), batch).unwrap_or_else(|e| panic!("{e}"))
}

fn report(plan: &Plan<'_>) -> Vec<String> {
    plan.differences().iter().map(ToString::to_string).collect()
}

const MISSING: &str = ": missing";
const MODIFIED: &str = ": modified";
const STALE: &str = ": stale: not in this batch, and starts with the header of cdk8s-crdgen's files";
const STALE_DIR: &str = ": stale: not in this batch, and empty";
const UNEXPECTED: &str = ": unexpected: neither a file of this batch nor stale";

fn lines(expected: &[(&str, &str)]) -> Vec<String> {
    expected.iter().map(|(path, kind)| format!("{path}{kind}")).collect()
}

#[test]
fn an_exact_copy_is_up_to_date() {
    for registry in [false, true] {
        let batch = batch(registry);
        let temp = Temp::written(&format!("exact-{registry}"), &batch);
        let plan = plan(&temp, &batch);
        assert!(plan.is_up_to_date(), "{plan:?}");
        assert_eq!(plan.differences(), []);
        // Positive control: the same directory is not up to date with
        // another batch.
        assert!(!self::plan(&temp, &smaller(registry)).is_up_to_date());
    }
    // Positive control: the snapshot sees a file rewritten with its own bytes.
    let batch = batch(false);
    let temp = Temp::written("snapshot", &batch);
    let before = tree(&temp);
    std::thread::sleep(std::time::Duration::from_millis(20));
    temp.write("mod.rs", batch.index().contents());
    assert!(tree(&temp) != before);
}

#[test]
fn every_file_is_missing_from_a_missing_directory() {
    let temp = Temp::new("missing-dir");
    let batch = batch(true);
    for dir in [temp.crds(), temp.0.join("a/b/crds")] {
        let plan = plan_in(&temp, &dir, &batch).unwrap();
        assert_eq!(
            report(&plan),
            lines(&[
                ("_con.example.com/mod.rs", MISSING),
                ("keywords.example.com/mod.rs", MISSING),
                ("kinds.rs", MISSING),
                ("mod.rs", MISSING),
                ("widgetclasses.example.com/mod.rs", MISSING),
                ("widgets.example.com/mod.rs", MISSING),
            ])
        );
        let first = &plan.differences()[0];
        assert_eq!(first.kind(), DifferenceKind::Missing);
        assert_eq!(first.path(), Some("_con.example.com/mod.rs"));
        assert!(!first.is_dir());
    }
    assert!(!temp.0.join("a").exists() && !temp.crds().exists());
}

/// An empty path is refused, not planned as the current directory.
#[test]
fn an_empty_path_is_refused() {
    let batch = batch(true);
    match output::plan(&batch, Path::new("")) {
        Err(Error::Io { path, source }) => {
            assert_eq!(path, Path::new(""));
            assert_eq!(source.kind(), std::io::ErrorKind::InvalidInput);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn missing_files_and_directories() {
    let batch = batch(true);
    let temp = Temp::written("missing", &batch);
    fs::remove_file(temp.path("kinds.rs")).unwrap();
    fs::remove_file(temp.path("_con.example.com/mod.rs")).unwrap();
    fs::remove_dir_all(temp.path("widgets.example.com")).unwrap();
    assert_eq!(
        report(&plan(&temp, &batch)),
        lines(&[("_con.example.com/mod.rs", MISSING), ("kinds.rs", MISSING), ("widgets.example.com/mod.rs", MISSING)])
    );
}

#[test]
fn modified_files() {
    let batch = batch(true);
    let index = batch.index().contents().to_owned();
    let module = batch.files().find(|f| f.path() == "widgets.example.com/mod.rs").unwrap().contents().to_owned();
    let last = module.len() - 2;
    for (case, contents) in [
        ("one byte, same length", format!("{}X{}", &module[..last], &module[last + 1..]).into_bytes()),
        ("one byte more", format!("{module} ").into_bytes()),
        ("much longer", module.repeat(3).into_bytes()),
        ("truncated", module.as_bytes()[..last].to_vec()),
        ("empty", Vec::new()),
        ("not UTF-8", [&module.as_bytes()[..last], b"\xff"].concat()),
    ] {
        let temp = Temp::written(&format!("modified-{}", case.replace(' ', "-")), &batch);
        temp.write("widgets.example.com/mod.rs", &contents);
        temp.write("mod.rs", format!("{index}\n"));
        assert_eq!(
            report(&plan(&temp, &batch)),
            lines(&[("mod.rs", MODIFIED), ("widgets.example.com/mod.rs", MODIFIED)]),
            "{case}"
        );
    }
}

#[test]
fn files_generated_for_another_batch_are_stale() {
    let temp = Temp::written("stale", &batch(true));
    // A CRD no longer in the batch, the registry no longer asked for, a
    // device-name directory, and an empty CRD directory.
    let smaller = generate_batch(&[Input::new("widgets.yaml", WIDGETS)], &BatchOptions::new()).unwrap();
    temp.mkdir("old.example.com");
    assert_eq!(
        report(&plan(&temp, &smaller)),
        lines(&[
            ("_con.example.com/mod.rs", STALE),
            ("keywords.example.com/mod.rs", STALE),
            ("kinds.rs", STALE),
            ("mod.rs", MODIFIED),
            ("old.example.com/", STALE_DIR),
        ])
    );
    let planned = plan(&temp, &smaller);
    let empty = planned.differences().last().unwrap();
    assert_eq!((empty.kind(), empty.path(), empty.is_dir()), (DifferenceKind::Stale, Some("old.example.com"), true));

    // A header of another version, or another source, is still generated.
    temp.write(
        "keywords.example.com/mod.rs",
        "// @generated by cdk8s-crdgen 9.9.9 from elsewhere.yaml. DO NOT EDIT.\n",
    );
    temp.write("kinds.rs", "// @generated by cdk8s-crdgen ");
    // Without the header, a module does not make its directory generated,
    // and `kinds.rs` is not a generated file.
    temp.write("_con.example.com/mod.rs", "// generated by cdk8s-crdgen 0.1.0");
    temp.mkdir("new.example.com");
    temp.write("new.example.com/mod.rs", " // @generated by cdk8s-crdgen 0.1.0");
    assert_eq!(
        report(&plan(&temp, &smaller)),
        lines(&[
            ("_con.example.com/", UNEXPECTED),
            ("keywords.example.com/mod.rs", STALE),
            ("kinds.rs", STALE),
            ("mod.rs", MODIFIED),
            ("new.example.com/", UNEXPECTED),
            ("old.example.com/", STALE_DIR),
        ])
    );
    temp.write("kinds.rs", "// @generated by cdk8s-crdgen");
    assert!(report(&plan(&temp, &smaller)).contains(&format!("kinds.rs{UNEXPECTED}")));
}

/// Directories with CRD names that are not in the batch: stale only with
/// exactly the generated structure. Many unusual names are CRD names.
#[test]
fn a_directory_not_in_the_batch_is_stale_only_with_the_generated_structure() {
    let batch = smaller(false);
    let header = "// @generated by cdk8s-crdgen 0.1.0 from old.yaml. DO NOT EDIT.\n";
    let temp = Temp::written("structure", &batch);
    let dirs = ["_nul.example.com", "foo.tar.gz", "kinds.rs.bak", "mod.rs.old", "old.example.com"];
    // (case, entries: name and contents, `None` for a directory, expected)
    type Case<'a> = (&'a str, &'a [(&'a str, Option<&'a str>)], &'a str);
    let cases: [Case<'_>; 11] = [
        ("module alone", &[("mod.rs", Some(header))], "/mod.rs: stale: not in this batch, and starts with"),
        ("empty", &[], "/: stale: not in this batch, and empty"),
        ("module and a file", &[("mod.rs", Some(header)), (".DS_Store", Some(""))], "/: unexpected"),
        ("module and a generated file", &[("mod.rs", Some(header)), ("kinds.rs", Some(header))], "/: unexpected"),
        ("module and a directory", &[("mod.rs", Some(header)), ("v1", None)], "/: unexpected"),
        (
            "module and a nested one",
            &[("mod.rs", Some(header)), ("v1", None), ("v1/mod.rs", Some(header))],
            "/: unexpected",
        ),
        ("an empty directory", &[("sub", None)], "/: unexpected"),
        ("module without header", &[("mod.rs", Some("pub mod v1;\n"))], "/: unexpected"),
        ("module in another case", &[("MOD.RS", Some(header))], "/: unexpected"),
        ("module as a directory", &[("mod.rs", None)], "/: unexpected"),
        ("another file", &[("lib.rs", Some(header))], "/: unexpected"),
    ];
    for (case, entries, expected) in cases {
        for dir in dirs {
            temp.mkdir(dir);
            for (name, contents) in entries {
                match contents {
                    Some(contents) => temp.write(&format!("{dir}/{name}"), contents),
                    None => temp.mkdir(&format!("{dir}/{name}")),
                }
            }
        }
        let found = report(&plan(&temp, &batch));
        let wanted: Vec<String> = dirs.iter().map(|dir| format!("{dir}{expected}")).collect();
        assert_eq!(found.len(), dirs.len(), "{case}: {found:?}");
        for (line, wanted) in found.iter().zip(&wanted) {
            assert!(line.starts_with(wanted.as_str()), "{case}: {line}, expected {wanted}");
        }
        for dir in dirs {
            fs::remove_dir_all(temp.path(dir)).unwrap();
        }
    }
    // Positive control: the directories were planned, and are gone.
    assert!(plan(&temp, &batch).is_up_to_date());
}

/// Runs the commands of [`Difference::manual_removal`] in `dir`, as a shell
/// would: `rm` removes a file, `rmdir` an empty directory, and `&&` stops
/// at the first failure.
fn remove_by_hand(dir: &Path, commands: &str) -> std::io::Result<()> {
    for command in commands.split(" && ") {
        match command.split_once(' ').unwrap() {
            ("rm", path) => fs::remove_file(dir.join(path))?,
            ("rmdir", path) => fs::remove_dir(dir.join(path))?,
            _ => panic!("{command}"),
        }
    }
    Ok(())
}

/// What the user is asked to do with stale entries, which cdk8s-crdgen
/// never removes: remove files one by one, and then the directories left
/// empty, never recursively. Every other entry stays as it was, and keeps
/// refusing the write.
#[test]
fn the_manual_removal_of_stale_entries_needs_no_recursion() {
    let temp = Temp::written("removal", &batch(true));
    let smaller = smaller(false);
    temp.mkdir("empty.example.com");
    temp.mkdir("kept.example.com");
    temp.write("kept.example.com/mod.rs", "// @generated by cdk8s-crdgen 0.1.0");
    temp.write("kept.example.com/notes.md", "mine");
    temp.write("notes.txt", "mine");
    let plan = plan(&temp, &smaller);
    let commands: Vec<String> = plan.differences().iter().filter_map(|d| d.manual_removal()).collect();
    assert_eq!(
        commands,
        ["rmdir empty.example.com", "rm keywords.example.com/mod.rs && rmdir keywords.example.com", "rm kinds.rs"]
    );
    let before = tree(&temp);
    assert!(matches!(plan.apply(), Err(Error::Blocked { stale: 3, unexpected: 2, refused: 0, .. })));
    assert!(tree(&temp) == before, "a refused write changed the directory");
    for commands in &commands {
        remove_by_hand(&temp.crds(), commands).unwrap();
    }
    let plan = self::plan(&temp, &smaller);
    assert_eq!(
        report(&plan),
        lines(&[("kept.example.com/", UNEXPECTED), ("mod.rs", MODIFIED), ("\"notes.txt\"", UNEXPECTED)])
    );
    assert_eq!(fs::read_to_string(temp.path("kept.example.com/notes.md")).unwrap(), "mine");
    assert!(matches!(plan.apply(), Err(Error::Blocked { stale: 0, unexpected: 2, refused: 0, .. })));

    // A directory that gained an entry since: `rmdir` fails, and the entry
    // stays.
    let temp = Temp::written("removal-late", &batch(true));
    let plan = self::plan(&temp, &smaller);
    let commands = plan.differences()[0].manual_removal().unwrap();
    assert_eq!(commands, "rm keywords.example.com/mod.rs && rmdir keywords.example.com");
    temp.write("keywords.example.com/notes.md", "mine");
    remove_by_hand(&temp.crds(), &commands).unwrap_err();
    assert_eq!(fs::read_to_string(temp.path("keywords.example.com/notes.md")).unwrap(), "mine");
}

#[test]
fn anything_else_is_unexpected() {
    let batch = batch(false);
    let temp = Temp::written("unexpected", &batch);
    temp.write("notes.txt", "secret notes");
    temp.write(".DS_Store", "");
    temp.write("lib.rs", "");
    // A CRD directory prefixed when it should not be, or not prefixed when
    // it should: not walked. Names in another case: see
    // `names_in_another_case_are_unexpected`.
    temp.mkdir("_widgets.example.com");
    temp.mkdir("con.example.com");
    // Other directories, not walked.
    temp.mkdir("src/deeper");
    temp.mkdir(".git");
    // In a CRD directory of the batch.
    temp.write("widgets.example.com/extra.rs", "");
    temp.mkdir("widgets.example.com/v1");
    // The registry, as a directory, and the batch's names with other types.
    temp.mkdir("kinds.rs");
    let unexpected = lines(&[
        ("\".DS_Store\"", UNEXPECTED),
        ("\".git\"/", UNEXPECTED),
        ("\"_widgets.example.com\"/", UNEXPECTED),
        ("\"con.example.com\"/", UNEXPECTED),
        ("kinds.rs/", UNEXPECTED),
        ("\"lib.rs\"", UNEXPECTED),
        ("\"notes.txt\"", UNEXPECTED),
        ("\"src\"/", UNEXPECTED),
        ("widgets.example.com/\"extra.rs\"", UNEXPECTED),
        ("widgets.example.com/\"v1\"/", UNEXPECTED),
    ]);
    let plan = plan(&temp, &batch);
    assert_eq!(report(&plan), unexpected);
    let notes = &plan.differences()[6];
    assert_eq!((notes.kind(), notes.path(), notes.is_dir()), (DifferenceKind::Unexpected, None, false));
    let registry = &plan.differences()[4];
    assert_eq!((registry.path(), registry.is_dir()), (Some("kinds.rs"), true));

    // A directory where a file of the batch goes, and a file where a CRD
    // directory goes: the entry in the way is reported, not the file.
    fs::remove_file(temp.path("mod.rs")).unwrap();
    temp.mkdir("mod.rs");
    temp.write("mod.rs/inside", "");
    fs::remove_dir_all(temp.path("keywords.example.com")).unwrap();
    temp.write("keywords.example.com", "");
    fs::remove_file(temp.path("_con.example.com/mod.rs")).unwrap();
    temp.mkdir("_con.example.com/mod.rs");
    let mut expected = unexpected;
    expected.extend(lines(&[
        ("_con.example.com/mod.rs/", UNEXPECTED),
        ("keywords.example.com", UNEXPECTED),
        ("mod.rs/", UNEXPECTED),
    ]));
    expected.sort();
    let mut found = report(&self::plan(&temp, &batch));
    found.sort();
    assert_eq!(found, expected);
}

/// The file system of `dir` finds a name whatever its case, as macOS and
/// Windows do by default: told by trying, not assumed.
fn is_case_insensitive(dir: &Path) -> bool {
    let probe = dir.join("case-probe");
    fs::write(&probe, "").unwrap();
    let found = fs::symlink_metadata(dir.join("CASE-PROBE")).is_ok();
    fs::remove_file(probe).unwrap();
    found
}

/// Names that differ from the batch's in case only: unexpected, and never
/// taken for the files of the batch, which are missing. On a
/// case-insensitive file system, writing `mod.rs` would replace `Mod.rs`:
/// writing is refused instead. This holds on every file system; where names
/// differing in case can coexist, they are also tested next to the batch's.
#[test]
fn names_in_another_case_are_unexpected() {
    let batch = batch(false);
    let temp = Temp::written("case", &batch);
    fs::rename(temp.path("mod.rs"), temp.path("Mod.rs")).unwrap();
    fs::rename(temp.path("widgets.example.com"), temp.path("Widgets.example.com")).unwrap();
    fs::rename(temp.path("widgetclasses.example.com/mod.rs"), temp.path("widgetclasses.example.com/MOD.RS")).unwrap();
    let plan = plan(&temp, &batch);
    assert_eq!(
        report(&plan),
        lines(&[
            ("\"Mod.rs\"", UNEXPECTED),
            ("\"Widgets.example.com\"/", UNEXPECTED),
            ("mod.rs", MISSING),
            ("widgetclasses.example.com/\"MOD.RS\"", UNEXPECTED),
            ("widgetclasses.example.com/mod.rs", MISSING),
            ("widgets.example.com/mod.rs", MISSING),
        ])
    );
    let before = tree(&temp);
    assert!(matches!(plan.apply(), Err(Error::Blocked { stale: 0, unexpected: 3, refused: 0, .. })));
    assert!(tree(&temp) == before, "a refused write changed the directory");

    if is_case_insensitive(&temp.0) {
        return;
    }
    // Next to the batch's files, where the file system lets them be.
    let temp = Temp::written("case-both", &batch);
    temp.mkdir("Widgets.example.com");
    temp.write("Widgets.example.com/mod.rs", "");
    temp.write("widgets.example.com/MOD.RS", "");
    temp.write("Mod.rs", "");
    assert_eq!(
        report(&self::plan(&temp, &batch)),
        lines(&[
            ("\"Mod.rs\"", UNEXPECTED),
            ("\"Widgets.example.com\"/", UNEXPECTED),
            ("widgets.example.com/\"MOD.RS\"", UNEXPECTED),
        ])
    );
}

/// Writes `batch` to `dir` and checks what a successful write promises:
/// planning again finds no difference, and each file holds exactly the
/// batch's bytes.
fn write(temp: &Temp, dir: &Path, batch: &Batch) {
    plan_in(temp, dir, batch).unwrap().apply().unwrap_or_else(|e| panic!("{e}"));
    assert!(plan_in(temp, dir, batch).unwrap().is_up_to_date());
    for file in batch.files() {
        assert_eq!(fs::read(dir.join(file.path())).unwrap(), file.contents().as_bytes(), "{}", file.path());
    }
}

/// `crds/` holding `batch` with every kind of write to do: the index and a
/// module modified, a module missing and a CRD directory missing.
fn needs_writes(test: &str, batch: &Batch) -> Temp {
    let temp = Temp::written(test, batch);
    temp.write("mod.rs", "// an older index\n");
    temp.write("widgets.example.com/mod.rs", "// an older module\n");
    fs::remove_file(temp.path("keywords.example.com/mod.rs")).unwrap();
    fs::remove_dir_all(temp.path("_con.example.com")).unwrap();
    fs::write(temp.0.join("beside"), "mine").unwrap();
    temp
}

#[test]
fn writing_creates_missing_files_and_replaces_modified_ones() {
    for registry in [false, true] {
        let batch = batch(registry);
        let temp = Temp::new(&format!("write-missing-{registry}"));
        write(&temp, &temp.0.join("a/b/crds"), &batch);
        write(&temp, &temp.crds(), &batch);

        let temp = needs_writes(&format!("write-{registry}"), &batch);
        if registry {
            fs::remove_file(temp.path("kinds.rs")).unwrap();
        }
        write(&temp, &temp.crds(), &batch);
        assert_eq!(fs::read_to_string(temp.0.join("beside")).unwrap(), "mine");

        // The files of a smaller batch: the new ones are added.
        let temp = Temp::written(&format!("write-grow-{registry}"), &smaller(false));
        write(&temp, &temp.crds(), &batch);
    }
}

#[test]
fn an_up_to_date_directory_is_not_written() {
    let batch = batch(true);
    let temp = Temp::written("write-nothing", &batch);
    let before = tree(&temp);
    std::thread::sleep(std::time::Duration::from_millis(20));
    plan(&temp, &batch).apply().unwrap();
    assert!(tree(&temp) == before, "an up-to-date directory was written");
}

const HEADER: &str = "// @generated by cdk8s-crdgen 0.1.0 from old.yaml. DO NOT EDIT.\n";

/// Each entry cdk8s-crdgen neither writes nor removes refuses the whole
/// write, before anything is written, whatever else the batch needs.
#[test]
fn writing_is_refused_before_anything_is_written() {
    let batch = batch(false);
    type Case = (&'static str, fn(&Temp), (usize, usize, usize));
    let cases: [Case; 9] = [
        ("stale registry", |t| t.write("kinds.rs", HEADER), (1, 0, 0)),
        (
            "stale module",
            |t| {
                t.mkdir("old.example.com");
                t.write("old.example.com/mod.rs", HEADER);
            },
            (1, 0, 0),
        ),
        ("empty CRD directory", |t| t.mkdir("old.example.com"), (1, 0, 0)),
        ("a file of the system", |t| t.write(".DS_Store", ""), (0, 1, 0)),
        ("a temporary file left behind", |t| t.write(".mod.rs.cdk8s-crdgen-tmp", "// an old"), (0, 1, 0)),
        (
            "a temporary file left behind in a CRD directory",
            |t| t.write("widgets.example.com/.mod.rs.cdk8s-crdgen-tmp", ""),
            (0, 1, 0),
        ),
        (
            "a directory where a file of the batch goes",
            |t| {
                fs::remove_file(t.path("widgetclasses.example.com/mod.rs")).unwrap();
                t.mkdir("widgetclasses.example.com/mod.rs");
            },
            (0, 1, 0),
        ),
        (
            "a CRD directory with more than its module",
            |t| {
                t.mkdir("old.example.com");
                t.write("old.example.com/mod.rs", HEADER);
                t.write("old.example.com/notes.md", "mine");
            },
            (0, 1, 0),
        ),
        (
            "all of them",
            |t| {
                t.write("kinds.rs", HEADER);
                t.mkdir("old.example.com");
                t.write(".DS_Store", "");
                t.write("widgets.example.com/notes.md", "mine");
            },
            (2, 2, 0),
        ),
    ];
    for (case, setup, (stale, unexpected, refused)) in cases {
        let temp = needs_writes(&format!("refused-{}", case.replace(' ', "-")), &batch);
        setup(&temp);
        let plan = plan(&temp, &batch);
        let before = tree(&temp);
        let error = plan.apply().unwrap_err();
        assert!(tree(&temp) == before, "{case}: a refused write changed the directory");
        match &error {
            Error::Blocked { path, stale: s, unexpected: u, refused: r } => {
                assert_eq!((path, (*s, *u, *r)), (&temp.crds(), (stale, unexpected, refused)), "{case}");
            }
            _ => panic!("{case}: {error:?}"),
        }
        assert_eq!(
            error.to_string(),
            format!(
                "{}: nothing written: {stale} stale, {unexpected} unexpected and {refused} refused entries; \
                 cdk8s-crdgen never removes or overwrites them",
                temp.crds().display()
            )
        );
    }
}

/// The directory planned again before the first write: any change since
/// planning refuses the whole write, and nothing is written.
#[test]
fn a_directory_changed_since_it_was_planned_is_not_written() {
    let batch = batch(true);
    type Case = (&'static str, fn(&Temp, &Batch));
    let cases: [Case; 9] = [
        ("an unexpected entry", |t, _| t.write(".DS_Store", "")),
        ("a stale entry", |t, _| t.mkdir("old.example.com")),
        ("a modified file modified again", |t, _| t.write("mod.rs", "// another older index\n")),
        ("a modified file rewritten with its bytes", |t, _| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            t.write("mod.rs", "// an older index\n");
        }),
        ("a modified file written with the batch's bytes", |t, b| t.write("mod.rs", b.index().contents())),
        ("a missing file written", |t, b| t.write("kinds.rs", b.registry().unwrap().contents())),
        ("a missing CRD directory made, empty", |t, _| t.mkdir("_con.example.com")),
        ("the output directory replaced by another one", |t, _| {
            fs::rename(t.crds(), t.0.join("moved")).unwrap();
            t.mkdir("");
        }),
        ("the output directory removed", |t, _| fs::rename(t.crds(), t.0.join("moved")).unwrap()),
    ];
    for (case, change) in cases {
        let temp = needs_writes(&format!("changed-{}", case.replace(' ', "-")), &batch);
        fs::remove_file(temp.path("kinds.rs")).unwrap();
        let plan = plan(&temp, &batch);
        change(&temp, &batch);
        let before = tree(&temp);
        let error = plan.apply().unwrap_err();
        assert!(tree(&temp) == before, "{case}: a refused write changed the directory");
        assert!(matches!(&error, Error::Changed { path } if *path == temp.crds()), "{case}: {error:?}");
        assert_eq!(error.to_string(), format!("{}: changed since it was planned", temp.crds().display()));
    }
}

#[test]
fn a_plan_another_write_applied_first_is_not_applied() {
    let batch = batch(true);
    let temp = needs_writes("applied-twice", &batch);
    let (first, second) = (plan(&temp, &batch), plan(&temp, &batch));
    second.apply().unwrap();
    let error = first.apply().unwrap_err();
    assert!(matches!(&error, Error::Changed { path } if *path == temp.crds()), "{error:?}");
    assert!(plan(&temp, &batch).is_up_to_date());
}

#[cfg(unix)]
mod unix {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::process::Command;

    use cdk8s_crdgen::output::Refusal;

    use super::*;

    /// The file system of `dir` takes names that are not UTF-8. Those that
    /// refuse them (APFS, HFS+) must say so with `EILSEQ`; any other failure
    /// fails the test.
    fn takes_names_not_utf8(dir: &Path) -> bool {
        let probe = dir.join(OsString::from_vec(b"probe-\xff".to_vec()));
        match fs::write(&probe, "") {
            Ok(()) => {
                fs::remove_file(probe).unwrap();
                true
            }
            Err(e) if e.raw_os_error() == Some(rustix::io::Errno::ILSEQ.raw_os_error()) => false,
            Err(e) => panic!("{e}"),
        }
    }

    const LINK: &str = ": refused, a symbolic link is never followed";
    const SPECIAL: &str = ": refused, neither a regular file nor a directory";

    fn fifo(path: &Path) {
        assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
    }

    /// Set in a child process run by [`rerun`]: the test it runs does only
    /// its child part, with the value as argument.
    const CHILD: &str = "CDK8S_CRDGEN_TEST_CHILD";

    /// Runs `test`, a test of this module, again alone in a child process,
    /// with [`CHILD`] set to `arg`, in `cwd`, and with `umask` if given: the
    /// working directory and the umask belong to the whole process, so they
    /// are never changed in this one, whose tests run in parallel. The child
    /// must run exactly that test, and pass.
    fn rerun(test: &str, arg: &OsStr, cwd: &Path, umask: Option<u32>) {
        // libtest's name for the test: its path without the crate's name.
        let name = format!("{}::{test}", module_path!().split_once("::").unwrap().1);
        let exe = std::env::current_exe().unwrap();
        let mut command = match umask {
            Some(umask) => {
                let mut sh = Command::new("sh");
                sh.arg("-c").arg(format!("umask {umask:03o} && exec \"$0\" \"$@\"")).arg(exe);
                sh
            }
            None => Command::new(exe),
        };
        let output =
            command.args(["--exact", &name, "--test-threads=1"]).env(CHILD, arg).current_dir(cwd).output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Makes a Unix socket at `path`, however long. Binding takes a path of
    /// at most 103 bytes on macOS and 107 on Linux, which the temporary
    /// directory alone can come near: the socket is bound by its name only,
    /// in a child process that runs in its directory.
    fn socket(path: &Path) {
        use std::os::unix::fs::FileTypeExt;

        rerun("sockets_are_made_however_long_their_path", path.file_name().unwrap(), path.parent().unwrap(), None);
        assert!(fs::symlink_metadata(path).unwrap().file_type().is_socket(), "{}", path.display());
    }

    #[test]
    fn sockets_are_made_however_long_their_path() {
        if let Some(name) = std::env::var_os(CHILD) {
            // The child, in the socket's directory. The listener is closed,
            // the socket stays.
            UnixListener::bind(name).unwrap();
            return;
        }
        let temp = Temp::new("socket");
        let dir = temp.0.join("d".repeat(120));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("socket");
        // Positive control: too long to bind directly, on any system.
        assert!(UnixListener::bind(&path).is_err());
        assert!(fs::symlink_metadata(&path).is_err());
        socket(&path);
    }

    #[test]
    fn links_and_special_files_are_refused() {
        let batch = batch(true);
        let temp = Temp::written("refused", &batch);
        let outside = temp.0.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("mod.rs"), batch.index().contents()).unwrap();

        // Links named as files of the batch, to an exact copy: refused, not
        // compared.
        fs::rename(temp.path("mod.rs"), outside.join("index")).unwrap();
        symlink(outside.join("index"), temp.path("mod.rs")).unwrap();
        fs::rename(temp.path("widgets.example.com"), outside.join("widgets")).unwrap();
        symlink(outside.join("widgets"), temp.path("widgets.example.com")).unwrap();
        fs::remove_file(temp.path("_con.example.com/mod.rs")).unwrap();
        symlink(outside.join("mod.rs"), temp.path("_con.example.com/mod.rs")).unwrap();
        // A stale CRD directory that is a link, a dangling link, a link to a
        // directory, a FIFO and a socket.
        symlink(&outside, temp.path("old.example.com")).unwrap();
        symlink(temp.0.join("nowhere"), temp.path("dangling")).unwrap();
        symlink(&outside, temp.path("keywords.example.com/sub")).unwrap();
        fifo(&temp.path("kinds.fifo"));
        fs::remove_file(temp.path("kinds.rs")).unwrap();
        fifo(&temp.path("kinds.rs"));
        fifo(&temp.path("widgetclasses.example.com/mod.rs.new"));
        socket(&temp.path("socket"));

        let plan = plan(&temp, &batch);
        assert_eq!(
            report(&plan),
            lines(&[
                ("_con.example.com/mod.rs", LINK),
                ("\"dangling\"", LINK),
                ("keywords.example.com/\"sub\"", LINK),
                ("\"kinds.fifo\"", SPECIAL),
                ("kinds.rs", SPECIAL),
                ("mod.rs", LINK),
                ("old.example.com", LINK),
                ("\"socket\"", SPECIAL),
                ("widgetclasses.example.com/\"mod.rs.new\"", SPECIAL),
                ("widgets.example.com", LINK),
            ])
        );
        let kinds: Vec<DifferenceKind> = plan.differences().iter().map(|d| d.kind()).collect();
        assert_eq!(kinds[0], DifferenceKind::Refused(Refusal::Link));
        assert_eq!(kinds[4], DifferenceKind::Refused(Refusal::Special));
        assert_eq!(plan.differences()[4].path(), Some("kinds.rs"));
        assert!(!plan.is_up_to_date());
    }

    #[test]
    fn an_output_directory_behind_a_link_is_refused() {
        let batch = batch(true);
        let temp = Temp::written("refused-dir", &batch);
        fs::create_dir(temp.0.join("real")).unwrap();
        symlink(temp.crds(), temp.0.join("link")).unwrap();
        symlink(temp.0.join("real"), temp.0.join("parent")).unwrap();
        fs::write(temp.0.join("file"), "").unwrap();
        fifo(&temp.0.join("fifo"));
        for (dir, failed, link) in [
            ("link", "link", true),
            ("parent/crds", "parent", true),
            ("link/widgets.example.com", "link", true),
            ("file", "file", false),
            ("file/crds", "file", false),
            ("fifo", "fifo", false),
            ("crds/mod.rs", "crds/mod.rs", false),
        ] {
            let error = plan_in(&temp, &temp.0.join(dir), &batch).unwrap_err();
            let path = temp.0.join(failed);
            match (&error, link) {
                (Error::Link { path: found }, true) | (Error::NotADirectory { path: found }, false) => {
                    assert_eq!(found, &path, "{dir}");
                }
                _ => panic!("{dir}: {error:?}"),
            }
            let reason =
                if link { "is a symbolic link; cdk8s-crdgen never follows links" } else { "is not a directory" };
            assert_eq!(error.to_string(), format!("{}: {reason}", path.display()));
        }
        // Positive control: the directory itself is planned.
        assert!(plan_in(&temp, &temp.crds(), &batch).unwrap().is_up_to_date());
    }

    /// A system link above a trusted directory, as macOS's `/tmp` →
    /// `/private/tmp`: refused through the link, planned through the
    /// resolved path of the trusted directory, and the links below it are
    /// still refused.
    #[test]
    fn a_trusted_directory_behind_a_system_link_is_planned_through_its_resolved_path() {
        let batch = batch(false);
        let temp = Temp::written("system-link", &batch);
        let tmp = temp.0.join("tmp");
        symlink(&temp.0, &tmp).unwrap();
        let error = plan_in(&temp, &tmp.join("crds"), &batch).unwrap_err();
        assert!(matches!(&error, Error::Link { path } if *path == tmp), "{error:?}");

        // The documented way: resolve the trusted directory only.
        let resolved = fs::canonicalize(&tmp).unwrap();
        assert_eq!(resolved, fs::canonicalize(&temp.0).unwrap());
        assert!(plan_in(&temp, &resolved.join("crds"), &batch).unwrap().is_up_to_date());

        // Below it, a link is still refused...
        let other = temp.0.join("other");
        fs::rename(temp.crds(), &other).unwrap();
        symlink(&other, temp.crds()).unwrap();
        let error = plan_in(&temp, &resolved.join("crds"), &batch).unwrap_err();
        assert!(matches!(&error, Error::Link { path } if *path == resolved.join("crds")), "{error:?}");
        // ...which resolving the whole path would have followed.
        assert_eq!(fs::canonicalize(tmp.join("crds")).unwrap(), fs::canonicalize(&other).unwrap());
    }

    /// Names that are not UTF-8, or hold what an escape looks like: each
    /// is shown differently, in `Display` and `Debug`.
    #[test]
    fn distinct_names_are_shown_distinctly() {
        let batch = batch(false);
        let temp = Temp::written("distinct", &batch);
        let takes_names_not_utf8 = takes_names_not_utf8(&temp.crds());
        let names: [&[u8]; 12] = [
            b"\xff",
            b"\xfe",
            b"\xff\xfe",
            b"\xfe\xff",
            b"\xc3",
            b"\xc3\x28",
            b"\xc0\xaf",
            b"\xed\xa0\x80",
            b"\\xff",
            b"\xef\xbf\xbd",
            b"\\u{fffd}",
            b"a\x80b",
        ];
        let names: Vec<&[u8]> =
            names.into_iter().filter(|name| takes_names_not_utf8 || std::str::from_utf8(name).is_ok()).collect();
        for name in &names {
            fs::write(temp.path("").join(OsString::from_vec(name.to_vec())), "").unwrap();
        }
        let plan = plan(&temp, &batch);
        let displayed = report(&plan);
        let debugged: Vec<String> = plan.differences().iter().map(|d| format!("{d:?}")).collect();
        let mut expected: Vec<String> = [
            "\"\\\\u{fffd}\"", // the text `\u{fffd}`
            "\"\\\\xff\"",     // the text `\xff`
            "\"a\\x80b\"",
            "\"\\xc0\\xaf\"",
            "\"\\xc3\"",
            "\"\\xc3(\"",
            "\"\\xed\\xa0\\x80\"",
            "\"\u{fffd}\"", // U+FFFD itself, valid UTF-8
            "\"\\xfe\"",
            "\"\\xfe\\xff\"",
            "\"\\xff\"",
            "\"\\xff\\xfe\"",
        ]
        .map(|name| format!("{name}{UNEXPECTED}"))
        .to_vec();
        if !takes_names_not_utf8 {
            // Only the names that are UTF-8: no `\x` escape.
            expected.retain(|line| !line.starts_with("\"\\x") && !line.starts_with("\"a\\x"));
        }
        assert_eq!(displayed, expected);
        for shown in [&displayed, &debugged] {
            let distinct: std::collections::BTreeSet<&String> = shown.iter().collect();
            assert_eq!(distinct.len(), names.len(), "{shown:?}");
        }
        if takes_names_not_utf8 {
            assert_eq!(debugged[2], "Difference { kind: Unexpected, path: \"\\\"a\\\\x80b\\\"\" }");
        }
        assert!(plan.differences().iter().all(|d| d.path().is_none()));
    }

    #[test]
    fn names_read_from_the_directory_are_never_shown_raw() {
        let batch = batch(false);
        let temp = Temp::written("hostile", &batch);
        let long = format!("MARKER{}", "x".repeat(240));
        let takes_names_not_utf8 = takes_names_not_utf8(&temp.crds());
        for name in [
            b"MARKER\nline".to_vec(),
            b"MARKER\x1b[31mred".to_vec(),
            b"MARKER\"quote\\".to_vec(),
            b"MARKER\xff\xfe".to_vec(),
            long.clone().into_bytes(),
        ] {
            if !takes_names_not_utf8 && std::str::from_utf8(&name).is_err() {
                continue;
            }
            fs::write(temp.path("").join(OsString::from_vec(name)), "MARKER-CONTENT").unwrap();
        }
        temp.write("widgets.example.com/mod.rs", "MARKER-CONTENT");
        temp.mkdir("widgets.example.com/MARKER\u{202e}dir");
        let plan = plan(&temp, &batch);
        let shown = [report(&plan).join(" | "), format!("{plan:?}"), format!("{plan:#?}")];
        for text in &shown {
            for raw in ["MARKER\nline", "\x1b", "\u{202e}", "\u{fffd}", "MARKER-CONTENT", "\"quote\\\""] {
                assert!(!text.contains(raw), "{raw:?} in {text}");
            }
        }
        let long_line = format!("\"{long}\": unexpected: neither a file of this batch nor stale");
        let mut expected = vec![
            "\"MARKER\\nline\": unexpected: neither a file of this batch nor stale",
            "\"MARKER\\u{1b}[31mred\": unexpected: neither a file of this batch nor stale",
            "\"MARKER\\\"quote\\\\\": unexpected: neither a file of this batch nor stale",
            long_line.as_str(),
            "\"MARKER\\xff\\xfe\": unexpected: neither a file of this batch nor stale",
            "widgets.example.com/\"MARKER\\u{202e}dir\"/: unexpected: neither a file of this batch nor stale",
            "widgets.example.com/mod.rs: modified",
        ];
        if !takes_names_not_utf8 {
            expected.retain(|line| !line.contains("\\xff"));
        }
        assert_eq!(report(&plan), expected);
        // Positive control: the names are there, escaped.
        assert!(
            shown[1].contains("MARKER\\\\nline") && shown[1].contains("widgets.example.com/mod.rs"),
            "{}",
            shown[1]
        );
    }

    #[test]
    fn writing_is_refused_by_links_and_special_files() {
        let batch = batch(false);
        type Case = (&'static str, fn(&Temp), (usize, usize, usize));
        let cases: [Case; 5] = [
            ("a link named as a file of the batch", |t| symlink("../beside", t.path("kinds.rs")).unwrap(), (0, 0, 1)),
            (
                "a link in place of a file of the batch",
                |t| {
                    fs::remove_file(t.path("widgetclasses.example.com/mod.rs")).unwrap();
                    symlink("../../beside", t.path("widgetclasses.example.com/mod.rs")).unwrap();
                },
                (0, 0, 1),
            ),
            ("a dangling link", |t| symlink("nowhere", t.path("old.example.com")).unwrap(), (0, 0, 1)),
            ("a FIFO", |t| fifo(&t.path("kinds.rs")), (0, 0, 1)),
            ("a socket", |t| socket(&t.path("socket")), (0, 0, 1)),
        ];
        for (case, setup, (stale, unexpected, refused)) in cases {
            let temp = needs_writes(&format!("refused-unix-{}", case.replace(' ', "-")), &batch);
            setup(&temp);
            let plan = plan(&temp, &batch);
            let before = tree(&temp);
            let error = plan.apply().unwrap_err();
            assert!(tree(&temp) == before, "{case}: a refused write changed the directory");
            assert!(
                matches!(error, Error::Blocked { stale: s, unexpected: u, refused: r, .. } if (s, u, r) == (stale, unexpected, refused)),
                "{case}: {error:?}"
            );
            assert_eq!(fs::read_to_string(temp.0.join("beside")).unwrap(), "mine");
        }
    }

    /// Links made between planning and writing: never followed, never
    /// replaced, and nothing written.
    #[test]
    fn writing_never_follows_a_link_made_after_planning() {
        let batch = batch(true);
        type Case = (&'static str, fn(&Temp));
        let cases: [Case; 3] = [
            ("a modified file", |t| {
                fs::remove_file(t.path("mod.rs")).unwrap();
                symlink("../beside", t.path("mod.rs")).unwrap();
            }),
            ("a CRD directory of the batch", |t| {
                fs::rename(t.path("widgets.example.com"), t.0.join("outside")).unwrap();
                symlink("../outside", t.path("widgets.example.com")).unwrap();
            }),
            ("a missing CRD directory", |t| {
                fs::create_dir(t.0.join("outside")).unwrap();
                symlink("../outside", t.path("_con.example.com")).unwrap();
            }),
        ];
        for (case, change) in cases {
            let temp = needs_writes(&format!("link-after-{}", case.replace(' ', "-")), &batch);
            let plan = plan(&temp, &batch);
            change(&temp);
            let before = tree(&temp);
            let error = plan.apply().unwrap_err();
            assert!(tree(&temp) == before, "{case}: changed");
            assert!(matches!(&error, Error::Changed { path } if *path == temp.crds()), "{case}: {error:?}");
        }

        // The output directory itself, replaced by a link: refused when its
        // path is opened again.
        let temp = needs_writes("link-after-root", &batch);
        let plan = plan(&temp, &batch);
        fs::rename(temp.crds(), temp.0.join("outside")).unwrap();
        symlink("outside", temp.crds()).unwrap();
        let before = tree(&temp);
        let error = plan.apply().unwrap_err();
        assert!(tree(&temp) == before);
        assert!(matches!(&error, Error::Link { path } if *path == temp.crds()), "{error:?}");
    }

    /// A modified file that is a hard link to a file outside: the entry is
    /// replaced, and the file outside keeps its bytes.
    #[test]
    fn a_hard_link_to_a_file_outside_is_replaced_not_written_through() {
        let batch = batch(false);
        let temp = needs_writes("hard-link", &batch);
        fs::remove_file(temp.path("mod.rs")).unwrap();
        fs::hard_link(temp.0.join("beside"), temp.path("mod.rs")).unwrap();
        assert_eq!(report(&plan(&temp, &batch)).iter().filter(|l| l.as_str() == "mod.rs: modified").count(), 1);
        write(&temp, &temp.crds(), &batch);
        assert_eq!(fs::read_to_string(temp.0.join("beside")).unwrap(), "mine");
    }

    /// Writers racing on one directory: each write succeeds, or is refused
    /// because another one changed the directory. No file is ever partly
    /// written, nothing is removed, and no temporary file is left.
    #[test]
    fn concurrent_writes_never_leave_a_partial_file_or_remove_anything() {
        let batch = batch(true);
        let temp = needs_writes("concurrent", &batch);
        fs::remove_file(temp.path("kinds.rs")).unwrap();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..20 {
                        let Ok(plan) = output::plan(&batch, &temp.crds()) else { continue };
                        match plan.apply() {
                            Ok(()) | Err(Error::Changed { .. }) => {}
                            Err(Error::Blocked { stale: 0, refused: 0, .. }) => {}
                            Err(error) => panic!("{error:?}"),
                        }
                    }
                });
            }
        });
        let report = report(&plan(&temp, &batch));
        assert!(report.iter().all(|line| line.ends_with(MISSING) || line.ends_with(MODIFIED)), "{report:?}");
        write(&temp, &temp.crds(), &batch);
        let mut names: Vec<String> = tree(&temp).keys().map(|p| p.to_string_lossy().into_owned()).collect();
        names.retain(|name| name.ends_with(".cdk8s-crdgen-tmp"));
        assert!(names.is_empty(), "{names:?}");
        assert_eq!(fs::read_to_string(temp.0.join("beside")).unwrap(), "mine");
    }

    /// Errors show the output directory and the batch's paths, never a name
    /// read from the directory nor the contents of a file.
    #[test]
    fn errors_never_show_what_was_read_from_the_directory() {
        let batch = batch(true);
        let temp = needs_writes("error-markers", &batch);
        temp.write("mod.rs", "MARKER-CONTENT");
        // Not UTF-8 where the file system takes such names.
        let name = if takes_names_not_utf8(&temp.crds()) { b"MARKER\n\xff".to_vec() } else { b"MARKER\n".to_vec() };
        let unexpected = temp.path("").join(OsString::from_vec(name));
        fs::write(&unexpected, "MARKER-CONTENT").unwrap();
        let blocked = plan(&temp, &batch).apply().unwrap_err();
        fs::remove_file(&unexpected).unwrap();
        let plan = plan(&temp, &batch);
        temp.write("mod.rs", "MARKER-OTHER-CONTENT");
        let changed = plan.apply().unwrap_err();
        for error in [&blocked, &changed] {
            for shown in [error.to_string(), format!("{error:?}"), format!("{error:#?}")] {
                assert!(!shown.contains("MARKER"), "{shown}");
                // Positive control: the output directory is there.
                assert!(shown.contains("error-markers"), "{shown}");
            }
        }
        assert!(matches!(blocked, Error::Blocked { unexpected: 1, .. }), "{blocked:?}");
        assert!(matches!(changed, Error::Changed { .. }), "{changed:?}");
    }

    /// The commands proposed for stale entries, run by a shell from the
    /// output directory, as the user would: then the batch can be written.
    #[test]
    fn the_manual_removal_runs_in_a_shell() {
        let batch = smaller(false);
        let temp = Temp::written("removal-shell", &self::batch(true));
        temp.mkdir("empty.example.com");
        let plan = plan(&temp, &batch);
        let commands: Vec<String> = plan.differences().iter().filter_map(|d| d.manual_removal()).collect();
        assert_eq!(commands.len(), 3, "{commands:?}");
        for commands in commands {
            let status = Command::new("sh").arg("-c").arg(&commands).current_dir(temp.crds()).status().unwrap();
            assert!(status.success(), "{commands}");
        }
        write(&temp, &temp.crds(), &batch);
    }

    /// A new or replaced file gets the permissions of a new file, whatever
    /// the file it replaces had: no special bit kept, and a read-only file
    /// is replaced like any other.
    #[test]
    fn written_files_get_the_permissions_of_a_new_file() {
        use std::os::unix::fs::PermissionsExt;

        let batch = batch(false);
        let temp = needs_writes("permissions", &batch);
        fs::write(temp.0.join("reference"), "").unwrap();
        let new = fs::metadata(temp.0.join("reference")).unwrap().permissions().mode() & 0o7777;
        fs::set_permissions(temp.path("mod.rs"), fs::Permissions::from_mode(0o4755)).unwrap();
        fs::set_permissions(temp.path("widgets.example.com/mod.rs"), fs::Permissions::from_mode(0o444)).unwrap();
        write(&temp, &temp.crds(), &batch);
        for path in ["mod.rs", "widgets.example.com/mod.rs", "_con.example.com/mod.rs", "keywords.example.com/mod.rs"] {
            assert_eq!(fs::metadata(temp.path(path)).unwrap().permissions().mode() & 0o7777, new, "{path}");
        }
    }

    /// Under each umask, set in a child process: a written file gets
    /// exactly `0o666` masked by it, and a created directory `0o777`, as
    /// what the shell creates beside them, whatever the replaced files had.
    /// Files not written keep theirs.
    #[test]
    fn written_entries_get_the_modes_the_umask_leaves() {
        use std::os::unix::fs::PermissionsExt;

        let batch = batch(false);
        let mode = |path: &Path| fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777;
        if let Some(dir) = std::env::var_os(CHILD) {
            let dir = Path::new(&dir);
            for out in [dir.join("new"), dir.join("crds")] {
                output::plan(&batch, &out).unwrap().apply().unwrap();
            }
            fs::write(dir.join("reference"), "").unwrap();
            fs::create_dir(dir.join("reference.d")).unwrap();
            return;
        }
        for umask in [0o000, 0o022, 0o027, 0o077] {
            let temp = needs_writes(&format!("umask-{umask:03o}"), &batch);
            fs::set_permissions(temp.path("mod.rs"), fs::Permissions::from_mode(0o600)).unwrap();
            fs::set_permissions(temp.path("widgets.example.com/mod.rs"), fs::Permissions::from_mode(0o6777)).unwrap();
            fs::set_permissions(temp.path("widgetclasses.example.com/mod.rs"), fs::Permissions::from_mode(0o604))
                .unwrap();
            rerun("written_entries_get_the_modes_the_umask_leaves", temp.0.as_os_str(), &temp.0, Some(umask));

            let (file, dir) = (0o666 & !umask, 0o777 & !umask);
            // Control: the child had the umask, and no default ACL applies.
            assert_eq!((mode(&temp.0.join("reference")), mode(&temp.0.join("reference.d"))), (file, dir), "{umask:o}");
            let new = temp.0.join("new");
            let mut expected = vec![(new.clone(), dir)];
            for path in batch.files().map(|f| f.path()) {
                expected.push((new.join(path), file));
                if let Some((crd, _)) = path.split_once('/') {
                    expected.push((new.join(crd), dir));
                }
            }
            for path in ["mod.rs", "widgets.example.com/mod.rs", "keywords.example.com/mod.rs"] {
                expected.push((temp.path(path), file));
            }
            expected.push((temp.path("_con.example.com"), dir));
            expected.push((temp.path("_con.example.com/mod.rs"), file));
            expected.push((temp.path("widgetclasses.example.com/mod.rs"), 0o604));
            for (path, expected) in expected {
                assert_eq!(mode(&path), expected, "umask {umask:03o}: {}", path.display());
            }
        }
    }

    /// In a directory with the setgid bit, as for any new entry on Linux:
    /// files take the directory's group and never the bit, new directories
    /// take both.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_setgid_directory_gives_its_group_as_to_any_new_entry() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};

        let batch = batch(false);
        let temp = needs_writes("setgid", &batch);
        let crds = temp.crds();
        let meta = fs::metadata(&crds).unwrap();
        // As root, another group, so that taking it shows.
        if meta.uid() == 0 {
            chown(&crds, None, Some(4242)).unwrap();
        }
        fs::set_permissions(&crds, fs::Permissions::from_mode(meta.permissions().mode() | 0o2000)).unwrap();
        let meta = fs::metadata(&crds).unwrap();
        assert_eq!(meta.permissions().mode() & 0o2000, 0o2000);
        write(&temp, &crds, &batch);
        for (path, setgid) in [("mod.rs", 0), ("_con.example.com", 0o2000), ("_con.example.com/mod.rs", 0)] {
            let found = fs::metadata(temp.path(path)).unwrap();
            assert_eq!(found.gid(), meta.gid(), "{path}");
            assert_eq!(found.permissions().mode() & 0o7000, setgid, "{path}");
        }
    }
}

#[test]
fn plans_do_not_depend_on_the_order_entries_were_made_in() {
    let batch = batch(true);
    let names = ["zz.txt", "a.txt", "old.example.com", "M.example.com", "_b.example.com", "kinds.rs.bak"];
    let make = |test: &str, names: &[&str]| {
        let temp = Temp::new(test);
        let mut files: Vec<_> = batch.files().collect();
        if test.ends_with("reversed") {
            files.reverse();
        }
        for file in files {
            let path = temp.crds().join(file.path());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file.contents()).unwrap();
        }
        for name in names {
            temp.mkdir(name);
            temp.write(&format!("{name}/mod.rs"), "// @generated by cdk8s-crdgen 0.0.0");
        }
        temp
    };
    let mut reversed = names;
    reversed.reverse();
    let (first, second) = (make("order", &names), make("order-reversed", &reversed));
    let plan = plan(&first, &batch);
    assert_eq!(plan.differences(), self::plan(&second, &batch).differences());
    assert_eq!(plan.differences(), self::plan(&first, &batch).differences());
    assert_eq!(
        report(&plan),
        lines(&[
            ("\"M.example.com\"/", UNEXPECTED),
            ("\"_b.example.com\"/", UNEXPECTED),
            ("\"a.txt\"/", UNEXPECTED),
            // A valid CRD name.
            ("kinds.rs.bak/mod.rs", STALE),
            ("old.example.com/mod.rs", STALE),
            ("\"zz.txt\"/", UNEXPECTED),
        ])
    );
}
