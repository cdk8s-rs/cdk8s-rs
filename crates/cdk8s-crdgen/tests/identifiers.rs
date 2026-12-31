//! Rust names derived from a CRD: keywords become raw identifiers, and a CRD
//! from which no valid name can be derived is refused, never renamed, and
//! never makes the generator panic.
//!
//! Regenerate the fixture after changing the generator:
//! `cargo run -p cdk8s-crdgen -- crates/cdk8s-crdgen/tests/fixtures/keywords.yaml -o crates/cdk8s-crdgen/tests/fixtures/keywords.rs`

#[rustfmt::skip]
#[path = "fixtures/keywords.rs"]
mod keywords;

use std::panic;

use cdk8s_crdgen::{Error, Options};
use serde_json::{Value, json};

const FIXTURE_YAML: &str = include_str!("fixtures/keywords.yaml");
const FIXTURE_RS: &str = include_str!("fixtures/keywords.rs");

#[test]
fn committed_fixture_is_up_to_date() {
    let generated = cdk8s_crdgen::generate("keywords.yaml", FIXTURE_YAML, &Default::default()).unwrap();
    assert!(generated == FIXTURE_RS, "fixtures/keywords.rs is stale; regenerate it (see this file's header)");
}

#[test]
fn keywords_become_raw_identifiers_and_keep_their_json_names() {
    use keywords::r#type::{Keyword, KeywordSpec, KeywordSpecMatch};

    let spec = KeywordSpec::builder()
        .r#type("t")
        .self_("s")
        .crate_("c")
        .r#gen("g")
        .r#match(KeywordSpecMatch::builder().r#async(true).build())
        .build();
    let keyword = Keyword::builder().spec(spec).build();
    assert_eq!(
        serde_json::to_value(&keyword).unwrap()["spec"],
        json!({ "type": "t", "self": "s", "crate": "c", "gen": "g", "match": { "async": true } })
    );
    assert_eq!(<Keyword as cdk8s_core::Resource>::API_VERSION, "example.com/type");

    let old =
        keywords::r#gen::Keyword::builder().spec(keywords::r#gen::KeywordSpec::builder().super_(1).build()).build();
    assert_eq!(serde_json::to_value(&old).unwrap()["spec"], json!({ "super": 1 }));
}

/// A CRD with one version and one property under `spec`.
fn crd(kind: &str, versions: &[&str], property: &str, schema: Value) -> String {
    let versions: Vec<Value> = versions
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "served": true,
                "storage": true,
                "schema": { "openAPIV3Schema": {
                    "type": "object",
                    "properties": { "spec": { "type": "object", "properties": { property: schema } } },
                } },
            })
        })
        .collect();
    // JSON is YAML.
    json!({
        "apiVersion": "apiextensions.k8s.io/v1",
        "kind": "CustomResourceDefinition",
        "metadata": { "name": "things.example.com" },
        "spec": {
            "group": "example.com",
            "names": { "kind": kind, "plural": "things" },
            "scope": "Namespaced",
            "versions": versions,
        },
    })
    .to_string()
}

fn string() -> Value {
    json!({ "type": "string" })
}

fn object() -> Value {
    json!({ "type": "object", "properties": { "a": { "type": "string" } } })
}

fn generate(yaml: &str) -> Result<String, Error> {
    cdk8s_crdgen::generate("things.yaml", yaml, &Options::default())
}

/// The message of a refusal: always a schema error, never an internal one.
fn refusal(yaml: &str) -> String {
    match generate(yaml) {
        Err(error) => {
            let shown = error.to_string();
            // The message is all there is: a `String`, no type of the generator.
            assert!(std::error::Error::source(&error).is_none());
            let Error::Schema(message) = error else { panic!("not a schema error: {shown}") };
            assert_eq!(message, shown);
            message
        }
        Ok(_) => panic!("accepted"),
    }
}

const NOT_ASCII: &str = "the name would not be ASCII (only ASCII identifiers are generated)";

#[test]
fn non_ascii_property_names_are_refused() {
    // `٣` (Arabic-Indic digit three) and `²` are alphanumeric but cannot start
    // or continue an identifier; `naïve` is a valid identifier but not ASCII.
    for key in ["٣", "x²", "naïve"] {
        for schema in [string(), object()] {
            assert_eq!(
                refusal(&crd("Thing", &["v1"], key, schema)),
                format!(
                    "document 0: version \"v1\": the property \"spec.{}\" cannot get a Rust field name: {NOT_ASCII}",
                    key.escape_debug()
                ),
            );
        }
    }
}

#[test]
fn a_type_name_that_is_not_ascii_is_refused() {
    // The Kelvin sign lowercases to an ASCII `k`, so the field is `k`, but the
    // struct for its object would be named with the sign itself.
    assert_eq!(
        generate(&crd("Thing", &["v1"], "\u{212A}", string())).unwrap().matches("pub k: Option<String>").count(),
        1
    );
    assert_eq!(
        refusal(&crd("Thing", &["v1"], "\u{212A}", object())),
        format!("document 0: version \"v1\": the schema at \"spec.\u{212A}\" cannot get a Rust type name: {NOT_ASCII}"),
    );
}

#[test]
fn kinds_that_cannot_name_a_type_are_refused() {
    for (kind, reason) in [
        ("", "the name would be empty"),
        ("-", "the name would be empty"),
        ("3Thing", "the name would start with a digit"),
        ("Self", "the name would be a reserved word"),
        ("self", "the name would be a reserved word"),
        ("Thîng", NOT_ASCII),
    ] {
        assert_eq!(
            refusal(&crd(kind, &["v1"], "size", string())),
            format!("document 0: version \"v1\": kind \"{kind}\" cannot be a Rust type name: {reason}"),
            "kind {kind:?}"
        );
    }
}

#[test]
fn versions_that_cannot_name_a_module_are_refused() {
    for (version, reason) in [
        ("", "the name would be empty"),
        ("self", "the name would be a reserved word"),
        ("Self", "the name would be a reserved word"),
        ("super", "the name would be a reserved word"),
        ("crate", "the name would be a reserved word"),
        ("v٣", NOT_ASCII),
    ] {
        assert_eq!(
            refusal(&crd("Thing", &[version], "size", string())),
            format!("document 0: version \"{version}\" cannot be a Rust module name: {reason}"),
            "version {version:?}"
        );
    }
}

#[test]
fn keyword_versions_become_raw_module_names() {
    for (version, module) in [("type", "r#type"), ("gen", "r#gen"), ("match", "r#match"), ("1", "v_1")] {
        let code = generate(&crd("Thing", &[version], "size", string())).unwrap();
        assert!(code.contains(&format!("pub mod {module} {{")), "version {version:?}");
    }
}

#[test]
fn versions_giving_the_same_module_name_are_refused() {
    // Both would be `v1_beta`: two modules with one name.
    assert_eq!(
        refusal(&crd("Thing", &["v1-beta", "v1--beta"], "size", string())),
        "document 0: versions \"v1--beta\" and \"v1-beta\" both give the Rust module name `v1_beta`",
    );
    // Across two CRDs of one input as well.
    let yaml = format!(
        "{}\n---\n{}",
        crd("Thing", &["v1-beta"], "size", string()),
        crd("Other", &["v1_beta"], "size", string()).replace("things", "others")
    );
    assert_eq!(
        refusal(&yaml),
        "document 1: versions \"v1-beta\" and \"v1_beta\" both give the Rust module name `v1_beta`"
    );
}

#[test]
fn names_in_errors_are_escaped_or_replaced_by_their_size() {
    let marker = "SECRET_MARKER";
    let long = format!("{marker}{}", "x".repeat(60));
    let message = refusal(&crd(&format!("3{long}"), &["v1"], "size", string()));
    assert_eq!(
        message,
        "document 0: version \"v1\": kind <74 bytes> cannot be a Rust type name: the name would start with a digit"
    );
    assert!(!message.contains(marker));
    // `Debug` gives the same message: the reason, and no more of the name.
    let debug = format!("{:?}", generate(&crd(&format!("3{long}"), &["v1"], "size", string())).unwrap_err());
    assert!(debug.contains("the name would start with a digit") && !debug.contains(marker), "{debug}");

    // Control characters are escaped.
    let message = refusal(&crd("Thing", &["v1"], "a\n\u{202E}é", string()));
    assert!(message.contains(r#""spec.a\n\u{202e}é""#), "{message}");
    // Positive control: a short name is shown.
    assert!(refusal(&crd(marker, &["s\u{e9}"], "size", string())).contains("\"s\u{e9}\""));
}

#[test]
fn hostile_names_never_panic() {
    let names = [
        "",
        "_",
        "__",
        "-",
        "1",
        "٣",
        "x²",
        "²",
        "e\u{301}",
        "\u{301}",
        "\u{200D}",
        "a\u{200D}b",
        "\u{202E}x",
        "\u{0}",
        "\u{7f}",
        "🦀",
        "ℌx",
        "ǆx",
        "а",
        "a\u{430}",
        "\u{212A}",
        "İ",
        "ß",
        "self",
        "Self",
        "super",
        "crate",
        "type",
        "gen",
        "r#type",
        "a b",
        "::",
        "a.b",
        "a/b",
        "{}",
        "\"",
    ];
    let mut panics = Vec::new();
    for name in names {
        let cases = [
            ("kind", crd(name, &["v1"], "size", string())),
            ("version", crd("Thing", &[name], "size", string())),
            ("field", crd("Thing", &["v1"], name, string())),
            ("object field", crd("Thing", &["v1"], name, object())),
            ("enum value", crd("Thing", &["v1"], "mode", json!({ "type": "string", "enum": [name, "b"] }))),
        ];
        for (position, yaml) in cases {
            match panic::catch_unwind(|| generate(&yaml)) {
                Err(_) => panics.push(format!("{position} {name:?}")),
                Ok(Err(Error::Codegen(error))) => panics.push(format!("{position} {name:?}: codegen error {error}")),
                Ok(_) => {}
            }
        }
    }
    assert!(panics.is_empty(), "{panics:#?}");
}
