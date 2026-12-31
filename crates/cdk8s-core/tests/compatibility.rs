//! What crates built against an older patch release of the core rely on:
//! "Versions and compatibility" in `docs/ARCHITECTURE.md`.
//!
//! # The frozen generated code
//!
//! `fixtures/frozen-generated/` holds files written once by `cdk8s-crdgen`,
//! from its own `widgets.yaml` fixture. They stand for the files users have
//! committed: they must compile with every later patch release of the core.
//! `kinds.rs` needs the feature `include`; the other modules are always
//! compiled. The index, `mod.rs`, is left out: it uses nothing of the core.
//!
//! **Do not regenerate them to make this test pass, and do not edit them**, not
//! even as part of a rename across the repository. The fixtures of
//! `cdk8s-crdgen` follow the generator, so they stop using a symbol of the core
//! in the commit that renames it, and see nothing. A failure here means that
//! the change breaks the code of users: undo it, or keep it for the next minor
//! version.
//!
//! Replace them only:
//!
//! - in the change that starts a new minor version (`0.x` to `0.(x+1)`), for
//!   which users regenerate their files;
//! - until the first release, for a deliberate change of the contract: no user
//!   has such files yet.
//!
//! A patch release whose generator uses something new in the core adds files
//! next to these ones, and replaces none. To write a new set, from the root of
//! the repository, into a directory that does not exist (then leave out its
//! `mod.rs`):
//!
//! ```text
//! cargo run -p cdk8s-crdgen -- crates/cdk8s-crdgen/tests/fixtures/widgets.yaml --out-dir <dir> --registry
//! ```

// For a user who denies warnings, deprecating what the files use breaks them.
#![deny(deprecated)]

#[rustfmt::skip]
#[path = "fixtures/frozen-generated/widgets.example.com/mod.rs"]
mod widgets_example_com;

#[rustfmt::skip]
#[path = "fixtures/frozen-generated/widgetclasses.example.com/mod.rs"]
mod widgetclasses_example_com;

#[cfg(feature = "include")]
#[rustfmt::skip]
#[path = "fixtures/frozen-generated/kinds.rs"]
mod kinds;

use cdk8s_core::__finite::non_finite_paths;
use cdk8s_core::{App, Chart, Error, Problem};
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use serde::Serialize;
use serde_json::{Value, json};
use widgetclasses_example_com::v1::WidgetClass;
use widgets_example_com::v1::{Widget, WidgetSpec, WidgetSpecMode, WidgetSpecParts, WidgetSpecPartsMaterial};

fn render(chart: Chart) -> Result<Vec<Value>, Error> {
    let mut app = App::new();
    app.add(chart);
    Ok(app.render()?.iter().map(|rendered| Value::Object(rendered.object().json().clone())).collect())
}

/// The builders, `Resource` and the serialization of the frozen code, as an
/// app uses them.
#[test]
fn frozen_generated_code_builds_and_renders() {
    let part = WidgetSpecParts::builder().weight(2).material(WidgetSpecPartsMaterial::Wood).build();
    let spec = WidgetSpec::builder()
        .size(3)
        .mode(WidgetSpecMode::Fast)
        .port(IntOrString::String("http".into()))
        .parts(vec![part])
        .build();
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("main", Widget::builder().spec(spec).build());
    chart.add("class", WidgetClass::builder().build());

    assert_eq!(
        render(chart).unwrap(),
        [
            json!({
                "apiVersion": "example.com/v1",
                "kind": "Widget",
                "metadata": {"name": "shop-main", "namespace": "prod"},
                "spec": {
                    "size": 3,
                    "mode": "fast",
                    "port": "http",
                    "parts": [{"weight": 2, "material": "wood"}],
                },
            }),
            json!({
                "apiVersion": "example.com/v1",
                "kind": "WidgetClass",
                "metadata": {"name": "shop-class"},
            }),
        ]
    );
}

/// `Validate` and `Problem::new`: the checks of the frozen code still run.
#[test]
fn frozen_generated_code_reports_its_problems() {
    let part = WidgetSpecParts::builder().weight(-1).build();
    let spec = WidgetSpec::builder().size(11).parts(vec![part]).build();
    let mut chart = Chart::new("shop");
    chart.add("main", Widget::builder().spec(spec).build());

    let Err(Error::Invalid(problems)) = render(chart) else { panic!("the widget must be refused") };
    assert_eq!(
        problems,
        [
            Problem::new("shop/main: spec.parts[0].weight", "must be at least 0"),
            Problem::new("shop/main: spec.size", "must be at most 10"),
        ]
    );
}

/// `Kinds`, as the frozen `kinds.rs` uses it.
#[cfg(feature = "include")]
#[test]
fn frozen_registry_imports_its_kinds() {
    use cdk8s_core::{Include, Kinds};

    let yaml = "apiVersion: example.com/v1\nkind: Widget\nmetadata: {name: w}\nspec: {size: 4}\n";
    let mut chart = Chart::new("shop");
    let objects = chart.construct("vendor", Include::new(yaml, kinds::register(Kinds::new())));
    let widget = objects.get::<Widget>("w").unwrap();
    assert_eq!(chart.get(&widget).spec.as_ref().map(|spec| spec.size), Some(4));
}

/// The signature `cdk8s-helm` calls: for any `V: Serialize`, with no other
/// bound. A published `cdk8s-helm` 0.x.y is compiled with later patch releases
/// of the core, while the one of this repository is changed along with it: so
/// the signature is written here too, and changes only with the minor version.
fn as_helm_calls_it<V: Serialize>(values: &V) -> Vec<String> {
    non_finite_paths(values)
}

#[test]
fn helm_can_find_the_numbers_json_cannot_hold() {
    #[derive(Serialize)]
    struct Values {
        replicas: u32,
        limits: Vec<f64>,
    }
    assert_eq!(as_helm_calls_it(&Values { replicas: 1, limits: vec![0.5] }), Vec::<String>::new());
    assert_eq!(as_helm_calls_it(&Values { replicas: 1, limits: vec![0.5, f64::NAN] }), ["limits[1]"]);
}
