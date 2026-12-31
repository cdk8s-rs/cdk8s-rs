//! A field Kubernetes defaults must be *absent* from the manifest when it is
//! unset, never `null`, so that the API server applies the schema default.
//! `null` disables the default on a nullable field (measured against
//! kube-apiserver v1.34.1).
//!
//! `fixtures/defaults.yaml` has one field per defaulting case.
//! `fixtures/imageupdateautomations.image.toolkit.fluxcd.io.yaml` is the
//! real Flux v2.10.2 CRD, whose `spec.sourceRef.kind` is required with a
//! default. Regenerate the fixture after changing the generator:
//! `cargo run -p cdk8s-crdgen -- crates/cdk8s-crdgen/tests/fixtures/defaults.yaml crates/cdk8s-crdgen/tests/fixtures/imageupdateautomations.image.toolkit.fluxcd.io.yaml -o crates/cdk8s-crdgen/tests/fixtures/defaults.rs`

#[rustfmt::skip]
#[path = "fixtures/defaults.rs"]
mod defaults;

use defaults::v1::{
    ImageUpdateAutomation, ImageUpdateAutomationSpec, ImageUpdateAutomationSpecSourceRef, Widget, WidgetSpec,
    WidgetSpecProvider, WidgetSpecTuning,
};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use serde_json::{Value, json};

const WIDGETS_YAML: &str = include_str!("fixtures/defaults.yaml");
const FLUX_YAML: &str = include_str!("fixtures/imageupdateautomations.image.toolkit.fluxcd.io.yaml");
const FIXTURE_RS: &str = include_str!("fixtures/defaults.rs");

#[test]
fn committed_fixture_is_up_to_date() {
    // The CLI joins its inputs like this.
    let yaml = format!("{WIDGETS_YAML}\n---\n{FLUX_YAML}\n---\n");
    let names = "defaults.yaml, imageupdateautomations.image.toolkit.fluxcd.io.yaml";
    let generated = cdk8s_crdgen::generate(names, &yaml, &Default::default()).unwrap();
    assert!(generated == FIXTURE_RS, "fixtures/defaults.rs is stale; regenerate it (see this file's header)");
}

fn meta(name: &str) -> ObjectMeta {
    ObjectMeta { name: Some(name.into()), namespace: Some("default".into()), ..Default::default() }
}

/// Every defaulted field left unset.
fn widget_minimal() -> Widget {
    Widget::builder().metadata(meta("minimal")).spec(WidgetSpec::builder().target("db").build()).build()
}

/// Every defaulted field set to a non-default value.
fn widget_explicit() -> Widget {
    Widget::builder()
        .metadata(meta("explicit"))
        .spec(
            WidgetSpec::builder()
                .target("db")
                .provider(WidgetSpecProvider::Notation)
                .replicas(3)
                .note("pinned")
                .tuning(WidgetSpecTuning::builder().mode("slow").build())
                .build(),
        )
        .build()
}

/// Real Flux CRD: `spec.sourceRef.kind` is required, with default `GitRepository`.
fn image_update_automation() -> ImageUpdateAutomation {
    ImageUpdateAutomation::builder()
        .metadata(meta("apps"))
        .spec(
            ImageUpdateAutomationSpec::builder()
                .interval("5m")
                .source_ref(ImageUpdateAutomationSpecSourceRef::builder().name("flux-system").build())
                .build(),
        )
        .build()
}

fn nulls(value: &Value, path: &str, out: &mut Vec<String>) {
    match value {
        Value::Null => out.push(path.to_owned()),
        Value::Array(items) => items.iter().enumerate().for_each(|(i, v)| nulls(v, &format!("{path}[{i}]"), out)),
        Value::Object(map) => map.iter().for_each(|(k, v)| nulls(v, &format!("{path}.{k}"), out)),
        _ => {}
    }
}

fn assert_no_nulls(value: &Value) {
    let mut found = Vec::new();
    nulls(value, "", &mut found);
    assert!(found.is_empty(), "serialized null at {found:?}");
}

#[test]
fn unset_defaulted_fields_are_omitted_not_null() {
    let json = serde_json::to_value(widget_minimal()).unwrap();
    // Required-with-default (`provider`), optional-with-default (`replicas`),
    // nullable-with-default (`note`) and a defaulted object (`tuning`) are all absent.
    assert_eq!(json["spec"], json!({ "target": "db" }));
    assert_no_nulls(&json);
}

#[test]
fn required_field_with_default_is_optional_in_rust() {
    // `provider` is in the schema's `required` list but has a default, so the
    // builder accepts a spec without it and the type is `Option`.
    let spec = WidgetSpec::builder().target("db").build();
    let provider: Option<WidgetSpecProvider> = spec.provider;
    assert_eq!(provider, None);
    // The Rust default of the enum is the schema default, for code that needs a value.
    assert_eq!(WidgetSpecProvider::default(), WidgetSpecProvider::Cosign);
}

#[test]
fn explicit_values_are_emitted() {
    let json = serde_json::to_value(widget_explicit()).unwrap();
    assert_eq!(
        json["spec"],
        json!({ "target": "db", "provider": "notation", "replicas": 3, "note": "pinned", "tuning": { "mode": "slow" } })
    );
}

#[test]
fn optional_root_spec_is_omitted_not_null() {
    // The root serializer is hand-written; it must skip `spec` like serde's
    // `skip_serializing_if` does for nested fields.
    let json = serde_json::to_value(Widget::builder().metadata(meta("bare")).build()).unwrap();
    assert!(json.get("spec").is_none(), "{json}");
    assert_no_nulls(&json);
}

#[test]
fn flux_source_ref_kind_is_left_to_the_api_server() {
    let json = serde_json::to_value(image_update_automation()).unwrap();
    assert_eq!(json["spec"]["sourceRef"], json!({ "name": "flux-system" }));
    assert_no_nulls(&json);
}

#[test]
fn server_defaults_read_back_into_typed_values() {
    // What kube-apiserver v1.34.1 stored for `widget_minimal()`.
    let returned = json!({
        "apiVersion": "cdk8s.test/v1", "kind": "Widget", "metadata": { "name": "minimal" },
        "spec": { "target": "db", "provider": "cosign", "replicas": 1, "note": "n/a", "tuning": { "mode": "fast" } }
    });
    let widget: Widget = serde_json::from_value(returned).unwrap();
    let spec = widget.spec.unwrap();
    assert_eq!(spec.provider, Some(WidgetSpecProvider::Cosign));
    assert_eq!(spec.tuning.and_then(|t| t.mode).as_deref(), Some("fast"));
}
