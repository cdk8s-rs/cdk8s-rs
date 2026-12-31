//! Glob matching as Helm applies it to the patterns of `.helmignore`: the
//! contract that Go documents for `filepath.Match` on Unix, implemented from
//! that documentation, with `/` as separator and `\` as escape everywhere.
//!
//! The documentation leaves out three behaviours, measured on Helm 4.3.3
//! (go1.27.4) and reproduced here. The runs (`*`) cut a pattern into sections:
//!
//! - after a run, a section takes the first place where it fits, and this is
//!   never revised, even if a later section then fails;
//! - that place is a byte offset, possibly inside a character, where `?` and
//!   a class consume a single byte, seen as U+FFFD;
//! - a malformed section is an error only if the sections before it fit.

use std::iter::Peekable;
use std::str::Chars;

/// One element of a section.
enum Element {
    /// Exactly this character.
    Literal(char),
    /// `?`: one character other than `/`.
    AnyChar,
    /// `[...]`: one character inside the inclusive ranges, or outside all of
    /// them when negated. There is no exception for `/`.
    Class { negated: bool, ranges: Vec<(char, char)> },
}

impl Element {
    /// The number of bytes this element consumes at `offset`, if it matches.
    fn consume(&self, name: &str, offset: usize) -> Option<usize> {
        let (c, len) = if name.is_char_boundary(offset) {
            let c = name[offset..].chars().next()?;
            (c, c.len_utf8())
        } else {
            (char::REPLACEMENT_CHARACTER, 1)
        };
        let accepted = match self {
            // The length tells a real U+FFFD from the byte of another character.
            Element::Literal(literal) => *literal == c && literal.len_utf8() == len,
            Element::AnyChar => c != '/',
            Element::Class { negated, ranges } => ranges.iter().any(|&(lo, hi)| lo <= c && c <= hi) != *negated,
        };
        accepted.then_some(len)
    }
}

/// Whether the whole of `name` matches `pattern`.
///
/// Fails when the pattern is malformed, unless the name is already refused by
/// the sections before the malformed one.
///
/// Each section is tried at most once per byte of the name, so the time is in
/// O(pattern * name), however many runs the pattern has.
pub(crate) fn glob_match(pattern: &str, name: &str) -> Result<bool, ()> {
    let mut chars = pattern.chars().peekable();
    let mut offset = 0;
    let mut after_run = false;
    loop {
        let (section, last) = parse_section(&mut chars)?;
        match place(&section, name, offset, after_run, last) {
            None => return Ok(false),
            Some(_) if last => return Ok(true),
            Some(end) => offset = end,
        }
        after_run = true;
    }
}

/// Whether no section of `pattern` is malformed, reached or not.
pub(crate) fn is_well_formed(pattern: &str) -> bool {
    let mut chars = pattern.chars().peekable();
    loop {
        match parse_section(&mut chars) {
            Err(()) => return false,
            Ok((_, last)) if last => return true,
            Ok(_) => {}
        }
    }
}

/// Places a section at `offset` or, after a run, at the first offset from
/// there that the run can reach, and returns where it ends. The last section
/// must also end the name; it is empty when the pattern ends with a run.
fn place(section: &[Element], name: &str, offset: usize, after_run: bool, last: bool) -> Option<usize> {
    let mut start = offset;
    loop {
        let end = section.iter().try_fold(start, |at, element| Some(at + element.consume(name, at)?));
        if end.is_some_and(|end| !last || end == name.len()) {
            return end;
        }
        // The run takes one more byte, if there is one and it is not `/`.
        if !after_run || name.as_bytes().get(start).is_none_or(|&byte| byte == b'/') {
            return None;
        }
        start += 1;
    }
}

/// Parses the next section and the run that ends it, consecutive `*` being one
/// run. The flag tells that the pattern ended instead: the section is the last.
fn parse_section(chars: &mut Peekable<Chars>) -> Result<(Vec<Element>, bool), ()> {
    let mut section = Vec::new();
    while let Some(c) = chars.next() {
        section.push(match c {
            '*' => {
                while chars.next_if_eq(&'*').is_some() {}
                return Ok((section, false));
            }
            '?' => Element::AnyChar,
            '[' => parse_class(chars)?,
            '\\' => Element::Literal(chars.next().ok_or(())?),
            // Includes `]`, `-` and `^`, which are special only in a class.
            _ => Element::Literal(c),
        });
    }
    Ok((section, true))
}

/// Parses a class, whose `[` is already consumed, up to its `]`.
fn parse_class(chars: &mut Peekable<Chars>) -> Result<Element, ()> {
    let negated = chars.next_if_eq(&'^').is_some();
    let mut ranges = Vec::new();
    // The end is looked for only after a range, so an empty class is refused.
    loop {
        let lo = parse_bound(chars)?;
        let hi = if chars.next_if_eq(&'-').is_some() { parse_bound(chars)? } else { lo };
        ranges.push((lo, hi));
        if chars.next_if_eq(&']').is_some() {
            return Ok(Element::Class { negated, ranges });
        }
    }
}

/// Parses one bound of a range: `-` and `]` must be escaped to be one.
fn parse_bound(chars: &mut Peekable<Chars>) -> Result<char, ()> {
    match chars.next().ok_or(())? {
        '-' | ']' => Err(()),
        '\\' => chars.next().ok_or(()),
        c => Ok(c),
    }
}

#[cfg(test)]
mod tests {
    use super::{glob_match, is_well_formed};

    #[track_caller]
    fn check(pattern: &str, matching: &[&str], other: &[&str]) {
        assert!(is_well_formed(pattern), "{pattern:?}");
        for name in matching {
            assert_eq!(glob_match(pattern, name), Ok(true), "{pattern:?} must match {name:?}");
        }
        for name in other {
            assert_eq!(glob_match(pattern, name), Ok(false), "{pattern:?} must not match {name:?}");
        }
    }

    /// For patterns whose malformed section is reached with any name. The names
    /// cover: nothing to read, a mismatch on the first character, a mismatch
    /// after `templates/`, and names that the well-formed part matches.
    #[track_caller]
    fn check_malformed(patterns: &[&str]) {
        let names = ["", "Chart.yaml", "templates/", "templates/web.yaml", "templates/a", "a", "-", "]", "\\", "["];
        for pattern in patterns {
            assert!(!is_well_formed(pattern), "{pattern:?}");
            for name in names {
                assert_eq!(glob_match(pattern, name), Err(()), "{pattern:?} is malformed, checked with {name:?}");
            }
        }
    }

    #[test]
    fn the_whole_name_must_match() {
        check("templates/web.yaml", &["templates/web.yaml"], &["", "templates", "templates/web-yaml"]);
        check("web.yaml", &["web.yaml"], &["a/web.yaml", "web.yam", "web.yaml/", "web.yaml.bak", "Web.yaml"]);
        check("web?", &["web1"], &["web12", "1web1"]);
        check("[vw]eb", &["web"], &["webs", "wweb"]);
    }

    #[test]
    fn other_characters_are_ordinary() {
        check("values]-^!.yaml", &["values]-^!.yaml"], &["values.yaml", "values]-^!_yaml"]);
        check("[v]]", &["v]"], &["v", "]", "v]]"]);
        check("a*z", &["a\nz", "a\0z", "a z"], &["a\nz\n", " az"]);
        check("web .yaml ", &["web .yaml "], &["web .yaml", "web.yaml"]);
    }

    #[test]
    fn a_star_matches_any_run_even_empty() {
        check("*.tgz", &[".tgz", "redis-1.2.tgz", ".tgz.tgz"], &["tgz", "redis.tgz.prov", "redis.tar"]);
        check("values*", &["values", "values.yaml", "values-prod.yaml"], &["value", "my-values"]);
        check("web*.yaml", &["web.yaml", "web-tls.yaml", "web.yaml.yaml"], &["web.yam", "we.yaml", "webyaml"]);
        // The text before and after a star may not overlap.
        check("test*test", &["testtest", "test-test"], &["test", "testest"]);
    }

    #[test]
    fn a_star_stops_at_a_separator() {
        check("templates/*", &["templates/", "templates/web.yaml"], &["templates", "templates/tests/a", "templates//"]);
        check("*", &["", "README.md"], &["/", "docs/", "/docs", "docs/README.md"]);
        check("charts*yaml", &["charts.yaml"], &["charts/yaml", "charts/sub/values.yaml"]);
    }

    #[test]
    fn consecutive_stars_are_one_star() {
        check("web***.yaml", &["web.yaml", "web-tls.yaml"], &["web/.yaml", "web1.yam", "we.yaml"]);
        check("***a***", &["a", "bab", "aaa"], &["", "b", "a/", "/a"]);
        check("charts/**/values.yaml", &["charts/sub/values.yaml"], &["charts/values.yaml", "charts/a/b/values.yaml"]);
    }

    #[test]
    fn a_section_keeps_the_first_place_where_it_fits() {
        // `-[^0]` takes `-b`, so the next run faces `-/`. Moving the section to
        // `-/` would match, but is not tried.
        check("*-[^0]*.tgz", &["a-b.tgz", "a-/c.tgz", "a-0-/c.tgz"], &["a-b-/c.tgz"]);
        check("*-[^0]*", &["a-/", "a-b-c"], &["a-b-/"]);
        check("docs*?[^.]*d", &["docs-/a.d"], &["docs--/a.d"]);
        check("*-db-*.yaml", &["a-db-b.yaml", "x-db-db-.yaml", "-db-.yaml.yaml"], &["a-db.yaml", "-db-yaml"]);
    }

    #[test]
    fn the_last_section_is_placed_at_the_end_of_the_name() {
        check("*-[^0]", &["a-b", "a-b-/", "a-b-c"], &["a-b-0", "a-b/", "a/-b"]);
        check("a*[^.]", &["ab", "a/", "abc/"], &["a", "a/b", "ab."]);
    }

    #[test]
    fn a_question_mark_matches_one_character_but_a_separator() {
        check("draft?", &["draft1", "draft?", "draft*"], &["draft", "draft12", "draf1"]);
        check("??.md", &["fr.md", "...md"], &[".md", "f.md", "fra.md"]);
        check("charts?sub", &["charts-sub"], &["charts/sub", "chartssub"]);
        check("job*?", &["job1", "job12"], &["job", "job/", "job1/2"]);
        check("job?*", &["job1", "job12"], &["job", "job/", "job1/2"]);
    }

    #[test]
    fn a_class_matches_one_of_its_characters() {
        check("web[xz2].yaml", &["webx.yaml", "webz.yaml", "web2.yaml"], &["weby.yaml", "web.yaml", "webxz.yaml"]);
        check("job-[3-6]", &["job-3", "job-4", "job-6"], &["job-2", "job-7", "job--", "job-"]);
        check("v[5-5]", &["v5"], &["v4", "v6", "v-"]);
        check("[b-dk2-4_]", &["b", "c", "d", "k", "2", "4", "_"], &["a", "e", "j", "l", "1", "5", "-", "", "bk"]);
    }

    #[test]
    fn a_caret_negates_only_in_first_place() {
        check("job[^0-9a]", &["job-", "jobb", "job^"], &["job0", "job5", "job9", "joba", "job", "job--"]);
        check("[a^]", &["a", "^"], &["b", ""]);
        check("[^^]", &["a", "!"], &["^", ""]);
        check("[\\^a]", &["^", "a"], &["b", "\\"]);
        // `!` is the negation of the shells, not of this contract.
        check("[!a]", &["!", "a"], &["b", "^"]);
    }

    #[test]
    fn special_characters_are_ordinary_in_a_class() {
        check("[*?]", &["*", "?"], &["a", "", "**"]);
        check("x[a[]y", &["xay", "x[y"], &["xy", "x]y"]);
        // Not a class of names: the first `]` closes, the second is ordinary.
        check("[[:alpha:]]", &["a]", ":]", "[]"], &["a", "b]", "z"]);
    }

    #[test]
    fn a_reversed_range_is_valid_and_empty() {
        check("web[9-0]", &[], &["web9", "web5", "web0", "web-", "web"]);
        check("[z-am]", &["m"], &["z", "a", "n", "-"]);
        check("[^z-a]", &["m", "z", "a", "/"], &["", "mm"]);
    }

    #[test]
    fn a_class_can_match_a_separator() {
        check("charts[^a]sub", &["charts/sub", "charts-sub"], &["chartsasub", "chartssub"]);
        check("charts[.-0]sub", &["charts.sub", "charts/sub", "charts0sub"], &["charts-sub", "charts1sub"]);
        check("charts[^/]sub", &["charts-sub"], &["charts/sub"]);
    }

    #[test]
    fn an_escaped_character_is_ordinary() {
        check("web\\*.yaml", &["web*.yaml"], &["web.yaml", "web1.yaml", "web\\*.yaml", "web\\.yaml"]);
        check("\\[a]", &["[a]"], &["a", "\\a", "\\[a]"]);
        // Also a character that needs no escape, with no meaning like a tab.
        check("\\tpl\\/\\]", &["tpl/]"], &["\tpl/]", "\\tpl/]"]);
        // Only the next character is covered.
        check("\\**", &["*", "*.yaml"], &["", "a", "\\*"]);
        check("\\\\*", &["\\", "\\web"], &["*", "\\/", "web"]);
        check("\\\\[ab]", &["\\a", "\\b"], &["[ab]", "\\[ab]", "a"]);
    }

    #[test]
    fn escapes_work_in_a_class() {
        check("[\\]\\-\\\\]", &["]", "-", "\\"], &["[", "a", ""]);
        check("[a\\-c]", &["a", "-", "c"], &["b", "\\"]);
        // Both bounds of a range: `+` to `-` contains `,`, `[` to `]` contains `\`.
        check("[\\+-\\-]", &["+", ",", "-"], &["*", ".", "\\"]);
        check("[\\[-\\]]", &["[", "\\", "]"], &["Z", "^", "-"]);
    }

    #[test]
    fn separators_must_be_written() {
        check("*/*/draft*", &["foo/bar/draft123", "//draft"], &["bar/draft", "a/foo/bar/draft"]);
        check("/*.txt", &["/a.txt", "/.txt"], &["a.txt", "/docs/a.txt", "//a.txt"]);
        check("charts/", &["charts/"], &["charts", "charts//", "charts/sub"]);
        // A backslash in a name is not one, and a leading dot is ordinary.
        check("charts*sub", &["charts\\sub"], &["charts/sub"]);
        check("*ignore", &[".helmignore", "ignore"], &["./.helmignore"]);
    }

    #[test]
    fn an_unclosed_or_empty_class_is_malformed() {
        check_malformed(&["[", "[^", "[a", "[^a", "[a-", "templates/[", "templates/[a-z.yaml", "*[a", "[a][b"]);
        // The only `]` is escaped, so it does not close.
        check_malformed(&["[\\]", "[a-\\]", "[^\\]"]);
        check_malformed(&["[]", "[^]", "templates/[]", "templates/[^].yaml", "**[]"]);
        // An early `]` is not taken as a member, as it would be in a shell.
        check_malformed(&["[]a]", "[^]a]"]);
    }

    #[test]
    fn a_missing_bound_or_escaped_character_is_malformed() {
        check_malformed(&["[-]", "[-a]", "[a-]", "[^-a]", "[^a-]", "[b-d-f]", "[a--]", "[--a]", "templates/[x-].yaml"]);
        // The faulty range comes after valid ones.
        check_malformed(&["[a0-9-]", "templates/[abc-]"]);
        check_malformed(&["\\", "a\\", "templates/web.yaml\\", "*\\", "\\\\\\", "[a]\\", "[\\", "[a-\\"]);
    }

    #[test]
    fn a_malformed_section_is_an_error_only_if_reached() {
        for (pattern, reached, not_reached) in [
            ("templates/*[a-", ["templates/", "templates/web.yaml", "templates/a/b"], ["", "Chart.yaml", "templates"]),
            ("*.yaml*[]", [".yaml", "Chart.yaml", "Chart.yaml/a"], ["", "README.md", "charts/values.yaml"]),
            ("web*-?*\\", ["web--", "web-1", "web1-22"], ["web", "web-", "web/-1"]),
            // The faulty section mismatches from its start.
            ("a*b*zz[", ["ab", "a-b-", "abb/"], ["a", "b", "a/b"]),
        ] {
            for name in reached {
                assert_eq!(glob_match(pattern, name), Err(()), "{pattern:?} must be refused with {name:?}");
            }
            for name in not_reached {
                assert_eq!(glob_match(pattern, name), Ok(false), "{pattern:?} must not match {name:?}");
            }
            assert!(!is_well_formed(pattern), "{pattern:?}");
        }
    }

    #[test]
    fn a_malformed_first_section_is_always_an_error() {
        check_malformed(&["zzz/[", "?????????????????????????[]", "[^a-z]/x/\\", "\\[["]);
        // A star in an unclosed class does not end the section.
        check_malformed(&["zzz[a*", "zzz[*.yaml", "zzz[^*/*"]);
    }

    #[test]
    fn a_whole_character_is_consumed_where_one_starts() {
        check("notes-?.txt", &["notes-é.txt", "notes-語.txt", "notes-🦀.txt"], &["notes-éé.txt", "notes-e\u{301}.txt"]);
        check("??", &["é語", "e\u{301}"], &["é", "🦀"]);
        check("*é", &["é", "café", "🦀é"], &["cafe", "è", "cafe\u{301}"]);
        check("\\é\\🦀", &["é🦀"], &["é", "\\é\\🦀"]);
        // Also after a run, when the section starts before the character.
        check("*.??", &[".éa", "a.é語"], &[".é", ".🦀"]);
    }

    #[test]
    fn classes_order_characters_by_scalar_value() {
        check("[é🦀]", &["é", "🦀"], &["è", "e", "🦁", "é🦀"]);
        check("[α-ω]", &["α", "λ", "ω"], &["Ω", "a", "ϊ"]);
        // Across the surrogates, and up to the last scalar value.
        check("[\u{d7ff}-\u{10ffff}]", &["\u{d7ff}", "\u{e000}", "\u{10ffff}"], &["\u{d7fe}", "z"]);
    }

    #[test]
    fn a_section_may_start_inside_a_character() {
        // `é` has 2 bytes, `語` 3 and `🦀` 4: past the first, 1, 2 and 3 can be
        // consumed one by one.
        check("*??.md", &["語.md", "🦀.md", "ab.md"], &["é.md", "a.md"]);
        check("*???.md", &["🦀.md", "aéb.md"], &["語.md", "aé.md"]);
        check("*[^語]*[^語]", &["語", "é語"], &["é", "a"]);
        check("*[^🦀]*?*[^🦀]", &["🦀"], &["語"]);
    }

    #[test]
    fn a_byte_inside_a_character_is_seen_as_the_replacement_character() {
        check("*[^é].md", &["é.md", "e.md"], &[".md"]);
        check("*[\u{fffd}]", &["é", "\u{fffd}"], &["e", ""]);
        check("*[語-🦀]", &["é", "語"], &["e"]);
        check("*[a-z]", &["éa"], &["é", "語"]);
        // A literal does not match there.
        check("*\u{fffd}", &["\u{fffd}", "é\u{fffd}"], &["é", "語", "🦀"]);
    }

    #[test]
    fn an_empty_pattern_or_name_is_valid() {
        check("", &[""], &["a", "/", " ", "\0"]);
        for pattern in ["?", "a", "/", "*a", "a*", "*?*", "[^a]", "[z-a]", "\\*"] {
            check(pattern, &[], &[""]);
        }
    }

    /// Trying the splits one after the other would never end here.
    #[test]
    fn long_patterns_and_names_stay_cheap() {
        let stars = "*-".repeat(60);
        let dashes = "-".repeat(3000);
        check(&format!("{stars}*.yaml"), &[&format!("{dashes}.yaml")], &[&dashes, &format!("{dashes}.yml")]);
        // As many dashes as the pattern needs, then one less.
        check(&stars, &[&"-".repeat(60)], &[&"-".repeat(59)]);
        // Nor does a long pattern or name need a deep stack.
        let name = "a".repeat(200_000);
        check("*", &["", &name], &[&format!("{name}/")]);
        check(&name, &[&name], &["a"]);
        check(&"*".repeat(200_000), &["", "web"], &["web/"]);
        check(&"*a".repeat(100_000), &[&name], &["a"]);
    }
}
