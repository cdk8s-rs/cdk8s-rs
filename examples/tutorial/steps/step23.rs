use cdk8s_core::{App, Chart, Layout};
use cdk8s_helm::{Cluster, Helm, HelmChart, Hooks};
use serde_json::json;

fn main() {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();

    let mut chart = Chart::new("shop");

    // `message` is required by the chart: null removes it.
    let values = json!({ "replicas": 2, "message": null });
    let web = chart.construct(
        "web",
        HelmChart::new(&helm, "charts/web", "shop", values).hooks(Hooks::KeepInstallUpgrade).omit_tests(),
    );

    if let Some(error) = web.error() {
        // Safe to print or log: no value, no Helm output.
        println!("error: {error}");
        println!("stage: {:?}, kind: {:?}, exit code: {:?}", error.stage(), error.kind(), error.exit_code());

        // Helm's own message may quote values: shown only on request.
        if let Some(diagnostics) = error.sensitive_diagnostics() {
            for line in diagnostics.error_lines_sensitive() {
                println!("helm said: {line}");
            }
        }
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
