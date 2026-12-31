//! Enum variant names (F14): every JSON value gets a deterministic Rust
//! name, and is kept as written through `#[serde(rename)]`. The rule is
//! documented on `variant_idents` in `src/ir.rs` and in
//! `docs/ARCHITECTURE.md`.
//!
//! Regenerate the fixture after changing the generator:
//! `cargo run -p cdk8s-crdgen -- crates/cdk8s-crdgen/tests/fixtures/enums.yaml -o crates/cdk8s-crdgen/tests/fixtures/enums.rs`

#[rustfmt::skip]
#[path = "fixtures/enums.rs"]
mod enums;

use enums::v1::{PolicySpecAction, PolicySpecOperator, PolicySpecRef};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

const FIXTURE_YAML: &str = include_str!("fixtures/enums.yaml");
const FIXTURE_RS: &str = include_str!("fixtures/enums.rs");

#[test]
fn committed_fixture_is_up_to_date() {
    let generated = cdk8s_crdgen::generate("enums.yaml", FIXTURE_YAML, &Default::default()).unwrap();
    assert!(generated == FIXTURE_RS, "fixtures/enums.rs is stale; regenerate it (see this file's header)");
}

/// Each variant serializes to exactly its JSON value, and reads back.
fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(cases: &[(T, &str)]) {
    for (variant, value) in cases {
        assert_eq!(serde_json::to_value(variant).unwrap(), json!(value), "{variant:?}");
        assert_eq!(&serde_json::from_value::<T>(json!(value)).unwrap(), variant, "{value:?}");
    }
}

#[test]
fn values_differing_only_in_case_keep_their_spelling() {
    round_trip(&[
        (PolicySpecAction::AuditLower, "audit"),
        (PolicySpecAction::AuditTitle, "Audit"),
        (PolicySpecAction::EnforceLower, "enforce"),
        (PolicySpecAction::EnforceTitle, "Enforce"),
    ]);
    round_trip(&[
        (PolicySpecRef::HeadLower, "head"),
        (PolicySpecRef::HeadUpper, "HEAD"),
        (PolicySpecRef::Main, "main"),
    ]);
    // The schema default is the exact value it names.
    assert_eq!(PolicySpecAction::default(), PolicySpecAction::AuditTitle);
}

#[test]
fn values_without_letters_and_other_collisions() {
    round_trip(&[
        (PolicySpecOperator::Equals, "="),
        (PolicySpecOperator::ExclamationEquals, "!="),
        (PolicySpecOperator::Asterisk, "*"),
        (PolicySpecOperator::Empty, ""),
        (PolicySpecOperator::V10X312E30, "1.0"),
        (PolicySpecOperator::V10X3130, "10"),
        (PolicySpecOperator::FooBarX666F6F2D626172, "foo-bar"),
        (PolicySpecOperator::FooBarX666F6F5F626172, "foo_bar"),
        (PolicySpecOperator::SelfValue, "self"),
    ]);
}

#[test]
fn unknown_spellings_are_rejected() {
    assert!(serde_json::from_value::<PolicySpecAction>(json!("AUDIT")).is_err());
    assert!(serde_json::from_value::<PolicySpecRef>(json!("Head")).is_err());
}

#[test]
fn names_do_not_depend_on_the_order_of_the_values() {
    let reversed = FIXTURE_YAML
        .replace("[audit, enforce, Audit, Enforce]", "[Enforce, Audit, enforce, audit]")
        .replace("[head, HEAD, main]", "[main, HEAD, head]");
    let generated = cdk8s_crdgen::generate("enums.yaml", &reversed, &Default::default()).unwrap();
    let variants = |code: &str| {
        let mut names: Vec<String> = code
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with(|c: char| c.is_ascii_uppercase()) && l.ends_with(','))
            .map(str::to_owned)
            .collect();
        names.sort();
        names
    };
    assert_eq!(variants(&generated), variants(FIXTURE_RS));
    assert!(generated.contains("#[serde(rename = \"audit\")]\n        AuditLower,"), "{generated}");
}
