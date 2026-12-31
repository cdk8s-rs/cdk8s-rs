use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Construct, Layout, ObjectRef, Scope};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

/// A team space: a Namespace and its ConfigMap.
struct TeamSpace {
    color: String,
}

/// What the construct returns: references to the objects it created.
struct TeamSpaceRefs {
    namespace: ObjectRef<Namespace>,
    config: ObjectRef<ConfigMap>,
}

impl Construct for TeamSpace {
    type Output = TeamSpaceRefs;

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

        TeamSpaceRefs { namespace: ns, config: cm }
    }
}

fn main() {
    let mut chart = Chart::new("hello");

    // Two teams, one line each.
    let team_a = chart.construct("team-a", TeamSpace { color: "blue".to_string() });
    let team_b = chart.construct("team-b", TeamSpace { color: "red".to_string() });

    // Special case: only team B gets an extra entry.
    let config_b = chart.get_mut(&team_b.config);
    config_b.data.get_or_insert_with(BTreeMap::new).insert("size".to_string(), "large".to_string());

    // An object can also be read without changing it.
    println!("team A namespace: {}", team_a.namespace.name());

    // Rule: every ConfigMap in the chart gets a label.
    for (_, config_map) in chart.iter_mut::<ConfigMap>() {
        let labels = config_map.metadata.labels.get_or_insert_with(BTreeMap::new);
        labels.insert("managed-by".to_string(), "cdk8s-rs".to_string());
    }

    // Escape hatch: edit the final JSON, during synthesis.
    chart.patch(&team_a.config, |object| {
        object.set_annotation("note", "added by a patch");
        object.json_mut().insert("imutable".to_string(), true.into());
    });

    // The patch has not run yet: the typed object does not see it.
    println!("annotations seen from Rust: {:?}", chart.get(&team_a.config).metadata.annotations);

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
