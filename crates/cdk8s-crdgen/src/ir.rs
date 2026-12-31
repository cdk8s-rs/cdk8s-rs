//! Translation of CRD schemas into a small intermediate representation that
//! the emitter turns into Rust code.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

use heck::{ToSnakeCase, ToUpperCamelCase};
use serde_json::Value;

use crate::crd::{AdditionalProperties, Crd, CrdVersion, Schema};

/// Type names imported into every generated module. Generated types never
/// use them, so imports cannot be shadowed.
pub const RESERVED_TYPE_NAMES: &[&str] = &[
    "BTreeMap",
    "Deserialize",
    "IntOrString",
    "IsSet",
    "IsUnset",
    "ObjectMeta",
    "Option",
    "Problem",
    "Resource",
    "Serialize",
    "Set",
    "String",
    "Unset",
    "Validate",
    "Value",
    "Vec",
];

/// One Rust module per API version (`v1`, `v1alpha1`…).
#[derive(Debug)]
pub struct Module {
    pub name: String,
    pub items: Vec<Item>,
}

#[derive(Debug)]
pub enum Item {
    Root(Root),
    Struct(Struct),
    Enum(Enum),
    /// `pub type <name> = <target>;`: a type whose shape is shared (E4).
    Alias(Alias),
}

/// A name kept for a type that is generated once under another name.
#[derive(Debug)]
pub struct Alias {
    pub name: String,
    pub target: String,
    pub doc: String,
}

/// The custom resource itself.
#[derive(Debug)]
pub struct Root {
    pub name: String,
    pub doc: Option<String>,
    pub api_version: String,
    pub kind: String,
    pub namespaced: bool,
    pub deprecated: Option<String>,
    /// Top-level fields other than `apiVersion`, `kind`, `metadata` and `status`.
    pub fields: Vec<Field>,
}

#[derive(Debug)]
pub struct Struct {
    pub name: String,
    pub doc: Option<String>,
    pub fields: Vec<Field>,
    /// `x-kubernetes-preserve-unknown-fields` next to known properties.
    pub extra_fields: bool,
    /// Whether any field (transitively) has a runtime-checkable constraint.
    pub needs_validation: bool,
}

#[derive(Debug)]
pub struct Enum {
    pub name: String,
    pub doc: String,
    pub variants: Vec<Variant>,
    /// The schema's default, if it declares one. Only then does the enum
    /// implement `Default`.
    pub default: Option<usize>,
}

#[derive(Debug)]
pub struct Variant {
    pub ident: String,
    pub value: String,
}

#[derive(Debug)]
pub struct Field {
    pub json: String,
    /// Rust identifier, possibly raw (`r#type`).
    pub ident: String,
    pub ty: Ty,
    /// The user must provide a value: listed in `required`, not nullable,
    /// and without a schema default. Every other field is `Option`.
    pub required: bool,
    pub doc: Option<String>,
}

#[derive(Debug)]
pub struct Ty {
    pub kind: TyKind,
    pub checks: Checks,
}

#[derive(Debug)]
pub enum TyKind {
    String,
    I32,
    I64,
    F64,
    Bool,
    IntOrString,
    Json,
    Struct(String),
    Enum(String),
    List(Box<Ty>),
    Map(Box<Ty>),
}

/// Constraints checked at runtime by the generated `Validate` impls. Only
/// constraints meaningful for the type are kept.
#[derive(Debug, Default)]
pub struct Checks {
    /// `(bound, exclusive)`
    pub minimum: Option<(f64, bool)>,
    pub maximum: Option<(f64, bool)>,
    /// String length, item count or entry count depending on the type.
    pub min_len: Option<u64>,
    pub max_len: Option<u64>,
}

impl Checks {
    fn is_empty(&self) -> bool {
        self.minimum.is_none() && self.maximum.is_none() && self.min_len.is_none() && self.max_len.is_none()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum IrError {
    #[error("{kind} {version}: version has no openAPIV3Schema")]
    MissingSchema { kind: String, version: String },
    /// A Rust name derived from the CRD is not a usable identifier. The CRD is
    /// refused: nothing is renamed to make it fit.
    #[error("document {document}: {}", IdentifierProblem { version, origin, reason: *reason })]
    Identifier { document: usize, version: String, origin: Origin, reason: Reason },
    /// Two version names give the same module name (`v1-beta`, `v1--beta`).
    #[error(
        "document {document}: versions {} and {} both give the Rust module name `{module}`",
        Shown(first),
        Shown(second)
    )]
    ModuleCollision { document: usize, first: String, second: String, module: String },
}

/// Where a refused Rust name comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// `spec.versions[].name`, as a module name.
    Version,
    /// `spec.names.kind`, as the name of the resource type.
    Kind(String),
    /// The schema at this JSON path, as the name of its struct or enum.
    Type(String),
    /// The property at this JSON path, as a field name.
    Field(String),
    /// A value of the string enum at this JSON path, as a variant name.
    Variant(String),
}

/// Why a name derived from the CRD cannot be a Rust identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason {
    /// Nothing is left to name it.
    Empty,
    /// It has a character outside ASCII.
    NotAscii,
    /// It starts with a digit.
    StartsWithDigit,
    /// It has a character a Rust identifier cannot hold.
    NotAnIdentifier,
    /// `_`, `self`, `Self`, `super` or `crate`, which cannot be raw
    /// identifiers, or a keyword where a raw identifier is not used.
    Reserved,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Reason::Empty => "the name would be empty",
            Reason::NotAscii => "the name would not be ASCII (only ASCII identifiers are generated)",
            Reason::StartsWithDigit => "the name would start with a digit",
            Reason::NotAnIdentifier => "the name would contain a character not allowed in an identifier",
            Reason::Reserved => "the name would be a reserved word",
        })
    }
}

struct IdentifierProblem<'a> {
    version: &'a str,
    origin: &'a Origin,
    reason: Reason,
}

impl fmt::Display for IdentifierProblem<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (version, reason) = (Shown(self.version), self.reason);
        match self.origin {
            Origin::Version => write!(f, "version {version} cannot be a Rust module name: {reason}"),
            Origin::Kind(kind) => {
                write!(f, "version {version}: kind {} cannot be a Rust type name: {reason}", Shown(kind))
            }
            Origin::Type(path) => {
                write!(f, "version {version}: the schema at {} cannot get a Rust type name: {reason}", Shown(path))
            }
            Origin::Field(path) => {
                write!(f, "version {version}: the property {} cannot get a Rust field name: {reason}", Shown(path))
            }
            Origin::Variant(path) => write!(
                f,
                "version {version}: a value of the enum at {} cannot get a Rust variant name: {reason}",
                Shown(path)
            ),
        }
    }
}

/// A name or JSON path from the CRD, as errors show it: quoted and escaped,
/// or only its size when it is longer than 64 bytes.
pub(crate) struct Shown<'a>(pub(crate) &'a str);

impl fmt::Display for Shown<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.len() <= 64 {
            write!(f, "\"{}\"", self.0.escape_debug())
        } else {
            write!(f, "<{} bytes>", self.0.len())
        }
    }
}

/// The one check every Rust identifier derived from a CRD goes through
/// before it reaches `proc_macro2`, `syn` or `quote`, which panic on, or
/// reject, invalid identifiers.
///
/// Only ASCII identifiers are generated: rustc lints non-ASCII ones
/// (`uncommon_codepoints`, `confusable_idents`, `mixed_script_confusables`)
/// depending on the rest of the crate, and names that are equal after NFC
/// normalization are the same identifier. A keyword becomes a raw identifier
/// (`r#type`) when `raw` is true, and is refused otherwise.
pub fn identifier(name: &str, raw: bool) -> Result<String, Reason> {
    let first = name.chars().next().ok_or(Reason::Empty)?;
    if !name.is_ascii() {
        return Err(Reason::NotAscii);
    }
    if first.is_ascii_digit() {
        return Err(Reason::StartsWithDigit);
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(Reason::NotAnIdentifier);
    }
    if matches!(name, "_" | "self" | "Self" | "super" | "crate") {
        return Err(Reason::Reserved);
    }
    match KEYWORDS.contains(&name) {
        true if raw => Ok(format!("r#{name}")),
        true => Err(Reason::Reserved),
        false => Ok(name.to_owned()),
    }
}

/// Builds modules for every CRD, grouping types by version name.
pub fn build(crds: &[Crd], include_unserved: bool) -> Result<Vec<Module>, IrError> {
    let mut by_version: BTreeMap<&str, Vec<(&Crd, &CrdVersion)>> = BTreeMap::new();
    for crd in crds {
        for version in crd.spec.versions.iter().filter(|v| v.served || include_unserved) {
            by_version.entry(&version.name).or_default().push((crd, version));
        }
    }

    // Every module name is checked before anything is built.
    let mut names: BTreeMap<String, &str> = BTreeMap::new();
    let mut modules = Vec::new();
    for (version, crds) in &by_version {
        let document = crds.iter().map(|(crd, _)| crd.document).min().unwrap_or_default();
        let name = module_name(version).map_err(|reason| IrError::Identifier {
            document,
            version: (*version).to_owned(),
            origin: Origin::Version,
            reason,
        })?;
        if let Some(first) = names.insert(name.clone(), version) {
            return Err(IrError::ModuleCollision {
                document,
                first: first.to_owned(),
                second: (*version).to_owned(),
                module: name,
            });
        }
        modules.push(name);
    }

    by_version
        .into_iter()
        .zip(modules)
        .map(|((_, mut crds), name)| {
            // Names (and their suffixes) must not depend on the order of the input files.
            crds.sort_by(|(a, _), (b, _)| {
                (&a.spec.group, &a.spec.names.kind).cmp(&(&b.spec.group, &b.spec.names.kind))
            });
            let mut builder = Builder::default();
            for (crd, v) in crds {
                builder.root(crd, v)?;
            }
            let roots = std::mem::take(&mut builder.roots);
            let mut items = builder.finish();
            for range in roots {
                crate::shapes::share(&mut items[range]);
            }
            Ok(Module { name, items })
        })
        .collect()
}

/// `v1beta1` → `v1beta1`, `1` → `v_1`, `type` → `r#type`.
fn module_name(version: &str) -> Result<String, Reason> {
    let name = version.to_snake_case();
    let name = if name.starts_with(|c: char| c.is_ascii_digit()) { format!("v_{name}") } else { name };
    identifier(&name, true)
}

#[derive(Default)]
struct Builder {
    /// `None` while a struct's fields are being built, so parents are
    /// emitted before their children.
    items: Vec<Option<Item>>,
    /// Type names, including the `<Type>Builder` reserved for each type.
    taken: BTreeSet<String>,
    /// `<type>_fields` module names reserved for builder field markers.
    taken_modules: BTreeSet<String>,
    /// The items of each root kind: its own type and every type nested in it.
    roots: Vec<std::ops::Range<usize>>,
    /// The CRD document and the version being built, for errors.
    document: usize,
    version: String,
}

impl Builder {
    fn finish(self) -> Vec<Item> {
        let mut items: Vec<Item> = self.items.into_iter().map(|i| i.expect("all items completed")).collect();

        // Fixpoint over struct references (structural schemas are acyclic).
        let mut needing: BTreeSet<String> = BTreeSet::new();
        loop {
            let before = needing.len();
            for item in &items {
                if let Item::Struct(s) = item
                    && s.fields.iter().any(|f| f.ty.needs_validation(&needing))
                {
                    needing.insert(s.name.clone());
                }
            }
            if needing.len() == before {
                break;
            }
        }
        for item in &mut items {
            if let Item::Struct(s) = item {
                s.needs_validation = needing.contains(&s.name);
            }
        }
        items
    }

    fn error(&self, origin: Origin, reason: Reason) -> IrError {
        IrError::Identifier { document: self.document, version: self.version.clone(), origin, reason }
    }

    /// A free type name for the schema at `path`, from `hint`.
    fn type_name(&mut self, hint: &str, path: &str) -> Result<String, IrError> {
        let hint = identifier(hint, false).map_err(|reason| self.error(Origin::Type(path.to_owned()), reason))?;
        Ok(self.unique(&hint))
    }

    /// A type name that is free, along with the names its builder uses:
    /// `<Type>Builder` and the `<type>_fields` module. `wanted` is a checked
    /// identifier; a numeric suffix keeps it one.
    fn unique(&mut self, wanted: &str) -> String {
        let free = |name: &str| {
            let builder = builder_name(name);
            ![name, builder.as_str()].iter().any(|n| RESERVED_TYPE_NAMES.contains(n) || self.taken.contains(*n))
                && !self.taken_modules.contains(&fields_module_name(name))
        };
        let mut name = wanted.to_owned();
        let mut n = 2;
        while !free(&name) {
            name = format!("{wanted}{n}");
            n += 1;
        }
        self.taken.insert(builder_name(&name));
        self.taken_modules.insert(fields_module_name(&name));
        self.taken.insert(name.clone());
        name
    }

    fn root(&mut self, crd: &Crd, version: &CrdVersion) -> Result<(), IrError> {
        let kind = &crd.spec.names.kind;
        let schema = &version
            .schema
            .as_ref()
            .ok_or_else(|| IrError::MissingSchema { kind: kind.clone(), version: version.name.clone() })?
            .open_api_v3_schema;
        self.document = crd.document;
        self.version.clone_from(&version.name);

        let name = identifier(&kind.to_upper_camel_case(), false)
            .map_err(|reason| self.error(Origin::Kind(kind.clone()), reason))?;
        let name = self.unique(&name);
        let start = self.items.len();
        let slot = self.reserve();
        let api_version = format!("{}/{}", crd.spec.group, version.name);

        let mut idents = BTreeSet::from(["metadata".to_owned()]);
        let mut fields = Vec::new();
        for (json, prop) in &schema.properties {
            if matches!(json.as_str(), "apiVersion" | "kind" | "metadata" | "status") {
                continue;
            }
            let ident =
                field_ident(json, &mut idents).map_err(|reason| self.error(Origin::Field(json.clone()), reason))?;
            let ty = self.ty(prop, &format!("{name}{}", json.to_upper_camel_case()), json)?;
            let required = is_required(schema, json, prop);
            fields.push(Field { json: json.clone(), ident, ty, required, doc: doc(prop) });
        }

        let deprecated = version.deprecated.then(|| {
            version.deprecation_warning.clone().unwrap_or_else(|| format!("{api_version} {kind} is deprecated"))
        });
        self.items[slot] = Some(Item::Root(Root {
            name,
            doc: doc(schema),
            api_version,
            kind: kind.clone(),
            namespaced: crd.spec.scope == "Namespaced",
            deprecated,
            fields,
        }));
        self.roots.push(start..self.items.len());
        Ok(())
    }

    fn reserve(&mut self) -> usize {
        self.items.push(None);
        self.items.len() - 1
    }

    /// `hint` names any type created for this schema; `path` is its JSON
    /// path, used in docs.
    fn ty(&mut self, schema: &Schema, hint: &str, path: &str) -> Result<Ty, IrError> {
        let kind = if schema.int_or_string {
            TyKind::IntOrString
        } else if schema.embedded_resource {
            TyKind::Json
        } else {
            match schema.ty.as_deref() {
                Some("string") => match string_enum(schema) {
                    Some(values) => TyKind::Enum(self.enumeration(hint, path, &values, schema.default.as_ref())?),
                    None => TyKind::String,
                },
                Some("integer") if schema.format.as_deref() == Some("int32") => TyKind::I32,
                Some("integer") => TyKind::I64,
                Some("number") => TyKind::F64,
                Some("boolean") => TyKind::Bool,
                Some("array") => match &schema.items {
                    Some(items) => TyKind::List(Box::new(self.ty(items, hint, &format!("{path}[]"))?)),
                    None => TyKind::List(Box::new(Ty::json())),
                },
                Some("object") | None => self.object(schema, hint, path)?,
                Some(_) => TyKind::Json,
            }
        };
        let checks = checks(schema, &kind);
        Ok(Ty { kind, checks })
    }

    fn object(&mut self, schema: &Schema, hint: &str, path: &str) -> Result<TyKind, IrError> {
        if !schema.properties.is_empty() {
            return Ok(TyKind::Struct(self.structure(schema, hint, path)?));
        }
        if schema.preserve_unknown_fields {
            return Ok(TyKind::Json);
        }
        Ok(match &schema.additional_properties {
            Some(AdditionalProperties::Schema(values)) => {
                TyKind::Map(Box::new(self.ty(values, hint, &format!("{path}.*"))?))
            }
            _ if schema.ty.is_none() => TyKind::Json,
            _ => TyKind::Map(Box::new(Ty::json())),
        })
    }

    fn structure(&mut self, schema: &Schema, hint: &str, path: &str) -> Result<String, IrError> {
        let name = self.type_name(hint, path)?;
        let slot = self.reserve();

        let mut idents = BTreeSet::new();
        if schema.preserve_unknown_fields {
            idents.insert("extra_fields".to_owned());
        }
        let fields = schema
            .properties
            .iter()
            .map(|(json, prop)| {
                let path = format!("{path}.{json}");
                let ident =
                    field_ident(json, &mut idents).map_err(|reason| self.error(Origin::Field(path.clone()), reason))?;
                let ty = self.ty(prop, &format!("{name}{}", json.to_upper_camel_case()), &path)?;
                Ok(Field { json: json.clone(), ident, ty, required: is_required(schema, json, prop), doc: doc(prop) })
            })
            .collect::<Result<_, IrError>>()?;

        self.items[slot] = Some(Item::Struct(Struct {
            name: name.clone(),
            doc: doc(schema),
            fields,
            extra_fields: schema.preserve_unknown_fields,
            needs_validation: false,
        }));
        Ok(name)
    }

    fn enumeration(
        &mut self,
        hint: &str,
        path: &str,
        values: &[String],
        default: Option<&Value>,
    ) -> Result<String, IrError> {
        let name = self.type_name(hint, path)?;
        let mut seen = BTreeSet::new();
        let values: Vec<String> = values.iter().filter(|v| seen.insert(*v)).cloned().collect();
        let variants = variant_idents(&values)
            .into_iter()
            .zip(&values)
            .map(|(ident, value)| {
                // Variant names are ASCII by construction; they are checked like every other name.
                let ident =
                    identifier(&ident, false).map_err(|reason| self.error(Origin::Variant(path.to_owned()), reason))?;
                Ok(Variant { ident, value: value.clone() })
            })
            .collect::<Result<_, IrError>>()?;
        let default = default.and_then(Value::as_str).and_then(|d| values.iter().position(|v| v == d));
        let doc = format!("Allowed values of `{path}`.");
        self.items.push(Some(Item::Enum(Enum { name: name.clone(), doc, variants, default })));
        Ok(name)
    }
}

impl Ty {
    fn json() -> Self {
        Ty { kind: TyKind::Json, checks: Checks::default() }
    }

    pub fn needs_validation(&self, structs: &BTreeSet<String>) -> bool {
        !self.checks.is_empty()
            || match &self.kind {
                TyKind::Struct(name) => structs.contains(name),
                TyKind::List(inner) | TyKind::Map(inner) => inner.needs_validation(structs),
                _ => false,
            }
    }
}

/// A field with a schema default may be omitted even when it is listed in
/// `required`: the API server applies the default before validation.
fn is_required(parent: &Schema, json: &str, prop: &Schema) -> bool {
    parent.required.iter().any(|r| r == json) && !prop.nullable && prop.default.is_none()
}

/// The typestate builder of a generated type.
pub fn builder_name(ty: &str) -> String {
    format!("{ty}Builder")
}

/// The module holding a builder's field markers.
pub fn fields_module_name(ty: &str) -> String {
    format!("{}_fields", ty.to_snake_case())
}

/// String enums become Rust enums; other enums only get documented.
fn string_enum(schema: &Schema) -> Option<Vec<String>> {
    let values = schema.enum_values.as_ref().filter(|v| !v.is_empty())?;
    values.iter().map(|v| v.as_str().map(str::to_owned)).collect()
}

fn checks(schema: &Schema, kind: &TyKind) -> Checks {
    // A minimum count of 0 holds for every value: checking it would compare
    // an unsigned count with 0.
    let min = |m: Option<u64>| m.filter(|&m| m > 0);
    match kind {
        TyKind::I32 | TyKind::I64 | TyKind::F64 => Checks {
            minimum: schema.minimum.map(|m| (m, schema.exclusive_minimum)),
            maximum: schema.maximum.map(|m| (m, schema.exclusive_maximum)),
            ..Checks::default()
        },
        TyKind::String => Checks { min_len: min(schema.min_length), max_len: schema.max_length, ..Checks::default() },
        TyKind::List(_) => Checks { min_len: min(schema.min_items), max_len: schema.max_items, ..Checks::default() },
        TyKind::Map(_) => {
            Checks { min_len: min(schema.min_properties), max_len: schema.max_properties, ..Checks::default() }
        }
        _ => Checks::default(),
    }
}

const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "do", "dyn", "else", "enum",
    "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "macro", "match", "mod", "move",
    "mut", "override", "priv", "pub", "ref", "return", "static", "struct", "trait", "true", "try", "type", "typeof",
    "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

/// `privateKey` → `private_key`, `type` → `r#type`, `self` → `self_`.
fn field_ident(json: &str, taken: &mut BTreeSet<String>) -> Result<String, Reason> {
    let mut ident = json.to_snake_case();
    if ident.is_empty() {
        ident = "field".into();
    }
    if ident.starts_with(|c: char| c.is_ascii_digit()) {
        ident.insert(0, '_');
    }
    if matches!(ident.as_str(), "crate" | "self" | "super") {
        ident.push('_');
    }
    identifier(&dedupe(ident, taken), true)
}

/// Rust names for the values of a string enum, each kept as written through
/// `#[serde(rename)]`. They depend only on the set of values, never on their
/// order, and are always distinct:
///
/// 0. [`variant_base`]: `audit` → `Audit`, `1st` → `V1st`, `*` → `Asterisk`.
/// 1. Values whose names collide all get a suffix from their own spelling
///    ([`variant_style`]): `audit` → `AuditLower`, `Audit` → `AuditTitle`,
///    `AUDIT` → `AuditUpper`. None keeps the bare name, so a value added
///    upstream breaks the build instead of silently taking over a name.
/// 2. Still colliding (or no such suffix): base, `X`, and the value's UTF-8
///    bytes in hex: `1.0` → `V10X312E30`.
/// 3. Still colliding: `X` and the hex alone, which is injective.
///
/// A value only moves to the next step when its name collides, until no
/// name does. Step 3 names never collide with each other, so this ends with
/// distinct names.
fn variant_idents(values: &[String]) -> Vec<String> {
    let mut steps = vec![0_u8; values.len()];
    loop {
        let names: Vec<String> = values.iter().zip(&steps).map(|(v, &step)| variant_ident(v, step)).collect();
        let mut holders: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, name) in names.iter().enumerate() {
            holders.entry(name).or_default().push(i);
        }
        let mut moved = false;
        for &i in holders.values().filter(|h| h.len() > 1).flatten() {
            if steps[i] < 3 {
                steps[i] += if steps[i] == 0 && variant_style(&values[i]).is_none() { 2 } else { 1 };
                moved = true;
            }
        }
        if !moved {
            return names;
        }
    }
}

fn variant_ident(value: &str, step: u8) -> String {
    let hex = || value.bytes().map(|b| format!("{b:02X}")).collect::<String>();
    match step {
        0 => variant_base(value),
        1 => format!("{}{}", variant_base(value), variant_style(value).unwrap_or_default()),
        2 => format!("{}X{}", variant_base(value), hex()),
        _ => format!("X{}", hex()),
    }
}

/// `slow-and-steady` → `SlowAndSteady`: UpperCamelCase of the ASCII letters
/// and digits. `""` → `Empty`; a value without any, such as `*` or `!=`, is
/// spelled out (`Asterisk`, `ExclamationEquals`); a leading digit gets a
/// `V`; `Self`, a keyword, becomes `SelfValue`.
fn variant_base(value: &str) -> String {
    if value.is_empty() {
        return "Empty".into();
    }
    let ascii: String = value.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect();
    let mut ident = ascii.to_upper_camel_case();
    if ident.is_empty() {
        ident = value.chars().map(symbol_name).collect();
    }
    if ident.starts_with(|c: char| c.is_ascii_digit()) {
        ident.insert(0, 'V');
    }
    if ident == "Self" {
        ident.push_str("Value");
    }
    ident
}

fn symbol_name(c: char) -> String {
    let name = match c {
        ' ' => "Space",
        '!' => "Exclamation",
        '"' => "Quote",
        '#' => "Hash",
        '$' => "Dollar",
        '%' => "Percent",
        '&' => "Ampersand",
        '\'' => "Apostrophe",
        '(' => "LeftParen",
        ')' => "RightParen",
        '*' => "Asterisk",
        '+' => "Plus",
        ',' => "Comma",
        '-' => "Minus",
        '.' => "Dot",
        '/' => "Slash",
        ':' => "Colon",
        ';' => "Semicolon",
        '<' => "LessThan",
        '=' => "Equals",
        '>' => "GreaterThan",
        '?' => "Question",
        '@' => "At",
        '[' => "LeftBracket",
        '\\' => "Backslash",
        ']' => "RightBracket",
        '^' => "Caret",
        '_' => "Underscore",
        '`' => "Backtick",
        '{' => "LeftBrace",
        '|' => "Pipe",
        '}' => "RightBrace",
        '~' => "Tilde",
        other => return format!("U{:X}", u32::from(other)),
    };
    name.to_owned()
}

/// How a value is spelled, when that tells it apart from values that differ
/// only in case: `Lower` (no uppercase letter), `Upper` (no lowercase
/// letter), `Title` (each run of letters is one uppercase letter, then
/// lowercase ones). `None` without letters or for any other spelling.
fn variant_style(value: &str) -> Option<&'static str> {
    let letters = || value.chars().filter(char::is_ascii_alphabetic);
    if letters().next().is_none() {
        None
    } else if !letters().any(|c| c.is_ascii_uppercase()) {
        Some("Lower")
    } else if !letters().any(|c| c.is_ascii_lowercase()) {
        Some("Upper")
    } else {
        let mut previous_is_letter = false;
        let title = value.chars().all(|c| {
            let ok = !c.is_ascii_alphabetic() || c.is_ascii_uppercase() != previous_is_letter;
            previous_is_letter = c.is_ascii_alphabetic();
            ok
        });
        title.then_some("Title")
    }
}

fn dedupe(wanted: String, taken: &mut BTreeSet<String>) -> String {
    let mut name = wanted.clone();
    let mut n = 2;
    while !taken.insert(name.clone()) {
        name = format!("{wanted}_{n}");
        n += 1;
    }
    name
}

/// Description plus every constraint, so nothing in the schema is lost even
/// when it is not enforced.
fn doc(schema: &Schema) -> Option<String> {
    let mut out = schema.description.as_deref().map(str::trim).unwrap_or_default().to_owned();
    let mut facts = Vec::new();
    let mut fact = |name: &str, value: String| facts.push(format!("- {name}: {value}"));

    if let Some(format) = &schema.format {
        fact("format", format!("`{format}`"));
    }
    if let Some(m) = schema.minimum {
        fact(if schema.exclusive_minimum { "exclusive minimum" } else { "minimum" }, format!("`{m}`"));
    }
    if let Some(m) = schema.maximum {
        fact(if schema.exclusive_maximum { "exclusive maximum" } else { "maximum" }, format!("`{m}`"));
    }
    for (name, value) in [
        ("min length", schema.min_length),
        ("max length", schema.max_length),
        ("min items", schema.min_items),
        ("max items", schema.max_items),
        ("min properties", schema.min_properties),
        ("max properties", schema.max_properties),
    ] {
        if let Some(v) = value {
            fact(name, format!("`{v}`"));
        }
    }
    if let Some(pattern) = &schema.pattern {
        fact("pattern", format!("`{pattern}` (not checked during synthesis)"));
    }
    if let Some(values) = schema.enum_values.as_ref().filter(|_| string_enum(schema).is_none()) {
        let values: Vec<_> = values.iter().map(|v| format!("`{v}`")).collect();
        fact("allowed values", values.join(", "));
    }
    if let Some(default) = &schema.default {
        fact("default", format!("`{default}`"));
    }
    for rule in &schema.validations {
        let message = rule.message.as_deref().map(|m| format!(": {m}")).unwrap_or_default();
        fact("rule", format!("`{}`{message} (not checked during synthesis)", rule.rule));
    }

    if !facts.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        let _ = write!(out, "Schema:\n{}", facts.join("\n"));
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_reserves_builder_names() {
        let mut builder = Builder::default();
        assert_eq!(builder.unique("Widget"), "Widget");
        // `WidgetBuilder` is reserved for `Widget`'s builder.
        assert_eq!(builder.unique("WidgetBuilder"), "WidgetBuilder2");
        // A type whose builder would be named like an existing type.
        assert_eq!(builder.unique("Widget"), "Widget2");
        // `HTTPRoute` and `HttpRoute` would share the `http_route_fields` module.
        assert_eq!(builder.unique("HttpRoute"), "HttpRoute");
        assert_eq!(builder.unique("HTTPRoute"), "HTTPRoute2");
        // Imported names stay reserved, and so do their builder names.
        assert_eq!(builder.unique("Value"), "Value2");
        assert_eq!(builder.unique("Resource"), "Resource2");
    }

    fn idents(values: &[&str]) -> Vec<String> {
        variant_idents(&values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn variant_names_without_collisions() {
        assert_eq!(
            idents(&["fast", "slow-and-steady", "", "1st", "*", "!=", "self", "naïve", "é"]),
            ["Fast", "SlowAndSteady", "Empty", "V1st", "Asterisk", "ExclamationEquals", "SelfValue", "NaVe", "UE9"]
        );
    }

    #[test]
    fn values_differing_only_in_case_all_get_a_suffix() {
        assert_eq!(idents(&["Audit", "audit"]), ["AuditTitle", "AuditLower"]);
        assert_eq!(
            idents(&["audit", "Audit", "enforce", "Enforce"]),
            ["AuditLower", "AuditTitle", "EnforceLower", "EnforceTitle"]
        );
        assert_eq!(idents(&["head", "HEAD"]), ["HeadLower", "HeadUpper"]);
        assert_eq!(idents(&["audit", "Audit", "AUDIT"]), ["AuditLower", "AuditTitle", "AuditUpper"]);
        // Values that do not collide keep their bare name.
        assert_eq!(idents(&["Audit", "audit", "Warn"]), ["AuditTitle", "AuditLower", "Warn"]);
    }

    #[test]
    fn other_collisions_fall_back_to_the_value_in_hex() {
        // Same case style: the spelling suffix does not help.
        assert_eq!(
            idents(&["foo-bar", "foo_bar", "fooBar"]),
            ["FooBarX666F6F2D626172", "FooBarX666F6F5F626172", "FooBarX666F6F426172"]
        );
        assert_eq!(idents(&["1.0", "10"]), ["V10X312E30", "V10X3130"]);
        // A suffixed name taken by another value's bare name: both move on.
        assert_eq!(
            idents(&["audit", "Audit", "AuditLower"]),
            ["AuditX6175646974", "AuditTitle", "AuditLowerX41756469744C6F776572"]
        );
        assert_eq!(idents(&["a", "A", "ALower", "X61"]), ["AX61", "AUpper", "ALowerX414C6F776572", "X61"]);
        // The last step is injective; `variant_names_are_always_distinct` relies on it.
        assert_eq!(variant_ident("a", 3), "X61");
        assert_eq!(variant_ident("a-a", 3), "X612D61");
    }

    #[test]
    fn variant_names_do_not_depend_on_order() {
        let values = ["audit", "Audit", "AUDIT", "foo-bar", "foo_bar", "1.0", "10", "*", "AuditLower"];
        let expected: BTreeMap<_, _> = values.iter().zip(idents(&values)).collect();
        // Every rotation and the reversed order give the same names.
        for k in 0..values.len() {
            let mut order = values;
            order.rotate_left(k);
            assert_eq!(order.iter().zip(idents(&order)).collect::<BTreeMap<_, _>>(), expected, "rotation {k}");
            order.reverse();
            assert_eq!(order.iter().zip(idents(&order)).collect::<BTreeMap<_, _>>(), expected, "reversed {k}");
        }
        let names: BTreeSet<_> = expected.values().collect();
        assert_eq!(names.len(), values.len(), "{expected:?}");
    }

    #[test]
    fn variant_names_are_always_distinct() {
        // Adversarial sets built from every name the steps can produce.
        let mut values: Vec<String> = ["a", "A", "x", "X", "1", "", "*", "-", "a-a", "a_a", "aA", "Aa", "AA"]
            .iter()
            .map(|v| (*v).to_owned())
            .collect();
        let generated: Vec<String> = variant_idents(&values);
        values.extend(generated);
        values.extend(["X61", "X41", "AX41", "ALower", "AUpper", "ATitle"].map(String::from));
        let mut seen = BTreeSet::new();
        values.retain(|v| seen.insert(v.clone()));
        let names = variant_idents(&values);
        assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), values.len(), "{names:?}");
        for name in &names {
            assert!(name.starts_with(|c: char| c.is_ascii_uppercase()), "{name}");
            assert!(name.chars().all(|c| c.is_ascii_alphanumeric()), "{name}");
        }
    }

    #[test]
    fn duplicate_values_give_one_variant() {
        let mut builder = Builder::default();
        let values = ["a", "b", "a"].map(String::from);
        builder.enumeration("Mode", "spec.mode", &values, None).unwrap();
        let Some(Some(Item::Enum(e))) = builder.items.last() else { panic!("no enum") };
        assert_eq!(e.variants.iter().map(|v| v.value.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn identifiers_are_checked() {
        for (name, raw, expected) in [
            ("size", true, Ok("size")),
            ("_3rd", false, Ok("_3rd")),
            ("WidgetSpec2", false, Ok("WidgetSpec2")),
            ("type", true, Ok("r#type")),
            ("gen", true, Ok("r#gen")),
            ("type", false, Err(Reason::Reserved)),
            ("self", true, Err(Reason::Reserved)),
            ("Self", true, Err(Reason::Reserved)),
            ("super", true, Err(Reason::Reserved)),
            ("crate", true, Err(Reason::Reserved)),
            ("_", true, Err(Reason::Reserved)),
            ("", true, Err(Reason::Empty)),
            ("3d", true, Err(Reason::StartsWithDigit)),
            ("naïve", true, Err(Reason::NotAscii)),
            ("\u{663}", true, Err(Reason::NotAscii)),
            ("a-b", true, Err(Reason::NotAnIdentifier)),
            ("r#type", true, Err(Reason::NotAnIdentifier)),
            ("a b", true, Err(Reason::NotAnIdentifier)),
        ] {
            assert_eq!(identifier(name, raw).as_deref(), expected.as_ref().copied(), "{name:?}");
        }
    }

    #[test]
    fn field_idents_are_valid_rust() {
        let mut taken = BTreeSet::new();
        let mut ident = |json| field_ident(json, &mut taken).unwrap();
        assert_eq!(ident("privateKey"), "private_key");
        assert_eq!(ident("type"), "r#type");
        assert_eq!(ident("self"), "self_");
        assert_eq!(ident("3rdParty"), "_3rd_party");
        assert_eq!(ident("$ref"), "r#ref");
        assert_eq!(ident("private_key"), "private_key_2");
    }
}
