//! How a path in a JSON document is shown in messages.

use std::fmt::Write as _;

/// Appends `.key`, or `["key"]` when the key is not a plain identifier.
///
/// The quoted form is Rust's: quotes, backslashes, control characters and
/// invisible ones are escaped, so a key can neither end the quotes nor
/// start a line of its own, and two different keys never give one text.
pub(crate) fn push_key(path: &mut String, key: &str) {
    let plain = key.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if plain {
        path.push('.');
        path.push_str(key);
    } else {
        let _ = write!(path, "[{key:?}]");
    }
}

/// A path for messages: `spec.replicas`, or `(document root)`.
pub(crate) fn display(path: &str) -> &str {
    match path.strip_prefix('.') {
        Some(rest) => rest,
        None if path.is_empty() => "(document root)",
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(keys: &[&str]) -> String {
        let mut path = String::new();
        for key in keys {
            push_key(&mut path, key);
        }
        display(&path).to_owned()
    }

    #[test]
    fn plain_keys_are_joined_and_others_quoted() {
        assert_eq!(path(&["spec", "node-name", "_x"]), "spec.node-name._x");
        assert_eq!(path(&["data", "a.b/c"]), r#"data["a.b/c"]"#);
        assert_eq!(path(&["7"]), r#"["7"]"#);
        assert_eq!(path(&[""]), r#"[""]"#);
        assert_eq!(path(&[]), "(document root)");
    }

    #[test]
    fn different_keys_never_give_one_path() {
        assert_ne!(path(&["a.b"]), path(&["a", "b"]));
        assert_ne!(path(&["(document root)"]), path(&[]));
        assert_ne!(path(&["[0]"]), "[0]");
        assert_ne!(path(&["…"]), "[…]");
        assert_ne!(path(&["a\"][\"b"]), path(&["a", "b"]));
        assert_eq!(path(&["a\"][\"b"]), r#"["a\"][\"b"]"#);
    }

    #[test]
    fn a_key_cannot_write_a_line_or_drive_a_terminal() {
        // A line feed, C0 and C1 escapes, a line separator, a bidirectional
        // override and a zero-width space.
        let shown = path(&["a\n- b\u{1b}[2J\u{9b}\u{85}\u{2028}\u{202e}\u{200b}"]);
        assert_eq!(shown, r#"["a\n- b\u{1b}[2J\u{9b}\u{85}\u{2028}\u{202e}\u{200b}"]"#);
    }
}
