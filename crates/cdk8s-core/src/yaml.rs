//! Canonical YAML emission.

use serde::ser::{Error as _, Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::{Number, Value};
use serde_saphyr::DoubleQuoted;

use crate::Error;

/// Serializes `value` with object keys sorted and numbers as plain scalars,
/// regardless of whether serde_json's `preserve_order` and
/// `arbitrary_precision` features are enabled somewhere in the dependency
/// graph.
struct Canonical<'a>(&'a Value);

impl Serialize for Canonical<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(map) => {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
                let mut out = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    out.serialize_entry(key, &Canonical(value))?;
                }
                out.end()
            }
            Value::Array(items) => {
                let mut out = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    out.serialize_element(&Canonical(item))?;
                }
                out.end()
            }
            Value::Number(number) => serialize_number(number, serializer),
            Value::String(text) if has_lines_and_starts_with_a_tab(text) => DoubleQuoted(text).serialize(serializer),
            scalar => scalar.serialize(serializer),
        }
    }
}

/// Whether `text` has several lines and starts with a tab. It is then written
/// in double quotes instead of a literal block.
///
/// The block would be valid, but Kustomize can fail on it: it writes the
/// block again without its indentation indicator (`|2` becomes `|`), and
/// cannot read the result. It keeps the indicator, and the block works, when
/// spaces come before the tab.
fn has_lines_and_starts_with_a_tab(text: &str) -> bool {
    text.starts_with('\t') && text.contains('\n')
}

/// Writes a number as the `u64`, `i64` or `f64` it is. `Number`'s own
/// `Serialize` does so too, except with `arbitrary_precision`: it then writes
/// a private structure that only serde_json reads back, which is a mapping in
/// YAML.
///
/// With that feature, a number may also be an integer beyond 64 bits. It is
/// refused, as `Include` does: Kubernetes would round it.
fn serialize_number<S: Serializer>(number: &Number, serializer: S) -> Result<S::Ok, S::Error> {
    if let Some(n) = number.as_u64() {
        serializer.serialize_u64(n)
    } else if let Some(n) = number.as_i64() {
        serializer.serialize_i64(n)
    } else if let Some(n) = number.as_f64().filter(|_| number.is_f64()) {
        serializer.serialize_f64(n)
    } else {
        Err(S::Error::custom("a number does not fit in 64 bits; write it as a string"))
    }
}

/// Renders one YAML document (without a `---` separator), ending in `\n`.
///
/// A long string stays on one line, never folded (`>-`): an image with its
/// digest can then be searched for, and a diff shows the line that changed.
pub(crate) fn to_document(value: &Value) -> Result<String, Error> {
    let options = serde_saphyr::ser_options! { folded_wrap_chars: usize::MAX };
    let mut doc =
        serde_saphyr::to_string_with_options(&Canonical(value), options).map_err(|e| Error::Yaml(e.to_string()))?;
    if !doc.ends_with('\n') {
        doc.push('\n');
    }
    Ok(doc)
}

/// Joins documents into a multi-document YAML stream.
pub(crate) fn join_documents(docs: &[String]) -> String {
    docs.join("---\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn keys_are_sorted_recursively() {
        let doc =
            to_document(&json!({"kind": "X", "apiVersion": "v1", "spec": {"b": 1, "a": [{"d": 1, "c": 2}]}})).unwrap();
        assert_eq!(doc, "apiVersion: v1\nkind: X\nspec:\n  a:\n  - c: 2\n    d: 1\n  b: 1\n");
    }

    #[test]
    fn ambiguous_strings_are_quoted() {
        let doc =
            to_document(&json!({"a": "true", "b": "1.20", "c": "on", "d": "null", "e": "", "f": "plain"})).unwrap();
        assert_eq!(doc, "a: \"true\"\nb: \"1.20\"\nc: \"on\"\nd: \"null\"\ne: \"\"\nf: plain\n");
    }

    /// The YAML of a number read from JSON text, so that it is what serde_json
    /// makes of it with the features of this build.
    fn number(json: &str) -> Result<String, String> {
        let value: Value = serde_json::from_str(&format!("{{\"v\": {json}}}")).unwrap();
        let doc = to_document(&value).map_err(|e| e.to_string())?;
        Ok(doc.strip_prefix("v: ").unwrap_or_else(|| panic!("{json}: {doc}")).trim_end().to_owned())
    }

    /// Whether serde_json's `arbitrary_precision` feature is on in this build:
    /// it keeps the digits of an integer beyond 64 bits.
    fn arbitrary_precision() -> bool {
        let beyond: serde_json::Number = serde_json::from_str("18446744073709551616").unwrap();
        beyond.to_string() == "18446744073709551616"
    }

    #[test]
    fn numbers_are_plain_scalars_whatever_the_features_of_serde_json() {
        for (json, yaml) in [
            ("0", "0"),
            ("1", "1"),
            ("-1", "-1"),
            ("9007199254740993", "9007199254740993"),
            ("9223372036854775807", "9223372036854775807"),
            ("9223372036854775808", "9223372036854775808"),
            ("18446744073709551615", "18446744073709551615"),
            ("-9223372036854775808", "-9223372036854775808"),
            ("0.0", "0.0"),
            ("-0.0", "-0.0"),
            ("1.0", "1.0"),
            ("1.10", "1.1"),
            ("0.30000000000000004", "0.30000000000000004"),
            ("0.1234567890123456789", "0.12345678901234568"),
            ("1e3", "1000.0"),
            ("1e21", "1.0e+21"),
            ("1e-7", "1.0e-7"),
            ("5e-324", "5.0e-324"),
            ("1.7976931348623157e308", "1.7976931348623157e+308"),
        ] {
            assert_eq!(number(json).as_deref(), Ok(yaml), "{json}");
        }
        // Numbers built in Rust, nested, and next to keys that look like numbers.
        let doc = to_document(&json!({"1": 1, "1.0": [2.5, {"0x1": -3}], "s": "1"})).unwrap();
        assert_eq!(doc, "\"1\": 1\n\"1.0\":\n- 2.5\n- \"0x1\": -3\ns: \"1\"\n");
    }

    /// A decimal is a 64-bit float, as Kubernetes reads it, even when its
    /// value is an integer beyond 64 bits.
    #[test]
    fn decimals_beyond_64_bit_integers_are_floats() {
        assert_eq!(number("18446744073709551616.0").as_deref(), Ok("1.8446744073709552e+19"));
        assert_eq!(number("-9223372036854775809.0").as_deref(), Ok("-9.223372036854776e+18"));
        assert_eq!(number("1.8446744073709551616e19").as_deref(), Ok("1.8446744073709552e+19"));
    }

    /// serde_json rounds an integer beyond 64 bits to a float when it reads
    /// it, unless `arbitrary_precision` is on. Only then does the integer reach
    /// the YAML, which refuses to round it.
    #[test]
    fn integers_beyond_64_bits_are_never_rounded_here() {
        if arbitrary_precision() {
            for json in ["18446744073709551616", "-9223372036854775809", "123456789012345678901234567890", "1e400"] {
                assert_eq!(
                    number(json).unwrap_err(),
                    "YAML serialization failed: a number does not fit in 64 bits; write it as a string",
                    "{json}"
                );
            }
        } else {
            assert_eq!(number("18446744073709551616").as_deref(), Ok("1.8446744073709552e+19"));
            assert_eq!(number("-9223372036854775809").as_deref(), Ok("-9.223372036854776e+18"));
            assert!(serde_json::from_str::<Value>("1e400").is_err());
        }
    }

    #[test]
    fn multiline_strings_use_block_literals() {
        let doc = to_document(&json!({"script": "#!/bin/sh\necho hi\n"})).unwrap();
        assert_eq!(doc, "script: |\n  #!/bin/sh\n  echo hi\n");
    }

    #[test]
    fn several_lines_that_start_with_a_tab_are_double_quoted() {
        for (text, yaml) in [
            ("\tx\ny\n", r#""\tx\ny\n""#),
            ("\tx\ny", r#""\tx\ny""#),
            ("\tx\n\n\n", r#""\tx\n\n\n""#),
            ("\t\t\tx\n\ty\n", r#""\t\t\tx\n\ty\n""#),
            ("\t\n", r#""\t\n""#),
            ("\t\"é\"\\\n", r#""\t\"é\"\\\n""#),
        ] {
            let doc = to_document(&json!({"items": [text], "text": text})).unwrap();
            assert_eq!(doc, format!("items:\n- {yaml}\ntext: {yaml}\n"), "{text:?}");
        }
    }

    /// The style of every other string is the one of serde-saphyr.
    #[test]
    fn other_strings_with_tabs_keep_their_style() {
        for (text, yaml) in [
            // Several lines that do not start with a tab.
            ("x\ny\n", "|\n  x\n  y"),
            ("x\n\ty\n", "|\n  x\n  \ty"),
            ("x\ty\nz\n\n", "|+\n  x\ty\n  z\n"),
            ("\n\tx\n", "|2\n\n  \tx"),
            ("  x\ny\n", "|2\n    x\n  y"),
            (" \tx\ny\n", "|2\n   \tx\n  y"),
            ("  \t\tx\ny", "|2-\n    \t\tx\n  y"),
            // One line.
            ("\tx", "\"\\tx\""),
            ("x\ty", "\"x\\ty\""),
        ] {
            assert_eq!(to_document(&json!({"text": text})).unwrap(), format!("text: {yaml}\n"), "{text:?}");
        }
    }

    #[test]
    fn long_strings_are_not_folded() {
        let image = format!("registry.example.com/team/app:1.2.3@sha256:{}", "0123456789abcdef".repeat(4));
        let text = "word ".repeat(100) + "end";
        let doc = to_document(&json!({"image": image, "items": [text], "text": text})).unwrap();
        assert_eq!(doc, format!("image: {image}\nitems:\n- {text}\ntext: {text}\n"));

        // Several lines are still a literal block, each line as it is.
        let doc = to_document(&json!({"script": format!("{text}\n{text}\n")})).unwrap();
        assert_eq!(doc, format!("script: |\n  {text}\n  {text}\n"));
    }

    #[test]
    fn documents_are_separated() {
        let docs = vec!["a: 1\n".to_owned(), "b: 2\n".to_owned()];
        assert_eq!(join_documents(&docs), "a: 1\n---\nb: 2\n");
    }
}
