//! A minimum of 0 (`minLength`, `minItems`, `minProperties`) holds for every
//! value: no check is generated for it. The fixture is compiled with
//! `unused_comparisons` denied, the lint a `count < 0` check would trigger.
//!
//! Regenerate the fixture after changing the generator:
//! `cargo run -p cdk8s-crdgen -- crates/cdk8s-crdgen/tests/fixtures/zero-minimums.yaml -o crates/cdk8s-crdgen/tests/fixtures/zero-minimums.rs`

#[rustfmt::skip]
#[deny(unused_comparisons)]
#[path = "fixtures/zero-minimums.rs"]
mod zero_minimums;

use std::collections::BTreeMap;

use cdk8s_core::{Problem, Resource};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use zero_minimums::v1::{Gauge, GaugeSpec};

const FIXTURE_YAML: &str = include_str!("fixtures/zero-minimums.yaml");
const FIXTURE_RS: &str = include_str!("fixtures/zero-minimums.rs");

#[test]
fn committed_fixture_is_up_to_date() {
    let generated = cdk8s_crdgen::generate("zero-minimums.yaml", FIXTURE_YAML, &Default::default()).unwrap();
    assert!(generated == FIXTURE_RS, "fixtures/zero-minimums.rs is stale; regenerate it (see this file's header)");
}

fn problems(spec: GaugeSpec) -> Vec<String> {
    let gauge = Gauge { metadata: ObjectMeta { name: Some("g".into()), ..Default::default() }, spec: Some(spec) };
    let mut problems = Vec::new();
    gauge.validate(&mut problems);
    problems.iter().map(Problem::to_string).collect()
}

#[test]
fn empty_values_pass_a_zero_minimum() {
    let spec = GaugeSpec {
        note: Some(String::new()),
        tags: Some(Vec::new()),
        extra: Some(BTreeMap::new()),
        code: Some("c".into()),
    };
    assert_eq!(problems(spec), Vec::<String>::new());
}

#[test]
fn other_bounds_of_the_same_schema_are_still_checked() {
    let spec = GaugeSpec {
        note: Some("toolong".into()),
        tags: Some(Vec::new()),
        extra: Some(BTreeMap::new()),
        code: Some(String::new()),
    };
    assert_eq!(
        problems(spec),
        ["spec.code: must have at least 1 characters", "spec.note: must have at most 4 characters"]
    );
}

#[test]
fn no_comparison_with_zero_is_generated() {
    for check in ["count() < 0", "len() < 0"] {
        assert!(!FIXTURE_RS.contains(check), "the fixture compares a count with 0: {check}");
    }
}
