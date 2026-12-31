//! `.helmignore` as Helm 4.3.3 applies it (`pkg/ignore/rules.go`,
//! `pkg/chart/v2/loader/directory.go`), so that the static checks look at
//! exactly the files Helm loads.
//!
//! - Only the top chart's `.helmignore` is read; subcharts in `charts/` are
//!   filtered by it too, with their paths from the top chart. The rule
//!   `templates/.?*` is always added last.
//! - One pattern per line, trimmed; empty lines and `#` lines are skipped;
//!   `**` is an error, as is a malformed pattern. Helm lets some malformed
//!   patterns through, then logs an error when it matches them: they are
//!   refused here first, with their line.
//! - `!` negates, a trailing `/` matches directories only, a leading `/`
//!   anchors. A pattern with a `/` matches the whole path, one without
//!   matches the base name.
//! - Patterns are tried in order. A directory that is ignored hides its
//!   whole contents.
//! - Negation is Helm's, not gitignore's: a negated pattern that does *not*
//!   match ignores the path, one that matches goes on to the next pattern.

use crate::glob::{glob_match, is_well_formed};

/// One parsed pattern.
#[derive(Debug)]
struct Pattern {
    /// Without `!`, the trailing `/` or the leading `/`.
    glob: String,
    negate: bool,
    must_dir: bool,
    /// `/` in the pattern (or a leading `/`): matched against the whole path.
    whole_path: bool,
}

/// The rules of a chart.
#[derive(Debug)]
pub(crate) struct Rules {
    patterns: Vec<Pattern>,
}

impl Rules {
    /// The rules of `.helmignore` (`None`: no file), then Helm's default.
    /// An error names the line, as a fixed phrase.
    pub(crate) fn parse(file: Option<&str>) -> Result<Self, String> {
        let mut rules = Self { patterns: Vec::new() };
        for (index, line) in file.unwrap_or_default().lines().enumerate() {
            let line = if index == 0 { line.strip_prefix('\u{feff}').unwrap_or(line) } else { line };
            rules.add(line).map_err(|why| format!(".helmignore line {}: {why}", index + 1))?;
        }
        rules.add("templates/.?*").expect("the default rule is valid");
        Ok(rules)
    }

    fn add(&mut self, rule: &str) -> Result<(), &'static str> {
        let rule = rule.trim();
        if rule.is_empty() || rule.starts_with('#') {
            return Ok(());
        }
        if rule.contains("**") {
            return Err("double-star (**) syntax is not supported");
        }
        // Helm checks the raw rule, `!` and `/` included.
        if !is_well_formed(rule) {
            return Err("invalid pattern");
        }
        let (negate, rule) = match rule.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, rule),
        };
        let (must_dir, rule) = match rule.strip_suffix('/') {
            Some(rest) => (true, rest),
            None => (false, rule),
        };
        let (anchored, rule) = match rule.strip_prefix('/') {
            Some(rest) => (true, rest),
            None => (false, rule),
        };
        self.patterns.push(Pattern {
            glob: rule.to_owned(),
            negate,
            must_dir,
            whole_path: anchored || rule.contains('/'),
        });
        Ok(())
    }

    /// Whether Helm leaves out `path` (relative to the top chart, `/`
    /// separated).
    pub(crate) fn ignore(&self, path: &str, is_dir: bool) -> bool {
        if path.is_empty() || path == "." || path == "./" {
            return false;
        }
        for pattern in &self.patterns {
            let target = if pattern.whole_path { path } else { path.rsplit('/').next().unwrap_or(path) };
            // A malformed pattern that passed the check matches nothing.
            let matches = glob_match(&pattern.glob, target).unwrap_or(false);
            if pattern.negate {
                if pattern.must_dir && !is_dir {
                    return true;
                }
                if !matches {
                    return true;
                }
                continue;
            }
            if pattern.must_dir && !is_dir {
                continue;
            }
            if matches {
                return true;
            }
        }
        false
    }

    /// Whether `path` or one of its parent directories is ignored.
    pub(crate) fn hides(&self, path: &str, is_dir: bool) -> bool {
        let segments: Vec<&str> = path.split('/').collect();
        (1..segments.len()).any(|n| self.ignore(&segments[..n].join("/"), true)) || self.ignore(path, is_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(file: &str) -> Rules {
        Rules::parse(Some(file)).unwrap()
    }

    #[test]
    fn helm_rules() {
        let r = rules("# comment\n\n*.txt\n/top.yaml\ntemplates/skip-*.yaml\ndocs/\n");
        assert!(r.ignore("notes.txt", false) && r.ignore("templates/a/notes.txt", false));
        assert!(r.ignore("top.yaml", false) && !r.ignore("templates/top.yaml", false));
        assert!(r.ignore("templates/skip-a.yaml", false) && !r.ignore("charts/sub/templates/skip-a.yaml", false));
        assert!(r.ignore("docs", true) && !r.ignore("docs", false));
        assert!(r.hides("docs/templates/a.yaml", false));
        // The default rule: hidden files directly under the top templates/.
        assert!(r.ignore("templates/.hidden.yaml", false));
        assert!(!r.ignore("charts/sub/templates/.hidden.yaml", false));
        assert!(!rules("").ignore("templates/a.yaml", false));
        assert!(Rules::parse(None).unwrap().ignore("templates/.x", false));
    }

    #[test]
    fn helm_negation_is_not_gitignore_negation() {
        // A negated pattern that does not match ignores the path.
        let r = rules("!keep.yaml\n");
        assert!(r.ignore("templates/other.yaml", false));
        assert!(!r.ignore("templates/keep.yaml", false));
        // `!dir/` ignores every file.
        assert!(rules("!dir/\n").ignore("a.yaml", false));
    }

    #[test]
    fn a_pattern_malformed_without_its_slash_matches_nothing() {
        // Well formed with its `/`, then left with a lone `\`.
        let r = rules("docs\\/\n");
        assert!(!r.ignore("docs", true) && !r.ignore("docs\\", true) && !r.ignore("docs/", true));
    }

    #[test]
    fn invalid_files_are_errors() {
        assert_eq!(
            Rules::parse(Some("ok\ntemplates/**/x\n")).unwrap_err(),
            ".helmignore line 2: double-star (**) syntax is not supported"
        );
        // Helm accepts the second one: its check stops at `x`, before `[a`.
        for malformed in ["[a\n", "x*[a\n"] {
            assert_eq!(Rules::parse(Some(malformed)).unwrap_err(), ".helmignore line 1: invalid pattern");
        }
        assert!(Rules::parse(Some("\u{feff}*.txt\n")).unwrap().ignore("a.txt", false));
    }
}
