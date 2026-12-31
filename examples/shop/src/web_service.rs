//! A reusable construct: a stateless HTTP service made of a Deployment, a
//! Service and a NetworkPolicy that only lets the intended clients in.

use std::collections::BTreeMap;

use cdk8s_core::{Construct, ObjectRef, Scope};
use k8s_openapi::api::apps::v1::{Deployment, DeploymentSpec};
use k8s_openapi::api::core::v1::{
    Container, ContainerPort, EnvVar, PodSpec, PodTemplateSpec, SecretVolumeSource, Service, ServicePort, ServiceSpec,
    Volume, VolumeMount,
};
use k8s_openapi::api::networking::v1::{
    NetworkPolicy, NetworkPolicyIngressRule, NetworkPolicyPeer, NetworkPolicyPort, NetworkPolicySpec,
};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{LabelSelector, LabelSelectorRequirement, ObjectMeta};
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;

const NAME_LABEL: &str = "app.kubernetes.io/name";
const TLS_MOUNT_PATH: &str = "/etc/tls";

/// Who may reach the service. These options are mutually exclusive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Exposure {
    /// Pods of the same namespace only, through a ClusterIP service.
    #[default]
    Namespace,
    /// Pods of the same namespace and of the listed namespaces.
    Namespaces(Vec<String>),
    /// Anyone, through a load balancer.
    Public,
}

/// Configuration of a [`WebService`]; built with chained setters.
///
/// ```
/// use shop::{Exposure, WebService};
/// let api = WebService::new("ghcr.io/example/api:1.0").port(9000).replicas(2).expose(Exposure::Public);
/// ```
#[derive(Clone, Debug)]
pub struct WebService {
    image: String,
    port: u16,
    replicas: u32,
    env: BTreeMap<String, String>,
    exposure: Exposure,
    tls_secret: Option<String>,
}

/// Handles to the objects created by a [`WebService`].
#[derive(Clone, Debug)]
pub struct WebServiceRefs {
    pub deployment: ObjectRef<Deployment>,
    pub service: ObjectRef<Service>,
    pub network_policy: ObjectRef<NetworkPolicy>,
}

impl WebService {
    /// One replica listening on port 8080, reachable from its namespace.
    pub fn new(image: impl Into<String>) -> Self {
        Self {
            image: image.into(),
            port: 8080,
            replicas: 1,
            env: BTreeMap::new(),
            exposure: Exposure::default(),
            tls_secret: None,
        }
    }

    /// Container port. The service always listens on 80 (443 with TLS).
    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    pub fn replicas(mut self, replicas: u32) -> Self {
        self.replicas = replicas;
        self
    }

    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    pub fn expose(mut self, exposure: Exposure) -> Self {
        self.exposure = exposure;
        self
    }

    /// Mounts the given TLS secret at `/etc/tls` and serves on 443.
    pub fn tls_secret(mut self, secret_name: impl Into<String>) -> Self {
        self.tls_secret = Some(secret_name.into());
        self
    }
}

impl Construct for WebService {
    type Output = WebServiceRefs;

    fn build(self, scope: &mut Scope<'_>) -> WebServiceRefs {
        if self.port == 0 {
            scope.report("port must be between 1 and 65535");
        }
        let replicas = i32::try_from(self.replicas).unwrap_or_else(|_| {
            scope.report(format!("replicas must be at most {}", i32::MAX));
            i32::MAX
        });

        // Every object is named after the construct id: `web` → deployment/web, service/web…
        // The shop uses each WebService once, at the chart root, so the id is
        // unique. A construct that may be nested, or used in two charts that
        // share a namespace, would use `scope.name()` (`shop-web`) instead.
        let name = scope.id().to_owned();
        let selector = BTreeMap::from([(NAME_LABEL.to_owned(), name.clone())]);
        let metadata = || ObjectMeta { name: Some(name.clone()), labels: Some(selector.clone()), ..Default::default() };
        let container_port = i32::from(self.port);
        let service_port = if self.tls_secret.is_some() { 443 } else { 80 };

        let volume = self.tls_secret.as_ref().map(|secret| Volume {
            name: "tls".into(),
            secret: Some(SecretVolumeSource { secret_name: Some(secret.clone()), ..Default::default() }),
            ..Default::default()
        });
        let volume_mount = volume.as_ref().map(|v| VolumeMount {
            name: v.name.clone(),
            mount_path: TLS_MOUNT_PATH.into(),
            read_only: Some(true),
            ..Default::default()
        });
        let env: Vec<EnvVar> = self
            .env
            .into_iter()
            .map(|(name, value)| EnvVar { name, value: Some(value), ..Default::default() })
            .collect();

        let deployment = scope.add(
            "deployment",
            Deployment {
                metadata: metadata(),
                spec: DeploymentSpec {
                    replicas: Some(replicas),
                    selector: LabelSelector { match_labels: Some(selector.clone()), ..Default::default() },
                    template: PodTemplateSpec {
                        metadata: Some(ObjectMeta { labels: Some(selector.clone()), ..Default::default() }),
                        spec: Some(PodSpec {
                            containers: vec![Container {
                                name: "app".into(),
                                image: Some(self.image),
                                ports: Some(vec![ContainerPort {
                                    name: Some("http".into()),
                                    container_port,
                                    ..Default::default()
                                }]),
                                env: (!env.is_empty()).then_some(env),
                                volume_mounts: volume_mount.map(|m| vec![m]),
                                ..Default::default()
                            }],
                            volumes: volume.map(|v| vec![v]),
                            ..Default::default()
                        }),
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        let service = scope.add(
            "service",
            Service {
                metadata: metadata(),
                spec: Some(ServiceSpec {
                    type_: Some(if self.exposure == Exposure::Public { "LoadBalancer" } else { "ClusterIP" }.into()),
                    selector: Some(selector.clone()),
                    ports: Some(vec![ServicePort {
                        name: Some("http".into()),
                        port: service_port,
                        target_port: Some(IntOrString::String("http".into())),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );

        let from = match &self.exposure {
            Exposure::Public => None,
            Exposure::Namespace => Some(vec![same_namespace()]),
            Exposure::Namespaces(namespaces) => Some(vec![same_namespace(), namespaces_peer(namespaces)]),
        };
        let network_policy = scope.add(
            "network-policy",
            NetworkPolicy {
                metadata: metadata(),
                spec: Some(NetworkPolicySpec {
                    pod_selector: Some(LabelSelector { match_labels: Some(selector), ..Default::default() }),
                    policy_types: Some(vec!["Ingress".into()]),
                    ingress: Some(vec![NetworkPolicyIngressRule {
                        from,
                        ports: Some(vec![NetworkPolicyPort {
                            port: Some(IntOrString::Int(container_port)),
                            protocol: Some("TCP".into()),
                            ..Default::default()
                        }]),
                    }]),
                    ..Default::default()
                }),
            },
        );

        WebServiceRefs { deployment, service, network_policy }
    }
}

fn same_namespace() -> NetworkPolicyPeer {
    NetworkPolicyPeer { pod_selector: Some(LabelSelector::default()), ..Default::default() }
}

fn namespaces_peer(namespaces: &[String]) -> NetworkPolicyPeer {
    NetworkPolicyPeer {
        namespace_selector: Some(LabelSelector {
            match_expressions: Some(vec![LabelSelectorRequirement {
                key: "kubernetes.io/metadata.name".into(),
                operator: "In".into(),
                values: Some(namespaces.to_vec()),
            }]),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use cdk8s_core::{App, Chart, Error};
    use serde_json::{Value, json};

    use super::*;

    /// The objects created by one WebService, as JSON, keyed by kind.
    fn objects(service: WebService) -> BTreeMap<String, Value> {
        let mut chart = Chart::new("test");
        let out = chart.construct("web", service);
        // Typed read-back through the construct's Output; JSON only for the assertions.
        BTreeMap::from([
            ("Deployment".to_owned(), serde_json::to_value(chart.get(&out.deployment)).unwrap()),
            ("Service".to_owned(), serde_json::to_value(chart.get(&out.service)).unwrap()),
            ("NetworkPolicy".to_owned(), serde_json::to_value(chart.get(&out.network_policy)).unwrap()),
        ])
    }

    #[test]
    fn objects_share_the_construct_name_and_selector() {
        let mut chart = Chart::new("test");
        let refs = chart.construct("web", WebService::new("nginx"));
        assert_eq!([refs.deployment.name(), refs.service.name(), refs.network_policy.name()], ["web"; 3]);

        let objects = objects(WebService::new("nginx"));
        let selector = json!({"app.kubernetes.io/name": "web"});
        assert_eq!(objects["Deployment"]["spec"]["selector"]["matchLabels"], selector);
        assert_eq!(objects["Deployment"]["spec"]["template"]["metadata"]["labels"], selector);
        assert_eq!(objects["Service"]["spec"]["selector"], selector);
        assert_eq!(objects["NetworkPolicy"]["spec"]["podSelector"]["matchLabels"], selector);
    }

    #[test]
    fn exposure_drives_service_type_and_network_policy() {
        let ingress_from =
            |objects: &BTreeMap<String, Value>| objects["NetworkPolicy"]["spec"]["ingress"][0].get("from").cloned();

        let internal = objects(WebService::new("nginx"));
        assert_eq!(internal["Service"]["spec"]["type"], "ClusterIP");
        assert_eq!(ingress_from(&internal), Some(json!([{"podSelector": {}}])));

        let shared = objects(WebService::new("nginx").expose(Exposure::Namespaces(vec!["monitoring".into()])));
        assert_eq!(
            ingress_from(&shared),
            Some(json!([
                {"podSelector": {}},
                {"namespaceSelector": {"matchExpressions": [
                    {"key": "kubernetes.io/metadata.name", "operator": "In", "values": ["monitoring"]}
                ]}},
            ]))
        );

        let public = objects(WebService::new("nginx").expose(Exposure::Public));
        assert_eq!(public["Service"]["spec"]["type"], "LoadBalancer");
        assert_eq!(ingress_from(&public), None, "no `from`: every source is allowed");
    }

    #[test]
    fn tls_mounts_the_secret_and_serves_on_443() {
        let objects = objects(WebService::new("nginx").port(8443).tls_secret("web-tls"));
        let pod = &objects["Deployment"]["spec"]["template"]["spec"];
        assert_eq!(pod["volumes"], json!([{"name": "tls", "secret": {"secretName": "web-tls"}}]));
        assert_eq!(
            pod["containers"][0]["volumeMounts"],
            json!([{"name": "tls", "mountPath": "/etc/tls", "readOnly": true}])
        );
        assert_eq!(objects["Service"]["spec"]["ports"][0]["port"], 443);
        assert_eq!(objects["NetworkPolicy"]["spec"]["ingress"][0]["ports"][0]["port"], 8443);
    }

    #[test]
    fn invalid_configuration_is_reported() {
        let mut chart = Chart::new("test");
        chart.construct("web", WebService::new("nginx").port(0).replicas(u32::MAX));
        let mut app = App::new();
        app.add(chart);
        let Err(Error::Invalid(problems)) = app.synthesize() else { panic!("expected problems") };
        let problems: Vec<_> = problems.iter().map(ToString::to_string).collect();
        assert_eq!(
            problems,
            ["test/web: port must be between 1 and 65535", "test/web: replicas must be at most 2147483647"]
        );
    }
}
