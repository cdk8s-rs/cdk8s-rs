//! The determinism check: the chart is rendered a second time, in another
//! time zone, and the documents the first render keeps are compared with
//! the second render's.
//!
//! The findings are positions and counts only. Nothing of the second
//! render, which is never imported, reaches a message: not an identity, a
//! key, a path or a value.

use cdk8s_core::{Document, Manifests};
use serde_json::Value;

/// A difference between the two renders.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Finding {
    /// The second render cannot be read as Kubernetes reads it: how many
    /// problems the parser found.
    Unreadable(usize),
    /// Not the same number of documents.
    Count { first: usize, second: usize },
    /// The second render has another object at the place of this kept
    /// document (its index in the first render), or the same object in
    /// another order.
    Identity(usize),
    /// The kept document at this index has the same identity in both
    /// renders, and this many differences in its body.
    Body { index: usize, differences: usize },
}

/// Compares the first render (`first_text`, read as `first`) with the
/// second (`second_text`). `kept[i]` says whether the first render keeps
/// document `i`; only those are compared, but the number of documents
/// always is.
///
/// Identical outputs, byte for byte, are the same render: the second is
/// read only when they differ.
pub(crate) fn compare(first_text: &str, first: &Manifests, kept: &[bool], second_text: &str) -> Vec<Finding> {
    if first_text == second_text {
        return Vec::new();
    }
    let second = match Manifests::parse(second_text) {
        Ok(second) => second,
        Err(problems) => return vec![Finding::Unreadable(problems.len())],
    };
    if first.len() != second.len() {
        return vec![Finding::Count { first: first.len(), second: second.len() }];
    }
    let mut findings = Vec::new();
    for (index, ((a, b), kept)) in first.iter().zip(second.iter()).zip(kept).enumerate() {
        if !kept {
            continue;
        }
        if identity(a) != identity(b) {
            findings.push(Finding::Identity(index));
            continue;
        }
        let differences = differences(a.body_sensitive(), b.body_sensitive());
        if differences > 0 {
            findings.push(Finding::Body { index, differences });
        }
    }
    findings
}

/// The fields that name an object, as written; a field that is not a
/// string counts as absent here, and its change is a difference of the body.
fn identity(document: &Document) -> [Option<&str>; 4] {
    [document.api_version(), document.kind(), document.namespace(), document.name()]
}

/// How many places differ: each scalar that differs, each key present on
/// one side only, each list whose length differs, each change of type.
/// Counted, never named.
fn differences(a: &Value, b: &Value) -> usize {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            let changed: usize =
                a.iter().map(|(key, value)| b.get(key).map_or(1, |other| differences(value, other))).sum();
            changed + b.keys().filter(|key| !a.contains_key(*key)).count()
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            a.iter().zip(b).map(|(a, b)| differences(a, b)).sum()
        }
        _ => usize::from(a != b),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const A: &str = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\ndata:\n  x: \"1\"\n";
    const B: &str = "apiVersion: v1\nkind: Secret\nmetadata:\n  name: b\n  namespace: n\nstringData:\n  k: \"2\"\n";

    fn stream(docs: &[&str]) -> String {
        docs.iter().map(|d| format!("---\n{d}")).collect()
    }

    fn run(first: &[&str], kept: &[bool], second: &str) -> Vec<Finding> {
        let text = stream(first);
        compare(&text, &Manifests::parse(&text).unwrap(), kept, second)
    }

    #[test]
    fn differences_are_counted_never_named() {
        let count = |a: Value, b: Value| differences(&a, &b);
        assert_eq!(count(json!({"a": 1, "b": [1, 2]}), json!({"a": 1, "b": [1, 2]})), 0);
        assert_eq!(count(json!({"a": "x"}), json!({"a": "y"})), 1);
        assert_eq!(count(json!({"a": {"b": {"c": 1, "d": 2}}}), json!({"a": {"b": {"c": 3, "d": 4}}})), 2);
        // A key on one side only, either side.
        assert_eq!(count(json!({"a": 1}), json!({"a": 1, "k": 2})), 1);
        assert_eq!(count(json!({"a": 1, "k": 2}), json!({"a": 1})), 1);
        assert_eq!(count(json!({"k1": 1}), json!({"k2": 1})), 2);
        // A list of another length is one difference; the same length is
        // compared item by item.
        assert_eq!(count(json!([1, 2]), json!([1, 2, 3])), 1);
        assert_eq!(count(json!([1, 2, 3]), json!([3, 2, 1])), 2);
        // A change of type.
        assert_eq!(count(json!({"a": "1"}), json!({"a": 1})), 1);
        assert_eq!(count(json!({"a": {}}), json!({"a": []})), 1);
        assert_eq!(count(json!(null), json!({})), 1);
    }

    #[test]
    fn identical_outputs_are_not_read_again() {
        let text = stream(&[A, B]);
        // The first render's documents do not even need to match the text:
        // equal bytes stop the comparison.
        assert_eq!(compare(&text, &Manifests::parse("").unwrap(), &[], &text), []);
    }

    #[test]
    fn the_same_documents_written_differently_are_the_same_render() {
        // Comments, quoting, key order and spacing are not differences.
        let second = "# Source: app/templates/a.yaml\n---\nkind: ConfigMap\napiVersion: v1\nmetadata: {name: a}\n\
                      data:\n  x: '1'\n---\n# another comment\napiVersion: v1\nkind: Secret\nmetadata:\n  \
                      namespace: n\n  name: b\nstringData: {k: \"2\"}\n";
        assert_eq!(run(&[A, B], &[true, true], second), []);
    }

    #[test]
    fn a_changed_body_is_counted_per_document() {
        let second = stream(&[&A.replace("x: \"1\"", "x: \"2\"\n  z: \"3\""), B]);
        assert_eq!(run(&[A, B], &[true, true], &second), [Finding::Body { index: 0, differences: 2 }]);
    }

    #[test]
    fn another_object_or_another_order_is_an_identity_finding() {
        let renamed = stream(&[A, &B.replace("name: b", "name: c")]);
        assert_eq!(run(&[A, B], &[true, true], &renamed), [Finding::Identity(1)]);
        let moved = stream(&[A, &B.replace("namespace: n", "namespace: m")]);
        assert_eq!(run(&[A, B], &[true, true], &moved), [Finding::Identity(1)]);
        let swapped = stream(&[B, A]);
        assert_eq!(run(&[A, B], &[true, true], &swapped), [Finding::Identity(0), Finding::Identity(1)]);
    }

    #[test]
    fn the_number_of_documents_is_always_compared() {
        assert_eq!(run(&[A, B], &[true, true], &stream(&[A])), [Finding::Count { first: 2, second: 1 }]);
        // Even when the documents concerned are not kept.
        assert_eq!(run(&[A], &[false], &stream(&[A, B])), [Finding::Count { first: 1, second: 2 }]);
        assert_eq!(run(&[A, B], &[true, false], ""), [Finding::Count { first: 2, second: 0 }]);
    }

    #[test]
    fn documents_not_kept_are_not_compared() {
        // Neither their body nor their identity: the second render is
        // never imported, and they are not imported from the first.
        let second = stream(&[A, &B.replace("k: \"2\"", "k: \"3\"").replace("name: b", "name: c")]);
        assert_eq!(run(&[A, B], &[true, false], &second), []);
        assert_eq!(run(&[A, B], &[true, true], &second), [Finding::Identity(1)]);
    }

    #[test]
    fn a_second_render_that_cannot_be_read_is_a_finding() {
        assert_eq!(run(&[A], &[true], "a: [\n"), [Finding::Unreadable(1)]);
        assert_eq!(run(&[A], &[true], "kind: ConfigMap\nkind: Secret\n"), [Finding::Unreadable(1)]);
    }

    #[test]
    fn a_non_string_identity_field_changed_is_a_body_finding() {
        let first = A.replace("name: a", "name: 1");
        let second = stream(&[&A.replace("name: a", "name: 2")]);
        assert_eq!(run(&[&first], &[true], &second), [Finding::Body { index: 0, differences: 1 }]);
    }
}
