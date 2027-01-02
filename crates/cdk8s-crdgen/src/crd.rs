//! Minimal serde model of `apiextensions.k8s.io/v1` CustomResourceDefinitions.
//!
//! Only the fields that matter for code generation are modelled; everything
//! else (printer columns, list-type hints…) is ignored.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Crd {
    /// Required, like `kind`. Their values are checked before, by `parse_crd`
    /// and by the batch API.
    #[allow(dead_code)]
    pub api_version: String,
    #[allow(dead_code)]
    pub kind: String,
    /// Only `metadata.name` is read, by the identity checks of the batch API
    /// (G4.2); any value is accepted here, so `generate()` is not affected.
    #[serde(default)]
    #[allow(dead_code)]
    pub metadata: Value,
    pub spec: CrdSpec,
    /// The position of the CRD among the documents of its input, for errors.
    #[serde(skip)]
    pub document: usize,
}

#[derive(Debug, Deserialize)]
pub struct CrdSpec {
    pub group: String,
    pub names: CrdNames,
    pub scope: String,
    pub versions: Vec<CrdVersion>,
}

#[derive(Debug, Deserialize)]
pub struct CrdNames {
    pub kind: String,
    /// Read by the identity checks only, like `Crd::metadata`.
    #[serde(default)]
    #[allow(dead_code)]
    pub plural: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrdVersion {
    pub name: String,
    pub served: bool,
    #[serde(default)]
    pub deprecated: bool,
    pub deprecation_warning: Option<String>,
    pub schema: Option<CrdValidation>,
}

#[derive(Debug, Deserialize)]
pub struct CrdValidation {
    #[serde(rename = "openAPIV3Schema")]
    pub open_api_v3_schema: Schema,
}

/// A structural OpenAPI v3 schema node.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schema {
    #[serde(rename = "type")]
    pub ty: Option<String>,
    pub format: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub properties: BTreeMap<String, Schema>,
    #[serde(default)]
    pub required: Vec<String>,
    pub items: Option<Box<Schema>>,
    pub additional_properties: Option<AdditionalProperties>,
    #[serde(rename = "enum")]
    pub enum_values: Option<Vec<Value>>,
    pub default: Option<Value>,
    #[serde(default)]
    pub nullable: bool,

    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    #[serde(default)]
    pub exclusive_minimum: bool,
    #[serde(default)]
    pub exclusive_maximum: bool,
    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    pub min_items: Option<u64>,
    pub max_items: Option<u64>,
    pub min_properties: Option<u64>,
    pub max_properties: Option<u64>,
    pub pattern: Option<String>,

    #[serde(rename = "x-kubernetes-preserve-unknown-fields", default)]
    pub preserve_unknown_fields: bool,
    #[serde(rename = "x-kubernetes-int-or-string", default)]
    pub int_or_string: bool,
    #[serde(rename = "x-kubernetes-embedded-resource", default)]
    pub embedded_resource: bool,
    #[serde(rename = "x-kubernetes-validations", default)]
    pub validations: Vec<CelRule>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum AdditionalProperties {
    /// `true` and `false` are treated alike: without properties, such an
    /// object becomes a free-form map.
    Allowed(#[allow(dead_code)] bool),
    Schema(Box<Schema>),
}

/// An `x-kubernetes-validations` entry (documented, not enforced).
#[derive(Clone, Debug, Deserialize)]
pub struct CelRule {
    pub rule: String,
    pub message: Option<String>,
}
