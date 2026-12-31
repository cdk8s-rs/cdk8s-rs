//! Objects Helm dropped: the stderr of a render, read line by line against
//! a narrow contract, which the canary checks for the drop record on the
//! binary in use (Helm 4.3.3).
//!
//! **What Helm 4.3.3 writes there** [source and measured]. A `log/slog`
//! text handler on stderr, without `time`; `DEBUG` records only with
//! `--debug`, which is never passed (`internal/logging`). The records a
//! local `helm template` can write, without lint mode or a cluster:
//! - `level=INFO msg="skipping unknown hooks" hookTypes=…`: one per object
//!   dropped for an unknown hook event (`manifest_sorter.go`);
//! - `level=WARN msg="this chart is deprecated"` (`pkg/cmd/install.go`);
//! - `level=INFO msg="warning: …"`: values coalescing (`coalesce.go`,
//!   through `log.Printf`). Helm ignored a value, or a chart default, whose
//!   shape did not match, and the message quotes it;
//! - dependency warnings (`returned non-bool value`, `ImportValues missing
//!   table…`): Helm ignored a condition, a tag or an import;
//! - `found symbolic link in path…`, `.helmignore` compile errors: cannot
//!   happen on the private copy, which holds no link and whose
//!   `.helmignore` is checked first.
//!
//! Over the ten charts of the study, a successful render wrote only the
//! deprecation record (grafana).
//!
//! **The contract.** Each non-empty line must be exactly one of:
//! - **the drop record**: attributes `level`, `msg`, `hookTypes`, in that
//!   order, `level=INFO`, `msg="skipping unknown hooks"`. It is counted,
//!   and any count above 0 fails the build;
//! - **the deprecation record**: attributes `level` and `msg` only,
//!   `level=WARN`, `msg="this chart is deprecated"`. It is accepted, kept as
//!   sensitive.
//!
//! Anything else fails the render, with a fixed phrase:
//! - a values or dependency warning: the output would not reflect what was
//!   asked;
//! - a drop record in another format;
//! - a `DEBUG` or unknown level;
//! - a malformed record, or a line that is not a record.
//!
//! No line is ever taken as proof of a drop unless it is the exact record,
//! and no line's content reaches an ordinary message.

use crate::process::stderr::{Line, Record, Stderr};

/// The `msg` of the record Helm 4 writes for each object it drops.
pub(crate) const SKIPPED_MSG: &str = "skipping unknown hooks";
const DROP_KEYS: [&str; 3] = ["level", "msg", "hookTypes"];
const DEPRECATED_MSG: &str = "this chart is deprecated";
const PLAIN_KEYS: [&str; 2] = ["level", "msg"];
/// The levels `log/slog` writes. `DEBUG` is one, but never written here.
const LEVELS: [&str; 4] = ["DEBUG", "INFO", "WARN", "ERROR"];

/// Why a line is unexpected; each is a fixed phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unexpected {
    NotARecord,
    Malformed,
    UnknownLevel,
    Debug,
    DropInAnotherFormat,
    IgnoredValues,
    Other,
}

impl Unexpected {
    pub(crate) fn phrase(self) -> &'static str {
        match self {
            Unexpected::NotARecord => "not a log record",
            Unexpected::Malformed => "a malformed log record",
            Unexpected::UnknownLevel => "a log record with an unknown level",
            Unexpected::Debug => "a DEBUG record, which Helm writes only with --debug",
            Unexpected::DropInAnotherFormat => "a record about dropped hooks in a format the canary did not verify",
            Unexpected::IgnoredValues => {
                "a warning that Helm ignored part of the values, a chart default or a dependency setting, \
                 so the output would not reflect them"
            }
            Unexpected::Other => "a log record cdk8s-helm does not expect from a local render",
        }
    }
}

fn keys(record: &Record) -> impl Iterator<Item = &str> {
    record.attrs.iter().map(|(k, _)| k.as_str())
}

/// The exact drop record.
pub(crate) fn is_drop(record: &Record) -> bool {
    keys(record).eq(DROP_KEYS) && record.level() == "INFO" && record.msg() == SKIPPED_MSG
}

/// The exact deprecation record.
fn is_deprecation(record: &Record) -> bool {
    keys(record).eq(PLAIN_KEYS) && record.level() == "WARN" && record.msg() == DEPRECATED_MSG
}

/// Why a record that is neither accepted record is refused: only to choose
/// the phrase; every such record fails.
fn classify(record: &Record) -> Unexpected {
    let msg = record.msg();
    let lower = msg.to_ascii_lowercase();
    if record.level() == "DEBUG" {
        Unexpected::Debug
    } else if !LEVELS.contains(&record.level()) {
        Unexpected::UnknownLevel
    } else if lower.contains("unknown hook") || keys(record).any(|k| k.to_ascii_lowercase().contains("hook")) {
        Unexpected::DropInAnotherFormat
    } else if msg.starts_with("warning: ")
        || msg == "returned non-bool value"
        || msg == "the method PathValue returned error"
        || msg.starts_with("ImportValues missing table")
    {
        Unexpected::IgnoredValues
    } else {
        Unexpected::Other
    }
}

/// How many objects Helm dropped, or the first unexpected line (its number,
/// from 1, among the non-empty lines) and why.
pub(crate) fn scan(stderr: &Stderr) -> Result<usize, (usize, Unexpected)> {
    let mut drops = 0;
    for (index, line) in stderr.lines.iter().enumerate() {
        let number = index + 1;
        match line {
            Line::Text(text) => {
                let trimmed = text.trim_start();
                let record_like =
                    trimmed.starts_with("level=") || trimmed.starts_with("time=") || text.contains("msg=");
                return Err((number, if record_like { Unexpected::Malformed } else { Unexpected::NotARecord }));
            }
            Line::Record(record) if is_drop(record) => drops += 1,
            Line::Record(record) if is_deprecation(record) => {}
            Line::Record(record) => return Err((number, classify(record))),
        }
    }
    Ok(drops)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_text(text: &str) -> Result<usize, (usize, Unexpected)> {
        scan(&Stderr::parse(text))
    }

    const DROP_A: &str = r#"level=INFO msg="skipping unknown hooks" hookTypes=bogus"#;
    const DROP_B: &str = r#"level=INFO msg="skipping unknown hooks" hookTypes="pre-install, foo""#;

    #[test]
    fn exact_drop_records_are_counted() {
        assert_eq!(scan_text(""), Ok(0));
        assert_eq!(scan_text(DROP_A), Ok(1));
        assert_eq!(scan_text(&format!("{DROP_A}\n{DROP_B}\n")), Ok(2));
        // Helm 4.3.3 writes an empty hookTypes as `""`.
        assert_eq!(scan_text(r#"level=INFO msg="skipping unknown hooks" hookTypes="""#), Ok(1));
    }

    const DEPRECATED: &str = r#"level=WARN msg="this chart is deprecated""#;

    #[test]
    fn only_the_deprecation_record_is_accepted_besides_drops() {
        assert_eq!(scan_text(DEPRECATED), Ok(0));
        assert_eq!(scan_text(&format!("{DEPRECATED}\n{DROP_A}")), Ok(1));
        // Every other record Helm 4.3.3 can write in a local render fails.
        let cases = [
            // Measured: values coalescing, which quotes the value it ignored.
            (
                r#"level=INFO msg="warning: destination for c.db.password is a table. Ignoring non-table value (x)""#,
                Unexpected::IgnoredValues,
            ),
            (
                r#"level=INFO msg="warning: cannot overwrite table with non table for c.tls (map[])""#,
                Unexpected::IgnoredValues,
            ),
            (r#"level=INFO msg="warning: skipped value for c.x.y: Not a table.""#, Unexpected::IgnoredValues),
            (r#"level=WARN msg="returned non-bool value" path=sub.enabled chart=sub"#, Unexpected::IgnoredValues),
            (r#"level=WARN msg="ImportValues missing table from chart" chart=sub error=x"#, Unexpected::IgnoredValues),
            (
                r#"level=INFO msg="found symbolic link in path. Contents of linked file included and used" path=a resolved=b"#,
                Unexpected::Other,
            ),
            (r#"level=ERROR msg="failed to compile" rule=x error=y"#, Unexpected::Other),
            (r#"level=DEBUG msg="Chart path" path=/x"#, Unexpected::Debug),
            (r#"level=ERROR msg=x"#, Unexpected::Other),
            // The deprecation record in another shape.
            (r#"level=INFO msg="this chart is deprecated""#, Unexpected::Other),
            (r#"level=WARN msg="this chart is deprecated" chart=c"#, Unexpected::Other),
            (r#"level=WARN msg="This chart is deprecated""#, Unexpected::Other),
            // A values path that mentions hooks: refused, never a drop.
            (
                r#"level=INFO msg="warning: destination for c.unknown hooks is a table. Ignoring non-table value (x)""#,
                Unexpected::DropInAnotherFormat,
            ),
        ];
        for (line, why) in cases {
            assert_eq!(scan_text(line), Err((1, why)), "{line}");
            assert_eq!(scan_text(&format!("{DEPRECATED}\n{line}")), Err((2, why)), "{line}");
        }
    }

    #[test]
    fn a_value_cannot_forge_a_record_through_a_warning() {
        // Go quotes a msg that holds a line break or quotes: one line, one
        // record, and a values warning, not a drop.
        let line = r#"level=INFO msg="warning: destination for c.a is a table. Ignoring non-table value (x\nlevel=INFO msg=\"skipping unknown hooks\" hookTypes=y)""#;
        assert_eq!(Stderr::parse(line).lines.len(), 1);
        assert_eq!(scan_text(line), Err((1, Unexpected::DropInAnotherFormat)));
    }

    #[test]
    fn every_other_format_fails_and_is_never_counted() {
        let cases = [
            // Case.
            (r#"level=INFO msg="Skipping unknown hooks" hookTypes=x"#, Unexpected::DropInAnotherFormat),
            (r#"level=INFO msg="skipping Unknown Hooks" hookTypes=x"#, Unexpected::DropInAnotherFormat),
            (r#"level=info msg="skipping unknown hooks" hookTypes=x"#, Unexpected::UnknownLevel),
            (r#"level=DEBUG msg="skipping unknown hooks" hookTypes=x"#, Unexpected::Debug),
            (r#"Level=INFO msg="skipping unknown hooks" hookTypes=x"#, Unexpected::Malformed),
            // Level.
            (r#"level=WARN msg="skipping unknown hooks" hookTypes=x"#, Unexpected::DropInAnotherFormat),
            (r#"level=NOTICE msg="anything""#, Unexpected::UnknownLevel),
            (r#"level=INFO msg="anything""#, Unexpected::Other),
            // Attributes: missing, extra, renamed, reordered.
            (r#"level=INFO msg="skipping unknown hooks""#, Unexpected::DropInAnotherFormat),
            (
                r#"time=2026-01-01T00:00:00Z level=INFO msg="skipping unknown hooks" hookTypes=x"#,
                Unexpected::DropInAnotherFormat,
            ),
            (r#"level=INFO msg="skipping unknown hooks" hookTypes=x object=y"#, Unexpected::DropInAnotherFormat),
            (r#"level=INFO msg="skipping unknown hooks" hooktypes=x"#, Unexpected::DropInAnotherFormat),
            (r#"level=INFO hookTypes=x msg="skipping unknown hooks""#, Unexpected::DropInAnotherFormat),
            (r#"level=INFO msg="skipped unknown hooks" hookTypes=x"#, Unexpected::DropInAnotherFormat),
            (r#"level=INFO msg="something else" hookTypes=x"#, Unexpected::DropInAnotherFormat),
            // Malformed records.
            (r#"level=INFO msg="skipping unknown hooks hookTypes=x"#, Unexpected::Malformed),
            (r#"level=INFO  msg="skipping unknown hooks" hookTypes=x"#, Unexpected::Malformed),
            (r#"level=INFO msg=skipping unknown hooks hookTypes=x"#, Unexpected::Malformed),
            (r#"msg="skipping unknown hooks" hookTypes=x"#, Unexpected::Malformed),
            // Not records: never proof of a drop.
            ("skipping unknown hooks", Unexpected::NotARecord),
            ("Skipping unknown hooks: bogus", Unexpected::NotARecord),
            ("WARNING: this chart is deprecated", Unexpected::NotARecord),
        ];
        for (line, why) in cases {
            assert_eq!(scan_text(line), Err((1, why)), "{line}");
            // Among exact drops, it still fails, at its own line.
            assert_eq!(scan_text(&format!("{DROP_A}\n{line}\n{DROP_B}")), Err((2, why)), "{line}");
        }
    }
}
