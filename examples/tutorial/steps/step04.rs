use cdk8s_core::{App, Chart};
use k8s_openapi::api::core::v1::Namespace;

fn main() {
    let namespace = Namespace::default();

    // A chart: a group of objects.
    let mut chart = Chart::new("hello");
    chart.add("my-namespace", namespace);

    // The app: all the charts.
    let mut app = App::new();
    app.add(chart);

    // Render to YAML in memory, then print it.
    let manifests = app.synthesize().unwrap();
    for manifest in manifests {
        println!("{}", manifest.contents);
    }
}
