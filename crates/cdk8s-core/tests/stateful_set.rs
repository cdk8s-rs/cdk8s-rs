//! A StatefulSet holds whole PersistentVolumeClaims. Kubernetes lets their
//! `apiVersion` and `kind` be left out, and its API server writes them.
#![cfg(all(feature = "include", feature = "k8s-openapi"))]

use cdk8s_core::{App, Chart, Include, Kinds};

/// The StatefulSet of the Kubernetes documentation, without its probes and
/// ports. `claim` is added to its claim template, `spec` to the claim's spec.
fn stateful_set(claim: &str, spec: &str) -> String {
    format!(
        "\
apiVersion: apps/v1
kind: StatefulSet
metadata: {{name: web}}
spec:
  serviceName: nginx
  replicas: 2
  selector: {{matchLabels: {{app: nginx}}}}
  template:
    metadata: {{labels: {{app: nginx}}}}
    spec:
      containers:
      - name: nginx
        image: registry.k8s.io/nginx-slim:0.21
        volumeMounts: [{{name: www, mountPath: /usr/share/nginx/html}}]
  volumeClaimTemplates:
  - metadata: {{name: www}}
    spec: {{accessModes: [ReadWriteOnce], resources: {{requests: {{storage: 1Gi}}}}{spec}}}
{claim}"
    )
}

/// The manifests of an app that imports `yaml`, or its error.
fn import(yaml: &str) -> Result<String, String> {
    let mut chart = Chart::new("shop").namespace("prod");
    chart.construct("vendor", Include::new(yaml, Kinds::kubernetes()));
    let mut app = App::new();
    app.add(chart);
    app.synthesize().map(|manifests| manifests[0].contents.clone()).map_err(|error| error.to_string())
}

#[test]
fn a_claim_template_can_leave_its_type_out() {
    let whole = import(&stateful_set("    apiVersion: v1\n    kind: PersistentVolumeClaim\n", "")).unwrap();
    assert!(whole.contains("kind: PersistentVolumeClaim"), "{whole}");
    for claim in ["", "    apiVersion: v1\n", "    kind: PersistentVolumeClaim\n"] {
        // Written in full, as the API server gives it back.
        assert_eq!(import(&stateful_set(claim, "")).as_ref(), Ok(&whole), "{claim:?}");
    }
}

#[test]
fn every_claim_template_can_leave_its_type_out() {
    let second = "  - metadata: {name: logs}\n    spec: {accessModes: [ReadWriteOnce]}\n";
    let output = import(&stateful_set(second, "")).unwrap();
    assert_eq!(output.matches("kind: PersistentVolumeClaim").count(), 2, "{output}");
}

#[test]
fn a_claim_template_of_another_type_is_refused() {
    for (claim, problem) in [
        ("apiVersion: v2", ": a string its type does not accept"),
        ("apiVersion: null", ".apiVersion: null where its type expects something else"),
        ("apiVersion: 1", ".apiVersion: a number where its type expects something else"),
        ("kind: PersistentVolume", ": a string its type does not accept"),
        ("kind: persistentvolumeclaim", ": a string its type does not accept"),
        ("kind: \"\"", ": a string its type does not accept"),
        ("kind: null", ".kind: null where its type expects something else"),
    ] {
        let error = import(&stateful_set(&format!("    {claim}\n"), "")).unwrap_err();
        assert!(error.contains("StatefulSet prod/web cannot be read as"), "{claim}: {error}");
        assert!(error.ends_with(&format!("StatefulSet: spec.volumeClaimTemplates[0]{problem}")), "{claim}: {error}");
    }
}

#[test]
fn an_unknown_field_of_a_claim_template_is_still_refused() {
    let error = import(&stateful_set("    bogus: 1\n", ", storageClass: fast")).unwrap_err();
    assert!(
        error.ends_with(
            "StatefulSet: spec.volumeClaimTemplates[0].bogus is dropped by the Rust type; \
             spec.volumeClaimTemplates[0].spec.storageClass is dropped by the Rust type"
        ),
        "{error}"
    );
}

#[test]
fn the_stateful_set_itself_must_give_its_type() {
    for line in ["apiVersion: apps/v1\n", "kind: StatefulSet\n"] {
        let error = import(&stateful_set("", "").replacen(line, "", 1)).unwrap_err();
        assert!(error.ends_with("document 1 (line 1): has no apiVersion or kind"), "{line:?}: {error}");
    }
}

#[test]
fn claim_templates_in_another_kind_are_refused() {
    let error = import(&stateful_set("", "").replacen("kind: StatefulSet", "kind: Deployment", 1)).unwrap_err();
    assert!(error.contains("spec.volumeClaimTemplates is dropped by the Rust type"), "{error}");
}
