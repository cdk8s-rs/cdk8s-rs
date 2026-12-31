//! Example cdk8s-rs application: an online shop made of two web services, a
//! cache rendered from a local Helm chart, a TLS certificate issued by
//! cert-manager and an HTTP route of the Gateway API.
//!
//! `cargo run` (from this directory, with Helm 4.3.3 on `PATH`) writes the
//! manifests to `dist/`. See the README for what each part shows.

mod cache;
pub mod compile_errors;
mod layout;
mod pinning;
mod web_service;

use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Include, Kinds};
use cdk8s_helm::Helm;
use k8s_openapi::api::autoscaling::v2::HorizontalPodAutoscaler;
use k8s_openapi::api::core::v1::Namespace;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

/// The generated CRD types, from their own crate.
pub use shop_crds as crds;

pub use crate::cache::Cache;
use crate::crds::cert_manager::v1::{
    Certificate, CertificateSpec, CertificateSpecIssuerRef, CertificateSpecPrivateKey,
    CertificateSpecPrivateKeyAlgorithm, CertificateSpecPrivateKeyRotationPolicy, CertificateSpecUsages,
};
use crate::crds::gateway_api::v1::{
    HttpRoute, HttpRouteSpec, HttpRouteSpecParentRefs, HttpRouteSpecRules, HttpRouteSpecRulesBackendRefs,
};
pub use crate::layout::ByNamespace;
pub use crate::pinning::{ImageLock, pin_images};
pub use crate::web_service::{Exposure, WebService, WebServiceRefs};

/// The digest of every image, by image (`images.lock`).
pub const IMAGES_LOCK: &str = include_str!("../images.lock");
/// YAML written by the operations team (`manifests/storefront-ops.yaml`).
pub const OPS_MANIFESTS: &str = include_str!("../manifests/storefront-ops.yaml");

const NAMESPACE: &str = "shop";
const STOREFRONT_REPLICAS: u32 = 3;

/// The whole application. Kept separate from `main` so tests can
/// synthesize it in memory. `helm` renders the cache's chart.
pub fn app(helm: &Helm) -> App {
    let mut chart = Chart::new("shop").namespace(NAMESPACE).label("app.kubernetes.io/part-of", "shop");

    // The namespace itself, cluster-scoped, with the Pod Security level its pods must meet.
    chart.add(
        "namespace",
        Namespace {
            metadata: ObjectMeta {
                name: Some(NAMESPACE.into()),
                labels: Some(BTreeMap::from([("pod-security.kubernetes.io/enforce".into(), "restricted".into())])),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    // Custom resource, typed from the vendored cert-manager CRD. The builders
    // only compile once every required field is set.
    let certificate = chart.add(
        "tls",
        Certificate::builder()
            .metadata(ObjectMeta { name: Some("storefront-tls".into()), ..Default::default() })
            .spec(
                CertificateSpec::builder()
                    .secret_name("storefront-tls")
                    .dns_names(vec!["shop.example.com".to_owned()])
                    .issuer_ref(CertificateSpecIssuerRef::builder().name("letsencrypt").kind("ClusterIssuer").build())
                    .private_key(
                        CertificateSpecPrivateKey::builder()
                            .algorithm(CertificateSpecPrivateKeyAlgorithm::Ecdsa)
                            .size(256)
                            .rotation_policy(CertificateSpecPrivateKeyRotationPolicy::Always)
                            .build(),
                    )
                    .usages(vec![CertificateSpecUsages::ServerAuth, CertificateSpecUsages::DigitalSignature])
                    .build(),
            )
            .build(),
    );

    // Two instances of the same reusable construct.
    let storefront = chart.construct(
        "storefront",
        WebService::new("ghcr.io/example/storefront:1.4.2")
            .port(8443)
            .replicas(STOREFRONT_REPLICAS)
            .env("CATALOG_URL", "http://catalog")
            .tls_secret(certificate.name())
            .expose(Exposure::Namespaces(vec!["gateway".into()])),
    );
    chart.construct(
        "catalog",
        WebService::new("ghcr.io/example/catalog:2.0.1")
            .replicas(2)
            .env("CACHE_URL", "redis://cache:6379")
            .expose(Exposure::Namespaces(vec!["monitoring".into()])),
    );

    // The storefront mounts the certificate's secret: apply the certificate first.
    chart.depends_on(&storefront.deployment, &certificate);

    // The public entry point: a route of the shared Gateway to the storefront's Service.
    chart.add(
        "route",
        HttpRoute::builder()
            .metadata(ObjectMeta { name: Some("storefront".into()), ..Default::default() })
            .spec(
                HttpRouteSpec::builder()
                    .parent_refs(vec![HttpRouteSpecParentRefs::builder().name("public").namespace("gateway").build()])
                    .hostnames(vec!["shop.example.com".to_owned()])
                    .rules(vec![
                        HttpRouteSpecRules::builder()
                            .backend_refs(vec![
                                HttpRouteSpecRulesBackendRefs::builder()
                                    .name(storefront.service.name())
                                    .port(443)
                                    .build(),
                            ])
                            .build(),
                    ])
                    .build(),
            )
            .build(),
    );

    // A Helm chart, wrapped in a construct of its own.
    chart.construct("cache", Cache::new(helm, "catalog").max_memory("128mb"));

    // YAML maintained elsewhere, imported as typed objects, then edited in Rust.
    let ops = chart.construct("ops", Include::new(OPS_MANIFESTS, Kinds::kubernetes()));
    let autoscaler = ops.get::<HorizontalPodAutoscaler>("storefront").expect("the ops YAML scales the storefront");
    chart.get_mut(&autoscaler).spec.min_replicas = Some(STOREFRONT_REPLICAS as i32);

    let lock = ImageLock::parse(IMAGES_LOCK).expect("images.lock is checked by a test");
    let mut app = App::new().custom_layout(ByNamespace).transform("pin-images", pin_images(lock));
    app.add(chart);
    app
}
