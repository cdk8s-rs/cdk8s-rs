use cdk8s_core::{App, Chart, Layout};
use cdk8s_helm::{Cluster, Helm, HelmChart, Hooks};
use k8s_openapi::api::core::v1::ConfigMap;
use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1::CustomResourceDefinition;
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
            .exclude::<ConfigMap>("web-config")
            .exclude_in::<CustomResourceDefinition>("shop", "greetings.demo.example.com"),
    );

    for object in web.objects().iter() {
        println!("imported: {} {}", object.kind, object.name);
    }
    for omitted in web.omitted() {
        println!("omitted: {:?} {:?} ({:?})", omitted.kind, omitted.name, omitted.reason);
    }

    let mut app = App::new().layout(Layout::FilePerChart);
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
