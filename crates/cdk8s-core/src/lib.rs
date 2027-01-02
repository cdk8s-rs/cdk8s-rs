//! Define Kubernetes applications in Rust and synthesize them into
//! deterministic YAML manifests.
//!
//! ```
//! use cdk8s_core::{App, Chart, Construct, Scope};
//! # use cdk8s_core::Resource;
//! # #[derive(Default, serde::Serialize)]
//! # struct Meta { #[serde(skip_serializing_if = "Option::is_none")] name: Option<String> }
//! # #[derive(Default, serde::Serialize)]
//! # struct ConfigMap { metadata: Meta, data: std::collections::BTreeMap<String, String> }
//! # impl Resource for ConfigMap {
//! #     const API_VERSION: &'static str = "v1";
//! #     const KIND: &'static str = "ConfigMap";
//! #     const NAMESPACED: bool = true;
//! #     fn name(&self) -> Option<&str> { self.metadata.name.as_deref() }
//! #     fn set_name(&mut self, name: String) { self.metadata.name = Some(name); }
//! # }
//!
//! let mut chart = Chart::new("hello").namespace("demo");
//! chart.add("config", ConfigMap { data: [("greeting".into(), "hi".into())].into(), ..Default::default() });
//!
//! let mut app = App::new();
//! app.add(chart);
//! let manifests = app.synthesize()?;
//! assert_eq!(manifests[0].path.to_str(), Some("hello/config-map-hello-config.yaml"));
//! # Ok::<(), cdk8s_core::Error>(())
//! ```
//!
//! The repository's `README.md` and `docs/ARCHITECTURE.md` describe the
//! usage and the design.

#![warn(missing_docs)]

#[doc(hidden)]
#[path = "builder.rs"]
pub mod __builder;
#[doc(hidden)]
#[path = "finite.rs"]
pub mod __finite;
mod app;
mod chart;
mod graph;
#[cfg(feature = "include")]
mod include;
mod layout;
mod names;
mod object;
mod output;
mod paths;
mod resource;
mod transform;
mod yaml;

use std::fmt::Write as _;
use std::path::PathBuf;

pub use app::{App, Layout, Manifest, RenderedObject};
pub use chart::{Chart, Construct, Scope};
#[cfg(feature = "include")]
pub use include::{Document, Include, Kinds, LookupError, Manifests, Objects, untyped};
pub use layout::{LayoutEntry, OutputLayout, OutputPath};
pub use object::{ApiObject, Identity, ObjectInfo, ObjectRef};
pub use output::GENERATED_FILES_INDEX;
#[cfg(feature = "k8s-openapi")]
#[doc(hidden)]
pub use resource::k8s_openapi_bridge;
pub use resource::{Problem, Resource, Validate};

/// Used by [`untyped_resource!`]; not part of the API.
#[cfg(feature = "include")]
#[doc(hidden)]
pub mod __include {
    pub use serde;
    pub use serde_json;

    /// The `Debug` of an `untyped_resource!` type: identity and size only.
    pub fn debug_body(
        f: &mut std::fmt::Formatter<'_>,
        name: &str,
        api_version: &str,
        kind: &str,
        body: &serde_json::Map<String, serde_json::Value>,
    ) -> std::fmt::Result {
        let metadata = |key: &str| body.get("metadata").and_then(|m| m.get(key)).and_then(serde_json::Value::as_str);
        f.debug_struct(name)
            .field("api_version", &api_version)
            .field("kind", &kind)
            .field("namespace", &metadata("namespace"))
            .field("name", &metadata("name"))
            .field("keys", &body.len())
            .finish_non_exhaustive()
    }

    /// Sets `metadata.name`, creating `metadata` (or replacing a non-object).
    pub fn set_name(body: &mut serde_json::Map<String, serde_json::Value>, name: String) {
        let metadata = body.entry("metadata").or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if !metadata.is_object() {
            *metadata = serde_json::Value::Object(serde_json::Map::new());
        }
        if let serde_json::Value::Object(metadata) = metadata {
            metadata.insert("name".to_owned(), name.into());
        }
    }
}

/// What another crate cannot do with the types a later version may extend.
/// `tests/public_api.rs` has what it can do.
///
/// ```compile_fail,E0004
/// fn name(layout: cdk8s_core::Layout) -> &'static str {
///     use cdk8s_core::Layout;
///     match layout {
///         Layout::FilePerResource => "resource",
///         Layout::FilePerChart => "chart",
///         Layout::SingleFile => "single",
///     }
/// }
/// ```
///
/// ```compile_fail,E0639
/// let _ = cdk8s_core::Problem { path: String::new(), message: String::new() };
/// ```
///
/// ```compile_fail,E0639
/// let _ = cdk8s_core::Manifest { path: "a.yaml".into(), contents: String::new() };
/// ```
#[cfg(doctest)]
struct NonExhaustive;

/// Synthesis error.
///
/// Its `Debug` is its `Display`, one problem per line: a `main` that returns
/// the error prints its `Debug`. In 0.1.0, `{:?}` showed the variants and
/// their fields instead. To tell errors apart, match on the variants, not on
/// the text.
#[derive(thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The app is invalid. Contains every problem found.
    #[error("synthesis failed with {} problem(s):{}", .0.len(), list(.0))]
    Invalid(Vec<Problem>),
    /// An object could not be written as YAML, although [`App::render`]
    /// accepts it. The message is the emitter's, and does not name the
    /// object.
    ///
    /// One cause is known, in the app's values: an integer beyond 64 bits,
    /// which a [`serde_json::Value`] holds only when serde_json's
    /// `arbitrary_precision` feature is on, in any crate of the build. Write
    /// it as a string. Any other cause would be a bug of the emitter.
    #[error("YAML serialization failed: {0}")]
    Yaml(String),
    /// The output directory holds something the writer must not touch:
    /// a modified or unknown file in the way, a symbolic link, a corrupt
    /// index. Contains every problem found. Nothing was written.
    #[error("refusing to write the output directory, {} problem(s):{}", .0.len(), list(.0))]
    Output(Vec<Problem>),
    /// An I/O error. The output directory was left, or put back, as it was.
    #[error("{}: {source}", path.display())]
    Io {
        /// The file or directory the writer was working on.
        path: PathBuf,
        /// The operating system's error.
        #[source]
        source: std::io::Error,
    },
    /// An I/O error while writing, then while undoing the changes already
    /// made. Every file is complete, and the index identifies every file
    /// the writer touched: fix the cause and run `synth()` again.
    #[error(
        "{}: {source}; undoing the changes also failed ({}); fix the cause and run synth again to finish",
        path.display(),
        rollback.iter().map(|(p, e)| format!("{}: {e}", p.display())).collect::<Vec<_>>().join(", ")
    )]
    Incomplete {
        /// The file or directory the writer was working on.
        path: PathBuf,
        /// The operating system's error that stopped the write.
        #[source]
        source: std::io::Error,
        /// Each change that could not be undone: its path and the error.
        rollback: Vec<(PathBuf, std::io::Error)>,
    },
}

impl std::fmt::Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

fn list(problems: &[Problem]) -> String {
    problems.iter().fold(String::new(), |mut out, p| {
        let _ = write!(out, "\n  - {p}");
        out
    })
}
