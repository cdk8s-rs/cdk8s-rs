use cdk8s_core::{App, Chart};
use k8s_openapi::api::core::v1::Namespace;

fn main() {
    let mut chart = Chart::new("hello");

    // add() returns a "reference" to the object stored in the chart.
    let ns = chart.add("my-namespace", Namespace::default());

    // Change the object AFTER adding it: rename it.
    chart.get_mut(&ns).metadata.name = Some("other".to_string());

    let mut app = App::new();
    app.add(chart);

    // Print the error instead of unwrap().
    match app.synthesize() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("{}", manifest.contents);
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
