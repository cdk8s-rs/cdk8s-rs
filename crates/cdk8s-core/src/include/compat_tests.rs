//! Compatibility with `sigs.k8s.io/yaml`: see
//! `tests/fixtures/yaml-compat/README.md`.

use serde_json::Value;

use super::parse::parse;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/yaml-compat");

fn read(name: &str) -> String {
    std::fs::read_to_string(format!("{FIXTURES}/{name}")).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Whether two values are the same, each number taken as Kubernetes holds it:
/// a `u64`, an `i64` or an `f64`. serde_json's own equality is already that,
/// except with its `arbitrary_precision` feature, where numbers are compared as
/// text (`1e+20` is not `100000000000000000000`). An integer and a float still
/// differ: `1` is not `1.0`.
fn same(a: &Value, b: &Value) -> bool {
    fn numbers(value: &Value) -> Value {
        match value {
            Value::Number(n) => {
                if let Some(n) = n.as_u64() {
                    n.into()
                } else if let Some(n) = n.as_i64().filter(|n| *n < 0) {
                    n.into()
                } else {
                    n.as_f64().expect("a reference number is a 64-bit float").into()
                }
            }
            Value::Array(items) => items.iter().map(numbers).collect(),
            Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), numbers(v))).collect()),
            other => other.clone(),
        }
    }
    numbers(a) == numbers(b)
}

/// The reference output: `Ok(json)` or `Err(message)` per document.
fn reference(name: &str) -> Vec<Result<Value, String>> {
    read(name)
        .lines()
        .map(|line| match line.strip_prefix("ERROR ") {
            Some(error) => Err(error.to_owned()),
            None => Ok(serde_json::from_str(line).unwrap()),
        })
        .collect()
}

/// Cases refused with a problem, though `sigs.k8s.io/yaml` reads them, and
/// why. Each one would otherwise mean something other than what is written,
/// or something YAML 1.2 tools read differently.
const REFUSED: &[(&str, &str)] = &[
    ("v010 08", "Kubernetes reads 8, YAML 1.2 a string"),
    ("v011 09", "same"),
    ("v012 0089", "same"),
    ("v013 -08", "same"),
    ("v023 1__0", "consecutive separators: 10 for Kubernetes"),
    ("v029 18446744073709551616", "beyond 64 bits: a rounded float for Kubernetes"),
    ("v031 -9223372036854775809", "same"),
    ("v050 1_000.5", "a separator in a float: 1000.5 for Kubernetes, a string for serde-saphyr"),
    ("v051 1e400", "out of range: a string for Kubernetes"),
    ("v054 123456789012345678901234", "beyond 64 bits"),
    ("v075 TrUe", "a string for Kubernetes, a boolean for serde-saphyr"),
    ("v098 1_", "a trailing separator: 1 for Kubernetes"),
    ("t002 !!int \"12\"", "explicit tags are refused"),
    ("t003 !!float 1", "same"),
    ("t004 !!bool yes", "same"),
    ("t005 !!binary aGVsbG8=", "same: decoded by Kubernetes"),
    ("t006 !custom x", "same: dropped by Kubernetes"),
    ("t007 !!timestamp 2024-01-01", "same"),
    ("t008 !!null ''", "same"),
    ("k000 on", "the key is \"true\" for Kubernetes"),
    ("k001 yes", "same"),
    ("k002 y", "same"),
    ("k003 n", "the key is \"false\" for Kubernetes"),
    ("k005 False", "the key is \"false\" for Kubernetes"),
    ("k011 0400", "the key is \"256\" for Kubernetes"),
    ("k012 08", "the key is \"8\" for Kubernetes"),
    ("k013 1e3", "the key is \"1000\" for Kubernetes"),
    ("k014 0x1F", "the key is \"31\" for Kubernetes"),
    ("s002 merge key", "merge keys are refused"),
    ("s003 merge after key", "same: yaml.v2 lets the merge override the key before it"),
    ("c019 1e-5 key", "the key is \"1e-05\" for Kubernetes"),
    ("c021 123456789.0 key", "the key is \"1.2345679e+08\" for Kubernetes (float32)"),
    ("c022 .5 key", "the key is \"0.5\" for Kubernetes"),
    ("c023 1e6 key", "the key is \"1e+06\" for Kubernetes"),
];

/// Two keys that are one JSON key for Kubernetes: it keeps one value and
/// drops the other without a word (for `c007`, which one changes between
/// runs: Go's map order). Each must be refused as a duplicate key.
const COLLISIONS: &[&str] = &[
    "s000 duplicate key",
    "s001 duplicate after quoting",
    "s011 duplicate on/true keys",
    "s012 nested duplicate",
    "s013 int keys 1 and 01",
    "c000 8080 and \"8080\"",
    "c001 \"8080\" and 8080",
    "c002 0x1F90 and 8080",
    "c003 017620 and 8080",
    "c004 8_080 and 8080",
    "c005 +8080 and 8080",
    "c006 8080.0 and 8080",
    "c007 8.08e3 and \"8080\"",
    "c008 -0 and 0",
    "c009 true and \"true\"",
    "c010 yes and \"true\"",
    "c011 \"false\" and off",
    "c012 1.5 and \"1.5\"",
    "c013 1e6 and \"1e+06\"",
    "c014 escaped \"\\x61\" and a",
    "c015 nested data 8080 and '8080'",
    "c016 flow 8080 and \"8080\"",
    "c018 0.1 and \"0.1\"",
];

#[test]
fn every_case_reads_as_kubernetes_or_is_refused() {
    let text = read("scalars.yaml");
    let cases: Vec<&str> = text.split("\n---\n").collect();
    let expected = reference("scalars.sigs-k8s-yaml.jsonl");
    assert_eq!(cases.len(), expected.len());

    let mut failures = Vec::new();
    let mut refused = Vec::new();
    for (case, expected) in cases.iter().zip(&expected) {
        let name = case.lines().find_map(|l| l.strip_prefix("case: ")).expect("every case is named");
        let ours = parse(&format!("{case}\n"));
        match (expected, &ours) {
            (Ok(json), Ok(docs)) if docs.len() == 1 && same(&docs[0].value, json) => {}
            (_, Err(_)) => refused.push(name),
            (Err(error), Ok(docs)) => {
                failures.push(format!("{name}: Kubernetes fails ({error}), we read {:?}", docs[0].value))
            }
            (Ok(json), Ok(docs)) => failures.push(format!(
                "{name}: Kubernetes reads {json}, we read {:?}",
                docs.iter().map(|d| &d.value).collect::<Vec<_>>()
            )),
        }
    }
    assert!(failures.is_empty(), "silent divergences from sigs.k8s.io/yaml:\n{}", failures.join("\n"));

    // Refused: every case `sigs.k8s.io/yaml` fails on, and exactly the listed others.
    let failing: Vec<&str> = cases
        .iter()
        .zip(&expected)
        .filter(|(_, e)| e.is_err())
        .map(|(c, _)| c.lines().find_map(|l| l.strip_prefix("case: ")).unwrap())
        .collect();
    let listed = || REFUSED.iter().map(|(n, _)| *n).chain(COLLISIONS.iter().copied());
    let unexpected: Vec<&&str> =
        refused.iter().filter(|n| !failing.contains(n) && !listed().any(|r| r == **n)).collect();
    let missing: Vec<&str> = listed().filter(|n| !refused.contains(n)).collect();
    assert!(
        unexpected.is_empty() && missing.is_empty(),
        "refused but not listed: {unexpected:?}; listed but read: {missing:?}"
    );
}

#[test]
fn keys_that_are_one_json_key_are_refused_as_duplicates() {
    let text = read("scalars.yaml");
    for name in COLLISIONS {
        let case = text
            .split("\n---\n")
            .find(|c| c.lines().any(|l| l.strip_prefix("case: ") == Some(name)))
            .unwrap_or_else(|| panic!("no case {name}"));
        let problems = parse(&format!("{case}\n")).expect_err(name);
        assert!(problems.iter().any(|p| p.message.starts_with("duplicate key")), "{name}: {problems:?}");
    }
}

#[test]
fn real_renders_read_exactly_as_kubernetes_reads_them() {
    let docs = parse(&read("renders.yaml")).unwrap_or_else(|p| panic!("{p:?}"));
    let expected = reference("renders.sigs-k8s-yaml.jsonl");
    assert_eq!(docs.len(), expected.len());
    for (i, (doc, expected)) in docs.iter().zip(&expected).enumerate() {
        let expected = expected.as_ref().unwrap();
        assert!(same(&doc.value, expected), "document {}: {:?}, expected {expected:?}", i + 1, doc.value);
    }
}

/// The full corpus of the design study (394 documents from 10 charts), when
/// `CDK8S_YAML_CORPUS` names a directory of `<name>.yaml` files, each with
/// its `<name>.sigs-k8s-yaml.jsonl`.
#[test]
#[ignore = "needs CDK8S_YAML_CORPUS"]
fn corpus_reads_exactly_as_kubernetes_reads_it() {
    let dir = std::env::var("CDK8S_YAML_CORPUS").expect("CDK8S_YAML_CORPUS");
    let mut total = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let Some(stem) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".yaml")) else {
            continue;
        };
        let reference = path.with_file_name(format!("{stem}.sigs-k8s-yaml.jsonl"));
        let Ok(reference) = std::fs::read_to_string(&reference) else { continue };
        let docs = parse(&std::fs::read_to_string(&path).unwrap()).unwrap_or_else(|p| panic!("{stem}: {p:?}"));
        let expected: Vec<Value> = reference.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(docs.len(), expected.len(), "{stem}");
        for (i, (doc, expected)) in docs.iter().zip(&expected).enumerate() {
            assert!(same(&doc.value, expected), "{stem}: document {}", i + 1);
        }
        total += docs.len();
    }
    eprintln!("{total} documents identical to sigs.k8s.io/yaml");
    assert!(total > 0);
}
