use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

#[cfg(feature = "include")]
use crate::object::Identity;
use crate::object::{
    ApiObject, Drift, Entry, ErasedResource, ObjectInfo, ObjectRef, Slot, drift, effective_namespace,
    metadata_namespace, rendered_identity,
};
use crate::resource::{Problem, Resource};
use crate::transform::{self, Transform};
use crate::{graph, names};

/// A reusable group of resources.
///
/// A construct consumes its configuration and adds objects (and child
/// constructs) to the scope it is built in. `Output` is whatever the caller
/// may need afterwards, typically [`ObjectRef`]s for wiring dependencies.
///
/// Objects added in a construct get construct paths under it
/// (`<chart>/<construct id>/<object id>`), which problems name; their
/// `metadata.name` is theirs to choose, or derived from that path when they
/// set none. A construct reports what is wrong with its configuration with
/// [`Scope::report`]: synthesis then fails with every problem, never a
/// panic.
///
/// ```
/// use cdk8s_core::{App, Chart, Construct, ObjectRef, Scope};
/// # use cdk8s_core::Resource;
/// # #[derive(Default, serde::Serialize)]
/// # struct Meta { #[serde(skip_serializing_if = "Option::is_none")] name: Option<String> }
/// # #[derive(Default, serde::Serialize)]
/// # struct ConfigMap { metadata: Meta, data: std::collections::BTreeMap<String, String> }
/// # impl Resource for ConfigMap {
/// #     const API_VERSION: &'static str = "v1";
/// #     const KIND: &'static str = "ConfigMap";
/// #     const NAMESPACED: bool = true;
/// #     fn name(&self) -> Option<&str> { self.metadata.name.as_deref() }
/// #     fn set_name(&mut self, name: String) { self.metadata.name = Some(name); }
/// # }
///
/// /// The settings of a team, one ConfigMap per environment.
/// struct TeamSettings {
///     environments: Vec<&'static str>,
/// }
///
/// impl Construct for TeamSettings {
///     type Output = Vec<ObjectRef<ConfigMap>>;
///
///     fn build(self, scope: &mut Scope<'_>) -> Self::Output {
///         if self.environments.is_empty() {
///             scope.report("at least one environment is needed");
///         }
///         self.environments
///             .into_iter()
///             .map(|env| scope.add(env, ConfigMap { data: [("env".into(), env.into())].into(), ..Default::default() }))
///             .collect()
///     }
/// }
///
/// let mut chart = Chart::new("teams");
/// let maps = chart.construct("blue", TeamSettings { environments: vec!["dev", "prod"] });
/// assert_eq!(maps[1].name(), "teams-blue-prod");
///
/// let mut app = App::new();
/// app.add(chart);
/// assert_eq!(app.synthesize()?.len(), 2);
/// # Ok::<(), cdk8s_core::Error>(())
/// ```
pub trait Construct {
    /// What the caller gets back: handles to the objects it may need to
    /// read, change or depend on.
    type Output;

    /// Adds the construct's objects to `scope`, and returns its output.
    fn build(self, scope: &mut Scope<'_>) -> Self::Output;
}

static NEXT_CHART_ID: AtomicU64 = AtomicU64::new(1);

/// A group of related objects synthesized together. All objects in a chart
/// share its namespace, labels and annotations.
///
/// Its `Debug` shows the keys of its labels and annotations, never their
/// values, and the identity of its objects, never their content.
pub struct Chart {
    uid: u64,
    name: String,
    namespace: Option<String>,
    labels: BTreeMap<String, String>,
    annotations: BTreeMap<String, String>,
    pub(crate) objects: Vec<Entry>,
    /// `(dependent, dependency)` object indices.
    dependencies: Vec<(usize, usize)>,
    ids: BTreeSet<String>,
    problems: Vec<Problem>,
}

impl fmt::Debug for Chart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Every field is named, so that a new one is not forgotten here.
        let Self { uid, name, namespace, labels, annotations, objects, dependencies, ids, problems } = self;
        f.debug_struct("Chart")
            .field("uid", uid)
            .field("name", name)
            .field("namespace", namespace)
            .field("label_keys", &labels.keys().collect::<Vec<_>>())
            .field("annotation_keys", &annotations.keys().collect::<Vec<_>>())
            .field("objects", objects)
            .field("dependencies", dependencies)
            .field("ids", ids)
            .field("problems", problems)
            .finish()
    }
}

impl Chart {
    /// `name` must be a DNS label. It prefixes generated object names and
    /// names output files.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            uid: NEXT_CHART_ID.fetch_add(1, Ordering::Relaxed),
            name: name.into(),
            namespace: None,
            labels: BTreeMap::new(),
            annotations: BTreeMap::new(),
            objects: Vec::new(),
            dependencies: Vec::new(),
            ids: BTreeSet::new(),
            problems: Vec::new(),
        }
    }

    /// Namespace for every namespaced object that does not set one itself.
    /// It is applied at synthesis, to objects added before it was set too.
    ///
    /// It must be a DNS label (lowercase alphanumerics and `-`, 63 at most),
    /// as Kubernetes requires, and so must the namespace an object sets
    /// itself. `""` is refused in both places: an object that must not get
    /// its chart's namespace belongs in a chart without one.
    ///
    /// An import (`Include`, and what is built on it) writes a namespace
    /// into each namespaced document that has none: the one given to
    /// `Include::namespace`, else the chart's at the time of the import.
    /// Setting another one afterwards leaves those objects where they are,
    /// and the chart's output then mixes namespaces. For an object added
    /// before the change and without a namespace of its own, reading
    /// [`ObjectRef::namespace`], before or after the change, makes
    /// synthesis fail: set the chart's namespace before adding objects.
    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self
    }

    /// Label applied to every object. Labels set on an object win.
    pub fn label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.labels.insert(key.into(), value.into());
        self
    }

    /// Annotation applied to every object. Annotations set on an object win.
    pub fn annotation(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.annotations.insert(key.into(), value.into());
        self
    }

    /// The chart's name, given to [`new`](Self::new).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The root scope of this chart.
    pub fn scope(&mut self) -> Scope<'_> {
        Scope { chart: self, path: Vec::new() }
    }

    /// Adds an object at the chart root. See [`Scope::add`].
    pub fn add<R: Resource>(&mut self, id: &str, resource: R) -> ObjectRef<R> {
        self.scope().add(id, resource)
    }

    /// Builds a construct at the chart root. See [`Scope::construct`].
    pub fn construct<C: Construct>(&mut self, id: &str, construct: C) -> C::Output {
        self.scope().construct(id, construct)
    }

    /// Declares that `dependent` must be applied after `dependency`.
    pub fn depends_on<A, B>(&mut self, dependent: &ObjectRef<A>, dependency: &ObjectRef<B>) {
        if dependent.chart != self.uid || dependency.chart != self.uid {
            self.problems
                .push(Problem::new(&self.name, "dependencies between objects of different charts are not supported"));
            return;
        }
        self.dependencies.push((dependent.index, dependency.index));
    }

    fn entry_mut<R>(&mut self, object: &ObjectRef<R>) -> &mut Entry {
        assert_eq!(object.chart, self.uid, "{object:?} does not belong to chart {:?}", self.name);
        &mut self.objects[object.index]
    }

    /// The registered object, with its type.
    ///
    /// # Panics
    ///
    /// If `object` was returned by another chart.
    pub fn get<R: Resource>(&self, object: &ObjectRef<R>) -> &R {
        assert_eq!(object.chart, self.uid, "{object:?} does not belong to chart {:?}", self.name);
        self.objects[object.index].downcast().expect("an ObjectRef<R> always points at an R")
    }

    /// Mutable access to a registered object, with its type.
    ///
    /// Everything can change except `metadata.name`, which
    /// [`ObjectRef::name`] has already handed out: a rename is reported as a
    /// problem during synthesis.
    ///
    /// # Panics
    ///
    /// If `object` was returned by another chart.
    pub fn get_mut<R: Resource>(&mut self, object: &ObjectRef<R>) -> &mut R {
        self.entry_mut(object).downcast_mut().expect("an ObjectRef<R> always points at an R")
    }

    /// Every object of type `R`, in registration order.
    pub fn iter<R: Resource>(&self) -> impl Iterator<Item = (ObjectRef<R>, &R)> {
        let uid = self.uid;
        self.objects
            .iter()
            .enumerate()
            .filter_map(move |(i, e)| e.downcast::<R>().map(|r| (ObjectRef::new(uid, i, e), r)))
    }

    /// Every object of type `R`, mutably, in registration order. This is how
    /// cross-cutting policies ("every Deployment runs as non-root") are written.
    pub fn iter_mut<R: Resource>(&mut self) -> impl Iterator<Item = (ObjectRef<R>, &mut R)> {
        let uid = self.uid;
        self.objects.iter_mut().enumerate().filter_map(move |(i, e)| {
            let r = ObjectRef::new(uid, i, e);
            e.downcast_mut::<R>().map(|object| (r, object))
        })
    }

    /// Refs to every object of type `R`. Use this instead of [`Chart::iter`]
    /// when the loop adds objects or dependencies to the chart.
    pub fn refs<R: Resource>(&self) -> Vec<ObjectRef<R>> {
        self.iter::<R>().map(|(r, _)| r).collect()
    }

    /// Every registered object, whatever its type, in registration order.
    pub fn objects(&self) -> impl Iterator<Item = ObjectInfo<'_>> {
        self.objects.iter().map(|e| ObjectInfo {
            path: &e.path,
            api_version: e.object.api_version(),
            kind: e.object.kind(),
            name: &e.name,
        })
    }

    /// Untyped escape hatch: `edit` runs on the JSON form of the object
    /// during synthesis, after typed changes and before chart labels,
    /// annotations and namespace. For fields the Rust type does not model.
    ///
    /// Patched content is not checked: it bypasses [`Resource::validate`],
    /// which only sees the typed value. The framework's own invariants are
    /// still enforced afterwards, as synthesis problems: `apiVersion`,
    /// `kind` and `metadata.name` must be unchanged, `metadata` must remain
    /// an object, and name, namespace, label and annotation syntax is
    /// checked.
    ///
    /// # Panics
    ///
    /// If `object` was returned by another chart.
    pub fn patch<R>(&mut self, object: &ObjectRef<R>, edit: impl Fn(&mut ApiObject) + 'static) {
        self.entry_mut(object).patches.push(Box::new(edit));
    }

    fn register_id(&mut self, path: &[String], id: &str) -> String {
        let display_path = display_path(&self.name, path, id);
        match self.id_problem(path, id) {
            Some(problem) => self.problems.push(Problem::new(&display_path, problem)),
            None => {
                self.ids.insert(display_path.clone());
            }
        }
        display_path
    }

    /// Why `id` cannot be registered under `path`, if it cannot: the one
    /// rule [`register_id`](Self::register_id) applies, and that
    /// `Include::all_or_nothing` checks before adding anything.
    fn id_problem(&self, path: &[String], id: &str) -> Option<&'static str> {
        if id.is_empty() || id.contains('/') {
            Some("ids must be non-empty and must not contain '/'")
        } else if self.ids.contains(&display_path(&self.name, path, id)) {
            Some("duplicate id in this scope")
        } else {
            None
        }
    }

    /// Produces the final JSON of every object in dependency order, each
    /// edited by `transforms`. Problems are appended to `problems`.
    pub(crate) fn render(&self, transforms: &[Transform], problems: &mut Vec<Problem>) -> Vec<ApiObject> {
        problems.extend(self.problems.iter().cloned());
        if !names::is_dns_label(&self.name) {
            problems.push(Problem::new(&self.name, "chart names must be DNS labels (lowercase alphanumerics and '-')"));
        }
        if let Some(ns) = &self.namespace
            && let Some(why) = names::namespace_problem(ns)
        {
            // The advice for an object does not apply to its chart.
            let why = if ns.is_empty() { "must not be empty: do not set it to have none" } else { why };
            problems.push(Problem::new(&self.name, format!("invalid namespace {ns:?}: it {why}")));
        }

        let order = match graph::stable_toposort(self.objects.len(), &self.dependencies) {
            Ok(order) => order,
            Err(stuck) => {
                let paths: Vec<_> = stuck.iter().map(|&i| &*self.objects[i].path).collect();
                problems.push(Problem::new(&self.name, format!("dependency cycle involving {}", paths.join(", "))));
                (0..self.objects.len()).collect()
            }
        };

        order.into_iter().map(|i| self.render_object(&self.objects[i], transforms, problems)).collect()
    }

    /// Lowering: typed object → validation → finite numbers → JSON → patches →
    /// name check → chart defaults → transforms → metadata checks.
    fn render_object(&self, entry: &Entry, transforms: &[Transform], problems: &mut Vec<Problem>) -> ApiObject {
        let path = &*entry.path;
        let mut validation = Vec::new();
        entry.object.validate(&mut validation);
        problems.extend(validation.into_iter().map(|p| Problem::new(format!("{path}: {}", p.path), p.message)));

        // Before the JSON, where they are `null` like any other.
        problems.extend(entry.object.non_finite_paths().into_iter().map(|field| {
            Problem::new(
                format!("{path}: {field}"),
                "must be a finite number: JSON has no NaN and no infinity, it would be written as null",
            )
        }));

        let kind = entry.object.kind();
        let body = match entry.object.to_json() {
            Ok(Value::Object(body)) => Some(body),
            Ok(other) => {
                let found = json_type(&other);
                problems.push(Problem::new(path, format!("{kind} must serialize to a JSON object, got {found}")));
                None
            }
            Err(e) => {
                problems.push(Problem::new(path, format!("cannot serialize {kind}: {}", serialize_failure(&e))));
                None
            }
        };
        let serialized = body.is_some();
        let mut object =
            ApiObject { path: path.to_owned(), namespaced: entry.object.namespaced(), body: body.unwrap_or_default() };
        object.body.insert("apiVersion".into(), entry.object.api_version().into());
        object.body.insert("kind".into(), kind.into());
        if !serialized {
            // Already reported; further checks would only cascade.
            return object;
        }
        for patch in &entry.patches {
            patch(&mut object);
        }

        // Identity is fixed at registration: the Rust type sets apiVersion
        // and kind, `add` sets the name. Changes are reported, not undone.
        // The namespace is not fixed here: a patch may set the object's own.
        for (field, expected) in [("apiVersion", entry.object.api_version()), ("kind", kind)] {
            let message = match drift(Some(&Value::from(expected)), object.body.get(field)) {
                None => continue,
                Some(Drift::Removed) => format!("{field} {expected:?} was removed after registration"),
                Some(Drift::Added(found) | Drift::Changed(found)) => {
                    format!("{field} changed from {expected:?} to {} after registration", shown_identity(found))
                }
            };
            problems.push(Problem::new(path, format!("{message}; apiVersion and kind are fixed by the Rust type")));
        }
        let name_intact = match object.body.get("metadata") {
            Some(Value::Object(metadata)) => {
                let message = match drift(Some(&Value::from(&*entry.name)), metadata.get("name")) {
                    None => None,
                    Some(Drift::Removed) => {
                        Some(format!("metadata.name {:?} was removed after registration", entry.name))
                    }
                    Some(Drift::Added(found) | Drift::Changed(found)) => {
                        Some(format!("renamed from {:?} to {} after registration", entry.name, shown_identity(found)))
                    }
                };
                if let Some(message) = &message {
                    problems.push(Problem::new(path, format!("{message}; names are fixed when an object is added")));
                }
                message.is_none()
            }
            found => {
                let message = match found {
                    None => "metadata is missing from the serialized object".to_owned(),
                    Some(found) => format!("metadata must be a JSON object, got {}", json_type(found)),
                };
                problems.push(Problem::new(path, message));
                // Chart defaults and metadata checks would only cascade.
                return object;
            }
        };

        for (field, defaults) in [("labels", &self.labels), ("annotations", &self.annotations)] {
            if defaults.is_empty() {
                continue;
            }
            let map = object.metadata_map(field);
            for (key, value) in defaults {
                map.entry(key).or_insert_with(|| Value::String(value.clone()));
            }
        }

        let namespace_problem = self.own_namespace_problem(&object);
        let namespace_valid = namespace_problem.is_none();
        problems.extend(namespace_problem.map(|message| Problem::new(path, message)));
        if namespace_valid
            && object.namespace().is_none()
            && let Some(namespace) = effective_namespace(object.namespaced, None, self.namespace.as_deref())
        {
            object.set_metadata("namespace", namespace.to_owned());
        }

        // The app's transforms see the object as it will be written, and
        // cannot change its identity. `Resource::validate` is not run again;
        // the metadata checks below are.
        let identity_intact = transform::apply(transforms, &mut object, problems);
        if !matches!(object.body.get("metadata"), Some(Value::Object(_))) {
            // Already reported by `transform::apply`.
            return object;
        }
        // A name a transform changed is reported, not checked.
        check_metadata(&object, name_intact && identity_intact, problems);
        // An invalid namespace is reported, not compared.
        if namespace_valid
            && let Some(handed_out) = entry.slot.handed_out()
            && namespace_moved(&object, handed_out)
        {
            problems.push(Problem::new(path, NAMESPACE_MOVED));
        }
        object
    }

    /// Why the namespace `object` sets itself, after its patches and before
    /// the chart's is applied, is refused, if it is. `null` is none, as for
    /// Kubernetes. The message shows no value: it may come from anywhere.
    fn own_namespace_problem(&self, object: &ApiObject) -> Option<String> {
        match object.body.get("metadata")?.get("namespace")? {
            Value::Null => None,
            _ if !object.namespaced => Some(format!("{} is cluster-scoped and cannot have a namespace", object.kind())),
            // The chart's, which an import writes into the objects: `render`
            // reports it once if it is invalid.
            Value::String(own) if self.namespace.as_ref() == Some(own) => None,
            Value::String(own) => {
                names::namespace_problem(own).map(|why| format!("invalid metadata.namespace: it {why}"))
            }
            _ => Some("invalid metadata.namespace: it must be a string".to_owned()),
        }
    }
}

/// The type of a JSON value, for a message: never the value, which may be
/// a secret.
fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a sequence",
        Value::Object(_) => "a mapping",
    }
}

/// An `apiVersion`, a `kind` or a `metadata.name`, for a message: as it is
/// when it is a string, since messages show identities; otherwise its type.
fn shown_identity(value: &Value) -> Cow<'static, str> {
    match value {
        Value::String(text) => Cow::Owned(format!("{text:?}")),
        other => Cow::Borrowed(json_type(other)),
    }
}

/// Why an object does not serialize. The error may come from the type's own
/// `Serialize` and quote a value, so it is never shown. Two of serde_json's
/// fixed messages are recognized, by equality, and given from here.
fn serialize_failure(error: &serde_json::Error) -> &'static str {
    const FIXED: [&str; 2] = ["key must be a string", "number out of range"];
    let error = error.to_string();
    FIXED.into_iter().find(|fixed| *fixed == error).unwrap_or(
        "its Serialize implementation failed; the error is not shown, since it may quote a value: \
         serde_json::to_value on the object gives it",
    )
}

/// The problem of an object whose namespace a reference handed out, and
/// which ends up elsewhere. It shows no namespace.
const NAMESPACE_MOVED: &str = "namespace changed after a reference gave it out: set the namespace in the object \
     before adding it, and the chart's namespace before adding objects";

/// Whether the final JSON of an object is not in the namespace `handed_out`:
/// the namespace of its identity, as the app-wide identity check computes
/// it, differs, or `metadata.namespace` is present and not a string (`null`,
/// since the others are refused before), which that identity cannot
/// describe.
fn namespace_moved(object: &ApiObject, handed_out: Option<&str>) -> bool {
    let written = object.body.get("metadata").and_then(|metadata| metadata.get("namespace"));
    written.is_some_and(|namespace| !namespace.is_string()) || rendered_identity(object).namespace() != handed_out
}

/// `metadata` is known to be an object. The name is only checked when it is
/// the registered one; a changed name has already been reported.
fn check_metadata(object: &ApiObject, check_name: bool, problems: &mut Vec<Problem>) {
    let name = object.name();
    if check_name && names::name_length_problem(name).is_some() {
        problems.push(Problem::new(&object.path, format!("invalid name {name:?}")));
    }
    let metadata = &object.body["metadata"];
    if let Some(labels) = metadata.get("labels").and_then(Value::as_object) {
        for (key, value) in labels {
            if !names::is_qualified_name(key) {
                problems.push(Problem::new(&object.path, format!("invalid label key {key:?}")));
            }
            match value.as_str() {
                Some(v) if names::is_label_value(v) => {}
                // The value is not shown: it may come from the values.
                _ => problems.push(Problem::new(&object.path, format!("invalid value for label {key:?}"))),
            }
        }
    }
    if let Some(annotations) = metadata.get("annotations").and_then(Value::as_object) {
        for key in annotations.keys().filter(|k| !names::is_qualified_name(k)) {
            problems.push(Problem::new(&object.path, format!("invalid annotation key {key:?}")));
        }
    }
}

fn display_path(chart: &str, path: &[String], id: &str) -> String {
    let mut out = chart.to_owned();
    for segment in path.iter().map(String::as_str).chain([id]) {
        out.push('/');
        out.push_str(segment);
    }
    out
}

/// A position in a chart's construct tree, handed to [`Construct::build`].
pub struct Scope<'a> {
    chart: &'a mut Chart,
    path: Vec<String>,
}

impl Scope<'_> {
    /// Id of this scope: the construct id, or the chart name at the root.
    pub fn id(&self) -> &str {
        self.path.last().unwrap_or(&self.chart.name)
    }

    /// Full path, e.g. `shop/web`.
    pub fn path(&self) -> String {
        std::iter::once(self.chart.name.as_str())
            .chain(self.path.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("/")
    }

    /// The name of the chart this scope belongs to.
    pub fn chart_name(&self) -> &str {
        &self.chart.name
    }

    /// The chart's namespace, if set: what namespaced objects without one
    /// get at synthesis.
    pub fn namespace(&self) -> Option<&str> {
        self.chart.namespace.as_deref()
    }

    /// The name of this construct, as a DNS label: the chart's name and the
    /// construct ids of [`path`](Self::path), cleaned as generated object
    /// names are (`shop/team/web` → `shop-team-web`). It is what the parent
    /// scope's [`name_for`](Self::name_for) gives for this construct's id;
    /// at the chart root, the chart's name, cleaned.
    ///
    /// A construct can name its objects, or a Helm release, with it, after
    /// where it is used rather than after its id alone: two instances with
    /// one id under different parents, or in two charts, then get different
    /// names. See [`name_for`](Self::name_for) for the limits of the rule.
    pub fn name(&self) -> String {
        self.generated_name(None)
    }

    /// The name [`add`](Self::add) generates for an object added with `id`
    /// and without a name: `<chart>-<construct ids…>-<id>`, as a DNS label.
    /// `add` calls this function, so the two never differ. It only computes
    /// a name: it registers, checks and reports nothing, and may be called
    /// before or after `add`, any number of times.
    ///
    /// `id` must follow the rules of `add`: not empty, no `/`, and not yet
    /// used by an object or a construct in this scope. `name_for` checks
    /// none of them. A name returned for an id says nothing about whether
    /// `add` will accept that id: `add` reports an invalid id as a problem,
    /// and synthesis fails.
    ///
    /// Nor does it say that the name is unique. The rule is many-to-one:
    /// the segments are joined with `-`, ASCII letters are lowercased, every
    /// other character becomes `-`, runs of `-` are merged and `-` at both
    /// ends is trimmed. So `a-b/c` and `a/b-c`, `Web` and `web`, `a_b` and
    /// `a.b` give one name, and so do a chart `shop-a` with id `b` and a
    /// chart `shop` with path `a/b`. Past 63 characters, the name is cut and
    /// ends with a hash of the joined text before cleaning: variants that
    /// differ only in case or in other characters then get different names,
    /// but `a-b/c` and `a/b-c` still give one.
    ///
    /// Synthesis refuses two objects of one kind and group with one name in
    /// one namespace, anywhere in the app. Nothing checks a name used
    /// elsewhere: in a label, a selector, a release name or another object.
    /// Ids that are lowercase DNS labels avoid case folding and the other
    /// characters; choose them so that no two paths join to the same text.
    pub fn name_for(&self, id: &str) -> String {
        self.generated_name(Some(id))
    }

    /// The one rule of generated names: the chart's name, the construct
    /// path and `id`, if any, as a DNS label.
    fn generated_name(&self, id: Option<&str>) -> String {
        let segments: Vec<&str> =
            std::iter::once(self.chart.name.as_str()).chain(self.path.iter().map(String::as_str)).chain(id).collect();
        names::dns_label(&segments)
    }

    /// Adds an object under this scope.
    ///
    /// When `metadata.name` is empty, the name [`name_for`](Self::name_for)
    /// gives for `id` (`<chart>-<construct ids…>-<id>`) is written into the
    /// object with [`Resource::set_name`]. The name is fixed from now on. The
    /// object is validated with [`Resource::validate`] during synthesis, in
    /// its final state; problems are reported by
    /// [`App::synth`](crate::App::synth).
    pub fn add<R: Resource>(&mut self, id: &str, mut resource: R) -> ObjectRef<R> {
        let path = self.chart.register_id(&self.path, id);
        if resource.name().is_none_or(str::is_empty) {
            let generated = self.name_for(id);
            resource.set_name(generated.clone());
            if resource.name() != Some(generated.as_str()) {
                let message = format!("{}: Resource::set_name does not store the name read by Resource::name", R::KIND);
                self.chart.problems.push(Problem::new(&path, message));
            }
        }
        let name: Arc<str> = resource.name().unwrap_or_default().into();
        // The namespace a reference will hand out, by the rules synthesis
        // applies. An object that does not serialize yet counts as having
        // none: synthesis compares with its final namespace anyway.
        let body = resource.to_json().ok();
        let own = body.as_ref().and_then(|body| metadata_namespace(body.get("metadata")));
        let slot = Slot::new(effective_namespace(R::NAMESPACED, own, self.chart.namespace.as_deref()));
        let entry = Entry { path: path.into(), name, object: Box::new(resource), patches: Vec::new(), slot };
        let r = ObjectRef::new(self.chart.uid, self.chart.objects.len(), &entry);
        self.chart.objects.push(entry);
        r
    }

    /// Builds a child construct in a new scope named `id`.
    pub fn construct<C: Construct>(&mut self, id: &str, construct: C) -> C::Output {
        self.chart.register_id(&self.path, id);
        let mut path = self.path.clone();
        path.push(id.to_owned());
        let mut child = Scope { chart: &mut *self.chart, path };
        construct.build(&mut child)
    }

    /// Why an object with `id` cannot be added in this scope, if it cannot:
    /// the rule [`add`](Self::add) applies when it registers the id.
    #[cfg(feature = "include")]
    pub(crate) fn id_problem(&self, id: &str) -> Option<&'static str> {
        self.chart.id_problem(&self.path, id)
    }

    /// The identity of every object of the chart, with its path, as
    /// synthesis computes it before patches: a namespaced object without a
    /// namespace takes the chart's.
    #[cfg(feature = "include")]
    pub(crate) fn chart_identities(&self) -> Vec<(Identity, String)> {
        self.chart
            .objects
            .iter()
            .map(|entry| {
                let body = entry.object.to_json().unwrap_or_default();
                let own = metadata_namespace(body.get("metadata"));
                let namespace = effective_namespace(entry.object.namespaced(), own, self.chart.namespace.as_deref());
                (
                    Identity::new(entry.object.api_version(), entry.object.kind(), namespace, &entry.name),
                    entry.path.to_string(),
                )
            })
            .collect()
    }

    /// Reports a problem at this scope, e.g. an invalid construct
    /// configuration. Synthesis fails and lists it with the others.
    ///
    /// The message is shown as it is, by the `Display` and the `Debug` of
    /// the error: it must not quote a value that may be secret.
    pub fn report(&mut self, message: impl Into<String>) {
        let problem = Problem::new(self.path(), message);
        self.chart.problems.push(problem);
    }

    /// See [`Chart::depends_on`].
    pub fn depends_on<A, B>(&mut self, dependent: &ObjectRef<A>, dependency: &ObjectRef<B>) {
        self.chart.depends_on(dependent, dependency);
    }

    /// See [`Chart::get`].
    pub fn get<R: Resource>(&self, object: &ObjectRef<R>) -> &R {
        self.chart.get(object)
    }

    /// See [`Chart::get_mut`].
    pub fn get_mut<R: Resource>(&mut self, object: &ObjectRef<R>) -> &mut R {
        self.chart.get_mut(object)
    }

    /// See [`Chart::patch`].
    pub fn patch<R>(&mut self, object: &ObjectRef<R>, edit: impl Fn(&mut ApiObject) + 'static) {
        self.chart.patch(object, edit);
    }
}
