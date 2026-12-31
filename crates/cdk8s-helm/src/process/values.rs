//! Values, sent to Helm as JSON on stdin (`-f -`): never written to disk.
//!
//! Helm reads values with `sigs.k8s.io/yaml`, so every number becomes a
//! `float64` **[measured, Helm 4.3.3]**: 9007199254740993 reaches the
//! templates as 9007199254740992. An integer beyond 2⁵³ in magnitude is
//! therefore refused, with its path: Helm would change it silently.
//!
//! NaN and the infinities are refused too. JSON has none, and serde_json
//! would send `null`, which removes the chart's own value.

use std::fmt::Write as _;

use cdk8s_core::__finite::non_finite_paths;
use serde::Serialize;
use serde_json::Value;

use super::HelmError;

/// The largest integer magnitude a `float64` holds exactly.
const EXACT_MAX: u64 = 1 << 53;

/// The JSON bytes for Helm's stdin. Values must serialize to a mapping, or
/// to null for no values.
pub(crate) fn encode<V: Serialize>(values: &V) -> Result<Vec<u8>, HelmError> {
    // Before the JSON, where they are `null` like any other.
    let non_finite = non_finite_paths(values);
    if !non_finite.is_empty() {
        return Err(HelmError::Values(format!(
            "the numbers at {} are NaN or infinite: Helm would receive null, which removes the chart's own value",
            non_finite.join(", ")
        )));
    }
    // serde's message may quote the value: a fixed sentence instead.
    let value =
        serde_json::to_value(values).map_err(|_| HelmError::Values("they cannot be serialized to JSON".into()))?;
    let value = match value {
        Value::Null => Value::Object(serde_json::Map::new()),
        Value::Object(map) => Value::Object(map),
        other => {
            return Err(HelmError::Values(format!("they must serialize to a mapping, not to {}", kind(&other))));
        }
    };
    let mut inexact = Vec::new();
    find_inexact(&value, &mut String::new(), &mut inexact);
    if !inexact.is_empty() {
        return Err(HelmError::Values(format!(
            "Helm reads numbers as 64-bit floats and would round the integers at {}; pass them as strings",
            inexact.join(", ")
        )));
    }
    Ok(serde_json::to_vec(&value).expect("a JSON value serializes"))
}

fn find_inexact(value: &Value, path: &mut String, out: &mut Vec<String>) {
    match value {
        Value::Number(n) => {
            let magnitude = n.as_u64().or_else(|| n.as_i64().map(i64::unsigned_abs));
            if magnitude.is_some_and(|m| m > EXACT_MAX) {
                out.push(if path.is_empty() { "(root)".to_owned() } else { path.clone() });
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                let len = path.len();
                let _ = write!(path, "[{i}]");
                find_inexact(item, path, out);
                path.truncate(len);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                let len = path.len();
                if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(key);
                } else {
                    let _ = write!(path, "[{key:?}]");
                }
                find_inexact(item, path, out);
                path.truncate(len);
            }
        }
        _ => {}
    }
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a sequence",
        Value::Null | Value::Object(_) => "a mapping",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;

    #[test]
    fn values_become_json_and_null_is_no_values() {
        assert_eq!(encode(&json!({"a": [1, 2.5, "x"]})).unwrap(), br#"{"a":[1,2.5,"x"]}"#);
        assert_eq!(encode(&()).unwrap(), b"{}");
        #[derive(Serialize)]
        struct Values {
            replicas: u32,
        }
        assert_eq!(encode(&Values { replicas: 3 }).unwrap(), br#"{"replicas":3}"#);
    }

    #[test]
    fn integers_helm_would_round_are_refused_with_paths_only() {
        assert!(encode(&json!({"n": 9_007_199_254_740_992_u64, "m": -9_007_199_254_740_992_i64})).is_ok());
        let error = encode(&json!({
            "big": 9_007_199_254_740_993_u64,
            "list": [{"x": -9_007_199_254_740_993_i64}],
            "odd key": u64::MAX,
        }))
        .unwrap_err()
        .to_string();
        assert_eq!(
            error,
            "values: Helm reads numbers as 64-bit floats and would round the integers at \
             big, list[0].x, [\"odd key\"]; pass them as strings"
        );
        assert!(!error.contains("9007199254740993"));
    }

    #[test]
    fn numbers_that_are_not_finite_are_refused_with_paths_only() {
        #[derive(Serialize)]
        struct Values {
            ratio: f64,
            limits: BTreeMap<&'static str, f32>,
            token: &'static str,
        }
        for x in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let limits = [("max", x as f32), ("a, b", x as f32), ("min", 1.0)].into();
            let error = encode(&Values { ratio: x, limits, token: "VALUE-MARKER" }).unwrap_err().to_string();
            assert_eq!(
                error,
                "values: the numbers at ratio, limits[\"a, b\"], limits.max are NaN or infinite: \
                 Helm would receive null, which removes the chart's own value"
            );
            // Alone, it would be `null`: no values at all.
            let error = encode(&x).unwrap_err().to_string();
            assert!(error.starts_with("values: the numbers at (document root) are NaN or infinite"), "{error}");
        }
    }

    /// `null` is how a user removes a chart's value, and a NaN that is
    /// already in a `serde_json::Value` is that `null`.
    #[test]
    fn a_null_is_sent_as_it_is() {
        assert_eq!(encode(&json!({"a": null, "b": f64::NAN})).unwrap(), br#"{"a":null,"b":null}"#);
        assert_eq!(encode(&BTreeMap::from([("a", None::<f64>)])).unwrap(), br#"{"a":null}"#);
    }

    #[test]
    fn values_that_are_not_a_mapping_are_refused() {
        assert_eq!(
            encode(&[1]).unwrap_err().to_string(),
            "values: they must serialize to a mapping, not to a sequence"
        );
        assert!(encode(&"x").is_err());
    }
}
