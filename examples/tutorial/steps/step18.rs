use cdk8s_core::{App, Chart, Layout};
use cdk8s_helm::{Cluster, Helm, HelmChart};
use serde_json::json;

fn main() {
    // The Helm executable, checked once: exactly Helm 4.3.3, then a canary
    // chart that proves this binary reports what it drops.
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();

    let mut chart = Chart::new("shop");

    // The chart is rendered here, when the construct is built.
    let values = json!({ "replicas": 2, "message": "hello from Rust" });
    chart.construct("web", HelmChart::new(&helm, "charts/web", "shop", values));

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
