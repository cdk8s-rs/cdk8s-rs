//! Tells whether Windows accepts a file name or a relative path.
//! For the tests of `layout` only.
//!
//! The rules are those documented by Microsoft, section "Naming Conventions" of
//! <https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file>.
//! Limits of length and of a particular file system are not checked.

/// Why Windows refuses a name.
#[derive(Debug, PartialEq)]
pub enum Problem {
    Empty,
    ReservedCharacter(char),
    ControlCharacter(char),
    DeviceName,
    TrailingSpaceOrPeriod,
}

/// Checks one file or directory name. `.` and `..` are not names: they end with a period.
pub fn name_problem(name: &str) -> Option<Problem> {
    if name.is_empty() {
        return Some(Problem::Empty);
    }
    for c in name.chars() {
        match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => return Some(Problem::ReservedCharacter(c)),
            // Not `char::is_control`, which also covers 127 to 159: the page stops at 31.
            '\0'..='\x1f' => return Some(Problem::ControlCharacter(c)),
            _ => {}
        }
    }
    if name.ends_with([' ', '.']) {
        return Some(Problem::TrailingSpaceOrPeriod);
    }
    is_device(name).then_some(Problem::DeviceName)
}

/// Checks each component of a relative path with `/` separators. An absolute path has an empty first component.
pub fn path_problem(path: &str) -> Option<Problem> {
    path.split('/').filter(|component| !matches!(*component, "." | "..")).find_map(name_problem)
}

fn is_device(name: &str) -> bool {
    // The extensions start at the first period: NUL.tar.gz is NUL.
    let base = name.split_once('.').map_or(name, |(base, _)| base);
    // The page does not say what "nul .txt" gives. It is refused as a precaution: the spaces before the extension
    // are ignored, as if the name were "nul.txt".
    let base = base.trim_end_matches(' ').to_ascii_uppercase();
    if let Some(port) = base.strip_prefix("COM").or_else(|| base.strip_prefix("LPT")) {
        // Windows reads these three superscripts as digits. 0 is not in the list of the page.
        let mut chars = port.chars();
        return matches!((chars.next(), chars.next()), (Some('1'..='9' | '¹' | '²' | '³'), None));
    }
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list of the page, written in full so that it does not repeat the logic of `is_device`.
    const DEVICES: [&str; 28] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹",
        "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
    ];

    #[track_caller]
    fn accepted(names: &[&str]) {
        for name in names {
            assert_eq!(name_problem(name), None, "{name:?}");
            assert_eq!(path_problem(name), None, "{name:?} as a path");
        }
    }

    #[test]
    fn reserved_characters_are_refused_anywhere() {
        for c in ['<', '>', ':', '"', '/', '\\', '|', '?', '*'] {
            for name in [format!("{c}ab"), format!("a{c}b"), format!("ab{c}"), c.to_string()] {
                assert_eq!(name_problem(&name), Some(Problem::ReservedCharacter(c)), "{name:?}");
            }
        }
        accepted(&["a!#$%&'()+,-;=@[]^_`{}~b", "été", "日本語", "a²"]);
    }

    #[test]
    fn control_characters_are_refused_up_to_31() {
        for c in (0..32u8).map(char::from) {
            for name in [format!("{c}ab"), format!("a{c}b"), format!("ab{c}")] {
                assert_eq!(name_problem(&name), Some(Problem::ControlCharacter(c)), "{name:?}");
            }
        }
        accepted(&["a\x20b", "a\x7fb", "ab\x7f", "a\u{80}b"]);
    }

    #[test]
    fn device_names_are_refused_in_any_case_and_with_extensions() {
        for device in DEVICES {
            let lower = device.to_lowercase();
            let first_upper = format!("{}{}", &device[..1], &lower[1..]);
            let last_upper = format!("{}{}", &lower[..2], &device[2..]);
            for name in [device, &lower, &first_upper, &last_upper] {
                for suffix in ["", ".txt", ".tar.gz", ".a.b.c", "..txt", ".con"] {
                    let name = format!("{name}{suffix}");
                    assert_eq!(name_problem(&name), Some(Problem::DeviceName), "{name:?}");
                }
            }
        }
    }

    #[test]
    fn spaces_between_a_device_name_and_its_extension_are_ignored() {
        for name in ["nul .txt", "NUL   .tar.gz", "com1 .txt", "LPT³ .txt"] {
            assert_eq!(name_problem(name), Some(Problem::DeviceName), "{name:?}");
        }
        // The page says nothing of leading spaces either: they make another name.
        accepted(&[" nul", " nul.txt", "nul x.txt", "nul x", "file .txt", "com 1.txt"]);
    }

    #[test]
    fn names_close_to_a_device_name_are_accepted() {
        accepted(&["conx", "xcon", "_con", "con_", "con-1", "console.txt", "co", "nul1", "aux2.txt", "prn0"]);
        accepted(&["a.con", "a.nul.txt", ".con", ".nul.txt"]);
        accepted(&["com", "lpt", "com.txt", "lpt.1", "com10", "lpt11.txt", "com1x", "com¹¹", "com1¹", "comx", "xcom1"]);
        // Neither 0 nor the other superscripts are in the list.
        accepted(&["com0", "LPT0", "COM0.txt", "com⁰", "lpt⁴"]);
    }

    #[test]
    fn a_name_does_not_end_with_a_space_or_a_period() {
        for name in ["a ", "a.", "a.txt ", "a.txt.", "a. ", "a .", "a..", " ", "...", ".a.", "nul.", "nul "] {
            assert_eq!(name_problem(name), Some(Problem::TrailingSpaceOrPeriod), "{name:?}");
            let path = format!("{name}/b");
            assert_eq!(path_problem(&path), Some(Problem::TrailingSpaceOrPeriod), "{path:?}");
        }
        accepted(&[".temp", "..temp", "...a", ".a.b", " a", "a b", "a..b", "a. b"]);
    }

    #[test]
    fn a_slash_separates_the_components_of_a_path_only() {
        for path in ["a/b", "src/v1.2/mod.rs", ".github/a b/c.yml"] {
            assert_eq!(name_problem(path), Some(Problem::ReservedCharacter('/')), "{path:?}");
            assert_eq!(path_problem(path), None, "{path:?}");
        }
    }

    #[test]
    fn every_component_of_a_path_is_checked() {
        for (bad, problem) in [
            ("nul", Problem::DeviceName),
            ("Aux.d", Problem::DeviceName),
            ("a:b", Problem::ReservedCharacter(':')),
            ("a\\b", Problem::ReservedCharacter('\\')),
            ("a\nb", Problem::ControlCharacter('\n')),
            ("a.", Problem::TrailingSpaceOrPeriod),
        ] {
            for path in [bad.to_string(), format!("{bad}/x/y"), format!("x/{bad}/y"), format!("x/y/{bad}")] {
                assert_eq!(path_problem(&path).as_ref(), Some(&problem), "{path:?}");
            }
        }
    }

    #[test]
    fn dots_are_components_of_a_path_but_not_names() {
        for dots in [".", ".."] {
            assert_eq!(name_problem(dots), Some(Problem::TrailingSpaceOrPeriod), "{dots:?}");
            for path in [dots.to_string(), format!("{dots}/a"), format!("a/{dots}/b"), format!("a/{dots}")] {
                assert_eq!(path_problem(&path), None, "{path:?}");
            }
        }
        assert_eq!(path_problem("a/.../b"), Some(Problem::TrailingSpaceOrPeriod));
        // Dots do not end the check of the path.
        assert_eq!(path_problem("../nul"), Some(Problem::DeviceName));
    }

    #[test]
    fn empty_components_and_absolute_paths_are_refused() {
        assert_eq!(name_problem(""), Some(Problem::Empty));
        for path in ["", "/", "/a", "a/", "a//b", "//server/share"] {
            assert_eq!(path_problem(path), Some(Problem::Empty), "{path:?}");
        }
        assert_eq!(path_problem("C:/a"), Some(Problem::ReservedCharacter(':')));
    }

    #[test]
    fn valid_unix_paths_can_be_refused() {
        for (path, problem) in [
            ("crds/apps:v1.rs", Problem::ReservedCharacter(':')),
            ("what?.txt", Problem::ReservedCharacter('?')),
            ("dir\\file", Problem::ReservedCharacter('\\')),
            ("tab\there", Problem::ControlCharacter('\t')),
            ("src/aux.rs", Problem::DeviceName),
            ("notes.", Problem::TrailingSpaceOrPeriod),
        ] {
            assert_eq!(path_problem(path), Some(problem), "{path:?}");
        }
    }
}
