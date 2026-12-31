//! What synthesis, and the `Debug` of a chart, show of the objects and of
//! the chart's metadata: identities, keys and types, never another value.

use std::collections::BTreeMap;
use std::path::PathBuf;

use cdk8s_core::{App, Chart, Error, Resource};
use serde::{Serialize, Serializer};
use serde_json::{Value, json};

const MARKER: &str = "S3CR3T-MARKER";

/// An object that serializes as the function says.
struct Widget(fn() -> Result<Value, String>);

impl Serialize for Widget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0().map_err(serde::ser::Error::custom)?.serialize(serializer)
    }
}

impl Resource for Widget {
    const API_VERSION: &'static str = "example.com/v1";
    const KIND: &'static str = "Widget";
    const NAMESPACED: bool = true;

    fn name(&self) -> Option<&str> {
        Some("w")
    }

    fn set_name(&mut self, _name: String) {}
}

/// Maps whose keys are not strings, or numbers JSON cannot hold.
#[derive(Serialize)]
struct Odd<T> {
    metadata: Value,
    odd: T,
}

impl<T: Serialize + 'static> Resource for Odd<T> {
    const API_VERSION: &'static str = "example.com/v1";
    const KIND: &'static str = "Odd";
    const NAMESPACED: bool = true;

    fn name(&self) -> Option<&str> {
        Some("w")
    }

    fn set_name(&mut self, _name: String) {}
}

fn valid() -> Result<Value, String> {
    Ok(json!({"metadata": {"name": "w"}, "token": MARKER}))
}

fn chart<R: Resource>(object: R) -> Chart {
    let mut chart = Chart::new("shop");
    chart.add("w", object);
    chart
}

fn patched(edit: fn(&mut serde_json::Map<String, Value>)) -> Chart {
    let mut chart = Chart::new("shop");
    let widget = chart.add("w", Widget(valid));
    chart.patch(&widget, move |object| edit(object.json_mut()));
    chart
}

fn formats<T: std::fmt::Debug>(value: &T) -> [String; 2] {
    [format!("{value:?}"), format!("{value:#?}")]
}

/// The only problem of `chart`, the same for `render()`, `synthesize()` and
/// `synth()`, in none of whose formats the marker appears.
fn problem(test: &str, chart: Chart) -> String {
    let outdir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("sensitive-{test}"));
    let _ = std::fs::remove_dir_all(&outdir);
    let mut app = App::new().outdir(&outdir);
    app.add(chart);
    let errors = [app.render().unwrap_err(), app.synthesize().unwrap_err(), app.synth().unwrap_err()];
    assert!(!outdir.exists(), "nothing is written");
    for error in &errors {
        assert_eq!(error.to_string(), errors[0].to_string());
        assert_eq!(formats(error), formats(&errors[0]));
        assert!(std::error::Error::source(error).is_none());
        for shown in formats(error).into_iter().chain([error.to_string(), format!("{error:#}")]) {
            assert!(!shown.contains(MARKER), "{shown}");
        }
    }
    let Error::Invalid(problems) = &errors[0] else { panic!("{:?}", errors[0]) };
    assert_eq!(problems.len(), 1, "{problems:?}");
    problems[0].to_string()
}

#[test]
fn a_value_of_the_wrong_type_is_given_by_its_type() {
    let not_an_object = "shop/w: Widget must serialize to a JSON object, got";
    let metadata = "shop/w: metadata must be a JSON object, got";
    let cases: [(Chart, String); 7] = [
        (chart(Widget(|| Ok(json!([{"token": MARKER}, 1])))), format!("{not_an_object} a sequence")),
        (chart(Widget(|| Ok(json!(MARKER)))), format!("{not_an_object} a string")),
        (chart(Widget(|| Ok(json!(true)))), format!("{not_an_object} a boolean")),
        (chart(Widget(|| Ok(Value::Null))), format!("{not_an_object} null")),
        (chart(Widget(|| Ok(json!({"metadata": [{"token": MARKER}]})))), format!("{metadata} a sequence")),
        (patched(|body| body["metadata"] = json!([MARKER])), format!("{metadata} a sequence")),
        (patched(|body| body["metadata"] = json!(MARKER)), format!("{metadata} a string")),
    ];
    for (chart, expected) in cases {
        assert_eq!(problem("types", chart), expected);
    }
}

#[test]
fn an_identity_that_is_not_a_string_is_given_by_its_type() {
    let fixed = "apiVersion and kind are fixed by the Rust type";
    let named = "names are fixed when an object is added";
    let cases: [(Chart, String); 4] = [
        (
            patched(|body| body["apiVersion"] = json!([MARKER])),
            format!("shop/w: apiVersion changed from \"example.com/v1\" to a sequence after registration; {fixed}"),
        ),
        (
            patched(|body| body["kind"] = json!({"token": MARKER})),
            format!("shop/w: kind changed from \"Widget\" to a mapping after registration; {fixed}"),
        ),
        (
            patched(|body| body["metadata"]["name"] = json!({"token": MARKER})),
            format!("shop/w: renamed from \"w\" to a mapping after registration; {named}"),
        ),
        // The control: a string is an identity, and is shown.
        (
            patched(|body| body["metadata"]["name"] = json!("renamed")),
            format!("shop/w: renamed from \"w\" to \"renamed\" after registration; {named}"),
        ),
    ];
    for (chart, expected) in cases {
        assert_eq!(problem("identities", chart), expected);
    }
}

#[test]
fn the_error_of_a_serialize_implementation_is_not_shown() {
    let hidden = "shop/w: cannot serialize Widget: its Serialize implementation failed; the error is not shown, since \
                  it may quote a value: serde_json::to_value on the object gives it";
    assert_eq!(problem("serialize", chart(Widget(|| Err(format!("bad password {MARKER:?}"))))), hidden);
    // A message that only contains a known one is not a known one.
    assert_eq!(problem("serialize", chart(Widget(|| Err(format!("key must be a string: {MARKER}"))))), hidden);
    // The advice holds.
    let error = serde_json::to_value(Widget(|| Err(MARKER.to_owned()))).unwrap_err();
    assert_eq!(error.to_string(), MARKER);
}

/// The control: two messages of serde_json that hold no value stay, as this
/// version of serde_json writes them.
#[test]
fn the_fixed_messages_of_serde_json_are_kept() {
    let metadata = json!({"name": "w"});
    let odd = BTreeMap::from([((1, MARKER.to_owned()), MARKER.to_owned())]);
    let keys = chart(Odd { metadata: metadata.clone(), odd });
    assert_eq!(problem("fixed", keys), "shop/w: cannot serialize Odd: key must be a string");
    // With `arbitrary_precision`, serde_json accepts the number.
    if serde_json::to_value(u128::MAX).is_err() {
        let number = chart(Odd { metadata, odd: u128::MAX });
        assert_eq!(problem("fixed", number), "shop/w: cannot serialize Odd: number out of range");
    }
}

#[test]
fn the_debug_of_a_chart_and_of_its_app_shows_keys_never_values() {
    let mut chart = Chart::new("shop")
        .namespace("prod")
        .label("team", MARKER)
        .annotation("example.com/auth", MARKER)
        .annotation("example.com/note", MARKER);
    chart.add("one", Widget(valid));
    chart.add("two", Widget(valid));
    chart.add("two", Widget(valid));
    let of_chart = formats(&chart);
    let mut app = App::new();
    app.add(chart);
    for shown in of_chart.iter().chain(&formats(&app)) {
        assert!(!shown.contains(MARKER), "{shown}");
        for expected in [
            "name: \"shop\"",
            "\"prod\"",
            "\"team\"",
            "\"example.com/auth\"",
            "\"example.com/note\"",
            "\"shop/one\"",
            "kind: \"Widget\"",
            "duplicate id in this scope",
        ] {
            assert!(shown.contains(expected), "{expected} is missing: {shown}");
        }
        assert_eq!(shown.matches("Entry {").count(), 3, "every object is listed: {shown}");
    }
    assert!(of_chart[0].contains(r#"label_keys: ["team"], annotation_keys: ["example.com/auth", "example.com/note"]"#));
    // The control: the values are in the output.
    let mut chart = Chart::new("shop").label("team", MARKER).annotation("example.com/auth", MARKER);
    chart.add("one", Widget(valid));
    let mut app = App::new();
    app.add(chart);
    let yaml = &app.synthesize().unwrap()[0].contents;
    assert!(
        yaml.contains(&format!("team: {MARKER}")) && yaml.contains(&format!("example.com/auth: {MARKER}")),
        "{yaml}"
    );
}
