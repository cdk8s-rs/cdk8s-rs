//! A construct around a Helm chart: the cache (`charts/cache`, a local chart
//! with its own values schema), rendered by Helm and imported as typed
//! objects, then adapted in Rust where its values do not reach.

use std::collections::BTreeMap;

use cdk8s_core::{Construct, ObjectRef, Scope};
use cdk8s_helm::{Helm, HelmChart};
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::Service;
use k8s_openapi::api::networking::v1::{
    NetworkPolicy, NetworkPolicyIngressRule, NetworkPolicyPeer, NetworkPolicyPort, NetworkPolicySpec,
};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{LabelSelector, ObjectMeta};
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use serde_json::json;

const CHART: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/charts/cache");

/// The cache, reachable only by the pods labelled `app.kubernetes.io/name:
/// <client>`. Its objects are named after the construct id.
pub struct Cache<'a> {
    helm: &'a Helm,
    max_memory: String,
    client: String,
}

impl<'a> Cache<'a> {
    pub fn new(helm: &'a Helm, client: impl Into<String>) -> Self {
        Self { helm, max_memory: "256mb".into(), client: client.into() }
    }

    /// Valkey's `maxmemory`, checked by the chart's `values.schema.json`.
    pub fn max_memory(mut self, max_memory: impl Into<String>) -> Self {
        self.max_memory = max_memory.into();
        self
    }
}

impl Construct for Cache<'_> {
    type Output = Option<ObjectRef<Service>>;

    fn build(self, scope: &mut Scope<'_>) -> Option<ObjectRef<Service>> {
        let name = scope.id().to_owned();
        let namespace = scope.namespace().unwrap_or("default").to_owned();
        let values = json!({ "config": { "maxMemory": self.max_memory } });
        let rendered = scope.construct(
            "chart",
            HelmChart::new(self.helm, CHART, &namespace, values)
                .release_name(&name)
                // The chart's `helm test` pod is never deployed.
                .omit_tests()
                // Its NetworkPolicy lets the whole namespace in: replaced below.
                .exclude::<NetworkPolicy>(&name),
        );
        // A failed render is already a problem of the synthesis.
        let (deployment, service) =
            (rendered.objects().get::<Deployment>(&name).ok()?, rendered.objects().get::<Service>(&name).ok()?);

        // A typed edit of a rendered object, for a setting the chart does not expose.
        let pod = scope.get_mut(&deployment).spec.template.spec.as_mut()?;
        pod.enable_service_links = Some(false);

        let selector = scope.get(&deployment).spec.selector.clone();
        let client = BTreeMap::from([("app.kubernetes.io/name".to_owned(), self.client)]);
        scope.add(
            "network-policy",
            NetworkPolicy {
                metadata: ObjectMeta { name: Some(name), ..Default::default() },
                spec: Some(NetworkPolicySpec {
                    pod_selector: Some(selector),
                    policy_types: Some(vec!["Ingress".into()]),
                    ingress: Some(vec![NetworkPolicyIngressRule {
                        from: Some(vec![NetworkPolicyPeer {
                            pod_selector: Some(LabelSelector { match_labels: Some(client), ..Default::default() }),
                            ..Default::default()
                        }]),
                        ports: Some(vec![NetworkPolicyPort {
                            port: Some(IntOrString::String("valkey".into())),
                            protocol: Some("TCP".into()),
                            ..Default::default()
                        }]),
                    }]),
                    ..Default::default()
                }),
            },
        );
        Some(service)
    }
}
