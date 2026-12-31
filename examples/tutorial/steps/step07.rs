use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Layout};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

fn main() {
    let mut chart = Chart::new("hello");

    // 1. The Namespace, with a generated name.
    let ns = chart.add("my-namespace", Namespace::default());

    // 2. A ConfigMap INSIDE that Namespace.
    let config = ConfigMap {
        metadata: ObjectMeta { namespace: Some(ns.name().to_string()), ..Default::default() },
        data: Some(BTreeMap::from([("color".to_string(), "blue".to_string())])),
        ..Default::default()
    };
    let cm = chart.add("config", config);

    // 3. The ConfigMap depends on the Namespace: it is written after it.
    chart.depends_on(&cm, &ns);

    // 4. One file per chart, objects in dependency order.
    let mut app = App::new().layout(Layout::FilePerChart);
    app.add(chart);

    match app.synthesize() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("# {}", manifest.path.display());
                println!("{}", manifest.contents);
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
