//! Typed policies ("aspects") and typed adjustments of a construct's output.

use cdk8s_core::{App, Chart, Layout};
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{PodSecurityContext, Service};
use k8s_openapi::api::policy::v1::{PodDisruptionBudget, PodDisruptionBudgetSpec};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::LabelSelector;
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use shop::{Exposure, WebService};

/// Every Deployment in the chart runs as non-root, whoever created it.
fn run_as_non_root(chart: &mut Chart) {
    for (_, deployment) in chart.iter_mut::<Deployment>() {
        let pod = deployment.spec.template.spec.get_or_insert_default();
        pod.security_context.get_or_insert_with(PodSecurityContext::default).run_as_non_root = Some(true);
    }
}

/// Every Deployment with more than one replica gets a PodDisruptionBudget.
/// Reads typed objects, then adds new ones: iterate over refs, not borrows.
fn disruption_budgets(chart: &mut Chart) {
    for deployment in chart.refs::<Deployment>() {
        let d = chart.get(&deployment);
        if d.spec.replicas.unwrap_or(1) < 2 {
            continue;
        }
        let selector = d.spec.selector.match_labels.clone();
        let id = format!("{}-pdb", deployment.path().replace('/', "-"));
        chart.add(
            &id,
            PodDisruptionBudget {
                spec: Some(PodDisruptionBudgetSpec {
                    max_unavailable: Some(IntOrString::Int(1)),
                    selector: Some(LabelSelector { match_labels: selector, ..Default::default() }),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
    }
}

fn synth(chart: Chart) -> String {
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    app.synthesize().expect("synthesis succeeds").remove(0).contents
}

#[test]
fn aspects_apply_to_objects_created_by_constructs() {
    let mut chart = Chart::new("shop").namespace("shop");
    chart.construct("storefront", WebService::new("nginx").replicas(3).expose(Exposure::Public));
    chart.construct("catalog", WebService::new("nginx").replicas(1));

    run_as_non_root(&mut chart);
    disruption_budgets(&mut chart);

    let yaml = synth(chart);
    assert_eq!(yaml.matches("runAsNonRoot: true").count(), 2, "{yaml}");
    assert_eq!(yaml.matches("kind: PodDisruptionBudget").count(), 1, "{yaml}");
    assert!(yaml.contains("name: shop-shop-storefront-deployment-pdb"), "{yaml}");
}

#[test]
fn a_construct_output_can_be_read_and_adjusted_with_types() {
    let mut chart = Chart::new("shop");
    let web = chart.construct("web", WebService::new("nginx").tls_secret("web-tls"));

    // Read: which port does the Service expose? No JSON, no re-parsing.
    let service: &Service = chart.get(&web.service);
    let port = service.spec.as_ref().unwrap().ports.as_ref().unwrap()[0].port;
    assert_eq!(port, 443);

    // Adjust a third-party construct's Deployment, type-checked.
    chart.get_mut(&web.deployment).spec.replicas = Some(5);
    assert!(synth(chart).contains("replicas: 5"));
}
