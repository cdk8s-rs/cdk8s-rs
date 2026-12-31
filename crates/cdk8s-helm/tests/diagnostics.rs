//! The classification of a failed render, against the real Helm 4.3.3
//! (`#[ignore]`, `CDK8S_HELM`): each form cdk8s-helm recognises, produced by
//! the charts `tests/fixtures/charts/diagnostics*`, with markers in the values
//! that must never reach a safe text, and a positive control that they reach
//! Helm's stderr.

use std::path::{Path, PathBuf};

use cdk8s_core::{App, Chart, Kinds, Layout};
use cdk8s_helm::{Cluster, ErrorKind, Helm, HelmChart, RenderFailure, Stage};
use serde_json::{Value, json};

cdk8s_core::untyped_resource!(pub ConfigMap, "v1", "ConfigMap", namespaced);

const MARKER: &str = "SECRET-MARKER-c41d";

fn helm() -> Helm {
    let executable = std::env::var("CDK8S_HELM").expect("CDK8S_HELM names the Helm 4.3.3 executable");
    Helm::new(executable, "4.3.3", Cluster::new("1.33.0")).unwrap()
}

fn chart(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/charts").join(name)
}

/// Renders `chart` with `values`, which must fail; returns the
/// classification and the problem of the synthesis, after checking that no
/// safe text holds the marker and that Helm's stderr does when `quoted`.
fn render_failure(chart: &str, values: Value, quoted: bool) -> (RenderFailure, String) {
    let helm = helm();
    let mut app_chart = Chart::new("app");
    let rendered = app_chart.construct(
        "render",
        HelmChart::new(&helm, self::chart(chart), "demo", values).kinds(Kinds::new().with::<ConfigMap>()),
    );
    let error = rendered.error().expect("the render fails");
    assert_eq!((error.stage(), error.kind()), (Stage::Render, ErrorKind::Failed), "{error}");
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(app_chart);
    let problems = match app.synthesize() {
        Err(cdk8s_core::Error::Invalid(problems)) => problems.iter().map(ToString::to_string).collect::<Vec<_>>(),
        other => panic!("expected problems, got {other:?}"),
    };
    assert_eq!(problems.len(), 1, "{problems:?}");
    let failure = error.render_failure().cloned().unwrap_or_else(|| panic!("not classified: {error}"));
    for text in [
        error.to_string(),
        format!("{error:?}"),
        format!("{error:#?}"),
        format!("{rendered:?}"),
        failure.to_string(),
        format!("{failure:?}"),
        problems[0].clone(),
    ] {
        assert!(!text.contains(MARKER), "the marker is shown in: {text}");
    }
    if quoted {
        let stderr = error.sensitive_diagnostics().unwrap().stderr_sensitive();
        assert!(stderr.contains(MARKER), "positive control: Helm did not quote the marker");
    }
    (failure, problems[0].clone())
}

const NOT_SHOWN: &str = "; Helm's messages are not shown, since they may contain values";

#[test]
#[ignore = "needs CDK8S_HELM"]
fn a_value_refused_by_the_schema() {
    let (failure, problem) = render_failure("diagnostics", json!({ "password": MARKER }), true);
    let RenderFailure::ValuesSchema(violations) = &failure else { panic!("{failure:?}") };
    assert_eq!(
        (violations.chart(), violations.pointers(), violations.count()),
        ("diagnostics", &["/password".to_owned()][..], 1)
    );
    assert_eq!(
        problem,
        format!(
            "app/render: render: `helm template` failed (exit code 1): the values do not match the schema of the \
             chart diagnostics at /password{NOT_SHOWN}"
        )
    );
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn keys_the_values_chose_are_hidden() {
    // An unknown key at the root, and a key of a free map with a wrong value.
    let (failure, _) = render_failure("diagnostics", json!({ MARKER: "x" }), true);
    assert_eq!(failure.to_string(), "the values do not match the schema of the chart diagnostics at the root");
    let (failure, _) = render_failure("diagnostics", json!({ "settings": { MARKER: 1 } }), true);
    assert_eq!(failure.to_string(), "the values do not match the schema of the chart diagnostics at /settings/[…]");
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn a_template_that_called_fail() {
    let (failure, _) = render_failure("diagnostics", json!({ "failWith": MARKER }), true);
    let RenderFailure::Fail(at) = &failure else { panic!("{failure:?}") };
    assert_eq!((at.template(), at.line(), at.column()), ("diagnostics/templates/fail.yaml", Some(2), Some(4)));
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn a_template_that_failed_while_it_ran() {
    let (failure, _) = render_failure("diagnostics", json!({ "nilPointer": true }), false);
    assert_eq!(failure.to_string(), "the template diagnostics/templates/nil.yaml:2:10 failed while it ran");
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn a_template_that_rendered_invalid_yaml() {
    let (failure, _) = render_failure("diagnostics", json!({ "badYaml": MARKER }), false);
    assert_eq!(failure.to_string(), "the template diagnostics/templates/yaml.yaml rendered YAML that does not parse");
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn a_template_that_does_not_parse() {
    let (failure, _) = render_failure("diagnostics-parse", json!({ "x": MARKER }), false);
    assert_eq!(failure.to_string(), "the template diagnostics-parse/templates/bad.yaml:1 does not parse");
}
