//! Generates typed Rust resources for cdk8s-rs (`cdk8s-core`) from
//! Kubernetes CustomResourceDefinition YAML.
//!
//! Every served version becomes a module (`v1`, `v1beta1`…) containing:
//!
//! - the resource type, which implements `cdk8s_core::Resource`,
//! - one struct per nested object and one enum per string enum; nested
//!   objects declared identically in one CRD version are generated once, and
//!   their other names become type aliases,
//! - enum variants named by a deterministic rule that never depends on the
//!   order of the values, each value kept as written with `#[serde(rename)]`;
//!   values differing only in case all get a suffix (`audit` → `AuditLower`,
//!   `Audit` → `AuditTitle`),
//! - `cdk8s_core::Validate` impls enforcing numeric ranges, lengths and item
//!   counts from the schema.
//!
//! Rust names are derived from the CRD (`spec.names.kind`, version names,
//! property names) and are always ASCII identifiers; keywords become raw
//! identifiers (`r#type`). A CRD from which a name cannot be derived, such as
//! a kind starting with a digit, a non-ASCII property name, or two versions
//! giving the same module name, is refused with [`Error::Schema`]: properties
//! are never renamed, and their JSON names never change.
//!
//! The generated code depends on `cdk8s-core`, `k8s-openapi`, `serde` (with
//! its `derive` feature) and, for the fields without a precise schema,
//! `serde_json`. [Versions](#versions-and-regeneration) says which ones.
//!
//! ```
//! let crd = r#"
//! apiVersion: apiextensions.k8s.io/v1
//! kind: CustomResourceDefinition
//! metadata: { name: widgets.example.com }
//! spec:
//!   group: example.com
//!   names: { kind: Widget, plural: widgets }
//!   scope: Namespaced
//!   versions:
//!     - name: v1
//!       served: true
//!       storage: true
//!       schema:
//!         openAPIV3Schema:
//!           type: object
//!           properties:
//!             spec:
//!               type: object
//!               properties:
//!                 size: { type: integer, minimum: 1 }
//! "#;
//! let code = cdk8s_crdgen::generate("widgets.yaml", crd, &Default::default())?;
//! assert!(code.contains("pub struct Widget {"));
//! assert!(code.contains("pub size: Option<i64>,"));
//! # Ok::<(), cdk8s_crdgen::Error>(())
//! ```
//!
//! # Batches
//!
//! [`generate_batch`] generates many CRDs at once, in memory, as one
//! independent module per CRD:
//!
//! - each module has exactly the bytes [`generate`] gives for that CRD alone,
//!   so adding, removing or reordering other CRDs never changes it;
//! - each module's file is `<metadata.name>/mod.rs` (`_<metadata.name>/mod.rs`
//!   when the plural is a Windows device name such as `con`), and an index,
//!   `mod.rs`, declares them all;
//! - with [`BatchOptions::registry`], `kinds.rs` has a `register` function
//!   adding the root type of every served version to a `cdk8s_core::Kinds`
//!   (core feature `include`); it never adds the built-in kinds itself;
//! - a CRD that redefines a built-in kind, such as an `Ingress` of
//!   `networking.k8s.io`, gets a type of its own, which `register` adds with
//!   `Kinds::with`: combined with `Kinds::kubernetes()`, the kind is then
//!   registered twice, and using that `Kinds` is a problem until
//!   `Kinds::replace` chooses one of the two types;
//! - CRD identities are checked against the Kubernetes rules, and a
//!   duplicate CRD, two CRDs with one group and kind, or any other problem
//!   refuses the whole batch, with every problem reported.
//!
//! ```
//! use cdk8s_crdgen::{BatchOptions, Input, generate_batch};
//!
//! let crd = "
//! apiVersion: apiextensions.k8s.io/v1
//! kind: CustomResourceDefinition
//! metadata: { name: widgets.example.com }
//! spec:
//!   group: example.com
//!   names: { kind: Widget, plural: widgets }
//!   scope: Namespaced
//!   versions:
//!     - name: v1
//!       served: true
//!       storage: true
//!       schema: { openAPIV3Schema: { type: object } }
//! ";
//! let batch = generate_batch(&[Input::new("crds/widgets.yaml", crd)], &BatchOptions::new().registry(true))
//!     .map_err(|e| e.to_string())?;
//! let paths: Vec<&str> = batch.files().map(|f| f.path()).collect();
//! assert_eq!(paths, ["kinds.rs", "mod.rs", "widgets.example.com/mod.rs"]);
//! assert!(batch.index().contents().contains("pub mod widgets_example_com;"));
//! // Write each file under a directory, say `src/crds/`, then `mod crds;` and
//! // `Include::new(yaml, crds::kinds::register(Kinds::kubernetes()))`.
//! # Ok::<(), String>(())
//! ```
//!
//! [`output::plan`] compares a batch with the directory it is written to,
//! without writing anything: files missing or modified, stale entries, and
//! entries that are neither. [`output::Plan::apply`] then creates the
//! missing files and replaces the modified ones, never replacing anything
//! else, and refuses to write anything while the directory holds another
//! entry: it never removes one.
//!
//! # Versions and regeneration
//!
//! `cdk8s-crdgen`, `cdk8s-core` and `cdk8s-helm` share one version number. The
//! first line of a generated file names the version that wrote it, 0.x.y,
//! which is also the oldest `cdk8s-core` the file is meant for: it compiles
//! with `cdk8s-core` 0.x.z, for every z ≥ y. The crate that holds the file asks
//! for it with `cdk8s-core = "0.x.y"`, which accepts these versions and no
//! other.
//!
//! Beside its public `Resource`, `Validate` and `Problem` (and `Kinds`, for
//! `kinds.rs`), the file uses a hidden module of the core made for it,
//! `__builder`, which follows the same rule. `k8s-openapi` must be the minor
//! version that `cdk8s-core` depends on; the final program selects its
//! Kubernetes version.
//!
//! - **A patch release of `cdk8s-core`** needs no regeneration.
//! - **A new minor version** needs one: update the crates together, then
//!   regenerate with the `cdk8s-crdgen` of that version.
//! - **A new version of the generator, even a patch**, changes at least the
//!   first line of every file. A comparison with the committed files
//!   (`--check`, or a drift test) then reports them all as modified until they
//!   are regenerated, although they still compile.
//!
//! To update the generator: regenerate with the same CRD files and options,
//! raise the `cdk8s-core` requirement to the new version, review the diff, and
//! commit them together. In CI, run the exact version that wrote the committed
//! files, built with its own `Cargo.lock` (`cargo install --locked`): the
//! layout of the code also depends on the dependencies of the generator.

#![warn(missing_docs)]

mod batch;
mod crd;
mod emit;
// Used by the batch API only: `generate()` does not check identities.
mod identity;
mod ir;
mod layout;
pub mod output;
mod shapes;

pub use batch::{
    Batch, BatchError, BatchOptions, Diagnostic, DiagnosticKind, GeneratedFile, GeneratedModule, IdentifierRole, Input,
    JsonPath, Location, YamlProblem, generate_batch,
};
pub use identity::{Field as IdentityField, Rule as IdentityRule};
pub use ir::Reason as IdentifierReason;

use serde_json::Value;

use crate::crd::Crd;
use crate::ir::Shown;

/// The start of every file cdk8s-crdgen generates, followed by its version.
/// [`output`] recognises a stale generated file by it.
const GENERATED_BY: &str = "// @generated by cdk8s-crdgen ";

/// Generation options. A later version may add fields: start from the
/// default, and set the ones you need.
///
/// ```
/// let mut options = cdk8s_crdgen::Options::default();
/// options.include_unserved = true;
/// ```
///
/// A literal would stop compiling with the next field, so it is refused:
///
/// ```compile_fail,E0639
/// let options = cdk8s_crdgen::Options { include_unserved: true };
/// ```
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Options {
    /// Also generate versions marked `served: false`.
    pub include_unserved: bool,
}

/// Why [`generate`] failed.
///
/// Unlike the diagnostics of [`generate_batch`], these messages may quote
/// the input: the YAML parser's can cite a key, and serde's a value of the
/// CRD. None shows the lines of the input. A CRD is usually public; to
/// report on input that may not be, use [`generate_batch`], whose
/// [`Diagnostic`]s never quote it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The YAML does not parse. The parser's message, with the line and the
    /// column: it may cite a key, and never shows the lines of the input.
    #[error("invalid YAML: {0}")]
    Yaml(String),
    /// A document is not a CustomResourceDefinition the generator reads: its
    /// `kind` or `apiVersion` is wrong, or a field it reads is missing or of
    /// the wrong type.
    #[error("document {index}: {message}")]
    InvalidCrd {
        /// The position of the document in the YAML, from 0, empty
        /// documents included.
        index: usize,
        /// What is wrong; serde's message may quote the input.
        message: String,
    },
    /// The YAML holds no document.
    #[error("no CustomResourceDefinition found")]
    Empty,
    /// A Rust name cannot be derived from the CRD (a kind starting with a
    /// digit, a non-ASCII property name, two versions with one module
    /// name…), or one of its versions has no schema. The message names the
    /// place in the CRD.
    #[error("{0}")]
    Schema(String),
    /// The generated code does not parse: a bug of the generator. The
    /// message is the Rust parser's.
    #[error("internal error, generated code does not parse: {0}")]
    Codegen(String),
}

/// Why [`render`] failed, with the details [`generate_batch`] makes its
/// diagnostics of. [`Error`] has only the messages: neither type is ours to
/// promise.
enum RenderError {
    Schema(ir::IrError),
    Codegen(syn::Error),
}

impl From<ir::IrError> for RenderError {
    fn from(error: ir::IrError) -> Self {
        Self::Schema(error)
    }
}

impl From<syn::Error> for RenderError {
    fn from(error: syn::Error) -> Self {
        Self::Codegen(error)
    }
}

impl RenderError {
    fn into_public(self) -> Error {
        match self {
            Self::Schema(error) => Error::Schema(error.to_string()),
            Self::Codegen(error) => Error::Codegen(error.to_string()),
        }
    }
}

/// Generates Rust source for every CRD in `yaml` (one or more documents).
///
/// `source_name` only appears in the header comment; pass a stable,
/// relative name to keep the output reproducible.
pub fn generate(source_name: &str, yaml: &str, options: &Options) -> Result<String, Error> {
    let mut parser = serde_saphyr::Options::default();
    // The input may be a Secret given by mistake: its lines are not shown.
    parser.with_snippet = false;
    let docs: Vec<Value> =
        serde_saphyr::from_multiple_with_options(yaml, parser).map_err(|e| Error::Yaml(e.to_string()))?;
    let crds = docs
        .into_iter()
        .enumerate()
        .filter(|(_, doc)| !doc.is_null())
        .map(|(index, doc)| parse_crd(index, doc))
        .collect::<Result<Vec<_>, _>>()?;
    if crds.is_empty() {
        return Err(Error::Empty);
    }

    let (code, _) = render(source_name, &crds, options.include_unserved).map_err(RenderError::into_public)?;
    Ok(code)
}

/// The code for `crds`, with its header, and the modules it was emitted
/// from. `generate()` and each module of a batch are made by this function,
/// so the header names no option of one mode.
fn render(source_name: &str, crds: &[Crd], include_unserved: bool) -> Result<(String, Vec<ir::Module>), RenderError> {
    let modules = ir::build(crds, include_unserved)?;
    let body = emit::emit(&modules)?;
    let code = format!(
        "{GENERATED_BY}{} from {source_name}. DO NOT EDIT.\n// Regenerate it instead, with cdk8s-crdgen and the same CRD files and options.\n\n{body}",
        env!("CARGO_PKG_VERSION"),
    );
    Ok((code, modules))
}

fn parse_crd(index: usize, doc: Value) -> Result<Crd, Error> {
    let invalid = |message: String| Error::InvalidCrd { index, message };
    // The type first, as the batch API does: another object is not a CRD with
    // a missing field.
    let field = |name: &str| doc.get(name).and_then(Value::as_str);
    match field("kind") {
        Some("CustomResourceDefinition") => {}
        Some(kind) => {
            return Err(invalid(format!("expected a CustomResourceDefinition, found {}", type_name(kind))));
        }
        None => {
            return Err(invalid(
                "expected a CustomResourceDefinition: the document has no kind, or one that is not a string".to_owned(),
            ));
        }
    }
    // serde reports an apiVersion that is missing or not a string.
    if let Some(version) = field("apiVersion").filter(|version| *version != "apiextensions.k8s.io/v1") {
        return Err(invalid(format!("unsupported apiVersion {} (only apiextensions.k8s.io/v1)", type_name(version))));
    }
    let mut crd: Crd = serde_json::from_value(doc).map_err(|e| invalid(e.to_string()))?;
    crd.document = index;
    Ok(crd)
}

/// A `kind` or an `apiVersion` of the input, for an error: as it is when it
/// looks like one, or else as [`Shown`] gives it.
fn type_name(name: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '/');
    if (1..=64).contains(&name.len()) && name.chars().all(plain) { name.to_owned() } else { Shown(name).to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No CRD is known to reach it, so the error is made by hand.
    #[test]
    fn a_codegen_error_keeps_the_message_of_the_parser() {
        let parser = syn::parse_str::<syn::Ident>("1x").unwrap_err();
        let message = parser.to_string();
        assert!(!message.is_empty());
        let error = RenderError::from(parser).into_public();
        assert_eq!(error.to_string(), format!("internal error, generated code does not parse: {message}"));
        assert!(matches!(error, Error::Codegen(kept) if kept == message));
    }
}
