use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Layout};
use cdk8s_helm::{Cluster, Helm, HelmChart, Hooks};
use k8s_openapi::api::apps::v1::Deployment;
use serde_json::json;

fn main() {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();

    let mut chart = Chart::new("shop");

    let values = json!({ "replicas": 2, "message": "hello from Rust" });
    let web = chart.construct(
        "web",
        HelmChart::new(&helm, "charts/web", "shop", values).hooks(Hooks::KeepInstallUpgrade).omit_tests(),
    );

    // The rendered Deployment is a k8s-openapi `Deployment`: a typed edit.
    let deployment = web.objects().get::<Deployment>("web").unwrap();
    if let Some(pod) = chart.get_mut(&deployment).spec.template.spec.as_mut() {
        pod.containers[0].image = Some("traefik/whoami:v1.11".to_string());
    }

    // The rules of step 9 see the chart's objects too.
    for (_, deployment) in chart.iter_mut::<Deployment>() {
        let labels = deployment.metadata.labels.get_or_insert_with(BTreeMap::new);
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
