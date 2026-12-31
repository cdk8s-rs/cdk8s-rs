use cdk8s_core::{App, Chart, Layout};
use cdk8s_helm::{Cluster, Crds, Helm, HelmChart, Hooks};
use serde_json::json;

fn main() {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();
    let values = json!({ "replicas": 2, "message": "hello from Rust" });

    // The CRDs of the chart's crds/ directory, in a chart of their own...
    let mut crds = Chart::new("shop-crds");
    crds.construct("web", HelmChart::new(&helm, "charts/web", "shop", values.clone()).crds(Crds::Only));

    // ...and everything else, without them.
    let mut chart = Chart::new("shop");
    chart.construct(
        "web",
        HelmChart::new(&helm, "charts/web", "shop", values)
            .crds(Crds::Omit)
            .hooks(Hooks::KeepInstallUpgrade)
            .omit_tests(),
    );

    let mut app = App::new().layout(Layout::FilePerChart);
    app.add(crds);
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
