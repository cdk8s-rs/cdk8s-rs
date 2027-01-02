//! Compiles and exercises code generated from `fixtures/widgets.yaml`.
//!
//! Regenerate the fixture after changing the generator:
//! `cargo run -p cdk8s-crdgen -- crates/cdk8s-crdgen/tests/fixtures/widgets.yaml -o crates/cdk8s-crdgen/tests/fixtures/widgets.rs`

#[rustfmt::skip]
#[path = "fixtures/widgets.rs"]
mod widgets;

use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Error, Layout, Problem, Resource};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use serde_json::json;
use widgets::v1::{
    Widget, WidgetClass, WidgetSpec, WidgetSpecExtensible, WidgetSpecMode, WidgetSpecParts, WidgetSpecPartsMaterial,
};

const FIXTURE_YAML: &str = include_str!("fixtures/widgets.yaml");
const FIXTURE_RS: &str = include_str!("fixtures/widgets.rs");

#[test]
fn committed_fixture_is_up_to_date() {
    let generated = cdk8s_crdgen::generate("widgets.yaml", FIXTURE_YAML, &Default::default()).unwrap();
    assert!(generated == FIXTURE_RS, "fixtures/widgets.rs is stale; regenerate it (see this file's header)");
}

#[test]
fn generation_is_deterministic() {
    let generate = || cdk8s_crdgen::generate("widgets.yaml", FIXTURE_YAML, &Default::default()).unwrap();
    assert_eq!(generate(), generate());
}

fn valid_widget() -> Widget {
    Widget::builder()
        .metadata(ObjectMeta { name: Some("w".into()), ..Default::default() })
        .spec(WidgetSpec::builder().size(3).mode(WidgetSpecMode::Fast).build())
        .build()
}

fn spec(widget: &mut Widget) -> &mut WidgetSpec {
    widget.spec.as_mut().unwrap()
}

#[test]
fn resource_constants_come_from_the_crd() {
    assert_eq!(Widget::API_VERSION, "example.com/v1");
    assert_eq!(Widget::KIND, "Widget");
    const { assert!(Widget::NAMESPACED) };
    const { assert!(!WidgetClass::NAMESPACED) };

    #[allow(deprecated)]
    let old = widgets::v1alpha1::Widget::API_VERSION;
    assert_eq!(old, "example.com/v1alpha1");
}

#[test]
fn name_accessors_use_metadata_name() {
    let mut widget = Widget::default();
    assert_eq!(widget.name(), None);
    widget.set_name("w".into());
    assert_eq!(widget.name(), Some("w"));
    assert_eq!(widget.metadata.name.as_deref(), Some("w"));
    assert_eq!(serde_json::to_value(&widget).unwrap()["metadata"]["name"], "w");
}

#[test]
fn serializes_like_the_api_server_expects() {
    let mut widget = valid_widget();
    let spec = spec(&mut widget);
    spec.r#type = Some("round".into());
    spec.port = Some(IntOrString::String("http".into()));
    spec.parts = Some(vec![WidgetSpecParts { weight: 2, material: Some(WidgetSpecPartsMaterial::Wood) }]);
    spec.extensible = Some(WidgetSpecExtensible {
        known: Some(true),
        extra_fields: BTreeMap::from([("future".into(), json!({"x": 1}))]),
    });
    spec.created_at = Some("2026-01-01T00:00:00Z".into());

    assert_eq!(
        serde_json::to_value(&widget).unwrap(),
        json!({
            "apiVersion": "example.com/v1",
            "kind": "Widget",
            "metadata": {"name": "w"},
            "spec": {
                "size": 3,
                "mode": "fast",
                "type": "round",
                "port": "http",
                "parts": [{"weight": 2, "material": "wood"}],
                "extensible": {"known": true, "future": {"x": 1}},
                "createdAt": "2026-01-01T00:00:00Z",
            },
        })
    );
}

#[test]
fn deserializes_round_trip_and_keeps_unknown_fields_where_allowed() {
    let input = json!({
        "apiVersion": "example.com/v1",
        "kind": "Widget",
        "metadata": {"name": "w"},
        "spec": {
            "size": 1,
            "mode": "",
            "extensible": {"other": [1, 2]},
            "config": {"free": "form"},
            "pruned": "by the API server, ignored here",
        },
        "status": {"ready": true},
    });
    let widget: Widget = serde_json::from_value(input).unwrap();
    let spec = widget.spec.as_ref().unwrap();
    assert_eq!(spec.mode, Some(WidgetSpecMode::Empty));
    assert_eq!(spec.extensible.as_ref().unwrap().extra_fields["other"], json!([1, 2]));
    assert_eq!(spec.config, Some(json!({"free": "form"})));

    let output = serde_json::to_value(&widget).unwrap();
    assert!(output["spec"].get("pruned").is_none());
    assert!(output.get("status").is_none(), "status is controller-owned and never generated");
    assert_eq!(serde_json::from_value::<Widget>(output).unwrap(), widget);
}

#[test]
fn enum_default_follows_the_schema() {
    assert_eq!(WidgetSpecMode::default(), WidgetSpecMode::SlowAndSteady);
}

#[test]
fn schema_constraints_are_validated() {
    let mut widget = valid_widget();
    let spec = spec(&mut widget);
    spec.size = 11;
    spec.ratio = Some(0.0);
    spec.name = Some("ab".into());
    spec.tags = Some(vec!["ok".into(), "toolong".into(), "x".into()]);
    spec.labels = Some((0..4).map(|i| (i.to_string(), String::new())).collect());
    spec.parts =
        Some(vec![WidgetSpecParts { weight: 1, material: None }, WidgetSpecParts { weight: -1, material: None }]);

    let mut problems = Vec::new();
    widget.validate(&mut problems);
    let problems: Vec<_> = problems.iter().map(Problem::to_string).collect();
    assert_eq!(
        problems,
        [
            "spec.labels: must have at most 3 entries",
            "spec.name: must have at least 3 characters",
            "spec.parts[1].weight: must be at least 0",
            "spec.ratio: must be greater than 0",
            "spec.size: must be at most 10",
            "spec.tags: must have at most 2 items",
            "spec.tags[1]: must have at most 4 characters",
        ]
    );

    let mut problems = Vec::new();
    valid_widget().validate(&mut problems);
    assert_eq!(problems, []);
}

#[test]
fn generated_types_plug_into_charts() {
    let mut chart = Chart::new("demo").namespace("apps");
    chart.add("widget", valid_widget());
    chart.add("class", WidgetClass::default());
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    let yaml = &app.synthesize().unwrap()[0].contents;
    assert_eq!(
        yaml,
        "\
apiVersion: example.com/v1
kind: Widget
metadata:
  name: w
  namespace: apps
spec:
  mode: fast
  size: 3
---
apiVersion: example.com/v1
kind: WidgetClass
metadata:
  name: demo-class
"
    );

    let mut chart = Chart::new("demo");
    let mut invalid = valid_widget();
    spec(&mut invalid).size = 0;
    chart.add("widget", invalid);
    let mut app = App::new();
    app.add(chart);
    match app.synthesize() {
        Err(Error::Invalid(problems)) => {
            assert_eq!(problems, [Problem::new("demo/widget: spec.size", "must be at least 1")]);
        }
        other => panic!("expected a validation error, got {other:?}"),
    }
}

#[test]
fn default_is_derived_only_where_it_invents_nothing() {
    // The `#[derive(..)]` attribute right before an item of the fixture.
    let derives = |item: &str| {
        let end = FIXTURE_RS.find(item).unwrap_or_else(|| panic!("{item} not generated"));
        let start = FIXTURE_RS[..end].rfind("#[derive(").unwrap();
        &FIXTURE_RS[start..end]
    };
    // A required field without a schema default: no `Default`.
    assert!(!derives("pub struct WidgetSpec {").contains("Default"));
    assert!(!derives("pub struct WidgetSpecParts {").contains("Default"));
    // Nothing required: `Default` invents nothing.
    assert!(derives("pub struct WidgetSpecExtensible {").contains("Default"));
    assert!(derives("pub struct Widget {").contains("Default"), "`spec` is optional in the schema");
    // Enums: only with a schema default, which is the `#[default]` variant.
    assert!(derives("pub enum WidgetSpecMode {").contains("Default"));
    assert!(!derives("pub enum WidgetSpecPartsMaterial {").contains("Default"));
}

#[test]
fn builders_build_the_values_of_their_fields() {
    let built = WidgetSpec::builder()
        .size(3)
        .r#type("round")
        .parts(vec![WidgetSpecParts::builder().weight(2).build()])
        .extensible(
            WidgetSpecExtensible::builder()
                .known(true)
                .extra_fields(BTreeMap::from([("future".into(), json!(1))]))
                .build(),
        )
        .build();
    let literal = WidgetSpec {
        size: 3,
        r#type: Some("round".into()),
        parts: Some(vec![WidgetSpecParts { weight: 2, material: None }]),
        extensible: Some(WidgetSpecExtensible {
            known: Some(true),
            extra_fields: BTreeMap::from([("future".into(), json!(1))]),
        }),
        mode: None,
        anything: None,
        config: None,
        created_at: None,
        labels: None,
        name: None,
        port: None,
        priority: None,
        ratio: None,
        tags: None,
        template: None,
    };
    assert_eq!(built, literal);

    // Every type has a builder, with or without required fields.
    assert_eq!(WidgetClass::builder().build(), WidgetClass::default());
}

#[test]
fn builder_type_parameters_name_the_required_fields() {
    // The compiler names the missing or repeated field through these markers
    // (see the `compile_fail` doctests of `examples/tutorial`).
    assert!(FIXTURE_RS.contains("pub struct WidgetSpecBuilder<F0 = Unset<widget_spec_fields::size>> {"));
    assert!(FIXTURE_RS.contains("pub struct WidgetSpecPartsBuilder<F0 = Unset<widget_spec_parts_fields::weight>> {"));
    // No required field: no type parameter, `build()` is always available.
    assert!(FIXTURE_RS.contains("pub struct WidgetSpecExtensibleBuilder {"));
}

#[test]
fn builder_names_are_reserved() {
    // `Widget.builder` would be named `WidgetBuilder`, the name of `Widget`'s
    // own builder, so it gets the next free name.
    let crd = r#"
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata: { name: widgets.example.com }
spec:
  group: example.com
  names: { kind: Widget, plural: widgets }
  scope: Namespaced
  versions:
    - name: v1
      served: true
      storage: true
      schema:
        openAPIV3Schema:
          type: object
          properties:
            builder:
              type: object
              properties:
                image: { type: string }
"#;
    let code = cdk8s_crdgen::generate("widgets.yaml", crd, &Default::default()).unwrap();
    assert!(code.contains("pub builder: Option<WidgetBuilder2>,"), "{code}");
    assert!(code.contains("pub struct WidgetBuilder2 {"), "{code}");
    assert!(code.contains("pub struct WidgetBuilder {"), "Widget's own builder: {code}");
}

#[test]
fn rejects_inputs_that_are_not_v1_crds() {
    let err = |yaml: &str| cdk8s_crdgen::generate("x.yaml", yaml, &Default::default()).unwrap_err().to_string();

    assert_eq!(err("# nothing\n"), "no CustomResourceDefinition found");
    assert_eq!(
        err("apiVersion: v1\nkind: ConfigMap\nspec: {group: g, names: {kind: K}, scope: Namespaced, versions: []}\n"),
        "document 0: expected a CustomResourceDefinition, found ConfigMap"
    );
    assert_eq!(
        err(
            "apiVersion: apiextensions.k8s.io/v1beta1\nkind: CustomResourceDefinition\nspec: {group: g, names: {kind: K}, scope: Namespaced, versions: []}\n"
        ),
        "document 0: unsupported apiVersion apiextensions.k8s.io/v1beta1 (only apiextensions.k8s.io/v1)"
    );
    assert_eq!(
        err(
            "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nspec: {group: g, names: {kind: K}, scope: Namespaced, versions: [{name: v1, served: true}]}\n"
        ),
        "K v1: version has no openAPIV3Schema"
    );
    assert!(err("a: [").starts_with("invalid YAML"));
}

/// The type of a document is checked before its structure: another object is
/// not a CRD with a missing field.
#[test]
fn another_object_is_not_a_crd_with_a_missing_field() {
    let err = |yaml: &str| cdk8s_crdgen::generate("x.yaml", yaml, &Default::default()).unwrap_err().to_string();

    for (yaml, kind) in [
        ("apiVersion: v1\nkind: Namespace\nmetadata: {name: n}\n", "Namespace"),
        ("apiVersion: v1\nkind: Secret\nstringData: {password: x}\n", "Secret"),
        ("apiVersion: v1\nkind: List\nitems: []\n", "List"),
        (
            "apiVersion: admissionregistration.k8s.io/v1\nkind: ValidatingAdmissionPolicy\nspec: {failurePolicy: Fail}\n",
            "ValidatingAdmissionPolicy",
        ),
        ("apiVersion: example.com/v1\nkind: Widget\nspec: {group: 1}\n", "Widget"),
        ("kind: customresourcedefinition\n", "customresourcedefinition"),
    ] {
        assert_eq!(err(yaml), format!("document 0: expected a CustomResourceDefinition, found {kind}"));
    }
    for yaml in ["spec: {}\n", "kind: 1\n", "kind: null\n", "kind: [CustomResourceDefinition]\n", "- a\n", "text\n"] {
        assert_eq!(
            err(yaml),
            "document 0: expected a CustomResourceDefinition: the document has no kind, or one that is not a string",
            "{yaml}"
        );
    }
    // The old form of a CRD has `version`, not `versions`.
    assert_eq!(
        err(
            "apiVersion: apiextensions.k8s.io/v1beta1\nkind: CustomResourceDefinition\nspec: {group: g, version: v1, names: {kind: K}, scope: Namespaced}\n"
        ),
        "document 0: unsupported apiVersion apiextensions.k8s.io/v1beta1 (only apiextensions.k8s.io/v1)"
    );
}

/// A CRD that is incomplete keeps serde's message, with the field.
#[test]
fn an_incomplete_crd_names_its_field() {
    let err = |yaml: &str| cdk8s_crdgen::generate("x.yaml", yaml, &Default::default()).unwrap_err().to_string();
    let head = "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\n";
    for (rest, problem) in [
        ("", "missing field `spec`"),
        ("spec: {}\n", "missing field `group`"),
        ("spec: {group: g}\n", "missing field `names`"),
        ("spec: {group: g, names: {}}\n", "missing field `kind`"),
        ("spec: {group: g, names: {kind: K}, scope: Namespaced}\n", "missing field `versions`"),
        ("spec: {group: 1}\n", "invalid type: integer `1`, expected a string"),
    ] {
        assert_eq!(err(&format!("{head}{rest}")), format!("document 0: {problem}"), "{rest}");
    }
    let spec = "spec: {group: g, names: {kind: K}, scope: Namespaced, versions: []}\n";
    assert_eq!(err(&format!("kind: CustomResourceDefinition\n{spec}")), "document 0: missing field `apiVersion`");
    assert_eq!(
        err(&format!("apiVersion: 1\nkind: CustomResourceDefinition\n{spec}")),
        "document 0: invalid type: integer `1`, expected a string"
    );
}

/// The `kind` and the `apiVersion` of any document can be shown: they are
/// escaped, and a long one is given by its size.
#[test]
fn an_odd_type_cannot_forge_a_message() {
    let err = |yaml: &str| cdk8s_crdgen::generate("x.yaml", yaml, &Default::default()).unwrap_err().to_string();
    let long = "K".repeat(65);
    for (kind, shown) in [
        ("\"A\\nerror: forged\"", "\"A\\nerror: forged\""),
        ("\"\\e[31mRed\"", "\"\\u{1b}[31mRed\""),
        ("\"\"", "\"\""),
        (long.as_str(), "<65 bytes>"),
        (&long[1..], &long[1..]),
    ] {
        assert_eq!(
            err(&format!("apiVersion: v1\nkind: {kind}\n")),
            format!("document 0: expected a CustomResourceDefinition, found {shown}")
        );
        assert_eq!(
            err(&format!("apiVersion: {kind}\nkind: CustomResourceDefinition\n")),
            format!("document 0: unsupported apiVersion {shown} (only apiextensions.k8s.io/v1)")
        );
    }
}

/// The input may be a Secret given by mistake: a YAML error gives its cause,
/// line and column, and none of the lines around it.
#[test]
fn a_yaml_error_shows_no_line_of_the_input() {
    let marker = "S3CR3T-MARKER";
    let cases = [
        (
            format!("kind: Secret\nstringData:\n  password: {marker}\n  bad: [unclosed\n  x: }}\n"),
            "invalid YAML: illegal placement of ':' indicator at line 5, column 4",
        ),
        (format!("password: \"{marker}\n"), "invalid YAML: unclosed quote at line 1, column 11"),
        (format!("n: !!int {marker}\n"), "invalid YAML: invalid u128 at line 1, column 10"),
    ];
    for (yaml, expected) in cases {
        let error = cdk8s_crdgen::generate("x.yaml", &yaml, &Default::default()).unwrap_err();
        assert_eq!(error.to_string(), expected);
        for shown in [error.to_string(), format!("{error:?}"), format!("{error:#?}")] {
            assert!(!shown.contains(marker) && !shown.contains("password"), "{shown}");
        }
    }
    // Positive control, documented: serde cites the value a CRD must fix.
    let crd = "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nspec: {group: g, names: {kind: K}, scope: Namespaced, versions: [{name: v1, served: maybe}]}\n";
    let error = cdk8s_crdgen::generate("x.yaml", crd, &Default::default()).unwrap_err();
    assert_eq!(error.to_string(), "document 0: invalid type: string \"maybe\", expected a boolean");
}
