use cdk8s_core::{App, Chart, LayoutEntry, OutputPath};
use cdk8s_helm::{Cluster, Helm, HelmChart, Hooks};
use k8s_openapi::api::core::v1::ConfigMap;
use serde_json::json;

fn main() {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();

    let mut chart = Chart::new("shop");

    let values = json!({ "replicas": 2, "message": "hello from Rust" });
    let web = chart.construct(
        "web",
        HelmChart::new(&helm, "charts/web", "shop", values)
            .hooks(Hooks::KeepInstallUpgrade)
            .omit_tests()
            // Another tool manages this ConfigMap: leave the chart's out.
            .exclude::<ConfigMap>("web-config"),
    );

    for object in web.objects().iter() {
        println!("imported: {} {}", object.kind, object.name);
    }
    for omitted in web.omitted() {
        println!("omitted: {:?} {:?} ({:?})", omitted.kind, omitted.name, omitted.reason);
    }

    // CRDs in crds/, to apply first; every other object in a directory
    // named after its namespace. One object per file.
    let mut app = App::new().custom_layout(|object: &LayoutEntry| {
        let dir = match object.namespace() {
            _ if object.is_custom_resource_definition() => "crds".to_string(),
            Some(namespace) => OutputPath::encode(namespace),
            None => "cluster".to_string(),
        };
        let file = OutputPath::encode(&format!("{}-{}", object.kind().to_lowercase(), object.name()));
        OutputPath::in_dir(dir, format!("{file}.yaml"))
    });
    app.add(chart);

    match app.synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("written: dist/{}", manifest.path.display());
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
