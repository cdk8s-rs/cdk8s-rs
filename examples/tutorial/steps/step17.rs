use cdk8s_core::{App, Chart, Include, Kinds, Layout};
use k8s_openapi::api::apps::v1::Deployment;

fn main() {
    let mut chart = Chart::new("legacy").namespace("legacy");

    // YAML written by someone else, read as Kubernetes reads it, and added
    // as typed objects: a Deployment becomes a k8s-openapi `Deployment`.
    let yaml = include_str!("../manifests/whoami.yaml");
    let objects = chart.construct("whoami", Include::new(yaml, Kinds::kubernetes()));

    for object in objects.iter() {
        println!("imported: {} {} ({})", object.kind, object.name, object.path);
    }

    // A typed reference, as for an object added with `chart.add`.
    let deployment = objects.get::<Deployment>("whoami").unwrap();
    chart.get_mut(&deployment).spec.replicas = Some(3);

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
