use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Construct, Layout, Scope};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

/// A team space: a Namespace and its ConfigMap.
struct TeamSpace {
    color: String,
}

impl Construct for TeamSpace {
    type Output = ();

    fn build(self, scope: &mut Scope<'_>) -> Self::Output {
        if !["blue", "red", "green"].contains(&self.color.as_str()) {
            scope.report(format!("unknown color {:?}", self.color));
        }

        let ns = scope.add("namespace", Namespace::default());

        let config = ConfigMap {
            metadata: ObjectMeta { namespace: Some(ns.name().to_string()), ..Default::default() },
            data: Some(BTreeMap::from([("color".to_string(), self.color)])),
            ..Default::default()
        };
        let cm = scope.add("config", config);
        scope.depends_on(&cm, &ns);
    }
}

fn main() {
    let mut chart = Chart::new("hello");

    // Two teams, one line each.
    chart.construct("team-a", TeamSpace { color: "blue".to_string() });
    chart.construct("team-b", TeamSpace { color: "red".to_string() });
    chart.construct("team-c", TeamSpace { color: "purple".to_string() });
    chart.construct("team-a", TeamSpace { color: "green".to_string() });

    // Rule: every ConfigMap in the chart gets a label.
    for (_, config_map) in chart.iter_mut::<ConfigMap>() {
        let labels = config_map.metadata.labels.get_or_insert_with(BTreeMap::new);
        labels.insert("managed-by".to_string(), "cdk8s-rs".to_string());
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
