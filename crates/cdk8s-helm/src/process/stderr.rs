//! Helm's stderr, read as structured records rather than searched for text.
//!
//! Helm 4 logs with `log/slog`'s text handler, one record per line:
//! `level=INFO msg="skipping unknown hooks" hookTypes="pre-install, foo"`.
//! A key or value is bare, or quoted with Go's `strconv.Quote` when it is
//! empty or holds a space, `=`, `"` or a non-printable character. Every other
//! line is plain text, such as the final `Error: …` of a failure.

/// One line of stderr.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    Record(Record),
    Text(String),
}

/// A `log/slog` record: its attributes in order, `level` and `msg` included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) attrs: Vec<(String, String)>,
}

impl Record {
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub(crate) fn level(&self) -> &str {
        self.get("level").unwrap_or_default()
    }

    pub(crate) fn msg(&self) -> &str {
        self.get("msg").unwrap_or_default()
    }
}

/// The lines of stderr, each a record or plain text. Empty lines are left
/// out. `text` is stderr as written (lossy UTF-8).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stderr {
    pub(crate) lines: Vec<Line>,
    pub(crate) text: String,
}

/// The longest error message kept from stderr, in characters.
#[cfg(test)]
const MESSAGE_MAX: usize = 1000;

impl Stderr {
    pub(crate) fn parse(text: &str) -> Self {
        let lines = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| record(l).map_or_else(|| Line::Text(l.to_owned()), Line::Record))
            .collect();
        Self { lines, text: text.to_owned() }
    }

    #[cfg(test)]
    pub(crate) fn records(&self) -> impl Iterator<Item = &Record> {
        self.lines.iter().filter_map(|l| match l {
            Line::Record(r) => Some(r),
            Line::Text(_) => None,
        })
    }

    /// Helm's own summary of a failure: its `Error: ` lines, joined, with
    /// control characters escaped and at most [`MESSAGE_MAX`] characters.
    /// It may quote values: only for an explicit diagnostic.
    #[cfg(test)]
    pub(crate) fn error_message(&self) -> Option<String> {
        let errors: Vec<&str> = self
            .lines
            .iter()
            .filter_map(|l| match l {
                Line::Text(t) => t.strip_prefix("Error: "),
                Line::Record(_) => None,
            })
            .collect();
        (!errors.is_empty()).then(|| printable(&errors.join("; "), MESSAGE_MAX))
    }
}

/// `text` with control characters escaped, cut at `max` characters.
#[cfg(test)]
pub(crate) fn printable(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i == max {
            out.push('…');
            break;
        }
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// A line as a record: `key=value` pairs separated by single spaces, with
/// `level` and `msg` among them. `None` for anything else.
fn record(line: &str) -> Option<Record> {
    let mut attrs = Vec::new();
    let mut rest = line;
    while !rest.is_empty() {
        let (key, after) = token(rest, true)?;
        let after = after.strip_prefix('=')?;
        let (value, after) = token(after, false)?;
        attrs.push((key, value));
        rest = match after.strip_prefix(' ') {
            Some(r) if !r.is_empty() => r,
            Some(_) => return None,
            None if after.is_empty() => after,
            None => return None,
        };
    }
    let record = Record { attrs };
    (record.get("level").is_some() && record.get("msg").is_some()).then_some(record)
}

/// A bare or quoted key or value at the start of `s`, and what follows it.
fn token(s: &str, key: bool) -> Option<(String, &str)> {
    if s.starts_with('"') {
        let end = closing_quote(s)?;
        return Some((unquote(&s[..=end])?, &s[end + 1..]));
    }
    let end = s.find(|c: char| c == ' ' || (key && c == '=')).unwrap_or(s.len());
    let bare = &s[..end];
    if bare.is_empty() || bare.contains(['"', '=']) || bare.chars().any(char::is_control) {
        return None;
    }
    Some((bare.to_owned(), &s[end..]))
}

/// The index of the quote that closes the one `s` starts with.
fn closing_quote(s: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in s.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some(i),
            _ => {}
        }
    }
    None
}

/// Go's `strconv.Unquote` for a double-quoted string. Bytes written as
/// `\x` or octal that are not UTF-8 become U+FFFD.
pub(crate) fn unquote(quoted: &str) -> Option<String> {
    let inner = quoted.strip_prefix('"')?.strip_suffix('"')?;
    let mut bytes = Vec::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return None,
            '\\' => {}
            c => {
                bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                continue;
            }
        }
        let c = match chars.next()? {
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\x0b',
            '\\' => '\\',
            '"' => '"',
            'x' => {
                bytes.push(u8::from_str_radix(&take(&mut chars, 2)?, 16).ok()?);
                continue;
            }
            d @ '0'..='7' => {
                let digits = format!("{d}{}", take(&mut chars, 2)?);
                bytes.push(u8::try_from(u32::from_str_radix(&digits, 8).ok()?).ok()?);
                continue;
            }
            'u' => char::from_u32(u32::from_str_radix(&take(&mut chars, 4)?, 16).ok()?)?,
            'U' => char::from_u32(u32::from_str_radix(&take(&mut chars, 8)?, 16).ok()?)?,
            _ => return None,
        };
        bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn take(chars: &mut std::str::Chars<'_>, n: usize) -> Option<String> {
    let s: String = chars.by_ref().take(n).collect();
    (s.chars().count() == n && s.chars().all(|c| c.is_ascii_hexdigit())).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attrs(line: &str) -> Vec<(String, String)> {
        record(line).unwrap_or_else(|| panic!("not a record: {line}")).attrs
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn helm_4_3_3_records_are_parsed() {
        // Verbatim from Helm 4.3.3 (`edge-chart` of the study).
        assert_eq!(
            attrs(r#"level=INFO msg="skipping unknown hooks" hookTypes=bogus"#),
            pairs(&[("level", "INFO"), ("msg", "skipping unknown hooks"), ("hookTypes", "bogus")])
        );
        assert_eq!(attrs(r#"level=INFO msg="skipping unknown hooks" hookTypes="""#)[2].1, "");
        assert_eq!(
            attrs(r#"level=INFO msg="skipping unknown hooks" hookTypes="pre-install, foo""#)[2].1,
            "pre-install, foo"
        );
        let error = attrs(
            r#"level=ERROR msg="release name check failed" error="release name \"-rel\": invalid release name, must match regex ^[a-z0-9]([-a-z0-9]*[a-z0-9])?(\\.[a-z0-9]([-a-z0-9]*[a-z0-9])?)*$""#,
        );
        assert_eq!(
            error[2].1,
            r#"release name "-rel": invalid release name, must match regex ^[a-z0-9]([-a-z0-9]*[a-z0-9])?(\.[a-z0-9]([-a-z0-9]*[a-z0-9])?)*$"#
        );
    }

    #[test]
    fn other_lines_are_text() {
        for line in [
            "Error: path \"/x\" not found",
            "WARNING: this chart is deprecated",
            "level=INFO",                    // no msg
            "msg=x",                         // no level
            "level=INFO msg=\"unterminated", // bad quoting
            "level=INFO msg=a  x=b",         // double space
            "level=INFO msg=a x",            // no value
            "level=INFO msg=a x=\"b\"c",     // junk after a quote
            "level=INFO msg=a\"b",           // quote in a bare value
            "level=INFO msg=a ",             // trailing space
        ] {
            assert_eq!(Stderr::parse(line).lines, [Line::Text(line.to_owned())], "{line}");
        }
    }

    #[test]
    fn go_unquote() {
        assert_eq!(unquote(r#""a\tb\n\"c\" \\ é \x41 \101 \U0001F600""#).as_deref(), Some("a\tb\n\"c\" \\ é A A 😀"));
        assert_eq!(unquote(r#""\xff""#).as_deref(), Some("\u{fffd}"));
        for bad in [r#""\q""#, r#""\x4""#, r#""\u12""#, r#""a"b""#, r#""\777""#, "\"a", r#""\UFFFFFFFF""#] {
            assert_eq!(unquote(bad), None, "{bad}");
        }
    }

    #[test]
    fn error_message_is_helm_s_error_lines_escaped_and_bounded() {
        let stderr = Stderr::parse("level=ERROR msg=x error=y\nError: one\x1b[31m\nnoise\nError: two\n");
        assert_eq!(stderr.records().count(), 1);
        assert_eq!(stderr.error_message().as_deref(), Some("one\\u{1b}[31m; two"));
        assert_eq!(Stderr::parse("noise\n").error_message(), None);
        let long = format!("Error: {}", "x".repeat(5000));
        assert_eq!(Stderr::parse(&long).error_message().unwrap().chars().count(), MESSAGE_MAX + 1);
    }
}
