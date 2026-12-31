#[rustfmt::skip]
mod team;

use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Construct, Layout, ObjectRef, Scope};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use team::v1::{Team, TeamSpec, TeamSpecColor};

/// A team space: a Namespace, its ConfigMap and its Team object.
struct TeamSpace {
    color: TeamSpecColor,
    members: i64,
}

/// What the construct returns: references to the objects it created.
struct TeamSpaceRefs {
    namespace: ObjectRef<Namespace>,
    config: ObjectRef<ConfigMap>,
    team: ObjectRef<Team>,
}

impl Construct for TeamSpace {
    type Output = TeamSpaceRefs;

    fn build(self, scope: &mut Scope<'_>) -> Self::Output {
        let ns = scope.add("namespace", Namespace::default());

        let config = ConfigMap {
            metadata: ObjectMeta { namespace: Some(ns.name().to_string()), ..Default::default() },
            data: Some(BTreeMap::from([("members".to_string(), self.members.to_string())])),
            ..Default::default()
        };
        let cm = scope.add("config", config);
        scope.depends_on(&cm, &ns);

        // The CRD object, built with its generated builder.
        let team = Team::builder()
            .metadata(ObjectMeta { namespace: Some(ns.name().to_string()), ..Default::default() })
            .spec(TeamSpec::builder().color(self.color).members(self.members).build())
            .build();
        let team = scope.add("team", team);
        scope.depends_on(&team, &ns);

        TeamSpaceRefs { namespace: ns, config: cm, team }
    }
}

fn main() {
    let mut chart = Chart::new("hello");

    let team_a = chart.construct("team-a", TeamSpace { color: TeamSpecColor::Blue, members: 3 });
    let team_b = chart.construct("team-b", TeamSpace { color: TeamSpecColor::Red, members: 42 });

    // Typed edit of a CRD object.
    chart.get_mut(&team_b.team).spec.description = Some("the red team".to_string());

    println!("team A namespace: {}", team_a.namespace.name());
    println!("team B ConfigMap: {}", team_b.config.name());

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
