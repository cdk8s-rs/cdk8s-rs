//! What each part of the shop does, checked on the synthesized app: the
//! Helm chart, the imported YAML, the image pinning and the layout; then
//! the rendered app, inspected with `App::render` before anything is
//! written. Needs Helm 4.3.3 on `PATH` (`cargo test -p shop -- --include-ignored`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cdk8s_core::{App, Layout, Manifest, Manifests};
use cdk8s_helm::{Cluster, Helm};
use serde_json::Value;

fn app() -> App {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.37.0")).expect("Helm 4.3.3 on PATH");
    shop::app(&helm)
}

fn manifests() -> Vec<Manifest> {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.37.0")).expect("Helm 4.3.3 on PATH");
    shop::app(&helm).synthesize().expect("synthesis succeeds")
}

/// Every object, as JSON, from the single-file output.
fn objects() -> Vec<Value> {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.37.0")).expect("Helm 4.3.3 on PATH");
    let yaml = shop::app(&helm).layout(Layout::SingleFile).synthesize().unwrap().remove(0).contents;
    Manifests::parse(&yaml).unwrap().iter().map(|d| d.body_sensitive().clone()).collect()
}

fn find<'a>(objects: &'a [Value], kind: &str, name: &str) -> &'a Value {
    objects
        .iter()
        .find(|o| o["kind"] == kind && o["metadata"]["name"] == name)
        .unwrap_or_else(|| panic!("{kind} {name}"))
}

#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn the_cache_chart_is_rendered_typed_and_adapted() {
    let objects = objects();
    // Rendered by Helm: the chart's own labels, in the release's namespace.
    let deployment = find(&objects, "Deployment", "cache");
    assert_eq!(deployment["metadata"]["labels"]["helm.sh/chart"], "cache-1.2.0");
    assert_eq!(deployment["metadata"]["namespace"], "shop");
    // The value given in Rust reached the chart's ConfigMap.
    assert!(find(&objects, "ConfigMap", "cache")["data"]["valkey.conf"].as_str().unwrap().contains("maxmemory 128mb"));
    // The typed edit, for a setting the chart does not expose.
    assert_eq!(deployment["spec"]["template"]["spec"]["enableServiceLinks"], false);
    // The chart's test pod is left out, and its NetworkPolicy replaced: only the catalog gets in.
    assert!(!objects.iter().any(|o| o["metadata"]["name"] == "cache-test-connection"));
    let policies: Vec<_> =
        objects.iter().filter(|o| o["kind"] == "NetworkPolicy" && o["metadata"]["name"] == "cache").collect();
    assert_eq!(policies.len(), 1);
    assert_eq!(
        policies[0]["spec"]["ingress"][0]["from"][0]["podSelector"]["matchLabels"]["app.kubernetes.io/name"],
        "catalog"
    );
}

#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn the_operations_yaml_is_imported_and_edited_with_types() {
    let objects = objects();
    let autoscaler = find(&objects, "HorizontalPodAutoscaler", "storefront");
    // Set in Rust from the storefront's replicas: 2 in the YAML.
    assert_eq!(autoscaler["spec"]["minReplicas"], 3);
    assert_eq!(autoscaler["metadata"]["namespace"], "shop");
    assert_eq!(find(&objects, "PodDisruptionBudget", "storefront")["spec"]["maxUnavailable"], 1);
}

#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn every_image_is_pinned_by_the_lock_whoever_created_the_object() {
    let objects = objects();
    let images: Vec<String> = objects
        .iter()
        .filter(|o| o["kind"] == "Deployment")
        .flat_map(|o| o["spec"]["template"]["spec"]["containers"].as_array().unwrap().clone())
        .map(|c| c["image"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(images.len(), 3, "{images:?}");
    // Written in Rust (storefront, catalog) and rendered by Helm (cache).
    assert!(images.iter().all(|i| i.contains("@sha256:")), "{images:?}");
    assert!(images.iter().any(|i| i.starts_with("docker.io/valkey/valkey:8.1.3@sha256:")), "{images:?}");
}

#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn objects_are_laid_out_by_namespace() {
    let paths: Vec<String> = manifests().into_iter().map(|m| m.path.to_string_lossy().into_owned()).collect();
    assert!(paths.contains(&"cluster/namespace-shop.yaml".to_owned()), "{paths:?}");
    assert!(paths.contains(&"shop/http-route-storefront.yaml".to_owned()), "{paths:?}");
    assert!(paths.iter().all(|p| p.starts_with("cluster/") || p.starts_with("shop/")), "{paths:?}");
}

/// The convention of the repository, which a GitOps tool applies directory
/// by directory: a namespaced object in the directory of its namespace, a
/// cluster-scoped one in `cluster/`. The layout cannot check it: it sees no
/// namespace in both cases. The rendered objects tell them apart.
#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn every_object_is_in_the_directory_of_its_namespace_or_in_cluster_if_cluster_scoped() {
    let (mut namespaced, mut cluster_scoped) = (0, 0);
    for rendered in app().render().expect("rendering succeeds") {
        let (identity, file) = (rendered.identity(), rendered.file());
        let dir = file.parent().and_then(Path::to_str);
        if rendered.object().namespaced() {
            let namespace = rendered.object().namespace();
            assert!(namespace.is_some(), "{identity:?} is namespaced but has no namespace ({})", file.display());
            assert_eq!(dir, namespace, "{identity:?} is in {}", file.display());
            namespaced += 1;
        } else {
            assert_eq!(dir, Some("cluster"), "{identity:?} is cluster-scoped but in {}", file.display());
            cluster_scoped += 1;
        }
    }
    // Both kinds of object were checked.
    assert!(namespaced > 0 && cluster_scoped > 0, "{namespaced} namespaced, {cluster_scoped} cluster-scoped");
}

/// What `render` gives is what `synthesize` writes, read back as Kubernetes
/// reads it: every file, every document, in order. Here with generated CRD
/// types, the Helm chart, the imported YAML and the app's transform; with
/// the shop's own layout (one object per file), then in a single file,
/// where the order of the documents matters.
#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn render_gives_what_the_synthesis_writes() {
    for app in [app(), app().layout(Layout::SingleFile)] {
        let mut rendered: BTreeMap<PathBuf, Vec<Value>> = BTreeMap::new();
        for object in app.render().expect("rendering succeeds") {
            rendered.entry(object.file().to_owned()).or_default().push(Value::Object(object.object().json().clone()));
        }
        let written: BTreeMap<PathBuf, Vec<Value>> = app
            .synthesize()
            .expect("synthesis succeeds")
            .into_iter()
            .map(|m| {
                (m.path, Manifests::parse(&m.contents).unwrap().iter().map(|d| d.body_sensitive().clone()).collect())
            })
            .collect();
        assert_eq!(rendered.keys().collect::<Vec<_>>(), written.keys().collect::<Vec<_>>());
        for (file, objects) in &rendered {
            let documents = &written[file];
            assert_eq!(objects.len(), documents.len(), "{}", file.display());
            for (i, (object, document)) in objects.iter().zip(documents).enumerate() {
                // Only where they differ: the objects are not shown.
                assert!(object == document, "{}: document {i} differs from the rendered object", file.display());
            }
        }
    }
}
