use cdk8s_core::{App, Chart, Layout};
use cdk8s_helm::{Cluster, Helm, HelmChart, Hooks};
use serde_json::json;

/// The digest of `charts/web`, as `cdk8s_helm::chart_digest` printed it.
const WEB_DIGEST: &str = "cdk8s-helm-tree-v1:0e83b604c67d3376a8aad5f169bfda1c137c0ed8c8a076f023efb254c0b70b5e";

fn main() {
    // Prints the digest of the vendored chart: run once, copy it above.
    println!("digest: {}", cdk8s_helm::chart_digest("charts/web").unwrap());

    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();

    let mut chart = Chart::new("shop");
    let values = json!({ "replicas": 2, "message": "hello from Rust" });
    chart.construct(
        "web",
        HelmChart::new(&helm, "charts/web", "shop", values)
            .hooks(Hooks::KeepInstallUpgrade)
            .omit_tests()
            // Any change to the vendored chart is now an error.
            .expect_version("1.0.1")
            .expect_digest(WEB_DIGEST),
    );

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
