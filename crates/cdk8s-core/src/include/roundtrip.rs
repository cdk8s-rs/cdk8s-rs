//! The round-trip check: an imported object, deserialized into its Rust type
//! and serialized again, must give back the JSON that was read.
//!
//! Nulls are removed on both sides first: a typed value does not keep them,
//! and for Kubernetes an absent field and a null one are the same object.
//! Three differences are equivalent, and only these:
//!
//! - **N1**: an integer that comes back as a float of equal `f64` value, at
//!   `minimum`, `maximum` or `multipleOf` in the schema of a
//!   `CustomResourceDefinition`. Those fields are `float64` in Kubernetes:
//!   the API server makes the same conversion.
//! - **N2**: a number that comes back as the string `Quantity` makes of it
//!   (`to_string`), when that string is a valid quantity. Kubernetes reads
//!   `cpu: 1` and `cpu: "1"` as the same quantity.
//! - **N3**: `apiVersion: v1` and `kind: PersistentVolumeClaim`, added to an
//!   item of `spec.volumeClaimTemplates` of an `apps/v1` `StatefulSet` that
//!   leaves them out. The items are whole objects for the Rust type, which
//!   always writes both. So does the API server, whatever it receives.
//!
//! Every other difference is reported with its path, never with the values.

use serde_json::{Map, Number, Value};

use crate::paths::{display, push_key};

/// One difference between the JSON read and the JSON written.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Difference {
    pub(crate) path: String,
    pub(crate) what: &'static str,
}

/// Compares the JSON that was read with the JSON the Rust type wrote back.
pub(crate) fn differences(api_version: &str, kind: &str, read: &Value, written: &Value) -> Vec<Difference> {
    let rules = Rules {
        crd: api_version == "apiextensions.k8s.io/v1" && kind == "CustomResourceDefinition",
        stateful_set: api_version == "apps/v1" && kind == "StatefulSet",
    };
    let mut out = Vec::new();
    let mut path = String::new();
    compare(&without_nulls(read), &without_nulls(written), &mut path, &mut Vec::new(), rules, &mut out);
    out
}

/// Formats differences for a problem: at most `limit` paths, then a count.
pub(crate) fn summary(differences: &[Difference], limit: usize) -> String {
    let mut parts: Vec<String> =
        differences.iter().take(limit).map(|d| format!("{} {}", display(&d.path), d.what)).collect();
    if differences.len() > limit {
        parts.push(format!("and {} more", differences.len() - limit));
    }
    parts.join("; ")
}

fn without_nulls(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), without_nulls(v))).collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(without_nulls).collect()),
        other => other.clone(),
    }
}

/// The equivalences that hold for one kind only.
#[derive(Clone, Copy)]
struct Rules {
    /// N1.
    crd: bool,
    /// N3.
    stateful_set: bool,
}

/// A path segment, to decide where N1 and N3 apply.
enum Segment {
    Key(String),
    Index,
}

fn compare(
    read: &Value,
    written: &Value,
    path: &mut String,
    segments: &mut Vec<Segment>,
    rules: Rules,
    out: &mut Vec<Difference>,
) {
    match (read, written) {
        (Value::Object(a), Value::Object(b)) => compare_maps(a, b, path, segments, rules, out),
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                let len = path.len();
                path.push_str(&format!("[{i}]"));
                segments.push(Segment::Index);
                compare(x, y, path, segments, rules, out);
                segments.pop();
                path.truncate(len);
            }
        }
        (Value::Array(_), Value::Array(_)) => {
            out.push(Difference { path: path.clone(), what: "has a different number of items" });
        }
        _ if read == written => {}
        (Value::Number(a), Value::Number(b)) if rules.crd && schema_bound(segments) && integer_as_float(a, b) => {}
        (Value::Number(n), Value::String(s)) if is_quantity_rendering(n, s) => {}
        (Value::Number(_), Value::Number(_)) => out.push(Difference { path: path.clone(), what: "changed number" }),
        (a, b) if kind(a) == kind(b) => out.push(Difference { path: path.clone(), what: "changed value" }),
        (a, b) => out.push(Difference { path: path.clone(), what: change(a, b) }),
    }
}

fn compare_maps<'m>(
    a: &'m Map<String, Value>,
    b: &'m Map<String, Value>,
    path: &mut String,
    segments: &mut Vec<Segment>,
    rules: Rules,
    out: &mut Vec<Difference>,
) {
    let mut keys: Vec<&'m String> = a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))).collect();
    keys.sort();
    for key in keys {
        let len = path.len();
        push_key(path, key);
        match (a.get(key), b.get(key)) {
            (Some(x), Some(y)) => {
                segments.push(Segment::Key(key.clone()));
                compare(x, y, path, segments, rules, out);
                segments.pop();
            }
            (Some(_), None) => out.push(Difference { path: path.clone(), what: "is dropped by the Rust type" }),
            (None, Some(y)) if rules.stateful_set && is_claim_template_type(segments, key, y) => {}
            (None, Some(_)) => out.push(Difference { path: path.clone(), what: "is added by the Rust type" }),
            (None, None) => unreachable!("the key comes from one of the maps"),
        }
        path.truncate(len);
    }
}

/// `minimum`, `maximum` or `multipleOf` of a schema node:
/// `spec.versions[i].schema.openAPIV3Schema`, then only the keys that lead
/// to a nested schema (`properties.<name>`, `items`, `allOf[i]`…). Under
/// `default`, `example` or `enum`, values are kept exactly, so N1 never
/// applies there.
fn schema_bound(segments: &[Segment]) -> bool {
    let names: Vec<Option<&str>> = segments
        .iter()
        .map(|s| match s {
            Segment::Key(k) => Some(k.as_str()),
            Segment::Index => None,
        })
        .collect();
    let mut rest = match names.as_slice() {
        [Some("spec"), Some("versions"), None, Some("schema"), Some("openAPIV3Schema"), rest @ ..] => rest,
        _ => return false,
    };
    loop {
        rest = match rest {
            [Some("minimum" | "maximum" | "multipleOf")] => return true,
            [Some("properties" | "patternProperties" | "definitions" | "dependencies"), Some(_), rest @ ..]
            | [Some("items" | "additionalItems" | "allOf" | "anyOf" | "oneOf"), None, rest @ ..]
            | [Some("items" | "additionalItems" | "additionalProperties" | "not"), rest @ ..] => rest,
            _ => return false,
        };
    }
}

/// N3: `key` and its value are the type of a claim, and `segments` lead to an
/// item of `spec.volumeClaimTemplates`.
fn is_claim_template_type(segments: &[Segment], key: &str, written: &Value) -> bool {
    matches!(segments, [Segment::Key(spec), Segment::Key(claims), Segment::Index]
        if spec == "spec" && claims == "volumeClaimTemplates")
        && matches!((key, written.as_str()), ("apiVersion", Some("v1")) | ("kind", Some("PersistentVolumeClaim")))
}

/// N1: an integer read, a float of the same `f64` value written.
fn integer_as_float(read: &Number, written: &Number) -> bool {
    !read.is_f64() && written.is_f64() && read.as_f64() == written.as_f64()
}

/// N2: `written` is what `Quantity` makes of the number `read`
/// (`to_string` of the `i64`, `u64` or `f64`), and a valid quantity.
fn is_quantity_rendering(read: &Number, written: &str) -> bool {
    let rendered = if let Some(i) = read.as_i64() {
        i.to_string()
    } else if let Some(u) = read.as_u64() {
        u.to_string()
    } else if let Some(f) = read.as_f64() {
        f.to_string()
    } else {
        return false;
    };
    rendered == written && super::quantity::is_quantity(written)
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a sequence",
        Value::Object(_) => "a mapping",
    }
}

fn change(read: &Value, written: &Value) -> &'static str {
    match (read, written) {
        (Value::Number(_), Value::String(_)) => "changed from a number to a string",
        (Value::String(_), Value::Number(_)) => "changed from a string to a number",
        (Value::Bool(_), Value::String(_)) => "changed from a boolean to a string",
        (Value::String(_), Value::Bool(_)) => "changed from a string to a boolean",
        (Value::Object(_), _) => "changed from a mapping to something else",
        (Value::Array(_), _) => "changed from a sequence to something else",
        _ => "changed type",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn diff(kind: &str, read: Value, written: Value) -> Vec<String> {
        let api = if kind == "CustomResourceDefinition" { "apiextensions.k8s.io/v1" } else { "v1" };
        differences(api, kind, &read, &written).iter().map(|d| format!("{} {}", display(&d.path), d.what)).collect()
    }

    fn crd(bound: Value) -> Value {
        json!({"spec": {"versions": [{"schema": {"openAPIV3Schema": {
            "properties": {"size": {"type": "integer", "minimum": bound.clone()}, "minimum": {"type": "number"}},
            "maximum": bound
        }}}]}})
    }

    #[test]
    fn nulls_are_ignored() {
        assert!(
            diff("Pod", json!({"metadata": {"creationTimestamp": null}, "a": 1}), json!({"a": 1, "metadata": {}}))
                .is_empty()
        );
    }

    #[test]
    fn n1_accepts_integer_to_float_only_at_crd_crd() {
        assert!(diff("CustomResourceDefinition", crd(json!(31)), crd(json!(31.0))).is_empty());
        assert_eq!(
            diff("Pod", json!({"spec": {"minimum": 31}}), json!({"spec": {"minimum": 31.0}})),
            ["spec.minimum changed number"]
        );
        // Elsewhere in a CRD: not a schema bound.
        let read = json!({"spec": {"versions": [{"schema": {"openAPIV3Schema": {"default": {"minimum": 1}}}}]}});
        let written = json!({"spec": {"versions": [{"schema": {"openAPIV3Schema": {"default": {"minimum": 1.0}}}}]}});
        assert!(!diff("CustomResourceDefinition", read, written).is_empty());
        // A different value is never equivalent.
        assert_eq!(diff("CustomResourceDefinition", crd(json!(31)), crd(json!(31.5))).len(), 2);
    }

    #[test]
    fn n2_accepts_the_exact_quantity_rendering() {
        let pod = |cpu: Value| json!({"spec": {"containers": [{"resources": {"limits": {"cpu": cpu}}}]}});
        assert!(diff("Pod", pod(json!(1)), pod(json!("1"))).is_empty());
        assert!(diff("Pod", pod(json!(0.5)), pod(json!("0.5"))).is_empty());
        assert_eq!(
            diff("Pod", pod(json!(1.5)), pod(json!("1.50"))),
            ["spec.containers[0].resources.limits.cpu changed from a number to a string"]
        );
        assert_eq!(diff("Pod", json!({"a": true}), json!({"a": "true"})), ["a changed from a boolean to a string"]);
    }

    #[test]
    fn dropped_added_and_changed_fields_are_reported_with_paths_only() {
        let read = json!({"spec": {"bogus": "secret", "replicas": 2, "list": [1, 2], "metadata": {"labels": {"app.kubernetes.io/name": "x"}}}});
        let written = json!({"spec": {"replicas": 3, "list": [1], "extra": {}, "metadata": {"labels": {"app.kubernetes.io/name": "y"}}}});
        assert_eq!(
            diff("Pod", read, written),
            [
                "spec.bogus is dropped by the Rust type",
                "spec.extra is added by the Rust type",
                "spec.list has a different number of items",
                "spec.metadata.labels[\"app.kubernetes.io/name\"] changed value",
                "spec.replicas changed number",
            ]
        );
    }

    #[test]
    fn n3_accepts_only_the_type_of_a_claim_template() {
        let of = |api: &str, kind: &str, read: Value, written: Value| -> Vec<String> {
            differences(api, kind, &read, &written).iter().map(|d| format!("{} {}", display(&d.path), d.what)).collect()
        };
        let set = |read: Value, written: Value| of("apps/v1", "StatefulSet", read, written);
        let claims = |claim: Value| json!({"spec": {"volumeClaimTemplates": [claim]}});
        let none = || json!({});
        let both = || json!({"apiVersion": "v1", "kind": "PersistentVolumeClaim"});

        assert!(set(claims(none()), claims(both())).is_empty());
        assert!(set(claims(json!({"apiVersion": "v1"})), claims(both())).is_empty());
        assert!(set(claims(json!({"kind": "PersistentVolumeClaim"})), claims(both())).is_empty());

        // Another value, or another field.
        for (written, field) in [
            (json!({"apiVersion": "v2"}), "apiVersion"),
            (json!({"apiVersion": 1}), "apiVersion"),
            (json!({"apiVersion": "PersistentVolumeClaim"}), "apiVersion"),
            (json!({"kind": "Pod"}), "kind"),
            (json!({"kind": "v1"}), "kind"),
            (json!({"status": {}}), "status"),
        ] {
            let expected = format!("spec.volumeClaimTemplates[0].{field} is added by the Rust type");
            assert_eq!(set(claims(none()), claims(written)), [expected]);
        }
        // A value that was read is never replaced nor lost.
        let kind = |what: &str| [format!("spec.volumeClaimTemplates[0].kind {what}")];
        assert_eq!(set(claims(json!({"kind": "Pod"})), claims(both())), kind("changed value"));
        assert_eq!(set(claims(both()), claims(json!({"apiVersion": "v1"}))), kind("is dropped by the Rust type"));
        // A claim is never added.
        assert_eq!(
            set(json!({"spec": {"volumeClaimTemplates": []}}), claims(both())),
            ["spec.volumeClaimTemplates has a different number of items"]
        );

        // The same fields anywhere else.
        for place in [
            |v: Value| v,
            |v: Value| json!({"spec": v}),
            |v: Value| json!({"spec": {"template": v}}),
            |v: Value| json!({"spec": {"others": [v]}}),
            |v: Value| json!({"spec": {"volumeClaimTemplates": v}}),
            |v: Value| json!({"spec": {"volumeClaimTemplates": [{"spec": v}]}}),
            |v: Value| json!({"spec": {"volumeClaimTemplates": [[v]]}}),
            |v: Value| json!({"spec": {"template": {"volumeClaimTemplates": [v]}}}),
            |v: Value| json!({"status": {"volumeClaimTemplates": [v]}}),
            |v: Value| json!({"volumeClaimTemplates": [v]}),
        ] {
            assert_eq!(set(place(none()), place(both())).len(), 2, "{}", place(both()));
        }
        // The same place in another kind.
        for (api, kind) in
            [("apps/v1", "Deployment"), ("apps/v1beta1", "StatefulSet"), ("example.com/v1", "StatefulSet")]
        {
            assert_eq!(of(api, kind, claims(none()), claims(both())).len(), 2, "{api} {kind}");
        }
    }

    #[test]
    fn summary_is_bounded() {
        let ds: Vec<Difference> =
            (0..5).map(|i| Difference { path: format!(".f{i}"), what: "changed value" }).collect();
        assert_eq!(summary(&ds, 2), "f0 changed value; f1 changed value; and 3 more");
    }
}
