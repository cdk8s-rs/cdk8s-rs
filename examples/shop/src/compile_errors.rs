//! Mistakes the compiler catches, before anything is synthesized. Each
//! example is a doctest that must fail to compile, with the error code shown.
//!
//! The correct version compiles: a `CertificateSpec` needs its two required
//! fields, `secret_name` and `issuer_ref`.
//!
//! ```
//! use shop::crds::cert_manager::v1::{CertificateSpec, CertificateSpecIssuerRef};
//! let spec = CertificateSpec::builder()
//!     .secret_name("tls")
//!     .issuer_ref(CertificateSpecIssuerRef::builder().name("letsencrypt").build())
//!     .build();
//! ```
//!
//! A required field left out: `build()` does not exist until it is set, and
//! the error names the field (`issuer_ref`).
//!
//! ```compile_fail,E0277
//! use shop::crds::cert_manager::v1::CertificateSpec;
//! let spec = CertificateSpec::builder().secret_name("tls").build();
//! ```
//!
//! A value the CRD's schema does not allow: enums are Rust enums.
//!
//! ```compile_fail,E0599
//! use shop::crds::cert_manager::v1::CertificateSpecUsages;
//! let usage = CertificateSpecUsages::ServerAuthentication;
//! ```
//!
//! A reference to an object of another kind: references are typed.
//!
//! ```compile_fail,E0308
//! use cdk8s_core::{Chart, ObjectRef};
//! use k8s_openapi::api::core::v1::Service;
//! use shop::WebService;
//!
//! let mut chart = Chart::new("shop");
//! let web = chart.construct("web", WebService::new("nginx"));
//! let service: ObjectRef<Service> = web.deployment;
//! ```
