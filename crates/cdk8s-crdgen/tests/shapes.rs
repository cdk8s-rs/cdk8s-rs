//! Shape sharing (E4): identical nested types of one CRD version are
//! generated once, and every former name stays usable as an alias.
//!
//! Regenerate the fixture after changing the generator:
//! `cargo run -p cdk8s-crdgen -- crates/cdk8s-crdgen/tests/fixtures/shapes.yaml -o crates/cdk8s-crdgen/tests/fixtures/shapes.rs`

#[rustfmt::skip]
#[path = "fixtures/shapes.rs"]
mod shapes;

use cdk8s_core::{Problem, Resource};
use serde_json::json;
use shapes::v1::{
    Gadget, GadgetSpec, GadgetSpecBackup, GadgetSpecBackupProtocol, GadgetSpecBackupTls, GadgetSpecPrimary,
    GadgetSpecPrimaryProtocol, GadgetSpecPrimaryTls, GizmoSpecPrimary,
};

const FIXTURE_YAML: &str = include_str!("fixtures/shapes.yaml");
const FIXTURE_RS: &str = include_str!("fixtures/shapes.rs");
const WIDGETS_YAML: &str = include_str!("fixtures/widgets.yaml");

fn generate(yaml: &str) -> String {
    cdk8s_crdgen::generate("shapes.yaml", yaml, &Default::default()).unwrap()
}

#[test]
fn committed_fixture_is_up_to_date() {
    assert!(
        generate(FIXTURE_YAML) == FIXTURE_RS,
        "fixtures/shapes.rs is stale; regenerate it (see this file's header)"
    );
}

#[test]
fn identical_shapes_of_one_crd_version_are_generated_once() {
    // `backup` and `primary` are identical, including their docs: one struct,
    // named after the smallest name, and an alias for the other.
    assert!(FIXTURE_RS.contains("pub struct GadgetSpecBackup {"));
    assert!(FIXTURE_RS.contains("pub type GadgetSpecPrimary = GadgetSpecBackup;"));
    // The enums of an aliased struct follow it.
    assert!(FIXTURE_RS.contains("pub type GadgetSpecPrimaryProtocol = GadgetSpecBackupProtocol;"));
    // Nested structs are shared on their own, even when their parents differ.
    for parent in ["Described", "Limited", "Loose", "Primary", "Quic"] {
        let alias = format!("pub type GadgetSpec{parent}Tls = GadgetSpecBackupTls;");
        assert!(FIXTURE_RS.contains(&alias), "{alias}");
    }
}

#[test]
fn shapes_that_differ_in_anything_are_kept_apart() {
    for kept in [
        "GadgetSpecDescribed", // documentation (K2)
        "GadgetSpecLimited",   // validation (K1)
        "GadgetSpecLoose",     // required fields
        "GadgetSpecQuic",      // enum values
        "GizmoSpecPrimary",    // identical, but another CRD: never shared across CRDs
    ] {
        assert!(FIXTURE_RS.contains(&format!("pub struct {kept} {{")), "{kept} must stay a struct");
        assert!(!FIXTURE_RS.contains(&format!("pub type {kept} =")), "{kept} must not be an alias");
    }
    // Enums are only aliased with their struct, never on their own.
    assert!(FIXTURE_RS.contains("pub enum GadgetSpecDescribedProtocol {"));
}

#[test]
fn former_names_still_work() {
    // A builder through the alias, with the alias's enum.
    let primary: GadgetSpecPrimary = GadgetSpecPrimary::builder()
        .host("db")
        .port(5432)
        .protocol(GadgetSpecPrimaryProtocol::Tcp)
        .tls(GadgetSpecPrimaryTls::builder().secret("db-tls").build())
        .build();
    // The builder's name is kept too.
    let _: shapes::v1::GadgetSpecPrimaryBuilder = GadgetSpecPrimary::builder();
    // A literal through the alias.
    let backup = GadgetSpecPrimary {
        host: "db".into(),
        port: Some(5432),
        protocol: Some(GadgetSpecBackupProtocol::Tcp),
        tls: Some(GadgetSpecBackupTls { secret: Some("db-tls".into()) }),
    };
    assert_eq!(primary, backup);
    let _: GadgetSpecBackup = primary;

    // Not shared across CRDs: Gizmo keeps its own type.
    let gizmo = GizmoSpecPrimary::builder().host("db").build();
    assert_eq!(gizmo.host, "db");
}

#[test]
fn shared_types_serialize_and_validate_where_they_are_used() {
    let endpoint = || GadgetSpecPrimary::builder().host("db").port(0).build();
    let gadget = Gadget::builder().spec(GadgetSpec::builder().primary(endpoint()).backup(endpoint()).build()).build();

    let json = serde_json::to_value(&gadget).unwrap();
    assert_eq!(json["spec"]["primary"], json!({ "host": "db", "port": 0 }));

    let mut problems = Vec::new();
    gadget.validate(&mut problems);
    assert_eq!(
        problems,
        [
            Problem::new("spec.backup.port", "must be at least 1"),
            Problem::new("spec.primary.port", "must be at least 1"),
        ]
    );
}

#[test]
fn aliases_say_what_they_are() {
    let alias = FIXTURE_RS.find("pub type GadgetSpecPrimary = GadgetSpecBackup;").unwrap();
    let doc = &FIXTURE_RS[FIXTURE_RS[..alias].rfind("/// An endpoint.").unwrap()..alias];
    assert!(doc.contains("Same type as [`GadgetSpecBackup`]"), "{doc}");
    assert!(doc.contains("Do not rely on two such names being the same"), "{doc}");
}

#[test]
fn output_does_not_depend_on_input_order() {
    let reversed = |yaml: &str| {
        let mut docs: Vec<&str> = yaml.split("\n---\n").collect();
        docs.reverse();
        docs.join("\n---\n")
    };
    assert_eq!(generate(FIXTURE_YAML), generate(&reversed(FIXTURE_YAML)));
    assert_eq!(generate(WIDGETS_YAML), generate(&reversed(WIDGETS_YAML)));
    // And it is stable from one run to the next.
    assert_eq!(generate(FIXTURE_YAML), generate(FIXTURE_YAML));
}
