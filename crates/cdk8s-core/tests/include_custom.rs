//! Manifest import with custom kinds only: the `include` feature without
//! k8s-openapi.
#![cfg(feature = "include")]

use cdk8s_core::{App, Chart, Error, Include, Kinds, Layout};

cdk8s_core::untyped_resource!(
    /// prometheus-operator's `ServiceMonitor`, without a Rust type.
    pub ServiceMonitor, "monitoring.coreos.com/v1", "ServiceMonitor", namespaced
);

const YAML: &str = "\
apiVersion: monitoring.coreos.com/v1
kind: ServiceMonitor
metadata:
  name: web
spec:
  endpoints: [{port: http, interval: 30s}]
";

fn synth(chart: Chart) -> Result<String, Error> {
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    Ok(app.synthesize()?.remove(0).contents)
}

#[test]
fn custom_kinds_need_no_k8s_openapi() {
    let mut chart = Chart::new("monitoring").namespace("ops");
    let objects = chart.construct("vendor", Include::new(YAML, Kinds::new().with::<ServiceMonitor>()));
    assert!(objects.get::<ServiceMonitor>("web").is_ok());
    let output = synth(chart).unwrap();
    assert!(output.contains("kind: ServiceMonitor\n"), "{output}");
    assert!(output.contains("  namespace: ops\n"), "{output}");
}

#[test]
fn a_built_in_kind_is_unregistered_without_kubernetes_kinds() {
    let yaml = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: settings}\n";
    let mut chart = Chart::new("app");
    let objects = chart.construct("vendor", Include::new(yaml, Kinds::new().with::<ServiceMonitor>()));
    assert!(objects.is_empty());
    match synth(chart) {
        Err(Error::Invalid(problems)) => {
            assert!(problems.iter().any(|p| p.to_string().contains("ConfigMap")), "{problems:?}");
        }
        other => panic!("expected problems, got {other:?}"),
    }
}
