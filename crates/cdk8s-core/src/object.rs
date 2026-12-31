use std::any::Any;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value};

use crate::__finite::non_finite_paths;
use crate::resource::{Problem, Resource};

/// A registered object, kept as its concrete Rust type until synthesis.
///
/// `dyn ErasedResource` upcasts to `dyn Any`, so typed access is a
/// downcast. An `ObjectRef<R>` proves the type, so the downcast cannot fail
/// for a ref of the same chart.
pub(crate) trait ErasedResource: Any {
    fn api_version(&self) -> &'static str;
    fn kind(&self) -> &'static str;
    fn namespaced(&self) -> bool;
    fn to_json(&self) -> Result<Value, serde_json::Error>;
    /// The JSON path of each number [`to_json`](Self::to_json) would write as
    /// `null`: NaN and the infinities.
    fn non_finite_paths(&self) -> Vec<String>;
    fn validate(&self, problems: &mut Vec<Problem>);
}

impl<R: Resource> ErasedResource for R {
    fn api_version(&self) -> &'static str {
        R::API_VERSION
    }

    fn kind(&self) -> &'static str {
        R::KIND
    }

    fn namespaced(&self) -> bool {
        R::NAMESPACED
    }

    fn to_json(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(self)
    }

    fn non_finite_paths(&self) -> Vec<String> {
        non_finite_paths(self)
    }

    fn validate(&self, problems: &mut Vec<Problem>) {
        Resource::validate(self, problems);
    }
}

/// Untyped edit applied to the JSON form of an object during synthesis.
pub(crate) type Patch = Box<dyn Fn(&mut ApiObject)>;

pub(crate) struct Entry {
    pub(crate) path: Arc<str>,
    /// Fixed at registration. Synthesis reports a problem if the object's
    /// name differs.
    pub(crate) name: Arc<str>,
    pub(crate) object: Box<dyn ErasedResource>,
    pub(crate) patches: Vec<Patch>,
    /// Shared with every [`ObjectRef`] to this entry.
    pub(crate) slot: Arc<Slot>,
}

/// The namespace an object had when it was added, and whether a reference
/// handed it out. One per object, shared by its entry and every reference
/// to it, so that a read through any of them constrains synthesis.
pub(crate) struct Slot {
    /// `None` when the object had no namespace; never `Some("")`.
    namespace: Option<Arc<str>>,
    read: AtomicBool,
}

impl Slot {
    /// `namespace` is the object's effective namespace when it is added;
    /// `""` is stored as none, as [`Identity`] counts it.
    pub(crate) fn new(namespace: Option<&str>) -> Arc<Self> {
        Arc::new(Self { namespace: namespace.filter(|ns| !ns.is_empty()).map(Arc::from), read: AtomicBool::new(false) })
    }

    /// The namespace a reference handed out, if one did: the namespace the
    /// object's final identity must have.
    pub(crate) fn handed_out(&self) -> Option<Option<&str>> {
        self.read.load(Ordering::Acquire).then_some(self.namespace.as_deref())
    }
}

impl Entry {
    pub(crate) fn downcast<R: Resource>(&self) -> Option<&R> {
        (&*self.object as &dyn Any).downcast_ref()
    }

    pub(crate) fn downcast_mut<R: Resource>(&mut self) -> Option<&mut R> {
        (&mut *self.object as &mut dyn Any).downcast_mut()
    }
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("path", &self.path)
            .field("kind", &self.object.kind())
            .field("name", &self.name)
            .field("patches", &self.patches.len())
            .finish()
    }
}

/// What makes two objects the same object in a cluster: API group, kind,
/// namespace (empty when there is none) and name. The version is not part
/// of it: `v1` and `v1beta1` of one group and kind name the same object.
///
/// Synthesis refuses two objects with one identity, and
/// `Include::all_or_nothing` uses the same rule before anything is added.
/// `Document::identity` (feature `include`) gives the identity a document
/// would have once imported, so that code choosing documents before an
/// import identifies them as the import does.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Identity {
    group: String,
    kind: String,
    namespace: String,
    name: String,
}

impl Identity {
    /// The identity of the object `name` of `kind` in `apiVersion`, in
    /// `namespace`. `None` (`Some("")` is the same) is an identity without
    /// a namespace: that of a cluster-scoped object, or of a namespaced one
    /// that has none; the identity alone does not tell which.
    pub fn new(api_version: &str, kind: &str, namespace: Option<&str>, name: &str) -> Self {
        Self {
            group: api_version.rsplit_once('/').map_or("", |(group, _)| group).to_owned(),
            kind: kind.to_owned(),
            namespace: namespace.unwrap_or_default().to_owned(),
            name: name.to_owned(),
        }
    }

    /// The API group: `apps` for `apps/v1`, empty for the core group.
    pub fn group(&self) -> &str {
        &self.group
    }

    /// The kind: `Deployment`.
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// `None` when the object has no namespace.
    pub fn namespace(&self) -> Option<&str> {
        (!self.namespace.is_empty()).then_some(self.namespace.as_str())
    }

    /// `metadata.name`.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// The namespace an object ends up in: its own, or `default` when its kind
/// is namespaced and it sets none. A cluster-scoped object keeps a
/// namespace it sets (synthesis reports it). The one rule of synthesis,
/// which applies the chart's namespace with it, of the import, of
/// [`Identity`] computations before it, and of the chart's identities.
pub(crate) fn effective_namespace<'a>(
    namespaced: bool,
    own: Option<&'a str>,
    default: Option<&'a str>,
) -> Option<&'a str> {
    match (own, namespaced) {
        (None, true) => default,
        (own, _) => own,
    }
}

/// An object's own namespace, from its `metadata`: the string in
/// `metadata.namespace`, `None` when it is absent or not a string; `""` is
/// kept. The one reading of [`ApiObject::namespace`], of the chart's
/// identities and of [`rendered_identity`].
pub(crate) fn metadata_namespace(metadata: Option<&Value>) -> Option<&str> {
    metadata?.get("namespace")?.as_str()
}

/// The identity of a rendered object, from its final JSON (after patches,
/// the chart's defaults and the transforms): the one the app-wide identity
/// check uses.
pub(crate) fn rendered_identity(object: &ApiObject) -> Identity {
    Identity::new(object.api_version(), object.kind(), object.namespace(), object.name())
}

/// Whether `group` and `kind` name a `CustomResourceDefinition`: the one
/// rule of [`ApiObject::is_custom_resource_definition`] and
/// [`LayoutEntry::is_custom_resource_definition`](crate::LayoutEntry::is_custom_resource_definition).
pub(crate) fn is_custom_resource_definition(group: &str, kind: &str) -> bool {
    group == "apiextensions.k8s.io" && kind == "CustomResourceDefinition"
}

/// How a field fixed before an edit compares with the same field after it.
/// The rules that use it (after [`Chart::patch`](crate::Chart::patch), after
/// a transform) decide which fields are fixed and what to report.
pub(crate) enum Drift<'a> {
    Removed,
    Added(&'a Value),
    Changed(&'a Value),
}

/// `None` when `after` is exactly `before`: same presence, same value.
pub(crate) fn drift<'a>(before: Option<&Value>, after: Option<&'a Value>) -> Option<Drift<'a>> {
    match (before, after) {
        (before, after) if before == after => None,
        (Some(_), None) => Some(Drift::Removed),
        (None, Some(after)) => Some(Drift::Added(after)),
        (_, Some(after)) => Some(Drift::Changed(after)),
        (None, None) => None,
    }
}

/// Read-only summary of a registered object, whatever its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectInfo<'a> {
    /// Construct path, e.g. `shop/web/deployment`.
    pub path: &'a str,
    /// The `apiVersion` of its Rust type: `apps/v1`.
    pub api_version: &'static str,
    /// The `kind` of its Rust type: `Deployment`.
    pub kind: &'static str,
    /// `metadata.name`, fixed at registration.
    pub name: &'a str,
}

/// The JSON form of an object, produced during synthesis.
///
/// Registered objects keep their Rust type until synthesis. This form is
/// what [`Chart::patch`](crate::Chart::patch) edits, an untyped escape hatch
/// for things like extra labels or fields a type does not model, and what
/// the app's transforms ([`App::transform`](crate::App::transform)) edit.
/// [`App::render`](crate::App::render) gives it in its final form, as
/// synthesis writes it.
///
/// Its `Debug` shows the identity and the number of top-level keys, never
/// the body, which may hold secrets.
#[derive(Clone, PartialEq)]
pub struct ApiObject {
    pub(crate) path: String,
    pub(crate) namespaced: bool,
    pub(crate) body: Map<String, Value>,
}

impl fmt::Debug for ApiObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiObject")
            .field("path", &self.path)
            .field("api_version", &self.api_version())
            .field("kind", &self.kind())
            .field("namespace", &self.namespace())
            .field("name", &self.name())
            .field("keys", &self.body.len())
            .finish_non_exhaustive()
    }
}

impl ApiObject {
    /// Construct path, e.g. `shop/web/deployment`.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The `apiVersion` of the JSON: `apps/v1`. A transform cannot change
    /// it.
    pub fn api_version(&self) -> &str {
        self.body.get("apiVersion").and_then(Value::as_str).unwrap_or_default()
    }

    /// The `kind` of the JSON: `Deployment`. A transform cannot change it.
    pub fn kind(&self) -> &str {
        self.body.get("kind").and_then(Value::as_str).unwrap_or_default()
    }

    /// API group (`apps` for `apps/v1`, empty for the core group).
    pub fn group(&self) -> &str {
        self.api_version().rsplit_once('/').map_or("", |(group, _)| group)
    }

    /// The `metadata.name` of the JSON. A transform cannot change it.
    pub fn name(&self) -> &str {
        self.metadata_str("name").unwrap_or_default()
    }

    /// The namespace set on the object itself. The chart namespace is
    /// applied during synthesis, after patches: a patch sees only the
    /// object's own; a transform, and [`App::render`](crate::App::render),
    /// the final one.
    pub fn namespace(&self) -> Option<&str> {
        metadata_namespace(self.body.get("metadata"))
    }

    /// Whether the object's kind is namespaced, as its Rust type (or the
    /// import's registry) declares it; not whether it has a namespace.
    ///
    /// A cluster-scoped object (`false`) has no namespace: setting one is a
    /// problem of the synthesis. A namespaced object (`true`) usually has
    /// one, its own or its chart's; it has none when neither sets one, and
    /// [`namespace`](Self::namespace) is then `None` too: Kubernetes puts
    /// it in the namespace of whoever applies it.
    pub fn namespaced(&self) -> bool {
        self.namespaced
    }

    /// Whether the object is a `CustomResourceDefinition`
    /// (`apiextensions.k8s.io`), from its `apiVersion` and `kind`, by the
    /// rule of [`LayoutEntry::is_custom_resource_definition`](crate::LayoutEntry::is_custom_resource_definition).
    pub fn is_custom_resource_definition(&self) -> bool {
        is_custom_resource_definition(self.group(), self.kind())
    }

    /// Sets a label, overriding any existing value.
    pub fn set_label(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.metadata_map("labels").insert(key.into(), Value::String(value.into()));
        self
    }

    /// Sets an annotation, overriding any existing value.
    pub fn set_annotation(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.metadata_map("annotations").insert(key.into(), Value::String(value.into()));
        self
    }

    /// The JSON body, as it is at this stage: in a patch, before the chart's
    /// labels, annotations and namespace; in a transform, after them; from
    /// [`App::render`](crate::App::render), final.
    pub fn json(&self) -> &Map<String, Value> {
        &self.body
    }

    /// Raw JSON body. Changes bypass [`Resource::validate`]. Changing
    /// `apiVersion`, `kind` or `metadata.name`, or replacing `metadata` with
    /// a non-object, is reported as a synthesis problem.
    ///
    /// Synthesis refuses a NaN or infinite number in the object that was
    /// added to the chart, but not here: `serde_json` makes `null` of it
    /// when the `Value` is built (`json!(ratio)`, `ratio.into()`), and that
    /// `null` cannot be told from one that is meant.
    pub fn json_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.body
    }

    fn metadata_str(&self, field: &str) -> Option<&str> {
        self.body.get("metadata")?.get(field)?.as_str()
    }

    pub(crate) fn set_metadata(&mut self, field: &str, value: impl Into<Value>) {
        object_entry(&mut self.body, "metadata").insert(field.to_owned(), value.into());
    }

    /// Returns `metadata.<field>` as a map, creating (or replacing a
    /// non-object value with) an empty map if needed.
    pub(crate) fn metadata_map(&mut self, field: &str) -> &mut Map<String, Value> {
        let metadata = object_entry(&mut self.body, "metadata");
        object_entry(metadata, field)
    }
}

fn object_entry<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let entry = map.entry(key).or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    match entry {
        Value::Object(map) => map,
        _ => unreachable!("just replaced with an object"),
    }
}

/// Typed handle to an object registered in a chart.
///
/// Returned by [`Scope::add`](crate::Scope::add). Used to declare
/// dependencies, to read or change the object with its type
/// ([`Chart::get`](crate::Chart::get), [`Chart::get_mut`](crate::Chart::get_mut)),
/// and to pass references between constructs with compile-time kind
/// checking: a function can ask for an `&ObjectRef<Service>` specifically.
pub struct ObjectRef<R> {
    pub(crate) chart: u64,
    pub(crate) index: usize,
    name: Arc<str>,
    path: Arc<str>,
    slot: Arc<Slot>,
    _kind: PhantomData<fn() -> R>,
}

impl<R> ObjectRef<R> {
    /// The only way a reference is made: it shares the entry's slot.
    pub(crate) fn new(chart: u64, index: usize, entry: &Entry) -> Self {
        Self {
            chart,
            index,
            name: entry.name.clone(),
            path: entry.path.clone(),
            slot: entry.slot.clone(),
            _kind: PhantomData,
        }
    }

    /// `metadata.name` of the object (explicit or generated). Fixed at
    /// registration: synthesis fails if the object is renamed afterwards,
    /// so this is always the name in the output.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Construct path, e.g. `shop/web/deployment`.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The object's namespace in the output: its own when it was added,
    /// else its chart's at that time for a namespaced kind; `None` when
    /// there is neither, or when it is the empty string. Synthesis refuses
    /// the empty string and any other invalid namespace, and a
    /// cluster-scoped object that sets one, which is returned here.
    ///
    /// The value is fixed when the object is added: every call, on this
    /// reference or on any other to the same object, returns it. From the
    /// first call on, every synthesis that starts after it checks it: if
    /// the namespace of the object's identity in the output is not this
    /// one, because of [`Chart::get_mut`](crate::Chart::get_mut), a
    /// [patch](crate::Chart::patch), or the chart's
    /// [namespace](crate::Chart::namespace) set after the object was added,
    /// or if a patch made `metadata.namespace` `null`, synthesis fails with a
    /// problem at the object's path, which shows no namespace. A synthesis
    /// that started before the first call is not revisited; the next one
    /// checks the value.
    ///
    /// An object whose namespace is never read is not checked, and may
    /// still change namespace as before. Read it while the charts are
    /// built, to copy it into another object (a route's `backendRefs`, a
    /// binding's `subjects`): set the object's namespace before adding it,
    /// and the chart's namespace before adding objects.
    pub fn namespace(&self) -> Option<&str> {
        self.slot.read.store(true, Ordering::Release);
        self.slot.namespace.as_deref()
    }
}

impl<R> Clone for ObjectRef<R> {
    fn clone(&self) -> Self {
        Self {
            chart: self.chart,
            index: self.index,
            name: self.name.clone(),
            path: self.path.clone(),
            slot: self.slot.clone(),
            _kind: PhantomData,
        }
    }
}

impl<R> fmt::Debug for ObjectRef<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectRef").field("path", &self.path).field("name", &self.name).finish()
    }
}
