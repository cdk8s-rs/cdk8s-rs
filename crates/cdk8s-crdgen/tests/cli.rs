//! The `cdk8s-crdgen` binary, run as a process: the single-file mode keeps
//! its outputs and exit codes, and the batch mode (`--out-dir`) validates
//! its arguments, reads and generates everything before looking at the
//! output directory, reports every difference, never writes with
//! `--check`, and shows nothing it read.
//!
//! Expected reports are made with the library (`output::plan`, the errors'
//! `Display`), so that these tests check that the CLI shows what the
//! library says, not a copy of its wording. Every run has a time limit: a
//! CLI waiting on a FIFO fails the test instead of hanging it.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use cdk8s_crdgen::output::{self, DifferenceKind, Error};
use cdk8s_crdgen::{Batch, BatchOptions, Input, Options, generate, generate_batch};

const BIN: &str = env!("CARGO_BIN_EXE_cdk8s-crdgen");
const MAX_INPUT: u64 = 256 * 1024 * 1024;
const MARKER: &str = "MARKER-7f3a9c";
/// The usage the single-file mode's errors have always shown, as in
/// `main.rs` before the batch mode.
const SINGLE_USAGE: &str = "usage: cdk8s-crdgen <crd.yaml>... [-o <out.rs>] [--include-unserved]

Generates Rust types for cdk8s-rs from CustomResourceDefinition YAML.
Writes to stdout unless -o is given.
";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

/// A temporary directory, removed when the test ends; the CLI runs in it.
struct Temp(PathBuf);

impl Temp {
    fn new(test: &str) -> Self {
        // Resolved: the directory may be below a link, such as `/tmp` on
        // macOS, which the planner refuses.
        let base = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let path = base.join(format!("cli-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn write(&self, rel: &str, contents: impl AsRef<[u8]>) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    /// `rel` holding exactly the files of `batch`.
    fn batch(&self, rel: &str, batch: &Batch) {
        for file in batch.files() {
            self.write(&format!("{rel}/{}", file.path()), file.contents());
        }
    }

    /// Runs the CLI in this directory.
    fn run<A: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = A>) -> Run {
        run(&self.0, args, Stdio::piped())
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug)]
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn out(&self) -> String {
        format!("{self:#?}")
    }
}

/// Runs the CLI in `cwd`, killed after a minute: a CLI that waits (on a
/// FIFO, say) fails the test rather than hanging it.
fn run<A: AsRef<OsStr>>(cwd: &Path, args: impl IntoIterator<Item = A>, stdout: Stdio) -> Run {
    let mut child = Command::new(BIN)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pipe = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                pipe.read_to_end(&mut bytes).unwrap();
            }
            String::from_utf8(bytes).unwrap()
        })
    };
    let out = pipe(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = pipe(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("cdk8s-crdgen did not exit within a minute");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // A panic exits with 101 and is never an expected code.
    let run = Run { code: status.code().unwrap(), stdout: out.join().unwrap(), stderr: err.join().unwrap() };
    assert_ne!(run.code, 101, "{}", run.out());
    run
}

/// An entry under the temporary directory, the directory itself included:
/// its kind, its bytes (a regular file) or target (a link), and on Unix its
/// identity, mode, owner, size and modification and change times, which
/// any write, creation, removal or rename in a directory changes.
#[derive(Debug, PartialEq, Eq)]
struct Entry {
    kind: &'static str,
    bytes: Option<Vec<u8>>,
    meta: Vec<i128>,
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Entry> {
    fn visit(path: &Path, found: &mut BTreeMap<PathBuf, Entry>) {
        let meta = fs::symlink_metadata(path).unwrap();
        let file_type = meta.file_type();
        let (kind, bytes) = if file_type.is_symlink() {
            ("link", Some(fs::read_link(path).unwrap().into_os_string().into_encoded_bytes()))
        } else if file_type.is_dir() {
            ("dir", None)
        } else if file_type.is_file() {
            // Large files by their metadata only, which shows any write.
            ("file", (meta.len() <= 1 << 20).then(|| fs::read(path).unwrap()))
        } else {
            // Never opened: a FIFO would block.
            ("special", None)
        };
        found.insert(path.to_path_buf(), Entry { kind, bytes, meta: identity(&meta) });
        if kind == "dir" {
            for entry in fs::read_dir(path).unwrap() {
                visit(&entry.unwrap().path(), found);
            }
        }
    }
    let mut found = BTreeMap::new();
    visit(root, &mut found);
    found
}

#[cfg(unix)]
fn identity(meta: &fs::Metadata) -> Vec<i128> {
    use std::os::unix::fs::MetadataExt;

    [
        meta.dev(),
        meta.ino(),
        u64::from(meta.mode()),
        u64::from(meta.uid()),
        u64::from(meta.gid()),
        meta.nlink(),
        meta.size(),
    ]
    .into_iter()
    .map(i128::from)
    .chain([meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec()].map(i128::from))
    .collect()
}

#[cfg(not(unix))]
fn identity(meta: &fs::Metadata) -> Vec<i128> {
    let modified = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap();
    vec![i128::from(meta.len()), modified.as_nanos() as i128]
}

/// Runs the CLI and asserts that nothing under the temporary directory
/// changed: no entry created, removed, renamed or written, not even for a
/// moment (a directory's times would show it).
fn run_unchanged<A: AsRef<OsStr>>(temp: &Temp, args: impl IntoIterator<Item = A>) -> Run {
    let before = snapshot(&temp.0);
    let run = temp.run(args);
    assert!(snapshot(&temp.0) == before, "the directory changed: {}", run.out());
    run
}

/// The batch the CLI makes from `inputs`, as the library makes it: named
/// by their file names.
fn library_batch(inputs: &[&Path], registry: bool) -> Batch {
    let sources: Vec<(String, String)> = inputs
        .iter()
        .map(|p| (p.file_name().unwrap().to_str().unwrap().to_owned(), fs::read_to_string(p).unwrap()))
        .collect();
    let inputs: Vec<Input<'_>> = sources.iter().map(|(name, yaml)| Input::new(name, yaml)).collect();
    generate_batch(&inputs, &BatchOptions::new().registry(registry)).unwrap()
}

/// What `--check` prints for `dir` (relative to the temporary directory):
/// each difference as the library shows it, the manual removal of a stale
/// entry, and the summary.
fn report(temp: &Temp, dir: &str, batch: &Batch) -> String {
    let plan = output::plan(batch, &temp.path(dir)).unwrap();
    let mut report = String::new();
    let mut counts = [0; 5];
    for difference in plan.differences() {
        report.push_str(&format!("{difference}\n"));
        if let Some(commands) = difference.manual_removal() {
            report.push_str(&format!("    to remove it by hand, in the output directory: {commands}\n"));
        }
        counts[match difference.kind() {
            DifferenceKind::Missing => 0,
            DifferenceKind::Modified => 1,
            DifferenceKind::Stale => 2,
            DifferenceKind::Unexpected => 3,
            _ => 4,
        }] += 1;
    }
    if plan.is_up_to_date() {
        return format!("{dir}: up to date\n");
    }
    let n = plan.differences().len();
    let [missing, modified, stale, unexpected, refused] = counts;
    report.push_str(&format!(
        "{dir}: {n} difference{}: {missing} missing, {modified} modified, {stale} stale, {unexpected} unexpected, \
         {refused} refused\n",
        if n == 1 { "" } else { "s" }
    ));
    report
}

/// The files under `dir`, relative to it, with their bytes.
fn files_under(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(dir: &Path, prefix: &str, found: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{prefix}{}", entry.file_name().to_str().unwrap());
            if entry.file_type().unwrap().is_dir() {
                visit(&entry.path(), &format!("{name}/"), found);
            } else {
                found.insert(name, fs::read(entry.path()).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    visit(dir, "", &mut found);
    found
}

fn batch_files(batch: &Batch) -> BTreeMap<String, Vec<u8>> {
    batch.files().map(|f| (f.path().to_owned(), f.contents().as_bytes().to_vec())).collect()
}

fn help() -> String {
    let run = run(Path::new(env!("CARGO_TARGET_TMPDIR")), ["--help"], Stdio::piped());
    assert_eq!((run.code, run.stderr.as_str()), (0, ""), "{}", run.out());
    run.stdout
}

// The single-file mode.

/// Each fixture's documented command gives the committed file, with `-o`
/// and on stdout, run from another directory: only file names go into the
/// header.
#[test]
fn the_single_file_mode_gives_the_committed_fixtures() {
    let temp = Temp::new("single");
    let cases: [(&str, &[&str]); 6] = [
        ("widgets.rs", &["widgets.yaml"]),
        ("zero-minimums.rs", &["zero-minimums.yaml"]),
        ("enums.rs", &["enums.yaml"]),
        ("shapes.rs", &["shapes.yaml"]),
        ("keywords.rs", &["keywords.yaml"]),
        ("defaults.rs", &["defaults.yaml", "imageupdateautomations.image.toolkit.fluxcd.io.yaml"]),
    ];
    for (expected, inputs) in cases {
        let expected = fs::read(fixture(expected)).unwrap();
        let mut args: Vec<OsString> = inputs.iter().map(|i| fixture(i).into_os_string()).collect();
        let run = temp.run(&args);
        assert_eq!((run.code, run.stderr.as_str()), (0, ""), "{}", run.out());
        assert!(run.stdout.as_bytes() == expected, "{inputs:?} on stdout");
        args.extend(["-o", "first.rs", "-o", "out.rs"].map(OsString::from));
        let run = temp.run(&args);
        assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (0, "", ""), "{}", run.out());
        assert!(fs::read(temp.path("out.rs")).unwrap() == expected, "{inputs:?}");
        // The last -o wins.
        assert!(!temp.path("first.rs").exists());
    }

    // --include-unserved, as the library: widgets.yaml has a version that
    // is not served.
    let yaml = fs::read_to_string(fixture("widgets.yaml")).unwrap() + "\n---\n";
    let mut options = Options::default();
    options.include_unserved = true;
    let unserved = generate("widgets.yaml", &yaml, &options).unwrap();
    assert!(unserved.as_bytes() != fs::read(fixture("widgets.rs")).unwrap());
    let run = temp.run([fixture("widgets.yaml").as_os_str(), OsStr::new("--include-unserved")]);
    assert_eq!((run.code, run.stdout.as_str()), (0, unserved.as_str()));

    // `-o` takes the next argument, whatever it is.
    let run = temp.run([fixture("widgets.yaml").as_os_str(), OsStr::new("-o"), OsStr::new("--check")]);
    assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (0, "", ""), "{}", run.out());
    assert!(fs::read(temp.path("--check")).unwrap() == fs::read(fixture("widgets.rs")).unwrap());
}

/// Every failure of the single-file mode exits with 1, as it always did,
/// with its message, and the historical usage where it showed one. Help
/// shows both modes.
#[test]
fn the_single_file_mode_fails_with_1() {
    let temp = Temp::new("single-fails");
    let usage = SINGLE_USAGE;
    let help = help();
    assert!(help.starts_with("usage: cdk8s-crdgen <crd.yaml>... [-o <out.rs>] [--include-unserved]\n"));
    assert!(help.contains("--out-dir") && !usage.contains("--out-dir"));
    temp.write("bad.yaml", "apiVersion: v1\nkind: ConfigMap\n");
    let bad = generate("bad.yaml", "apiVersion: v1\nkind: ConfigMap\n\n---\n", &Options::default()).unwrap_err();
    let widgets = fixture("widgets.yaml");
    let widgets = widgets.to_str().unwrap();
    let cases: [(&[&str], String); 6] = [
        (&[], format!("error: {usage}")),
        (&["--include-unserved"], format!("error: {usage}")),
        (&[widgets, "--bogus"], format!("error: unknown option --bogus\n\n{usage}")),
        (&["--bogus", "-h"], format!("error: unknown option --bogus\n\n{usage}")),
        (&[widgets, "-o"], "error: -o needs a path\n".to_owned()),
        (&["bad.yaml"], format!("error: {bad}\n")),
    ];
    for (args, expected) in cases {
        let run = run_unchanged(&temp, args);
        assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (1, "", expected.as_str()), "{args:?}");
    }
    // Input and output paths as given, then the system's message.
    let run = run_unchanged(&temp, ["missing.yaml"]);
    assert_eq!(run.code, 1);
    assert!(run.stderr.starts_with("error: missing.yaml: "), "{}", run.out());
    let run = run_unchanged(&temp, [widgets, "-o", "no/such/dir.rs"]);
    assert_eq!(run.code, 1);
    assert!(run.stderr.starts_with("error: no/such/dir.rs: "), "{}", run.out());
    // Help, before any problem, succeeds.
    let run = run_unchanged(&temp, ["-h", "--bogus"]);
    assert_eq!((run.code, run.stdout), (0, help));
}

/// Another object among the inputs is named, by its position, and nothing is
/// written.
#[test]
fn another_object_in_the_single_file_mode_is_named_and_nothing_is_written() {
    let temp = Temp::new("single-other");
    let widgets = fs::read_to_string(fixture("widgets.yaml")).unwrap();
    let other = format!("apiVersion: v1\nkind: Secret\nmetadata: {{name: s}}\nstringData: {{password: {MARKER}}}\n");
    temp.write("other.yaml", &other);
    temp.write("both.yaml", format!("{widgets}---\n{other}"));
    let documents = widgets.split("\n---\n").count();
    for (input, document) in [("other.yaml", 0), ("both.yaml", documents)] {
        let run = run_unchanged(&temp, [input, "-o", "types.rs"]);
        let expected = format!("error: document {document}: expected a CustomResourceDefinition, found Secret\n");
        assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (1, "", expected.as_str()), "{input}");
    }
}

/// A YAML error names the input, with its own line and column even when
/// several inputs are joined, and shows none of its lines.
#[test]
fn a_yaml_error_of_the_single_file_mode_names_the_input_and_shows_no_line() {
    let temp = Temp::new("single-yaml");
    let widgets = fixture("widgets.yaml");
    let widgets = widgets.to_str().unwrap();
    temp.write(
        "in/secret.yaml",
        format!("kind: Secret\nstringData:\n  password: {MARKER}\n  bad: [unclosed\n  x: }}\n"),
    );
    let expected =
        "error: in/secret.yaml: invalid YAML: illegal placement of ':' indicator at line 5, column 4\n".to_owned();
    for args in [&["in/secret.yaml"][..], &[widgets, "in/secret.yaml"], &["in/secret.yaml", widgets, "-o", "x.rs"]] {
        let run = run_unchanged(&temp, args);
        assert_eq!((run.code, run.stdout.as_str(), &run.stderr), (1, "", &expected), "{args:?}");
        assert!(!run.stderr.contains(MARKER));
    }
    // Each input parses alone, not after another: a directive needs `...`.
    temp.write("directive.yaml", format!("%YAML 1.2\n---\npassword: {MARKER}\n"));
    let run = run_unchanged(&temp, [widgets, "directive.yaml"]);
    assert_eq!((run.code, run.stdout.as_str()), (1, ""));
    let start = format!("error: {widgets}, directive.yaml, joined into one stream: invalid YAML: ");
    assert!(run.stderr.starts_with(&start) && run.stderr.contains(" at line "), "{}", run.out());
    assert!(!run.stderr.contains(MARKER), "{}", run.out());
}

// Arguments of the batch mode.

/// Every invalid combination is refused with 2 and its reason, before
/// anything is read or written. The usage shown is that of both modes.
#[test]
fn batch_arguments_are_validated_before_anything_else() {
    let temp = Temp::new("arguments");
    let usage = help();
    assert!(usage.contains("--out-dir <dir> [--registry] [--include-unserved] [--check]") && usage != SINGLE_USAGE);
    temp.write("w.yaml", fs::read(fixture("widgets.yaml")).unwrap());
    let unknown = format!("unknown option --bogus\n\n{usage}");
    let cases: [(&[&str], &str); 16] = [
        (&["w.yaml", "--out-dir", "out", "-o", "x.rs"], "-o and --out-dir cannot be combined"),
        (&["w.yaml", "-o", "x.rs", "--out-dir", "out"], "-o and --out-dir cannot be combined"),
        (&["w.yaml", "--registry"], "--registry needs --out-dir"),
        (&["w.yaml", "--check"], "--check needs --out-dir"),
        (&["w.yaml", "-o", "x.rs", "--check"], "--check needs --out-dir"),
        (&["w.yaml", "--out-dir", "out", "--out-dir", "out"], "--out-dir is given twice"),
        (&["w.yaml", "--out-dir", "out", "--registry", "--registry"], "--registry is given twice"),
        (&["w.yaml", "--out-dir", "out", "--check", "--check"], "--check is given twice"),
        (&["w.yaml", "--out-dir", ""], "the path of --out-dir is empty"),
        (&["w.yaml", "--out-dir"], "--out-dir needs a path"),
        (&["--out-dir", "out"], usage.trim_end_matches('\n')),
        (&["--out-dir", "out", "--registry", "--include-unserved"], usage.trim_end_matches('\n')),
        (&["w.yaml", "--out-dir", "out", "--bogus"], unknown.trim_end_matches('\n')),
        (&["--bogus", "w.yaml", "--out-dir", "out"], unknown.trim_end_matches('\n')),
        // The first problem is told.
        (&["--check", "--check", "w.yaml", "--out-dir", "out", "--out-dir", "o"], "--check is given twice"),
        (&["w.yaml", "--out-dir", "out", "--out-dir"], "--out-dir needs a path"),
    ];
    for (args, reason) in cases {
        let run = run_unchanged(&temp, args);
        assert_eq!((run.code, run.stdout.as_str()), (2, ""), "{args:?}");
        assert_eq!(run.stderr, format!("error: {reason}\n"), "{args:?}");
    }
    // Help wins only before a problem.
    let run = run_unchanged(&temp, ["--out-dir", "out", "-h", "--check", "--check"]);
    assert_eq!((run.code, run.stdout), (0, usage));
}

// The batch mode: writing and checking.

/// The committed batches, made by the CLI from their inputs, named by file
/// name; then up to date, and `--check` agrees.
#[test]
fn the_batch_mode_writes_the_committed_batches() {
    let temp = Temp::new("golden");
    let batches: [(&str, &[&str]); 2] = [
        ("batch", &["widgets.yaml", "defaults.yaml", "keywords.yaml", "batch-inputs/console.yaml"]),
        ("batch-builtin", &["batch-inputs/ingresses.yaml"]),
    ];
    for (golden, inputs) in batches {
        let mut inputs: Vec<PathBuf> = inputs.iter().map(|i| fixture(i)).collect();
        let args = |inputs: &[PathBuf], check: bool| {
            let mut args: Vec<OsString> = inputs.iter().map(|i| i.clone().into_os_string()).collect();
            args.extend(["--out-dir", golden, "--registry"].map(OsString::from));
            args.extend(check.then(|| OsString::from("--check")));
            args
        };
        let batch = library_batch(&inputs.iter().map(PathBuf::as_path).collect::<Vec<_>>(), true);
        let mut expected: String = batch.files().map(|f| format!("created {}\n", f.path())).collect();
        let n = batch.files().count();
        expected.push_str(&format!("{golden}: {n} files written: {n} created, 0 replaced\n"));

        let run = temp.run(args(&inputs, false));
        assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (0, expected.as_str(), ""), "{}", run.out());
        assert!(files_under(&temp.path(golden)) == files_under(&fixture(golden)), "{golden}");

        // Up to date: nothing written, and the check agrees. Reordered
        // inputs give the same batch.
        let up_to_date = format!("{golden}: up to date\n");
        inputs.reverse();
        for check in [false, true] {
            let run = run_unchanged(&temp, args(&inputs, check));
            assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (0, up_to_date.as_str(), ""));
        }
    }
}

/// `--check` reports every kind of difference, in the plan's order, with
/// the manual removal of stale entries, exits with 1, and changes nothing.
/// Writing the same directory is refused with 2, and changes nothing
/// either. Contents are never shown.
#[test]
fn every_difference_is_reported_and_blocks_or_is_written() {
    let temp = Temp::new("differences");
    let inputs = [fixture("widgets.yaml"), fixture("batch-inputs/console.yaml")];
    let inputs: Vec<&Path> = inputs.iter().map(PathBuf::as_path).collect();
    let batch = library_batch(&inputs, false);
    let args = |extra: &[&str]| -> Vec<OsString> {
        let mut args: Vec<OsString> = inputs.iter().map(|i| i.as_os_str().to_owned()).collect();
        args.extend(["--out-dir", "out"].iter().chain(extra).map(OsString::from));
        args
    };
    let header = "// @generated by cdk8s-crdgen 0.0.1 from old.yaml.";
    temp.batch("out", &batch);
    fs::remove_file(temp.path("out/widgetclasses.example.com/mod.rs")).unwrap();
    temp.write("out/mod.rs", format!("// {MARKER} an older index\n"));
    temp.write("out/kinds.rs", format!("{header} {MARKER}"));
    temp.write("out/old.example.com/mod.rs", format!("{header} {MARKER}"));
    fs::create_dir(temp.path("out/empty.example.com")).unwrap();
    temp.write("out/notes.txt", MARKER);
    temp.write("out/foo.example.com/data", MARKER);
    #[cfg(unix)]
    {
        temp.write("secret", MARKER);
        std::os::unix::fs::symlink("../secret", temp.path("out/link")).unwrap();
        assert!(Command::new("mkfifo").arg(temp.path("out/fifo")).status().unwrap().success());
    }
    let expected = report(&temp, "out", &batch);
    let plan = output::plan(&batch, &temp.path("out")).unwrap();
    let kinds: Vec<DifferenceKind> = plan.differences().iter().map(|d| d.kind()).collect();
    for kind in [DifferenceKind::Missing, DifferenceKind::Modified, DifferenceKind::Stale, DifferenceKind::Unexpected] {
        assert!(kinds.contains(&kind), "{kind:?} in {expected}");
    }
    #[cfg(unix)]
    for refusal in [output::Refusal::Link, output::Refusal::Special] {
        assert!(kinds.contains(&DifferenceKind::Refused(refusal)), "{refusal:?} in {expected}");
    }

    let run = run_unchanged(&temp, args(&["--check"]));
    assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (1, expected.as_str(), ""));
    assert!(!run.stdout.contains(MARKER));
    // Positive control: the marker is there to be read.
    assert!(fs::read_to_string(temp.path("out/notes.txt")).unwrap().contains(MARKER));

    let count = |kind: fn(&DifferenceKind) -> bool| kinds.iter().filter(|k| kind(k)).count();
    let blocked = Error::Blocked {
        path: "out".into(),
        stale: count(|k| *k == DifferenceKind::Stale),
        unexpected: count(|k| *k == DifferenceKind::Unexpected),
        refused: count(|k| matches!(k, DifferenceKind::Refused(_))),
    };
    let run = run_unchanged(&temp, args(&[]));
    assert_eq!((run.code, run.stdout.as_str()), (2, expected.as_str()));
    assert_eq!(run.stderr, format!("error: {blocked}\n"));
    assert!(!run.stderr.contains(MARKER));
}

/// A blocking entry: its name, how it is made, and the stale, unexpected
/// and refused entries it counts as.
type Blocking = (&'static str, fn(&Temp), (usize, usize, usize));

/// Links and FIFOs, made on Unix only.
#[cfg(unix)]
fn refused_entries() -> Vec<Blocking> {
    vec![
        ("link", |t| std::os::unix::fs::symlink("mod.rs", t.path("out/link")).unwrap(), (0, 0, 1)),
        ("fifo", |t| assert!(Command::new("mkfifo").arg(t.path("out/fifo")).status().unwrap().success()), (0, 0, 1)),
    ]
}

#[cfg(not(unix))]
fn refused_entries() -> Vec<Blocking> {
    Vec::new()
}

/// Each entry that blocks writing does so alone: 2, and nothing written.
#[test]
fn each_blocking_entry_refuses_the_write() {
    let inputs = [fixture("widgets.yaml")];
    let batch = library_batch(&[&inputs[0]], false);
    let cases: [Blocking; 4] = [
        ("stale file", |t| t.write("out/kinds.rs", "// @generated by cdk8s-crdgen 0.0.1."), (1, 0, 0)),
        ("stale directory", |t| fs::create_dir(t.path("out/old.example.com")).unwrap(), (1, 0, 0)),
        ("unexpected file", |t| t.write("out/README", ""), (0, 1, 0)),
        ("unexpected directory", |t| t.write("out/old.example.com/x", ""), (0, 1, 0)),
    ];
    let cases = cases.into_iter().chain(refused_entries());
    for (case, setup, (stale, unexpected, refused)) in cases {
        let temp = Temp::new(&format!("blocking-{}", case.replace(' ', "-")));
        temp.batch("out", &batch);
        // Something to write too: nothing of it is written.
        temp.write("out/mod.rs", "// older");
        setup(&temp);
        let expected = report(&temp, "out", &batch);
        let mut args = vec![inputs[0].clone().into_os_string()];
        args.extend(["--out-dir", "out"].map(OsString::from));
        let run = run_unchanged(&temp, &args);
        let blocked = Error::Blocked { path: "out".into(), stale, unexpected, refused };
        assert_eq!((run.code, run.stdout.as_str()), (2, expected.as_str()), "{case}");
        assert_eq!(run.stderr, format!("error: {blocked}\n"), "{case}");
        args.push("--check".into());
        let run = run_unchanged(&temp, &args);
        assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (1, expected.as_str(), ""), "{case}");
    }
}

/// Missing and modified files are written, and only then reported; the
/// directory is then up to date.
#[test]
fn writing_creates_and_replaces_then_is_up_to_date() {
    let temp = Temp::new("write");
    let inputs = [fixture("widgets.yaml"), fixture("batch-inputs/console.yaml")];
    let batch = library_batch(&[&inputs[0], &inputs[1]], true);
    temp.batch("out", &batch);
    fs::remove_file(temp.path("out/_con.example.com/mod.rs")).unwrap();
    fs::remove_dir(temp.path("out/_con.example.com")).unwrap();
    fs::remove_file(temp.path("out/kinds.rs")).unwrap();
    temp.write("out/mod.rs", "// older");
    temp.write("out/widgets.example.com/mod.rs", "");
    let mut args: Vec<OsString> = inputs.iter().map(|i| i.clone().into_os_string()).collect();
    args.extend(["--out-dir", "out", "--registry"].map(OsString::from));

    let run = temp.run(&args);
    let expected = "created _con.example.com/mod.rs\ncreated kinds.rs\nreplaced mod.rs\n\
                    replaced widgets.example.com/mod.rs\nout: 4 files written: 2 created, 2 replaced\n";
    assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (0, expected, ""), "{}", run.out());
    assert!(files_under(&temp.path("out")) == batch_files(&batch));
    args.push("--check".into());
    let run = run_unchanged(&temp, &args);
    assert_eq!((run.code, run.stdout.as_str()), (0, "out: up to date\n"));
}

/// A missing output directory, and missing parents: `--check` reports
/// every file missing and creates nothing; writing creates them all.
#[test]
fn a_missing_output_directory_and_its_parents() {
    let temp = Temp::new("missing");
    let input = fixture("widgets.yaml");
    let batch = library_batch(&[&input], true);
    for dir in ["out", "a/b/out"] {
        let args = |check: bool| {
            let args = [input.as_os_str(), OsStr::new("--registry"), OsStr::new("--out-dir"), OsStr::new(dir)];
            args.into_iter().chain(check.then_some(OsStr::new("--check"))).collect::<Vec<_>>()
        };
        let expected = report(&temp, dir, &batch);
        assert_eq!(expected.lines().filter(|l| l.ends_with(": missing")).count(), batch.files().count());
        let run = run_unchanged(&temp, args(true));
        assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (1, expected.as_str(), ""));

        let run = temp.run(args(false));
        assert_eq!(run.code, 0, "{}", run.out());
        assert!(files_under(&temp.path(dir)) == batch_files(&batch));
        let run = run_unchanged(&temp, args(true));
        assert_eq!((run.code, run.stdout), (0, format!("{dir}: up to date\n")));
    }
}

/// An output directory the planner refuses: 2, with the library's error.
#[test]
fn an_output_directory_the_planner_refuses_fails_with_2() {
    let temp = Temp::new("refused-dir");
    let input = fixture("widgets.yaml");
    temp.write("file", "");
    let mut cases = vec![("file", Error::NotADirectory { path: "file".into() })];
    cases.push(("file/out", Error::NotADirectory { path: "file".into() }));
    #[cfg(unix)]
    {
        fs::create_dir(temp.path("real")).unwrap();
        std::os::unix::fs::symlink("real", temp.path("link")).unwrap();
        cases.push(("link/out", Error::Link { path: "link".into() }));
    }
    for (dir, error) in cases {
        for check in [false, true] {
            let args = [input.as_os_str(), OsStr::new("--out-dir"), OsStr::new(dir)];
            let run = run_unchanged(&temp, args.into_iter().chain(check.then_some(OsStr::new("--check"))));
            assert_eq!((run.code, run.stdout.as_str()), (2, ""), "{dir}");
            assert_eq!(run.stderr, format!("error: {error}\n"), "{dir}");
        }
    }
}

// Inputs.

/// An invalid batch is reported before the output directory is looked at:
/// the batch's problems, not the planner's refusal, which comes first
/// otherwise (see the previous test).
#[test]
fn an_invalid_batch_is_reported_before_the_output_directory_is_looked_at() {
    let temp = Temp::new("invalid-first");
    temp.write("file", "");
    temp.write("bad.yaml", format!("apiVersion: v1\nkind: {MARKER}\n"));
    temp.write("other/widgets.yaml", fs::read(fixture("widgets.yaml")).unwrap());
    let bad = generate_batch(
        &[Input::new("bad.yaml", &fs::read_to_string(temp.path("bad.yaml")).unwrap())],
        &BatchOptions::new(),
    )
    .unwrap_err();
    let widgets = fs::read_to_string(fixture("widgets.yaml")).unwrap();
    let duplicate = generate_batch(
        &[Input::new("widgets.yaml", &widgets), Input::new("widgets.yaml", &widgets)],
        &BatchOptions::new(),
    )
    .unwrap_err();
    let fixture_widgets = fixture("widgets.yaml");
    let cases: [(Vec<&OsStr>, String); 2] = [
        (vec![OsStr::new("bad.yaml")], bad.to_string()),
        (vec![fixture_widgets.as_os_str(), OsStr::new("other/widgets.yaml")], duplicate.to_string()),
    ];
    for (inputs, error) in cases {
        for dir in ["file", "file/out"] {
            let args = inputs.iter().copied().chain([OsStr::new("--out-dir"), OsStr::new(dir), OsStr::new("--check")]);
            let run = run_unchanged(&temp, args);
            assert_eq!((run.code, run.stdout.as_str()), (2, ""));
            assert_eq!(run.stderr, format!("error: {error}\n"));
            assert!(!run.stderr.contains(MARKER));
        }
    }
    // A missing input, before any other: the path as given, quoted.
    let run = run_unchanged(&temp, ["missing.yaml", "bad.yaml", "--out-dir", "file"]);
    assert_eq!(run.code, 2);
    assert!(run.stderr.starts_with("error: \"missing.yaml\": "), "{}", run.out());
}

/// Nothing read from an input is shown: not a value, not the parser's
/// message, whatever the problem. Positive control: a valid CRD's value
/// reaches the generated code.
#[test]
fn nothing_read_from_an_input_is_shown() {
    let temp = Temp::new("secrets");
    let widgets = fs::read_to_string(fixture("widgets.yaml")).unwrap();
    let cases = [
        format!("apiVersion: v1\nkind: {MARKER}\n"),
        format!("{MARKER}: [unclosed\n"),
        format!("key: \"{MARKER}\n"),
        widgets.replace("name: widgets.example.com", &format!("name: {MARKER}.example.com")),
        widgets.replace("kind: Widget", &format!("kind: 9{MARKER}")),
        format!("{MARKER}\n"),
    ];
    for (i, yaml) in cases.iter().enumerate() {
        temp.write("crd.yaml", yaml);
        let error = generate_batch(&[Input::new("crd.yaml", yaml)], &BatchOptions::new()).unwrap_err();
        let run = run_unchanged(&temp, ["crd.yaml", "--out-dir", "out"]);
        assert_eq!((run.code, run.stdout.as_str()), (2, ""), "{i}");
        assert_eq!(run.stderr, format!("error: {error}\n"), "{i}");
        assert!(!run.stderr.contains(MARKER), "{i}: {}", run.out());
    }
    temp.write("crd.yaml", widgets.replace("A Widget is a thing.", &format!("A Widget is a {MARKER}.")));
    let run = temp.run(["crd.yaml", "--out-dir", "out"]);
    assert_eq!(run.code, 0, "{}", run.out());
    assert!(fs::read_to_string(temp.path("out/widgets.example.com/mod.rs")).unwrap().contains(MARKER));
    assert!(!run.stdout.contains(MARKER) && !run.stderr.contains(MARKER));
}

/// Inputs up to 256 MiB are read; one byte more is refused before it is
/// read. The files are sparse: zeros, which the parser refuses.
#[test]
fn inputs_are_read_up_to_256_mib() {
    let temp = Temp::new("size");
    for (name, len) in [("max.yaml", MAX_INPUT), ("over.yaml", MAX_INPUT + 1)] {
        fs::File::create(temp.path(name)).unwrap().set_len(len).unwrap();
    }
    // Read, then refused by the parser at its first byte, as one zero is.
    let zeros = generate_batch(&[Input::new("max.yaml", "\0")], &BatchOptions::new()).unwrap_err();
    let run = run_unchanged(&temp, ["max.yaml", "--out-dir", "out"]);
    assert_eq!((run.code, run.stdout.as_str()), (2, ""));
    assert_eq!(run.stderr, format!("error: {zeros}\n"));
    let run = run_unchanged(&temp, ["over.yaml", "--out-dir", "out"]);
    assert_eq!((run.code, run.stdout.as_str()), (2, ""));
    assert_eq!(run.stderr, "error: \"over.yaml\": is larger than 256 MiB (268435456 bytes)\n");
}

/// A report that cannot be written fails, without a panic: 2, or 1 in the
/// single-file mode. Stdout is a pipe whose reading end is closed, so every
/// write fails (`EPIPE`; a closed descriptor would not do: the standard
/// library ignores writes to it). Writing the batch happens before its
/// report: the files are written, and the failure to tell it is an error.
#[test]
fn a_report_that_cannot_be_written_is_an_error() {
    let temp = Temp::new("stdout");
    let broken = || {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        Stdio::from(writer)
    };
    let input = fixture("widgets.yaml");
    let input = input.to_str().unwrap();
    for (args, code) in [
        (vec![input, "--out-dir", "out", "--check"], 2),
        (vec![input, "--out-dir", "out"], 2),
        (vec![input, "--out-dir", "out"], 2),
        (vec![input], 1),
        (vec!["--help"], 1),
    ] {
        let run = run(&temp.0, &args, broken());
        assert_eq!(run.code, code, "{args:?}: {}", run.out());
        assert!(run.stderr.starts_with("error: stdout: "), "{args:?}: {}", run.out());
    }
    // Written, then up to date: its report could not be written either.
    let batch = library_batch(&[&fixture("widgets.yaml")], false);
    assert!(files_under(&temp.path("out")) == batch_files(&batch));
}

#[cfg(unix)]
mod unix {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::symlink;

    use super::*;

    fn fifo(path: &Path) {
        assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
    }

    /// The file system of `dir` takes names that are not UTF-8. Those that
    /// refuse them (APFS, HFS+) must say so with `EILSEQ`; any other failure
    /// fails the test.
    fn takes_names_not_utf8(dir: &Path) -> bool {
        let probe = dir.join(OsStr::from_bytes(b"probe-\xff"));
        match fs::write(&probe, "") {
            Ok(()) => {
                fs::remove_file(probe).unwrap();
                true
            }
            Err(e) if e.raw_os_error() == Some(rustix::io::Errno::ILSEQ.raw_os_error()) => false,
            Err(e) => panic!("{e}"),
        }
    }

    /// FIFOs, devices and directories are refused, never read, and never
    /// waited for: through a link too. A link to a regular file is read,
    /// and named by its own file name.
    #[test]
    fn inputs_must_be_regular_files() {
        let temp = Temp::new("special-inputs");
        fifo(&temp.path("fifo.yaml"));
        symlink("fifo.yaml", temp.path("to-fifo.yaml")).unwrap();
        fs::create_dir(temp.path("dir.yaml")).unwrap();
        symlink("/dev/null", temp.path("null.yaml")).unwrap();
        for input in ["fifo.yaml", "to-fifo.yaml", "dir.yaml", "null.yaml", "/dev/null"] {
            for check in [false, true] {
                let args = [input, "--out-dir", "out"].into_iter().chain(check.then_some("--check"));
                let run = run_unchanged(&temp, args);
                assert_eq!((run.code, run.stdout.as_str()), (2, ""), "{input}");
                assert_eq!(run.stderr, format!("error: \"{input}\": is not a regular file\n"), "{input}");
            }
        }

        symlink(fixture("widgets.yaml"), temp.path("linked.yaml")).unwrap();
        let run = temp.run(["linked.yaml", "--out-dir", "out"]);
        assert_eq!(run.code, 0, "{}", run.out());
        let yaml = fs::read_to_string(fixture("widgets.yaml")).unwrap();
        let batch = generate_batch(&[Input::new("linked.yaml", &yaml)], &BatchOptions::new()).unwrap();
        assert!(files_under(&temp.path("out")) == batch_files(&batch));
    }

    /// Arguments that are not UTF-8 never cause a panic. The single-file
    /// mode takes such a path, as any other; the batch mode refuses an
    /// input whose file name is not UTF-8, or that has none, and takes such
    /// an output directory.
    #[test]
    fn arguments_that_are_not_utf8() {
        let temp = Temp::new("not-utf8");
        let name = OsStr::from_bytes(b"w\xff.yaml");
        let yaml = fs::read_to_string(fixture("widgets.yaml")).unwrap();
        let takes = takes_names_not_utf8(&temp.0);

        // The single-file mode: the file name, lossily, as it always was.
        let run = temp.run([name]);
        if takes {
            assert_eq!(run.code, 1, "{}", run.out());
            fs::write(temp.0.join(name), &yaml).unwrap();
            let run = temp.run([name]);
            let expected = generate("w\u{fffd}.yaml", &format!("{yaml}\n---\n"), &Options::default()).unwrap();
            assert_eq!((run.code, run.stdout.as_str()), (0, expected.as_str()), "{}", run.out());
        } else {
            assert_eq!(run.code, 1, "{}", run.out());
        }
        let run = run_unchanged(&temp, [OsStr::from_bytes(b"--\xff")]);
        assert_eq!(run.code, 1);
        assert_eq!(run.stderr, format!("error: unknown option \"--\\xFF\"\n\n{SINGLE_USAGE}"));

        // The batch mode: refused before it is read, whether or not it
        // exists.
        for (input, reason) in [
            (OsStr::from_bytes(b"w\xff.yaml"), "its file name is not UTF-8"),
            (OsStr::from_bytes(b"x/w\xff.yaml"), "its file name is not UTF-8"),
            (OsStr::new("x/.."), "has no file name"),
            (OsStr::new("/"), "has no file name"),
        ] {
            let run = run_unchanged(&temp, [input, OsStr::new("--out-dir"), OsStr::new("out")]);
            assert_eq!((run.code, run.stdout.as_str()), (2, ""));
            assert_eq!(run.stderr, format!("error: {:?}: {reason}\n", Path::new(input)));
        }
        let run = run_unchanged(&temp, [OsStr::from_bytes(b"--\xff"), OsStr::new("--check")]);
        assert_eq!(run.code, 2);
        assert_eq!(run.stderr, format!("error: unknown option \"--\\xFF\"\n\n{}", help()));

        // An output directory that is not UTF-8: written where the file
        // system takes such names.
        let widgets = fixture("widgets.yaml");
        let out = OsString::from_vec(b"out\xff".to_vec());
        let run = temp.run([widgets.as_os_str(), OsStr::new("--out-dir"), &out]);
        if takes {
            assert_eq!(run.code, 0, "{}", run.out());
            let batch = generate_batch(&[Input::new("widgets.yaml", &yaml)], &BatchOptions::new()).unwrap();
            assert!(files_under(&temp.0.join(&out)) == batch_files(&batch));
        } else {
            assert_eq!(run.code, 2, "{}", run.out());
        }
    }
}
