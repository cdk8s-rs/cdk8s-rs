//! No content of an imported manifest reaches a `Debug`, a `Display` or a
//! problem: only identities, paths, counts and sizes.
#![cfg(all(feature = "include", feature = "k8s-openapi"))]

use cdk8s_core::{App, Chart, Error, Include, Kinds, Layout, Manifests};
use k8s_openapi::api::core::v1::ConfigMap;

const MARKER: &str = "MANIFEST-MARKER";

cdk8s_core::untyped_resource!(pub Widget, "example.com/v1", "Widget", namespaced);

const YAML: &str = "\
apiVersion: v1
kind: ConfigMap
metadata:
  name: settings
data:
  password: MANIFEST-MARKER
---
apiVersion: example.com/v1
kind: Widget
metadata:
  name: w
spec:
  token: MANIFEST-MARKER
";

fn kinds() -> Kinds {
    Kinds::kubernetes().with::<Widget>()
}

fn assert_hidden(what: &str, text: &str) {
    assert!(!text.contains(MARKER), "{what} shows the content: {text}");
}

fn assert_hidden_debug<T: std::fmt::Debug>(what: &str, value: &T) {
    assert_hidden(what, &format!("{value:?}"));
    assert_hidden(what, &format!("{value:#?}"));
}

#[test]
fn include_manifests_and_documents_show_identities_only() {
    let include = Include::new(YAML, kinds());
    assert_hidden_debug("Include from text", &include);
    assert!(format!("{include:?}").contains(&format!(
        "<{} bytes, {} lines, not shown>",
        YAML.len(),
        YAML.lines().count()
    )));

    let manifests = Manifests::parse(YAML).unwrap();
    assert_hidden_debug("Manifests", &manifests);
    let debug = format!("{manifests:?}");
    assert!(debug.contains(r#"kind: Some("ConfigMap")"#) && debug.contains(r#"name: Some("w")"#), "{debug}");
    let document = manifests.iter().next().unwrap();
    assert_hidden_debug("Document", document);
    assert_eq!((document.kind(), document.name(), document.line()), (Some("ConfigMap"), Some("settings"), 1));
    // The control: the contents are there, behind the explicit accessor.
    assert_eq!(document.body_sensitive()["data"]["password"], MARKER);

    assert_hidden_debug("Include from manifests", &Include::from_manifests(manifests, kinds()));
}

#[test]
fn imported_objects_patches_and_manifests_show_identities_only() {
    let mut chart = Chart::new("app").namespace("prod");
    let objects = chart.construct("vendor", Include::new(YAML, kinds()));
    let widget = objects.get::<Widget>("w").unwrap();
    assert_hidden_debug("an untyped resource", chart.get(&widget));
    assert!(format!("{:?}", chart.get(&widget)).contains(r#"name: Some("w")"#));
    assert_hidden_debug("Objects", &objects);
    assert_hidden_debug("Chart", &chart);

    let settings = objects.get::<ConfigMap>("settings").unwrap();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let sink = seen.clone();
    chart.patch(&settings, move |object| *sink.borrow_mut() = format!("{object:?} {object:#?}"));

    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    let manifests = app.synthesize().unwrap();
    assert!(seen.borrow().contains("ApiObject") && seen.borrow().contains("settings"));
    assert_hidden("ApiObject", &seen.borrow());
    assert_hidden_debug("Manifest", &manifests);
    assert!(format!("{:?}", manifests[0]).contains("documents: 2"), "{:?}", manifests[0]);
    // The control: the written output is the product, with its contents.
    assert!(manifests[0].contents.contains(MARKER));
}

#[test]
fn problems_never_quote_a_value() {
    // A wrong type, a duplicate key, an ambiguous scalar, invalid YAML: each
    // value carries the marker.
    let cases = [
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\ndata: MANIFEST-MARKER\n",
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\ndata: {k: MANIFEST-MARKER, k: MANIFEST-MARKER}\n",
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\ndata: {k: \"MANIFEST-MARKER\n",
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a, labels: {k: [MANIFEST-MARKER]}}\n",
        "apiVersion: apps/v1\nkind: Deployment\nmetadata: {name: a}\nspec: {replicas: MANIFEST-MARKER}\n",
    ];
    for yaml in cases {
        let mut chart = Chart::new("app");
        chart.construct("vendor", Include::new(yaml, kinds()));
        let mut app = App::new();
        app.add(chart);
        match app.synthesize() {
            Err(error @ Error::Invalid(_)) => {
                assert_hidden("cdk8s_core::Error", &error.to_string());
                assert_hidden_debug("cdk8s_core::Error", &error);
            }
            other => panic!("expected problems for {yaml:?}, got {other:?}"),
        }
        if let Err(problems) = Manifests::parse(yaml) {
            assert_hidden("Manifests::parse", &problems.join("\n"));
        }
    }
}

#[test]
fn a_wrong_type_gives_its_path_and_kind_never_its_value() {
    let mut chart = Chart::new("app");
    let yaml = "apiVersion: apps/v1\nkind: Deployment\nmetadata: {name: a}\nspec: {replicas: MANIFEST-MARKER}\n";
    chart.construct("vendor", Include::new(yaml, kinds()));
    let mut app = App::new();
    app.add(chart);
    let Err(Error::Invalid(problems)) = app.synthesize() else { panic!("expected problems") };
    assert!(
        problems[0].message.starts_with("document 1 (line 1): Deployment a cannot be read as k8s_openapi::")
            && problems[0]
                .message
                .ends_with("Deployment: spec.replicas: a string where its type expects something else"),
        "{problems:?}"
    );
}

#[test]
fn retained_documents_keep_their_numbers() {
    let mut manifests = Manifests::parse(YAML).unwrap();
    manifests.retain(|d| d.kind() == Some("Widget"));
    assert_eq!(manifests.len(), 1);
    let mut chart = Chart::new("app");
    let objects = chart.construct("vendor", Include::from_manifests(manifests, Kinds::new()));
    assert!(objects.is_empty());
    let mut app = App::new();
    app.add(chart);
    let Err(Error::Invalid(problems)) = app.synthesize() else { panic!("expected problems") };
    assert!(
        problems[0].message.starts_with("document 2 (line 8): Widget example.com/v1 is not registered"),
        "{problems:?}"
    );
}

/// Every problem of a failed synthesis, and its `Display`: one line per
/// problem, so that no document text can forge one.
fn synth_problems(chart: Chart) -> (Vec<String>, String) {
    let mut app = App::new();
    app.add(chart);
    match app.synthesize() {
        Err(error @ Error::Invalid(_)) => {
            let Error::Invalid(problems) = &error else { unreachable!() };
            let messages: Vec<String> = problems.iter().map(|p| p.message.clone()).collect();
            let display = error.to_string();
            assert_eq!(display.lines().count(), messages.len() + 1, "a problem spans several lines: {display}");
            for message in &messages {
                assert!(!message.contains('\n') && !message.contains('\r'), "{message:?}");
            }
            (messages, display)
        }
        other => panic!("expected problems, got {other:?}"),
    }
}

#[test]
fn an_invalid_label_value_is_never_shown() {
    let yaml =
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n  labels:\n    tier: \"LABEL-MARKER with spaces\"\n";
    let mut chart = Chart::new("app").namespace("prod");
    chart.construct("vendor", Include::new(yaml, kinds()));
    let (messages, display) = synth_problems(chart);
    assert_eq!(messages, ["invalid value for label \"tier\""]);
    assert!(!display.contains("LABEL-MARKER") && !format!("{messages:?}").contains("LABEL-MARKER"));
}

#[test]
fn only_core_yaml_tags_are_named() {
    let problems = |tagged: &str| {
        Manifests::parse(&format!("apiVersion: v1\nkind: ConfigMap\ndata:\n  k: {tagged}\n")).unwrap_err()
    };
    assert!(problems("!!binary aGVsbG8=")[0].contains("explicit YAML tag !!binary is not supported"));
    for arbitrary in ["!TAG-MARKER x", "!!TAG-MARKER x", "!<tag:example.com,2026:TAG-MARKER> x"] {
        let found = problems(arbitrary);
        assert!(found[0].contains("explicit YAML tag (a local tag) is not supported"), "{found:?}");
        assert!(!found.join("\n").contains("TAG-MARKER"), "{found:?}");
    }
    // Through Include, as a problem of the synthesis.
    let mut chart = Chart::new("app");
    chart.construct(
        "vendor",
        Include::new("apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\ndata: {k: !TAG-MARKER x}\n", kinds()),
    );
    let (_, display) = synth_problems(chart);
    assert!(display.contains("(a local tag)") && !display.contains("TAG-MARKER"), "{display}");
}

#[test]
fn unvalidated_identities_cannot_forge_a_problem_line() {
    // An unregistered kind with a line break: quoted and escaped.
    let yaml = "apiVersion: v1\nkind: \"Kind-MARKER\\nlevel=INFO msg=forged\"\nmetadata: {name: a}\n";
    let mut chart = Chart::new("app");
    chart.construct("vendor", Include::new(yaml, kinds()));
    let (messages, _) = synth_problems(chart);
    assert!(
        messages[0]
            .starts_with("document 1 (line 1): \"Kind-MARKER\\nlevel=INFO msg=forged\" v1 is not registered in Kinds"),
        "{messages:?}"
    );

    // A plain identity is still shown as it is.
    let mut chart = Chart::new("app");
    chart.construct("vendor", Include::new("apiVersion: example.com/v1\nkind: Gadget\nmetadata: {name: a}\n", kinds()));
    let (messages, _) = synth_problems(chart);
    assert!(messages[0].starts_with("document 1 (line 1): Gadget example.com/v1 is not registered"), "{messages:?}");
}

#[test]
fn a_name_with_a_control_character_is_refused_and_nothing_is_imported() {
    let yaml = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: ok}\n---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: \"evil\\nlevel=INFO msg=forged\"}\n";
    let mut chart = Chart::new("app").namespace("prod");
    let objects = chart.construct("vendor", Include::new(yaml, kinds()).all_or_nothing());
    assert!(objects.refused() && objects.is_empty());
    assert_eq!(chart.objects().count(), 0, "nothing imported");
    let (messages, _) = synth_problems(chart);
    assert_eq!(
        messages,
        [
            "document 2 (line 5): ConfigMap has the invalid name \"evil\\nlevel=INFO msg=forged\": it must not contain control characters"
        ]
    );
    // A tab or another control character too.
    let mut chart = Chart::new("app").namespace("prod");
    let objects = chart.construct(
        "vendor",
        Include::new("apiVersion: v1\nkind: ConfigMap\nmetadata: {name: \"a\\tb\"}\n", kinds()).all_or_nothing(),
    );
    assert!(objects.refused());
}
