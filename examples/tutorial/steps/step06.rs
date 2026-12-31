use std::collections::BTreeMap;

use cdk8s_core::{App, Chart};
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
    chart.add("config", config);

    let mut app = App::new();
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
