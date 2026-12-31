use cdk8s_core::{App, Chart, Layout};
use cdk8s_helm::{Cluster, Helm, HelmChart, Hooks};
use serde_json::json;

fn main() {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();

    let mut chart = Chart::new("shop");

    let values = json!({ "replicas": 2, "message": "hello from Rust" });
    let web = chart.construct(
        "web",
        HelmChart::new(&helm, "charts/web", "shop", values)
            // Keep install and upgrade hooks, as ordinary objects.
            .hooks(Hooks::KeepInstallUpgrade)
            // Leave out the chart's test Pods.
            .omit_tests(),
    );

    for object in web.objects().iter() {
        println!("imported: {} {}", object.kind, object.name);
    }
    for omitted in web.omitted() {
        println!("omitted: {:?} from {}", omitted.name, omitted.source);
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
