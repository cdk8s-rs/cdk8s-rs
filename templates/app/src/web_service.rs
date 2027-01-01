//! A reusable construct: a Deployment, its ServiceAccount and its Service.

use std::collections::BTreeMap;

use cdk8s_core::{Construct, ObjectRef, Scope};
use k8s_openapi::api::apps::v1::{Deployment, DeploymentSpec};
use k8s_openapi::api::core::v1::{
    Capabilities, Container, ContainerPort, EnvVar, HTTPGetAction, PodSecurityContext, PodSpec,
    PodTemplateSpec, Probe, SeccompProfile, SecurityContext, Service, ServiceAccount, ServicePort,
    ServiceSpec,
};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{LabelSelector, ObjectMeta};
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;

/// An HTTP server, run without privileges.
pub struct WebService {
    image: String,
    port: i32,
    replicas: i32,
    env: Vec<EnvVar>,
}

impl WebService {
    /// `image` answers HTTP requests on `port`, which must be above 1023 without privileges.
    pub fn new(image: &str, port: i32) -> Self {
        Self {
            image: image.to_owned(),
            port,
            replicas: 1,
            env: Vec::new(),
        }
    }

    /// The number of pods: 1 by default.
    pub fn replicas(mut self, replicas: i32) -> Self {
        self.replicas = replicas;
        self
    }

    /// An environment variable. Not for secrets: the value is readable in `dist/`.
    pub fn env(mut self, name: &str, value: &str) -> Self {
        self.env.push(EnvVar {
            name: name.to_owned(),
            value: Some(value.to_owned()),
            ..Default::default()
        });
        self
    }
}

impl Construct for WebService {
    /// What the caller gets back, to point other objects at the Service.
    type Output = ObjectRef<Service>;

    fn build(self, scope: &mut Scope<'_>) -> Self::Output {
        // The chart's name and the id of this construct, such as `my-app-web`.
        let name = scope.name();
        let metadata = || ObjectMeta {
            name: Some(name.clone()),
            ..Default::default()
        };
        let labels = BTreeMap::from([("app.kubernetes.io/name".to_owned(), name.clone())]);

        let account = scope.add(
            "account",
            ServiceAccount {
                metadata: metadata(),
                automount_service_account_token: Some(false),
                ..Default::default()
            },
        );

        let container = Container {
            name: "app".to_owned(),
            image: Some(self.image),
            env: Some(self.env),
            ports: Some(vec![ContainerPort {
                name: Some("http".to_owned()),
                container_port: self.port,
                ..Default::default()
            }]),
            readiness_probe: Some(Probe {
                http_get: Some(HTTPGetAction {
                    port: IntOrString::String("http".to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            security_context: Some(SecurityContext {
                allow_privilege_escalation: Some(false),
                read_only_root_filesystem: Some(true),
                capabilities: Some(Capabilities {
                    drop: Some(vec!["ALL".to_owned()]),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        scope.add(
            "deployment",
            Deployment {
                metadata: metadata(),
                spec: DeploymentSpec {
                    replicas: Some(self.replicas),
                    selector: LabelSelector {
                        match_labels: Some(labels.clone()),
                        ..Default::default()
                    },
                    template: PodTemplateSpec {
                        metadata: Some(ObjectMeta {
                            labels: Some(labels.clone()),
                            ..Default::default()
                        }),
                        spec: Some(PodSpec {
                            // The name comes from the object: the two cannot differ.
                            service_account_name: Some(account.name().to_owned()),
                            security_context: Some(PodSecurityContext {
                                run_as_non_root: Some(true),
                                run_as_user: Some(65532),
                                seccomp_profile: Some(SeccompProfile {
                                    type_: "RuntimeDefault".to_owned(),
                                    ..Default::default()
                                }),
                                ..Default::default()
                            }),
                            containers: vec![container],
                            ..Default::default()
                        }),
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        scope.add(
            "service",
            Service {
                metadata: metadata(),
                spec: Some(ServiceSpec {
                    selector: Some(labels),
                    ports: Some(vec![ServicePort {
                        port: 80,
                        target_port: Some(IntOrString::String("http".to_owned())),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    }
}
