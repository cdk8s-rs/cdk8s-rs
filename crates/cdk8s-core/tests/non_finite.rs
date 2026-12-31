//! NaN and the infinities: JSON has none, and serde_json writes `null`.
//! Synthesis refuses them, with the path of each field.

use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Error, Layout, Problem, Resource};
use serde::Serialize;
use serde_json::{Value, json};

const REFUSED: &str = "must be a finite number: JSON has no NaN and no infinity, it would be written as null";

#[derive(Default, Serialize)]
struct Meta {
    name: Option<String>,
}

#[derive(Default, Serialize)]
struct Spec {
    limit: Option<f64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    ratios: BTreeMap<String, f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    free: Option<Value>,
}

#[derive(Default, Serialize)]
struct Quota {
    metadata: Meta,
    spec: Spec,
}

impl Resource for Quota {
    const API_VERSION: &'static str = "example.com/v1";
    const KIND: &'static str = "Quota";
    const NAMESPACED: bool = true;

    fn name(&self) -> Option<&str> {
        self.metadata.name.as_deref()
    }

    fn set_name(&mut self, name: String) {
        self.metadata.name = Some(name);
    }

    fn validate(&self, problems: &mut Vec<Problem>) {
        if self.spec.limit.is_some_and(|limit| limit > 100.0) {
            problems.push(Problem::new("spec.limit", "must be at most 100"));
        }
    }
}

fn limit(limit: f64) -> Quota {
    Quota { spec: Spec { limit: Some(limit), ..Spec::default() }, ..Quota::default() }
}

fn app(chart: Chart) -> App {
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    app
}

fn lines<T>(result: Result<T, Error>) -> Vec<String> {
    match result {
        Err(Error::Invalid(problems)) => problems.iter().map(ToString::to_string).collect(),
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("accepted"),
    }
}

#[test]
fn a_number_that_is_not_finite_is_refused_by_render_and_synthesize() {
    for x in [f64::NAN, f64::NEG_INFINITY] {
        let mut chart = Chart::new("c");
        chart.add("quota", limit(x));
        let app = app(chart);
        let expected = [format!("c/quota: spec.limit: {REFUSED}")];
        assert_eq!(lines(app.render()), expected);
        assert_eq!(lines(app.synthesize()), expected);
    }
}

#[test]
fn every_field_is_reported_with_the_other_problems_and_without_a_value() {
    let mut chart = Chart::new("c");
    chart.add(
        "quota",
        Quota {
            spec: Spec {
                limit: Some(f64::INFINITY),
                ratios: [("a/b\n- c".to_owned(), f32::NAN), ("eu-west".to_owned(), f32::INFINITY)].into(),
                token: Some("VALUE-MARKER".to_owned()),
                ..Spec::default()
            },
            ..Quota::default()
        },
    );
    chart.add("other", limit(101.0));
    let found = lines(app(chart).synthesize());
    assert_eq!(
        found,
        [
            "c/quota: spec.limit: must be at most 100".to_owned(),
            format!("c/quota: spec.limit: {REFUSED}"),
            format!("c/quota: spec.ratios[\"a/b\\n- c\"]: {REFUSED}"),
            format!("c/quota: spec.ratios.eu-west: {REFUSED}"),
            "c/other: spec.limit: must be at most 100".to_owned(),
        ]
    );
}

#[test]
fn finite_numbers_and_meant_nulls_are_written_as_before() {
    let mut chart = Chart::new("c");
    chart.add("some", limit(1.5));
    chart.add("none", Quota::default());
    let manifests = app(chart).synthesize().unwrap();
    assert_eq!(
        manifests[0].contents,
        "apiVersion: example.com/v1\nkind: Quota\nmetadata:\n  name: c-some\nspec:\n  limit: 1.5\n---\n\
         apiVersion: example.com/v1\nkind: Quota\nmetadata:\n  name: c-none\nspec:\n  limit: null\n"
    );
}

#[test]
fn a_patch_does_not_repair_the_typed_object() {
    let mut chart = Chart::new("c");
    let quota = chart.add("quota", limit(f64::NAN));
    chart.patch(&quota, |object| {
        object.json_mut().insert("spec".to_owned(), json!({"limit": 1}));
    });
    assert_eq!(lines(app(chart).render()), [format!("c/quota: spec.limit: {REFUSED}")]);
}

/// The limit the documentation states: what is `null` before the search is
/// `null` like any other.
#[test]
fn a_number_that_became_null_before_or_after_the_search_is_accepted() {
    let mut chart = Chart::new("c");
    let quota =
        chart.add("quota", Quota { spec: Spec { free: Some(json!(f64::NAN)), ..Spec::default() }, ..Quota::default() });
    chart.patch(&quota, |object| {
        object.json_mut().insert("patched".to_owned(), json!(f64::NAN));
    });
    let app = app(chart).transform("null", |object| {
        object.json_mut().insert("transformed".to_owned(), f64::INFINITY.into());
        Ok(())
    });
    let rendered = app.render().unwrap();
    let json = rendered[0].object().json();
    assert_eq!(
        (&json["spec"]["free"], &json["patched"], &json["transformed"]),
        (&Value::Null, &Value::Null, &Value::Null)
    );
}

#[cfg(feature = "k8s-openapi")]
#[test]
fn a_schema_bound_that_is_not_finite_is_refused() {
    use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1::{
        CustomResourceDefinition, CustomResourceDefinitionSpec, CustomResourceDefinitionVersion,
        CustomResourceValidation, JSONSchemaProps,
    };

    let synthesize = |maximum| {
        let target = JSONSchemaProps { maximum: Some(maximum), ..Default::default() };
        let schema = JSONSchemaProps { properties: Some([("target".to_owned(), target)].into()), ..Default::default() };
        let version = CustomResourceDefinitionVersion {
            schema: Some(CustomResourceValidation { open_api_v3_schema: Some(schema) }),
            ..Default::default()
        };
        let mut chart = Chart::new("c");
        chart.add(
            "crd",
            CustomResourceDefinition {
                spec: CustomResourceDefinitionSpec { versions: vec![version], ..Default::default() },
                ..Default::default()
            },
        );
        app(chart).synthesize()
    };
    for x in [f64::NAN, f64::INFINITY] {
        assert_eq!(
            lines(synthesize(x)),
            [format!("c/crd: spec.versions[0].schema.openAPIV3Schema.properties.target.maximum: {REFUSED}")]
        );
    }
    assert!(synthesize(1.0).unwrap()[0].contents.contains("maximum: 1.0\n"));
}
