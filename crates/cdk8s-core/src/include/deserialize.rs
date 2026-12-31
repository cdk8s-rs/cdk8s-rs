//! Deserializing an imported document into its Rust type, with an error
//! that is structured rather than a sentence.
//!
//! `serde_json::Value` deserializes with `serde_json::Error`, which turns
//! serde's structured error calls into a sentence quoting the refused value
//! (`invalid type: string "…", expected i32`) and exposes only the category
//! `Data`. This deserializer behaves as `serde_json::Value`'s does, but its
//! error type receives serde's calls themselves (`invalid_type`,
//! `missing_field`…) and keeps only what may be shown:
//! - the kind of what was found (`a string`), never its value;
//! - the name of a missing or duplicate field, which serde passes as
//!   `&'static str`: a name compiled into the Rust type, never read from
//!   the document;
//! - the JSON path where it happened, made of the type's own field and
//!   variant names (the `&'static str` lists it passes to
//!   `deserialize_struct` and `deserialize_enum`) and of indices. A key of
//!   the document that is not such a name, a map's key or an unknown field,
//!   is shown as `[…]`: it may come from the values.
//!
//! Messages a type builds itself (`custom`, e.g. invalid base64) are
//! dropped for a fixed sentence: they may quote data.

use std::fmt;

use serde::de::{
    self, DeserializeSeed, Deserializer, EnumAccess, Expected, IntoDeserializer, MapAccess, SeqAccess, Unexpected,
    VariantAccess, Visitor,
};
use serde::forward_to_deserialize_any;
use serde_json::Value;

use crate::paths::{display, push_key};

/// Why a document does not deserialize, and where.
#[derive(Debug)]
pub(crate) struct Failure {
    /// Path segments, innermost first: they are added as the error goes up.
    segments: Vec<Segment>,
    what: What,
}

/// One step of a path. A name is shown only when the type supplied it, as
/// `&'static str` in the field or variant list it passed to the
/// deserializer: a key of the document that is not such a name (a map's
/// key, an unknown field or variant) is never shown.
#[derive(Debug)]
enum Segment {
    Name(&'static str),
    Index(usize),
    Hidden,
}

/// The segment for `key`: the type's own name for it, or hidden.
fn segment(names: &'static [&'static str], key: &str) -> Segment {
    names.iter().find(|name| **name == key).map_or(Segment::Hidden, |name| Segment::Name(name))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum What {
    /// `found` is the kind of the value, never the value.
    WrongType {
        found: &'static str,
    },
    InvalidValue {
        found: &'static str,
    },
    InvalidLength {
        length: usize,
    },
    UnknownVariant,
    UnknownField,
    MissingField(&'static str),
    DuplicateField(&'static str),
    /// A message the type wrote itself: not shown.
    Other,
}

impl Failure {
    fn new(what: What) -> Self {
        Self { segments: Vec::new(), what }
    }

    fn at(mut self, segment: Segment) -> Self {
        self.segments.push(segment);
        self
    }

    /// The JSON path, `spec.template.spec.containers[0]`, written as the
    /// round-trip problems write theirs, with `[…]` for a hidden key:
    /// `data[…]`.
    pub(crate) fn path(&self) -> String {
        let mut path = String::new();
        for segment in self.segments.iter().rev() {
            match segment {
                Segment::Name(name) => push_key(&mut path, name),
                Segment::Index(i) => path.push_str(&format!("[{i}]")),
                Segment::Hidden => path.push_str("[…]"),
            }
        }
        if path.is_empty() { path } else { display(&path).to_owned() }
    }
}

/// The kind of an unexpected value, from a closed list: never its payload.
fn kind(unexpected: &Unexpected<'_>) -> &'static str {
    match unexpected {
        Unexpected::Bool(_) => "a boolean",
        Unexpected::Unsigned(_) | Unexpected::Signed(_) | Unexpected::Float(_) => "a number",
        Unexpected::Char(_) | Unexpected::Str(_) => "a string",
        Unexpected::Bytes(_) => "bytes",
        Unexpected::Unit | Unexpected::Option => "null",
        Unexpected::NewtypeStruct | Unexpected::NewtypeVariant => "a value",
        Unexpected::Seq | Unexpected::TupleVariant => "a sequence",
        Unexpected::Map | Unexpected::StructVariant => "a mapping",
        Unexpected::Enum | Unexpected::UnitVariant => "a variant",
        Unexpected::Other(_) => "something else",
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path();
        let at = if path.is_empty() { String::new() } else { format!("{path}: ") };
        match &self.what {
            What::WrongType { found } => write!(f, "{at}{found} where its type expects something else"),
            What::InvalidValue { found } => write!(f, "{at}{found} its type does not accept"),
            What::InvalidLength { length } => write!(f, "{at}{length} items, a number its type does not accept"),
            What::UnknownVariant => write!(f, "{at}a variant its type does not know"),
            What::UnknownField => write!(f, "{at}a field its type does not know"),
            What::MissingField(field) => write!(f, "{at}the required field {field:?} is missing"),
            What::DuplicateField(field) => write!(f, "{at}the field {field:?} is set twice"),
            What::Other => write!(f, "{at}a value its type does not accept"),
        }
    }
}

impl std::error::Error for Failure {}

impl de::Error for Failure {
    fn custom<T: fmt::Display>(_message: T) -> Self {
        Self::new(What::Other)
    }

    fn invalid_type(unexpected: Unexpected<'_>, _expected: &dyn Expected) -> Self {
        Self::new(What::WrongType { found: kind(&unexpected) })
    }

    fn invalid_value(unexpected: Unexpected<'_>, _expected: &dyn Expected) -> Self {
        Self::new(What::InvalidValue { found: kind(&unexpected) })
    }

    fn invalid_length(length: usize, _expected: &dyn Expected) -> Self {
        Self::new(What::InvalidLength { length })
    }

    fn unknown_variant(_variant: &str, _expected: &'static [&'static str]) -> Self {
        Self::new(What::UnknownVariant)
    }

    fn unknown_field(_field: &str, _expected: &'static [&'static str]) -> Self {
        Self::new(What::UnknownField)
    }

    /// `field` is `&'static str`: a name compiled into the type.
    fn missing_field(field: &'static str) -> Self {
        Self::new(What::MissingField(field))
    }

    fn duplicate_field(field: &'static str) -> Self {
        Self::new(What::DuplicateField(field))
    }
}

/// `T` read from `value`, as `T::deserialize(value)` reads it.
pub(crate) fn from_value<'de, T: de::Deserialize<'de>>(value: &'de Value) -> Result<T, Failure> {
    T::deserialize(Document(value))
}

/// A deserializer over a borrowed `Value`, visiting as `serde_json::Value`
/// does: unsigned, signed or float numbers; `null` as unit or `None`; a
/// string or a one-key mapping as an enum.
struct Document<'de>(&'de Value);

impl Document<'_> {
    fn unexpected(&self) -> Unexpected<'_> {
        match self.0 {
            Value::Null => Unexpected::Unit,
            Value::Bool(b) => Unexpected::Bool(*b),
            Value::Number(_) => Unexpected::Other("number"),
            Value::String(s) => Unexpected::Str(s),
            Value::Array(_) => Unexpected::Seq,
            Value::Object(_) => Unexpected::Map,
        }
    }
}

impl<'de> Deserializer<'de> for Document<'de> {
    type Error = Failure;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Failure> {
        match self.0 {
            Value::Null => visitor.visit_unit(),
            Value::Bool(b) => visitor.visit_bool(*b),
            Value::Number(n) => {
                if let Some(u) = n.as_u64() {
                    visitor.visit_u64(u)
                } else if let Some(i) = n.as_i64() {
                    visitor.visit_i64(i)
                } else {
                    visitor.visit_f64(n.as_f64().unwrap_or(f64::NAN))
                }
            }
            Value::String(s) => visitor.visit_borrowed_str(s),
            Value::Array(items) => {
                let mut seq = Seq { items: items.iter(), index: 0 };
                let value = visitor.visit_seq(&mut seq)?;
                if seq.items.len() == 0 {
                    Ok(value)
                } else {
                    Err(de::Error::invalid_length(items.len(), &"fewer elements in array"))
                }
            }
            Value::Object(map) => visit_object(map, &[], visitor),
        }
    }

    /// As `deserialize_any`, with the type's field names, so that a path
    /// shows them.
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Failure> {
        match self.0 {
            Value::Object(map) => visit_object(map, fields, visitor),
            _ => self.deserialize_any(visitor),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Failure> {
        match self.0 {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Failure> {
        match self.0 {
            Value::String(s) => visitor.visit_enum(IntoDeserializer::<Failure>::into_deserializer(s.as_str())),
            Value::Object(map) => {
                let mut entries = map.iter();
                match (entries.next(), entries.next()) {
                    (Some((variant, value)), None) => visitor.visit_enum(Variant { variant, value, variants }),
                    _ => Err(de::Error::invalid_value(Unexpected::Map, &"map with a single key")),
                }
            }
            _ => Err(de::Error::invalid_type(self.unexpected(), &"string or map")),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, visitor: V) -> Result<V::Value, Failure> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Failure> {
        visitor.visit_unit()
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit unit_struct seq
        tuple tuple_struct map identifier
    }
}

struct Seq<'de> {
    items: std::slice::Iter<'de, Value>,
    index: usize,
}

impl<'de> SeqAccess<'de> for Seq<'de> {
    type Error = Failure;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, Failure> {
        let Some(item) = self.items.next() else { return Ok(None) };
        let index = self.index;
        self.index += 1;
        seed.deserialize(Document(item)).map(Some).map_err(|e| e.at(Segment::Index(index)))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.items.len())
    }
}

/// Visits a mapping; `names` are the type's field names (none for a map).
fn visit_object<'de, V: Visitor<'de>>(
    map: &'de serde_json::Map<String, Value>,
    names: &'static [&'static str],
    visitor: V,
) -> Result<V::Value, Failure> {
    let mut access = Entries { entries: map.iter(), value: None, names };
    let value = visitor.visit_map(&mut access)?;
    if access.entries.len() == 0 {
        Ok(value)
    } else {
        Err(de::Error::invalid_length(map.len(), &"fewer elements in map"))
    }
}

struct Entries<'de> {
    entries: serde_json::map::Iter<'de>,
    value: Option<(&'de String, &'de Value)>,
    names: &'static [&'static str],
}

impl<'de> MapAccess<'de> for Entries<'de> {
    type Error = Failure;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Failure> {
        let Some((key, value)) = self.entries.next() else { return Ok(None) };
        self.value = Some((key, value));
        let key_deserializer: de::value::BorrowedStrDeserializer<'de, Failure> =
            de::value::BorrowedStrDeserializer::new(key);
        seed.deserialize(key_deserializer).map(Some).map_err(|e| e.at(segment(self.names, key)))
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Failure> {
        let (key, value) = self.value.take().ok_or_else(|| de::Error::custom("value before key"))?;
        seed.deserialize(Document(value)).map_err(|e| e.at(segment(self.names, key)))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.entries.len())
    }
}

/// An enum written as `{variant: value}`.
struct Variant<'de> {
    variant: &'de String,
    value: &'de Value,
    variants: &'static [&'static str],
}

impl<'de> EnumAccess<'de> for Variant<'de> {
    type Error = Failure;
    type Variant = VariantValue<'de>;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, VariantValue<'de>), Failure> {
        let name: de::value::BorrowedStrDeserializer<'de, Failure> =
            de::value::BorrowedStrDeserializer::new(self.variant);
        let variant = seed.deserialize(name)?;
        Ok((variant, VariantValue { segment: segment(self.variants, self.variant), value: self.value }))
    }
}

struct VariantValue<'de> {
    segment: Segment,
    value: &'de Value,
}

impl<'de> VariantAccess<'de> for VariantValue<'de> {
    type Error = Failure;

    fn unit_variant(self) -> Result<(), Failure> {
        de::Deserialize::deserialize(Document(self.value)).map_err(|e: Failure| e.at(self.segment))
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Failure> {
        seed.deserialize(Document(self.value)).map_err(|e| e.at(self.segment))
    }

    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value, Failure> {
        Document(self.value).deserialize_any(visitor).map_err(|e| e.at(self.segment))
    }

    fn struct_variant<V: Visitor<'de>>(self, fields: &'static [&'static str], visitor: V) -> Result<V::Value, Failure> {
        Document(self.value).deserialize_struct("", fields, visitor).map_err(|e| e.at(self.segment))
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(deny_unknown_fields)]
    struct Spec {
        replicas: Option<i32>,
        name: String,
        mode: Option<Mode>,
        ports: Option<Vec<u16>>,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    enum Mode {
        Fast,
        Slow { factor: u8 },
    }

    fn failure(value: Value) -> (String, What) {
        let failure = from_value::<Spec>(&value).unwrap_err();
        (failure.to_string(), failure.what)
    }

    #[test]
    fn values_read_as_serde_json_reads_them() {
        let value = json!({"replicas": -2, "name": "x", "mode": {"Slow": {"factor": 3}}, "ports": [80, 443]});
        assert_eq!(from_value::<Spec>(&value).unwrap(), serde_json::from_value::<Spec>(value.clone()).unwrap());
        let value = json!({"name": "x", "mode": "Fast", "replicas": null});
        assert_eq!(from_value::<Spec>(&value).unwrap(), serde_json::from_value::<Spec>(value.clone()).unwrap());
    }

    #[test]
    fn failures_are_structured_and_never_quote_a_value() {
        assert_eq!(
            failure(json!({"name": "x", "replicas": "SECRET"})),
            ("replicas: a string where its type expects something else".into(), What::WrongType { found: "a string" })
        );
        assert_eq!(failure(json!({})).1, What::MissingField("name"));
        assert_eq!(failure(json!({})).0, "the required field \"name\" is missing");
        assert_eq!(failure(json!({"name": "x", "SECRET": 1})).1, What::UnknownField);
        assert_eq!(failure(json!({"name": "x", "mode": "SECRET"})).0, "mode: a variant its type does not know");
        assert_eq!(
            failure(json!({"name": "x", "ports": [80, 70000]})).0,
            "ports[1]: a number its type does not accept"
        );
        assert_eq!(
            failure(json!({"name": "x", "mode": {"Slow": {"factor": "SECRET"}}})).0,
            "mode.Slow.factor: a string where its type expects something else"
        );
        assert_eq!(
            failure(json!({"name": "x", "mode": {"A": 1, "B": 2}})).0,
            "mode: a mapping its type does not accept"
        );
        for value in [
            json!({"name": "x", "replicas": "SECRET"}),
            json!({"name": "x", "mode": "SECRET"}),
            json!({"name": "x", "mode": {"Slow": {"factor": "SECRET"}}}),
            json!({"name": 7}),
        ] {
            let (message, _) = failure(value);
            assert!(!message.contains("SECRET") && !message.contains('7'), "{message}");
        }
    }

    #[test]
    fn a_missing_field_name_comes_from_the_type() {
        #[derive(Debug, Deserialize)]
        #[allow(dead_code)]
        struct Loose {
            name: String,
        }
        // The document's misspelt key is not what is named: the name is the
        // `&'static str` serde passes, compiled into `Loose`.
        let failure = from_value::<Loose>(&json!({"nmae": "x"})).unwrap_err();
        assert_eq!(failure.what, What::MissingField("name"));
        assert_eq!(failure.to_string(), "the required field \"name\" is missing");
        // An unknown key is a key of the document, not a name of the type:
        // hidden.
        assert_eq!(failure_path(json!({"name": "x", "SECRET": 1})), "[…]");
    }

    fn failure_path(value: Value) -> String {
        from_value::<Spec>(&value).unwrap_err().path()
    }

    #[test]
    fn paths_show_only_the_type_s_names_and_indices() {
        #[derive(Debug, Deserialize)]
        #[allow(dead_code)]
        struct Labelled {
            labels: std::collections::BTreeMap<String, u8>,
            items: Vec<std::collections::BTreeMap<String, u8>>,
            mode: Option<Mode>,
        }
        let path = |value: Value| from_value::<Labelled>(&value).unwrap_err().to_string();
        // A map's key comes from the document: hidden; field names stay.
        assert_eq!(
            path(json!({"labels": {"SECRET-KEY": "x"}, "items": []})),
            "labels[…]: a string where its type expects something else"
        );
        assert_eq!(
            path(json!({"labels": {}, "items": [{}, {"SECRET-KEY": -1}]})),
            "items[1][…]: a number its type does not accept"
        );
        // A known variant is the type's name; its fields too.
        assert_eq!(
            path(json!({"labels": {}, "items": [], "mode": {"Slow": {"factor": "SECRET"}}})),
            "mode.Slow.factor: a string where its type expects something else"
        );
        // An unknown variant or field, written in the document: no name.
        assert_eq!(
            path(json!({"labels": {}, "items": [], "mode": {"SECRET-VARIANT": {}}})),
            "mode: a variant its type does not know"
        );
        let root = from_value::<std::collections::BTreeMap<String, u8>>(&json!({"SECRET-KEY": "x"})).unwrap_err();
        assert_eq!(root.to_string(), "[…]: a string where its type expects something else");
        for value in [
            json!({"labels": {"SECRET-KEY": "SECRET"}, "items": []}),
            json!({"labels": {}, "items": [{"SECRET-KEY": "SECRET"}]}),
            json!({"labels": {}, "items": [], "mode": {"SECRET-VARIANT": {}}}),
            json!({"labels": {}, "items": [], "mode": "SECRET-VARIANT"}),
        ] {
            let message = path(value);
            assert!(!message.contains("SECRET"), "{message}");
        }
    }

    #[test]
    fn a_custom_message_is_never_shown() {
        #[derive(Debug)]
        struct Picky;
        impl<'de> Deserialize<'de> for Picky {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                Err(de::Error::custom(format!("bad value {s}")))
            }
        }
        let failure = from_value::<Picky>(&json!("SECRET")).unwrap_err();
        assert_eq!(failure.to_string(), "a value its type does not accept");
    }
}

/// The same objects as `serde_json` reads them, on real chart output.
#[cfg(all(test, feature = "k8s-openapi"))]
mod equivalence {
    use k8s_openapi::api::{apps, core, networking, policy, rbac};
    use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1 as crd;
    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use serde_json::Value;

    use super::from_value;
    use crate::include::parse::parse;

    fn same<T: DeserializeOwned + Serialize>(value: &Value) {
        let ours: T = from_value(value).unwrap_or_else(|e| panic!("ours: {e}"));
        let theirs: T = serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("serde_json: {e}"));
        assert_eq!(serde_json::to_value(ours).unwrap(), serde_json::to_value(theirs).unwrap());
    }

    /// Checks every document of a known kind; returns how many were checked.
    fn check(yaml: &str) -> usize {
        let mut checked = 0;
        for document in parse(yaml).unwrap_or_else(|p| panic!("{p:?}")) {
            let kind = document.value.get("kind").and_then(Value::as_str).unwrap_or_default().to_owned();
            let value = &document.value;
            match kind.as_str() {
                "ClusterRole" => same::<rbac::v1::ClusterRole>(value),
                "ClusterRoleBinding" => same::<rbac::v1::ClusterRoleBinding>(value),
                "Role" => same::<rbac::v1::Role>(value),
                "RoleBinding" => same::<rbac::v1::RoleBinding>(value),
                "ConfigMap" => same::<core::v1::ConfigMap>(value),
                "Secret" => same::<core::v1::Secret>(value),
                "Service" => same::<core::v1::Service>(value),
                "ServiceAccount" => same::<core::v1::ServiceAccount>(value),
                "Namespace" => same::<core::v1::Namespace>(value),
                "PersistentVolumeClaim" => same::<core::v1::PersistentVolumeClaim>(value),
                "DaemonSet" => same::<apps::v1::DaemonSet>(value),
                "Deployment" => same::<apps::v1::Deployment>(value),
                "StatefulSet" => same::<apps::v1::StatefulSet>(value),
                "Ingress" => same::<networking::v1::Ingress>(value),
                "NetworkPolicy" => same::<networking::v1::NetworkPolicy>(value),
                "PodDisruptionBudget" => same::<policy::v1::PodDisruptionBudget>(value),
                "CustomResourceDefinition" => same::<crd::CustomResourceDefinition>(value),
                _ => continue,
            }
            checked += 1;
        }
        checked
    }

    #[test]
    fn real_renders_deserialize_as_serde_json_does() {
        let yaml =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/yaml-compat/renders.yaml"))
                .unwrap();
        assert_eq!(check(&yaml), 26);
    }

    /// `CDK8S_YAML_CORPUS`: see `compat_tests`.
    #[test]
    #[ignore = "needs CDK8S_YAML_CORPUS"]
    fn the_corpus_deserializes_as_serde_json_does() {
        let dir = std::env::var("CDK8S_YAML_CORPUS").expect("CDK8S_YAML_CORPUS");
        let mut checked = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "yaml") {
                checked += check(&std::fs::read_to_string(&path).unwrap());
            }
        }
        println!("{checked} documents deserialize as serde_json does");
        assert!(checked > 0);
    }
}
