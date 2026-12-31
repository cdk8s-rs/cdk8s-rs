//! Manifest import: Kubernetes objects read from a YAML stream become typed
//! objects of a chart (feature `include`).
//!
//! Every document is read the way Kubernetes reads it, deserialized into
//! the Rust type registered for its `apiVersion` and `kind` in [`Kinds`],
//! checked to round-trip without loss, then added with
//! [`Scope::add`](crate::Scope::add). From then on it is an ordinary object:
//! [`Objects`] hands out typed [`ObjectRef`]s for `get_mut`, `patch` and
//! `depends_on`, and `iter_mut` sees it.
//!
//! This module knows nothing of where the YAML comes from. See
//! `docs/ARCHITECTURE.md`, section "Manifest import".

#[cfg(test)]
mod compat_tests;
mod deserialize;
mod macros;
mod parse;
mod quantity;
mod roundtrip;

#[cfg(feature = "k8s-openapi")]
mod kubernetes;

use std::any::{Any, TypeId, type_name};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry as MapEntry;
use std::fmt;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::chart::{Construct, Scope};
use crate::names;
use crate::object::{Identity, ObjectInfo, ObjectRef, effective_namespace};
use crate::resource::Resource;

/// At most this many differing paths are listed in a round-trip problem.
const DIFFERENCES_SHOWN: usize = 10;

/// Reads one document as an `R` and checks its round trip; returns the
/// boxed `R`. Nothing is added.
type ConvertFn = fn(Map<String, Value>) -> Result<Box<dyn Any>, String>;
/// Adds an `R` made by the [`ConvertFn`]; returns the boxed `ObjectRef<R>`
/// and the object's construct path.
type AddFn = fn(&mut Scope<'_>, &str, Box<dyn Any>) -> (Box<dyn Any>, String);

#[derive(Clone, Copy)]
struct Registration {
    type_id: TypeId,
    type_name: &'static str,
    api_version: &'static str,
    kind: &'static str,
    namespaced: bool,
    convert: ConvertFn,
    add: AddFn,
}

impl Registration {
    fn of<R: Resource + DeserializeOwned>() -> Self {
        Self {
            type_id: TypeId::of::<R>(),
            type_name: type_name::<R>(),
            api_version: R::API_VERSION,
            kind: R::KIND,
            namespaced: R::NAMESPACED,
            convert: convert::<R>,
            add: add::<R>,
        }
    }
}

/// Which Rust type each `(apiVersion, kind)` becomes. A document whose kind
/// is not registered is a problem: nothing is ever guessed.
///
/// `Kinds::kubernetes` (feature `k8s-openapi`) registers the built-in
/// kinds. Everything else needs only the `include` feature, not
/// k8s-openapi: custom resources are registered with their generated types,
/// or declared with [`untyped_resource!`](crate::untyped_resource):
///
/// ```
/// # use cdk8s_core::Kinds;
/// cdk8s_core::untyped_resource!(pub ServiceMonitor, "monitoring.coreos.com/v1", "ServiceMonitor", namespaced);
///
/// let kinds = Kinds::new().with::<ServiceMonitor>();
/// ```
#[derive(Clone, Default)]
pub struct Kinds {
    types: BTreeMap<(&'static str, &'static str), Registration>,
    /// `(apiVersion, kind, first type, second type)` registered with `with`.
    conflicts: Vec<(&'static str, &'static str, &'static str, &'static str)>,
}

impl Kinds {
    /// No kind registered.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `R` for its `apiVersion` and `kind`. Registering another
    /// type for the same kind is a problem when the `Kinds` is used; use
    /// [`replace`](Self::replace) to choose one.
    #[must_use]
    pub fn with<R: Resource + DeserializeOwned>(mut self) -> Self {
        let registration = Registration::of::<R>();
        match self.types.entry((R::API_VERSION, R::KIND)) {
            MapEntry::Vacant(slot) => {
                slot.insert(registration);
            }
            MapEntry::Occupied(slot) if slot.get().type_id == registration.type_id => {}
            MapEntry::Occupied(slot) => {
                self.conflicts.push((R::API_VERSION, R::KIND, slot.get().type_name, registration.type_name));
            }
        }
        self
    }

    /// Registers `R` for its `apiVersion` and `kind`, in place of any type
    /// registered before.
    #[must_use]
    pub fn replace<R: Resource + DeserializeOwned>(mut self) -> Self {
        self.types.insert((R::API_VERSION, R::KIND), Registration::of::<R>());
        self.conflicts.retain(|&(api_version, kind, ..)| (api_version, kind) != (R::API_VERSION, R::KIND));
        self
    }
}

impl fmt::Debug for Kinds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kinds")
            .field("types", &self.types.values().map(|r| r.type_name).collect::<Vec<_>>())
            .field("conflicts", &self.conflicts)
            .finish()
    }
}

/// Deserializes `body` into `R` and checks the round trip.
fn convert<R: Resource + DeserializeOwned>(body: Map<String, Value>) -> Result<Box<dyn Any>, String> {
    let read = Value::Object(body);
    let typed: R =
        deserialize::from_value(&read).map_err(|e| format!("cannot be read as {}: {e}", type_name::<R>()))?;
    let mut written = serde_json::to_value(&typed)
        .map_err(|_| format!("cannot be written back by {}, so it cannot be checked", type_name::<R>()))?;
    // The framework writes these from the type's constants, as synthesis does.
    if let Value::Object(map) = &mut written {
        map.insert("apiVersion".into(), R::API_VERSION.into());
        map.insert("kind".into(), R::KIND.into());
    }
    let differences = roundtrip::differences(R::API_VERSION, R::KIND, &read, &written);
    if !differences.is_empty() {
        return Err(format!(
            "does not round-trip through {}: {}",
            type_name::<R>(),
            roundtrip::summary(&differences, DIFFERENCES_SHOWN)
        ));
    }
    Ok(Box::new(typed))
}

/// Adds an `R` that [`convert`] made.
fn add<R: Resource>(scope: &mut Scope<'_>, id: &str, typed: Box<dyn Any>) -> (Box<dyn Any>, String) {
    let typed = *typed.downcast::<R>().expect("convert::<R> made an R");
    let object = scope.add(id, typed);
    let path = object.path().to_owned();
    (Box::new(object), path)
}

/// A document read as its type and placed, before it is added.
struct Prepared {
    registration: Registration,
    id: String,
    identity: Identity,
    qualified: String,
    namespace: Option<String>,
    name: String,
    typed: Box<dyn Any>,
}

/// Objects read from a YAML stream, added under one construct.
///
/// Each document is added in the stream's order, with the id `<kind>-<name>`
/// (kind in kebab case) when it is cluster-scoped or in the target
/// namespace, and `<kind>-<namespace>-<name>` otherwise. The target
/// namespace is the one given with [`namespace`](Self::namespace), or the
/// chart's.
///
/// A namespaced object without a namespace gets the target namespace. Names
/// are taken from the documents; these are problems, reported at the
/// construct's path:
/// - the YAML itself (see the "Manifest import" section of
///   `docs/ARCHITECTURE.md`: read as Kubernetes reads it, ambiguities refused);
/// - a document that is not a mapping, or without `apiVersion` or `kind`;
/// - `kind: List`;
/// - no `metadata.name` (with or without `generateName`);
/// - a namespace that is not a DNS label, `""` included;
/// - a kind not registered in [`Kinds`], or registered twice;
/// - an object that cannot be read as its type, or does not round-trip.
///
/// ```
/// use cdk8s_core::{Chart, Include, Kinds};
/// # cdk8s_core::untyped_resource!(ConfigMap, "v1", "ConfigMap", namespaced);
///
/// let mut chart = Chart::new("app").namespace("prod");
/// let yaml = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: settings\ndata:\n  mode: fast\n";
/// let objects = chart.construct("vendor", Include::new(yaml, Kinds::new().with::<ConfigMap>()));
/// let settings = objects.get::<ConfigMap>("settings").unwrap();
/// assert_eq!(settings.path(), "app/vendor/config-map-settings");
/// ```
///
/// Its `Debug` shows the size of the text, or the identities of the parsed
/// documents, never their contents: the YAML may hold secrets.
pub struct Include {
    source: Source,
    kinds: Kinds,
    namespace: Option<String>,
    all_or_nothing: bool,
}

enum Source {
    Text(String),
    Parsed(Manifests),
}

impl Include {
    /// Imports the documents of `yaml`, a stream of one or more YAML
    /// documents, each read into the Rust type `kinds` registers for its
    /// `apiVersion` and `kind`. Nothing is read until the construct is
    /// built; every problem is then reported, with its document and line.
    pub fn new(yaml: impl Into<String>, kinds: Kinds) -> Self {
        Self { source: Source::Text(yaml.into()), kinds, namespace: None, all_or_nothing: false }
    }

    /// Documents already parsed, for example after choosing some of them
    /// with [`Manifests::retain`].
    pub fn from_manifests(manifests: Manifests, kinds: Kinds) -> Self {
        Self { source: Source::Parsed(manifests), kinds, namespace: None, all_or_nothing: false }
    }

    /// Adds every document, or none. Each document is first read as its
    /// type and checked: the round trip, its id against the documents and
    /// the scope, and its identity (group, kind, namespace, name, as
    /// synthesis computes it) against the documents and the objects already
    /// in the chart. If any problem is found, every problem is reported,
    /// nothing is added, and [`Objects::refused`] is `true`: the chart is as
    /// it was, its problems aside.
    ///
    /// An invalid namespace given with [`namespace`](Self::namespace) is one
    /// of these problems.
    ///
    /// Synthesis still checks identities across charts, and after patches.
    #[must_use]
    pub fn all_or_nothing(mut self) -> Self {
        self.all_or_nothing = true;
        self
    }

    /// Given to namespaced objects that have none, instead of the chart's
    /// namespace.
    ///
    /// It must be a DNS label, as the documents' own namespaces must be: `""`
    /// is refused. An invalid one is reported once, even if no document
    /// needs it. The objects are then added with the chart's namespace,
    /// unless [`all_or_nothing`](Self::all_or_nothing) refuses them;
    /// synthesis fails in both cases.
    #[must_use]
    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self
    }
}

impl Construct for Include {
    type Output = Objects;

    fn build(mut self, scope: &mut Scope<'_>) -> Objects {
        let refused = Objects { entries: Vec::new(), refused: true };
        let mut objects = Objects::default();
        for (api_version, kind, first, second) in &self.kinds.conflicts {
            scope.report(format!(
                "{kind} {api_version} is registered twice in Kinds ({first} and {second}); use Kinds::replace to choose one"
            ));
        }
        let mut failed = !self.kinds.conflicts.is_empty();
        let manifests = match std::mem::replace(&mut self.source, Source::Parsed(Manifests::default())) {
            Source::Parsed(manifests) => manifests,
            Source::Text(yaml) => match Manifests::parse(&yaml) {
                Ok(manifests) => manifests,
                Err(problems) => {
                    for problem in problems {
                        scope.report(format!("YAML: {problem}"));
                    }
                    return if self.all_or_nothing { refused } else { objects };
                }
            },
        };
        // The namespace given with `namespace(...)` follows the rule of the
        // documents' own namespaces: checked before anything is added.
        if let Some(namespace) = &self.namespace
            && let Some(why) = names::namespace_problem(namespace)
        {
            scope.report(format!("the namespace {namespace:?} given to Include::namespace is invalid: it {why}"));
            failed = true;
            if !self.all_or_nothing {
                // The synthesis fails anyway. With the chart's namespace,
                // the objects are there for the code that looks them up,
                // and none of them repeats the problem.
                self.namespace = None;
            }
        }
        let target = self.namespace.clone().or_else(|| scope.namespace().map(str::to_owned));
        let mut prepared = Vec::new();
        for document in manifests.documents {
            let label = format!("document {} (line {})", document.index + 1, document.line);
            match self.prepare(document.value, target.as_deref()) {
                Ok(item) => prepared.push((label, item)),
                Err(message) => {
                    scope.report(format!("{label}: {message}"));
                    failed = true;
                }
            }
        }
        if self.all_or_nothing {
            failed |= report_collisions(scope, &prepared);
            if failed {
                return refused;
            }
        }
        for (_, item) in prepared {
            let (object, path) = (item.registration.add)(scope, &item.id, item.typed);
            objects.entries.push(Imported {
                path,
                api_version: item.registration.api_version,
                kind: item.registration.kind,
                namespace: item.namespace,
                name: item.name,
                object,
            });
        }
        objects
    }
}

/// Reports the ids and identities of `prepared` that collide with each
/// other, with the scope's ids, or with the identities of the chart's
/// objects. Returns whether there was any.
fn report_collisions(scope: &mut Scope<'_>, prepared: &[(String, Prepared)]) -> bool {
    let existing: BTreeMap<Identity, String> = scope.chart_identities().into_iter().collect();
    let mut ids: BTreeMap<&str, &str> = BTreeMap::new();
    let mut identities: BTreeMap<&Identity, &str> = BTreeMap::new();
    let mut problems = Vec::new();
    for (label, item) in prepared {
        if let Some(path) = existing.get(&item.identity) {
            problems.push(format!("{label}: {} is already in the chart, at {path}", item.qualified));
        } else if let Some(first) = identities.insert(&item.identity, label) {
            problems.push(format!("{label}: {} is the same object as {first}", item.qualified));
        }
        // The rule `Scope::add` applies when it registers the id.
        if let Some(why) = scope.id_problem(&item.id) {
            problems.push(format!("{label}: {} cannot take the id {:?}: {why}", item.qualified, item.id));
        } else if let Some(first) = ids.insert(&item.id, label) {
            problems.push(format!("{label}: {} would take the id {} of {first}", item.qualified, item.id));
        }
    }
    let found = !problems.is_empty();
    for problem in problems {
        scope.report(problem);
    }
    found
}

impl Include {
    /// Reads one document as its type and places it, without adding it.
    fn prepare(&self, value: Value, target: Option<&str>) -> Result<Prepared, String> {
        let Value::Object(mut body) = value else {
            return Err("is not a mapping, so not a Kubernetes object".to_owned());
        };
        let text = |field: &str| body.get(field).and_then(Value::as_str).map(str::to_owned);
        let (Some(api_version), Some(kind)) = (text("apiVersion"), text("kind")) else {
            return Err("has no apiVersion or kind".to_owned());
        };
        // Not validated until it is found in `Kinds`: escaped when shown.
        let shown = names::unvalidated(&kind).into_owned();
        if kind == "List" {
            return Err("kind: List is not supported; write its items as separate documents".to_owned());
        }
        let Some(Value::Object(metadata)) = body.get_mut("metadata") else {
            return Err(format!("{shown} has no metadata mapping"));
        };
        let name = match metadata.get("name") {
            Some(Value::String(name)) if !name.is_empty() => name.clone(),
            _ if metadata.contains_key("generateName") => {
                return Err(format!(
                    "{shown} has generateName but no name; the output needs fixed names: set metadata.name"
                ));
            }
            _ => return Err(format!("{shown} has no metadata.name")),
        };
        // The rules synthesis applies: refused here, before anything is added.
        if let Some(why) = names::imported_name_problem(&name) {
            return Err(format!("{shown} has the invalid name {name:?}: it {why}"));
        }
        let namespace = match metadata.get("namespace") {
            None => None,
            Some(Value::String(namespace)) => Some(namespace.clone()),
            Some(_) => return Err(format!("{shown} {name}: metadata.namespace is not a string")),
        };
        if let Some(why) = namespace.as_deref().and_then(names::namespace_problem) {
            return Err(format!("{shown} {name} has an invalid namespace: it {why}"));
        }
        let Some(registration) = self.kinds.types.get(&(api_version.as_str(), kind.as_str())).copied() else {
            return Err(format!(
                "{shown} {} is not registered in Kinds; register its Rust type, or declare it with untyped_resource!",
                names::unvalidated(&api_version)
            ));
        };
        // Cluster-scoped objects keep a namespace they have: synthesis reports it.
        let effective = effective_namespace(registration.namespaced, namespace.as_deref(), target).map(str::to_owned);
        if namespace.is_none()
            && let Some(effective) = &effective
        {
            metadata.insert("namespace".into(), effective.clone().into());
        }
        let namespace = effective;
        let kebab = names::kebab_case(registration.kind);
        let id = match &namespace {
            Some(ns) if Some(ns.as_str()) != target => format!("{kebab}-{ns}-{name}"),
            _ => format!("{kebab}-{name}"),
        };
        // The registration's kind, the name and namespace are validated now.
        let kind = registration.kind;
        let qualified = match &namespace {
            Some(ns) => format!("{kind} {ns}/{name}"),
            None => format!("{kind} {name}"),
        };
        let identity = Identity::new(registration.api_version, registration.kind, namespace.as_deref(), &name);
        let typed = (registration.convert)(body).map_err(|e| format!("{qualified} {e}"))?;
        Ok(Prepared { registration, id, identity, qualified, namespace, name, typed })
    }
}

struct Imported {
    path: String,
    api_version: &'static str,
    kind: &'static str,
    namespace: Option<String>,
    name: String,
    /// The `ObjectRef<R>` returned by `Scope::add`.
    object: Box<dyn Any>,
}

impl fmt::Debug for Include {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("Include");
        match &self.source {
            Source::Text(yaml) => {
                s.field("yaml", &format_args!("<{} bytes, {} lines, not shown>", yaml.len(), yaml.lines().count()))
            }
            Source::Parsed(manifests) => s.field("manifests", manifests),
        };
        s.field("kinds", &self.kinds).field("namespace", &self.namespace).finish()
    }
}

/// A YAML stream read the way Kubernetes reads it (see [`Include`]), not
/// yet added to a chart: its documents can be looked at, and some left out,
/// before [`Include::from_manifests`] adds the others.
///
/// Its `Debug` shows each document's identity and line, never a body.
#[derive(Default)]
pub struct Manifests {
    documents: Vec<Document>,
}

impl Manifests {
    /// Reads a stream; empty documents are skipped.
    ///
    /// # Errors
    ///
    /// The problems of the stream, each with its line: what Kubernetes would
    /// read differently, duplicate keys, invalid YAML. They never quote a
    /// value.
    pub fn parse(yaml: &str) -> Result<Self, Vec<String>> {
        let documents =
            parse::parse(yaml).map_err(|problems| problems.iter().map(ToString::to_string).collect::<Vec<_>>())?;
        Ok(Self {
            documents: documents
                .into_iter()
                .enumerate()
                .map(|(index, d)| Document { index, line: d.line, value: d.value })
                .collect(),
        })
    }

    /// The documents, in the stream's order.
    pub fn iter(&self) -> impl Iterator<Item = &Document> {
        self.documents.iter()
    }

    /// The documents, to edit them before [`Include::from_manifests`].
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Document> {
        self.documents.iter_mut()
    }

    /// Keeps only the documents for which `keep` returns `true`. A document
    /// keeps its number and line in later problems.
    pub fn retain(&mut self, keep: impl FnMut(&Document) -> bool) {
        self.documents.retain(keep);
    }

    /// The number of documents, empty ones left out.
    pub fn len(&self) -> usize {
        self.documents.len()
    }

    /// Whether there is no document.
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }
}

impl fmt::Debug for Manifests {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(&self.documents).finish()
    }
}

/// One document of [`Manifests`]. The accessors read its identity; its
/// contents are reachable only through [`body_sensitive`](Self::body_sensitive).
pub struct Document {
    index: usize,
    line: usize,
    value: Value,
}

impl Document {
    /// The line where the document starts.
    pub fn line(&self) -> usize {
        self.line
    }

    fn text(&self, path: &[&str]) -> Option<&str> {
        path.iter().try_fold(&self.value, |v, key| v.get(key))?.as_str()
    }

    /// The document's `apiVersion`, `None` when it has none or it is not a
    /// string.
    pub fn api_version(&self) -> Option<&str> {
        self.text(&["apiVersion"])
    }

    /// The document's `kind`, `None` when it has none or it is not a
    /// string.
    pub fn kind(&self) -> Option<&str> {
        self.text(&["kind"])
    }

    /// The document's `metadata.namespace` as written, `None` when it sets
    /// none: [`identity`](Self::identity) tells the namespace it gets.
    pub fn namespace(&self) -> Option<&str> {
        self.text(&["metadata", "namespace"])
    }

    /// The document's `metadata.name`, `None` when it has none or it is not
    /// a string.
    pub fn name(&self) -> Option<&str> {
        self.text(&["metadata", "name"])
    }

    /// The identity this document would have once imported by [`Include`]
    /// with the target namespace `default` (the one given with
    /// [`Include::namespace`], or the chart's), if its kind is
    /// `namespaced`: the same rule as the import. A namespaced document
    /// without a namespace takes `default`; a cluster-scoped one keeps a
    /// namespace it sets.
    ///
    /// `None` when the document cannot be identified: `apiVersion`, `kind`
    /// or `metadata.name` missing, empty or not a string, or a
    /// `metadata.namespace` that is not a string. The import refuses such a
    /// document.
    pub fn identity(&self, namespaced: bool, default: Option<&str>) -> Option<Identity> {
        let (api_version, kind, name) = (self.api_version()?, self.kind()?, self.name()?);
        if api_version.is_empty() || kind.is_empty() || name.is_empty() {
            return None;
        }
        let own = match self.value.get("metadata")?.get("namespace") {
            None => None,
            Some(Value::String(namespace)) => Some(namespace.as_str()),
            Some(_) => return None,
        };
        Some(Identity::new(api_version, kind, effective_namespace(namespaced, own, default), name))
    }

    /// `metadata.annotations[key]`, when it is a string.
    pub fn annotation(&self, key: &str) -> Option<&str> {
        self.text(&["metadata", "annotations", key])
    }

    /// Removes `metadata.annotations[key]`; returns whether it was there.
    /// The annotations mapping stays, empty or not.
    pub fn remove_annotation(&mut self, key: &str) -> bool {
        self.value
            .get_mut("metadata")
            .and_then(|m| m.get_mut("annotations"))
            .and_then(Value::as_object_mut)
            .is_some_and(|annotations| annotations.remove(key).is_some())
    }

    /// The whole document as read. **It may hold secrets** (a Secret's
    /// data, a password in a ConfigMap): never show or log it without that
    /// choice being made explicitly.
    pub fn body_sensitive(&self) -> &Value {
        &self.value
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("line", &self.line)
            .field("api_version", &self.api_version())
            .field("kind", &self.kind())
            .field("namespace", &self.namespace())
            .field("name", &self.name())
            .field("keys", &self.value.as_object().map(Map::len))
            .finish_non_exhaustive()
    }
}

/// Typed references to the objects an [`Include`] added, in the stream's
/// order. Objects that were refused are not in it.
#[derive(Default)]
pub struct Objects {
    entries: Vec<Imported>,
    refused: bool,
}

impl Objects {
    /// `true` when an [`Include::all_or_nothing`] refused the stream:
    /// nothing was added, and the problems say why.
    pub fn refused(&self) -> bool {
        self.refused
    }

    fn of<R: Resource>(&self) -> impl Iterator<Item = (&Imported, &ObjectRef<R>)> {
        self.entries.iter().filter_map(|e| e.object.downcast_ref::<ObjectRef<R>>().map(|r| (e, r)))
    }

    /// The object of type `R` named `name`.
    ///
    /// # Errors
    ///
    /// [`LookupError::NotFound`] if there is none, and
    /// [`LookupError::Ambiguous`] if several namespaces have one: use
    /// [`get_in`](Self::get_in) then.
    pub fn get<R: Resource>(&self, name: &str) -> Result<ObjectRef<R>, LookupError> {
        let found: Vec<_> = self.of::<R>().filter(|(e, _)| e.name == name).collect();
        match found.as_slice() {
            [] => Err(LookupError::NotFound { kind: R::KIND, namespace: None, name: name.to_owned() }),
            [(_, object)] => Ok((*object).clone()),
            several => {
                let mut namespaces: Vec<String> =
                    several.iter().map(|(e, _)| e.namespace.clone().unwrap_or_else(|| "(none)".to_owned())).collect();
                namespaces.sort();
                Err(LookupError::Ambiguous { kind: R::KIND, name: name.to_owned(), namespaces })
            }
        }
    }

    /// The object of type `R` named `name` in `namespace`. Never ambiguous.
    ///
    /// # Errors
    ///
    /// [`LookupError::ClusterScoped`] if `R` has no namespace (use
    /// [`get`](Self::get)), and [`LookupError::NotFound`] if there is none.
    pub fn get_in<R: Resource>(&self, namespace: &str, name: &str) -> Result<ObjectRef<R>, LookupError> {
        if !R::NAMESPACED {
            return Err(LookupError::ClusterScoped { kind: R::KIND });
        }
        self.of::<R>()
            .find(|(e, _)| e.name == name && e.namespace.as_deref() == Some(namespace))
            .map(|(_, object)| object.clone())
            .ok_or_else(|| LookupError::NotFound {
                kind: R::KIND,
                namespace: Some(namespace.to_owned()),
                name: name.to_owned(),
            })
    }

    /// Every object of type `R`.
    pub fn refs<R: Resource>(&self) -> Vec<ObjectRef<R>> {
        self.of::<R>().map(|(_, object)| object.clone()).collect()
    }

    /// Every object, whatever its type.
    pub fn iter(&self) -> impl Iterator<Item = ObjectInfo<'_>> {
        self.entries.iter().map(|e| ObjectInfo {
            path: &e.path,
            api_version: e.api_version,
            kind: e.kind,
            name: &e.name,
        })
    }

    /// The number of objects imported.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing was imported: an empty stream, or a refusal.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl fmt::Debug for Objects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.entries.iter().map(|e| &e.path)).finish()
    }
}

/// Why [`Objects::get`] or [`Objects::get_in`] found no single object.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LookupError {
    /// No imported object of that type has that name (in that namespace,
    /// for [`Objects::get_in`]).
    #[error("no {kind} {} was imported", qualified(.namespace.as_deref(), .name))]
    NotFound {
        /// The kind looked for.
        kind: &'static str,
        /// The namespace looked in, for [`Objects::get_in`].
        namespace: Option<String>,
        /// The name looked for.
        name: String,
    },
    /// Objects of that type and name were imported in several namespaces:
    /// [`Objects::get_in`] chooses one.
    #[error("{kind} {name} is in several namespaces ({}): use get_in", .namespaces.join(", "))]
    Ambiguous {
        /// The kind looked for.
        kind: &'static str,
        /// The name looked for.
        name: String,
        /// The namespaces that have one, sorted; `(none)` for an object
        /// without one.
        namespaces: Vec<String>,
    },
    /// [`Objects::get_in`] was given a namespace for a cluster-scoped kind:
    /// use [`Objects::get`].
    #[error("{kind} is cluster-scoped: use get")]
    ClusterScoped {
        /// The kind looked for.
        kind: &'static str,
    },
}

fn qualified(namespace: Option<&str>, name: &str) -> String {
    match namespace {
        Some(ns) => format!("{ns}/{name}"),
        None => name.to_owned(),
    }
}

/// Kinds declared without a full Rust type.
pub mod untyped {
    crate::untyped_resource!(
        /// `apiextensions.k8s.io/v1` `CustomResourceDefinition`, untyped: its
        /// schema keeps its exact numbers (`31`, not `31.0`). The default in
        /// `Kinds::kubernetes` (feature `k8s-openapi`).
        pub CustomResourceDefinition, "apiextensions.k8s.io/v1", "CustomResourceDefinition", cluster
    );
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    crate::untyped_resource!(Role, "rbac.authorization.k8s.io/v1", "Role", namespaced);
    crate::untyped_resource!(ClusterRole, "rbac.authorization.k8s.io/v1", "ClusterRole", cluster);

    /// `Document::identity` and the import identify every document alike.
    #[test]
    fn document_identity_is_the_identity_of_the_import() {
        let include = Include::new("", Kinds::new().with::<Role>().with::<ClusterRole>());
        let documents = "\
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata: {name: a}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata: {name: b, namespace: other}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata: {name: c}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata: {name: d, namespace: kept}
";
        let manifests = Manifests::parse(documents).unwrap();
        let mut compared = 0;
        for target in [None, Some("prod")] {
            for document in manifests.iter() {
                let namespaced = document.kind() == Some("Role");
                let prepared = include.prepare(document.value.clone(), target).unwrap();
                assert_eq!(document.identity(namespaced, target), Some(prepared.identity), "{document:?} {target:?}");
                compared += 1;
            }
        }
        assert_eq!(compared, 8);
    }
}
