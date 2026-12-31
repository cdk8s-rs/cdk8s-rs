//! `cdk8s-crdgen <crd.yaml>... [-o <out.rs>] [--include-unserved]`
//! `cdk8s-crdgen <crd.yaml>... --out-dir <dir> [--registry] [--include-unserved] [--check]`
//!
//! Without `--out-dir`, every CRD goes into one file (or stdout), and any
//! failure exits with 1, as it always did. With `--out-dir`, a batch: one
//! module per CRD, planned with `cdk8s_crdgen::output::plan` and written
//! with `Plan::apply`; it exits with 0 (written, or up to date), 1 (`--check`
//! found differences) or 2 (anything else).

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cdk8s_crdgen::output::{self, DifferenceKind, Plan};
use cdk8s_crdgen::{BatchOptions, Input};

/// The usage of both modes, for `-h` and the batch mode's errors.
const USAGE: &str = "usage: cdk8s-crdgen <crd.yaml>... [-o <out.rs>] [--include-unserved]
       cdk8s-crdgen <crd.yaml>... --out-dir <dir> [--registry] [--include-unserved] [--check]

Generates Rust types for cdk8s-rs from CustomResourceDefinition YAML.
Writes to stdout unless -o is given.

With --out-dir, generates one module per CRD into <dir>, which it owns:
writes the missing and modified files, and nothing if <dir> holds any
other entry; it never removes one. --registry also generates kinds.rs.
--check writes nothing, and exits with 1 if <dir> is not up to date.
Exit codes with --out-dir: 0 written or up to date, 1 differences found
by --check, 2 any other failure.";

/// The usage the single-file mode's errors have always shown.
const SINGLE_USAGE: &str = "usage: cdk8s-crdgen <crd.yaml>... [-o <out.rs>] [--include-unserved]

Generates Rust types for cdk8s-rs from CustomResourceDefinition YAML.
Writes to stdout unless -o is given.";

/// The largest input of a batch, in bytes: 256 MiB, the parser's own limit
/// on what it reads.
const MAX_INPUT: u64 = 256 * 1024 * 1024;

/// The failure exit code of the single-file mode, and of the batch mode.
const SINGLE_FAILED: u8 = 1;
const BATCH_FAILED: u8 = 2;
/// `--check` found differences.
const DIFFERENT: u8 = 1;

fn main() -> ExitCode {
    let code = match parse(std::env::args_os().skip(1)) {
        Parsed::Help => match writeln!(io::stdout(), "{USAGE}") {
            Ok(()) => 0,
            Err(e) => fail(SINGLE_FAILED, &format!("stdout: {e}")),
        },
        Parsed::Single(Err(message)) => fail(SINGLE_FAILED, &message),
        Parsed::Single(Ok(args)) => match single(args) {
            Ok(()) => 0,
            Err(message) => fail(SINGLE_FAILED, &message),
        },
        Parsed::Batch(Err(message)) => fail(BATCH_FAILED, &message),
        Parsed::Batch(Ok(args)) => batch(args),
    };
    ExitCode::from(code)
}

/// Writes `error: {message}` to stderr, which may fail too, and returns
/// `code`.
fn fail(code: u8, message: &str) -> u8 {
    let _ = writeln!(io::stderr(), "error: {message}");
    code
}

enum Parsed {
    Help,
    /// No batch option was given.
    Single(Result<Single, String>),
    /// `--out-dir`, `--registry` or `--check` was given.
    Batch(Result<Batch, String>),
}

struct Single {
    inputs: Vec<PathBuf>,
    output: Option<PathBuf>,
    include_unserved: bool,
}

struct Batch {
    inputs: Vec<PathBuf>,
    /// As given: never resolved, so that the planner sees every link.
    out_dir: PathBuf,
    registry: bool,
    include_unserved: bool,
    check: bool,
}

/// Reads the arguments in order. The first problem, or `-h` before any,
/// decides; the mode, and so the exit code, is decided by every argument:
/// a batch option anywhere makes it a batch. The single-file mode keeps
/// its rules: the last `-o` wins.
fn parse(args: impl IntoIterator<Item = OsString>) -> Parsed {
    let mut inputs = Vec::new();
    let mut output: Option<PathBuf> = None;
    let mut out_dir: Option<OsString> = None;
    let (mut registry, mut check, mut include_unserved, mut batch) = (false, false, false, false);
    let mut problem: Option<Problem> = None;

    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-o" | "--output") => match args.next() {
                Some(path) => output = Some(path.into()),
                None => keep_first(&mut problem, "-o needs a path".to_owned()),
            },
            Some("--out-dir") => {
                batch = true;
                match args.next() {
                    Some(_) if out_dir.is_some() => keep_first(&mut problem, "--out-dir is given twice".to_owned()),
                    Some(dir) => out_dir = Some(dir),
                    None => keep_first(&mut problem, "--out-dir needs a path".to_owned()),
                }
            }
            Some("--registry") => {
                batch = true;
                if registry {
                    keep_first(&mut problem, "--registry is given twice".to_owned());
                }
                registry = true;
            }
            Some("--check") => {
                batch = true;
                if check {
                    keep_first(&mut problem, "--check is given twice".to_owned());
                }
                check = true;
            }
            Some("--include-unserved") => include_unserved = true,
            Some("-h" | "--help") if problem.is_none() => return Parsed::Help,
            Some("-h" | "--help") => {}
            _ if arg.as_encoded_bytes().starts_with(b"-") => {
                keep_first_with_usage(&mut problem, format!("unknown option {}", shown(&arg)))
            }
            _ => inputs.push(PathBuf::from(arg)),
        }
    }

    if !batch {
        return Parsed::Single(match problem {
            Some(problem) => Err(problem.told(SINGLE_USAGE)),
            None if inputs.is_empty() => Err(SINGLE_USAGE.to_owned()),
            None => Ok(Single { inputs, output, include_unserved }),
        });
    }
    if let Some(problem) = problem {
        return Parsed::Batch(Err(problem.told(USAGE)));
    }
    Parsed::Batch(match out_dir {
        None if registry => Err("--registry needs --out-dir".to_owned()),
        None => Err("--check needs --out-dir".to_owned()),
        Some(_) if output.is_some() => Err("-o and --out-dir cannot be combined".to_owned()),
        Some(dir) if dir.is_empty() => Err("the path of --out-dir is empty".to_owned()),
        Some(_) if inputs.is_empty() => Err(USAGE.to_owned()),
        Some(dir) => Ok(Batch { inputs, out_dir: dir.into(), registry, include_unserved, check }),
    })
}

/// A problem with the arguments, and whether the usage of the mode follows
/// it: the mode is known only once every argument is read.
struct Problem {
    message: String,
    usage: bool,
}

impl Problem {
    fn told(self, usage: &str) -> String {
        if self.usage { format!("{}\n\n{usage}", self.message) } else { self.message }
    }
}

/// Keeps the first problem found.
fn keep_first(problem: &mut Option<Problem>, message: String) {
    problem.get_or_insert(Problem { message, usage: false });
}

/// Keeps the first problem found, to be followed by the usage.
fn keep_first_with_usage(problem: &mut Option<Problem>, message: String) {
    problem.get_or_insert(Problem { message, usage: true });
}

/// An argument as UTF-8 text, as it always was shown, or escaped when it
/// is not UTF-8.
fn shown(arg: &OsStr) -> String {
    arg.to_str().map_or_else(|| format!("{arg:?}"), str::to_owned)
}

/// The single-file mode, unchanged: the inputs are concatenated, and named
/// in the header by their file names.
fn single(args: Single) -> Result<(), String> {
    let mut options = cdk8s_crdgen::Options::default();
    options.include_unserved = args.include_unserved;
    let mut yaml = String::new();
    let mut contents = Vec::new();
    for input in &args.inputs {
        let content = fs::read_to_string(input).map_err(|e| format!("{}: {e}", input.display()))?;
        yaml.push_str(&content);
        yaml.push_str("\n---\n");
        contents.push(content);
    }
    let names: Vec<_> = args.inputs.iter().map(|p| file_name(p)).collect();
    let code = cdk8s_crdgen::generate(&names.join(", "), &yaml, &options).map_err(|e| match e {
        cdk8s_crdgen::Error::Yaml(_) => yaml_failure(&e, &args.inputs, &contents, &options),
        e => e.to_string(),
    })?;

    match args.output {
        Some(path) => fs::write(&path, code).map_err(|e| format!("{}: {e}", path.display())),
        None => {
            let mut stdout = io::stdout().lock();
            stdout.write_all(code.as_bytes()).and_then(|()| stdout.flush()).map_err(|e| format!("stdout: {e}"))
        }
    }
}

/// The message of a YAML error of the single-file mode, with the path of the
/// input. The error counts the lines of the inputs joined together: the
/// first input that does not parse alone is named, with its own lines. When
/// each parses alone, all are named.
fn yaml_failure(
    error: &cdk8s_crdgen::Error,
    inputs: &[PathBuf],
    contents: &[String],
    options: &cdk8s_crdgen::Options,
) -> String {
    for (input, yaml) in inputs.iter().zip(contents) {
        if let Err(own @ cdk8s_crdgen::Error::Yaml(_)) = cdk8s_crdgen::generate("", yaml, options) {
            return format!("{}: {own}", input.display());
        }
    }
    let inputs: Vec<_> = inputs.iter().map(|input| input.display().to_string()).collect();
    format!("{}, joined into one stream: {error}", inputs.join(", "))
}

/// Only the file name goes into the header, so the output does not depend
/// on where the command is run from.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// The batch mode: every input is read and the batch generated before the
/// output directory is looked at. Returns the exit code.
fn batch(args: Batch) -> u8 {
    let mut sources = Vec::new();
    for path in &args.inputs {
        match source_name(path).and_then(|name| Ok((name, read_input(path)?))) {
            Ok(source) => sources.push(source),
            Err(message) => return fail(BATCH_FAILED, &message),
        }
    }
    let inputs: Vec<Input<'_>> = sources.iter().map(|(name, yaml)| Input::new(name, yaml)).collect();
    let options = BatchOptions::new().registry(args.registry).include_unserved(args.include_unserved);
    let batch = match cdk8s_crdgen::generate_batch(&inputs, &options) {
        Ok(batch) => batch,
        Err(e) => return fail(BATCH_FAILED, &e.to_string()),
    };
    let plan = match output::plan(&batch, &args.out_dir) {
        Ok(plan) => plan,
        Err(e) => return fail(BATCH_FAILED, &e.to_string()),
    };
    let mut stdout = io::stdout().lock();
    let reported =
        if args.check { check(&mut stdout, &args.out_dir, &plan) } else { write(&mut stdout, &args.out_dir, plan) };
    match reported.and_then(|code| stdout.flush().map(|()| code)) {
        Ok(Ok(code)) => code,
        Ok(Err(message)) => fail(BATCH_FAILED, &message),
        Err(e) => fail(BATCH_FAILED, &format!("stdout: {e}")),
    }
}

/// The source name of an input: its file name, which must be UTF-8. Its
/// other rules (not empty, no control character, unique) are
/// `generate_batch`'s.
fn source_name(path: &Path) -> Result<String, String> {
    let name = path.file_name().ok_or_else(|| format!("{path:?}: has no file name"))?;
    name.to_str().map(str::to_owned).ok_or_else(|| format!("{path:?}: its file name is not UTF-8"))
}

/// An input of a batch: a regular file, links followed, of at most
/// [`MAX_INPUT`] bytes, read without ever waiting on a FIFO or a device.
fn read_input(path: &Path) -> Result<String, String> {
    let failed = |e: io::Error| format!("{path:?}: {e}");
    // Checked before opening, so that a FIFO or a device is not even
    // opened, and again once open, in case the path changed meanwhile.
    regular(path, &fs::metadata(path).map_err(failed)?)?;
    let file = open_input(path).map_err(failed)?;
    regular(path, &file.metadata().map_err(failed)?)?;
    // Bounded too: the file may have grown since.
    let bytes = read_at_most(file, MAX_INPUT).map_err(failed)?.ok_or_else(|| too_large(path))?;
    String::from_utf8(bytes).map_err(|_| format!("{path:?}: is not UTF-8 text"))
}

/// Everything `reader` holds if that is at most `limit` bytes, `None` if
/// it holds more: never more than one byte past `limit` is read.
fn read_at_most(reader: impl Read, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

/// Refuses anything but a regular file of at most [`MAX_INPUT`] bytes.
fn regular(path: &Path, meta: &fs::Metadata) -> Result<(), String> {
    if !meta.is_file() {
        return Err(format!("{path:?}: is not a regular file"));
    }
    if meta.len() > MAX_INPUT {
        return Err(too_large(path));
    }
    Ok(())
}

fn too_large(path: &Path) -> String {
    format!("{path:?}: is larger than 256 MiB ({MAX_INPUT} bytes)")
}

/// On Unix, opened with `O_NONBLOCK`: opening a FIFO for reading never
/// waits for a writer, and it is then refused, never read. A regular file
/// reads as without it.
#[cfg(unix)]
fn open_input(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open};

    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    Ok(File::from(open(path, flags, Mode::empty())?))
}

#[cfg(not(unix))]
fn open_input(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// `--check`: every difference, then a summary. Takes the plan by
/// reference: it cannot write it.
fn check(out: &mut impl Write, dir: &Path, plan: &Plan<'_>) -> io::Result<Result<u8, String>> {
    if plan.is_up_to_date() {
        writeln!(out, "{}: up to date", dir.display())?;
        return Ok(Ok(0));
    }
    differences(out, plan)?;
    writeln!(out, "{}: {}", dir.display(), summary(plan))?;
    Ok(Ok(DIFFERENT))
}

/// Writes the batch, then tells what was written. When writing is refused
/// before it starts, every difference and the summary instead.
fn write(out: &mut impl Write, dir: &Path, plan: Plan<'_>) -> io::Result<Result<u8, String>> {
    if plan.is_up_to_date() {
        writeln!(out, "{}: up to date", dir.display())?;
        return Ok(Ok(0));
    }
    // Taken before `apply` consumes the plan, shown only once it succeeded.
    let mut written = Vec::new();
    let (mut created, mut replaced) = (0, 0);
    for difference in plan.differences() {
        let path = difference.path().map_or_else(|| difference.to_string(), str::to_owned);
        match difference.kind() {
            DifferenceKind::Missing => {
                created += 1;
                written.push(format!("created {path}"));
            }
            DifferenceKind::Modified => {
                replaced += 1;
                written.push(format!("replaced {path}"));
            }
            _ => {}
        }
    }
    let mut refused = Vec::new();
    differences(&mut refused, &plan)?;
    let summary = summary(&plan);
    match plan.apply() {
        Ok(()) => {
            for line in written {
                writeln!(out, "{line}")?;
            }
            writeln!(
                out,
                "{}: {} written: {created} created, {replaced} replaced",
                dir.display(),
                files(created + replaced)
            )?;
            Ok(Ok(0))
        }
        Err(e @ output::Error::Blocked { .. }) => {
            out.write_all(&refused)?;
            writeln!(out, "{}: {summary}", dir.display())?;
            Ok(Err(e.to_string()))
        }
        Err(e) => Ok(Err(format!(
            "{e}\nthe output directory may have been partly updated; run cdk8s-crdgen with --check to see what differs"
        ))),
    }
}

/// Every difference, as `Difference` shows it (names read from the
/// directory escaped, never a file's contents), with the commands that
/// remove a stale entry by hand, which cdk8s-crdgen never runs.
fn differences(out: &mut impl Write, plan: &Plan<'_>) -> io::Result<()> {
    for difference in plan.differences() {
        writeln!(out, "{difference}")?;
        if let Some(commands) = difference.manual_removal() {
            writeln!(out, "    to remove it by hand, in the output directory: {commands}")?;
        }
    }
    Ok(())
}

/// The number of differences of each kind.
fn summary(plan: &Plan<'_>) -> String {
    let mut counts = [0usize; 6];
    for difference in plan.differences() {
        counts[match difference.kind() {
            DifferenceKind::Missing => 0,
            DifferenceKind::Modified => 1,
            DifferenceKind::Stale => 2,
            DifferenceKind::Unexpected => 3,
            DifferenceKind::Refused(_) => 4,
            _ => 5,
        }] += 1;
    }
    let [missing, modified, stale, unexpected, refused, other] = counts;
    let n = plan.differences().len();
    let mut summary = format!(
        "{n} difference{}: {missing} missing, {modified} modified, {stale} stale, {unexpected} unexpected, {refused} refused",
        if n == 1 { "" } else { "s" }
    );
    if other > 0 {
        summary.push_str(&format!(", {other} other"));
    }
    summary
}

fn files(n: usize) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}

/// Each protection of the inputs alone, which the tests of the binary
/// (`tests/cli.rs`) cannot isolate: there, the check before opening hides
/// the one after, and the size check the bounded read.
#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// Runs `f` on another thread, failing if it takes more than 10 s: what
    /// would wait forever fails instead.
    fn within_10s<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || send.send(f()));
        receive.recv_timeout(Duration::from_secs(10)).expect("still waiting after 10 s")
    }

    /// Opening a FIFO for reading, with no writer, returns at once, and the
    /// check once open refuses it.
    #[cfg(unix)]
    #[test]
    fn a_fifo_is_opened_without_waiting_then_refused() {
        let path = std::env::temp_dir().join(format!("cdk8s-crdgen-cli-fifo-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
        let opened = within_10s({
            let path = path.clone();
            move || open_input(&path).and_then(|file| file.metadata())
        });
        let refused = regular(&path, &opened.unwrap()).unwrap_err();
        fs::remove_file(&path).unwrap();
        assert_eq!(refused, format!("{path:?}: is not a regular file"));
    }

    #[test]
    fn reading_stops_one_byte_past_the_limit() {
        assert_eq!(read_at_most(&b"12345"[..], 5).unwrap(), Some(b"12345".to_vec()));
        assert_eq!(read_at_most(&b"12345"[..], 4).unwrap(), None);
        assert_eq!(read_at_most(&b""[..], 0).unwrap(), Some(Vec::new()));
        // A reader that never ends, as a file that keeps growing.
        assert_eq!(within_10s(|| read_at_most(io::repeat(b'a'), 1 << 20).unwrap()), None);
    }
}
