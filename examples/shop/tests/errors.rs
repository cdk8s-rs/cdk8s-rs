//! Mistakes the synthesis catches, before anything is written: each test
//! checks the reason given, which `App::render` gives too. (The compiler
//! catches others first: `src/compile_errors.rs`.)

use cdk8s_core::{App, Chart, Error};
use cdk8s_helm::{Cluster, Helm};
use k8s_openapi::api::core::v1::Service;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use shop::crds::cert_manager::v1::{Certificate, CertificateSpec, CertificateSpecIssuerRef};
use shop::{Cache, ImageLock, WebService, pin_images};

/// The problems of the synthesis, after checking that rendering the app
/// fails with the same ones, in the same order.
fn problems(app: &App) -> Vec<String> {
    let synthesized = invalid(app.synthesize());
    assert_eq!(invalid(app.render()), synthesized, "render and synthesize disagree");
    synthesized
}

fn invalid<T: std::fmt::Debug>(result: Result<T, Error>) -> Vec<String> {
    match result {
        Err(Error::Invalid(problems)) => problems.iter().map(ToString::to_string).collect(),
        other => panic!("expected problems, got {other:?}"),
    }
}

fn app_of(chart: Chart) -> App {
    let mut app = App::new();
    app.add(chart);
    app
}

#[test]
fn a_value_the_crd_schema_forbids_is_reported_with_its_path() {
    let mut chart = Chart::new("shop");
    chart.add(
        "tls",
        Certificate::builder()
            .metadata(ObjectMeta { name: Some("tls".into()), ..Default::default() })
            .spec(
                CertificateSpec::builder()
                    .secret_name("tls")
                    .issuer_ref(CertificateSpecIssuerRef::builder().name("letsencrypt").build())
                    .renew_before_percentage(100)
                    .build(),
            )
            .build(),
    );
    assert_eq!(problems(&app_of(chart)), ["shop/tls: spec.renewBeforePercentage: must be at most 99"]);
}

#[test]
fn an_image_missing_from_the_lock_fails_the_synthesis() {
    let mut chart = Chart::new("shop");
    chart.construct("web", WebService::new("nginx:latest"));
    let mut app = App::new().transform("pin-images", pin_images(ImageLock::parse(shop::IMAGES_LOCK).unwrap()));
    app.add(chart);
    let problems = problems(&app);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("transform \"pin-images\""), "{}", problems[0]);
    assert!(problems[0].ends_with("image nginx:latest is not in images.lock"), "{}", problems[0]);
}

#[test]
fn two_objects_with_one_identity_are_refused() {
    let mut chart = Chart::new("shop");
    chart.construct("catalog", WebService::new("nginx"));
    // A Service written by hand, with the name the construct gave its own.
    chart.add(
        "legacy",
        Service { metadata: ObjectMeta { name: Some("catalog".into()), ..Default::default() }, ..Default::default() },
    );
    let problems = problems(&app_of(chart));
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with("shop/legacy: Service \"catalog\" is already defined by shop/catalog/service"),
        "{}",
        problems[0]
    );
}

#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn values_the_chart_schema_forbids_fail_the_render() {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.37.0")).expect("Helm 4.3.3 on PATH");
    let mut chart = Chart::new("shop").namespace("shop");
    chart.construct("cache", Cache::new(&helm, "catalog").max_memory("plenty"));
    // Helm refuses the values. Its messages may quote them, so they are not
    // shown; cdk8s-helm tells where, through the chart's schema.
    assert_eq!(
        problems(&app_of(chart)),
        ["shop/cache/chart: render: `helm template` failed (exit code 1): the values do not match the schema of \
          the chart cache at /config/maxMemory; Helm's messages are not shown, since they may contain values"]
    );
}
