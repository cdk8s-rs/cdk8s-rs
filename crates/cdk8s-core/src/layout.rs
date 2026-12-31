//! Output layouts that write one object per file: the application, or
//! `Layout::FilePerResource`, decides the path of each object; the core
//! checks every path and every collision before anything is written.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use crate::resource::Problem;
use crate::{object, output};

/// What a layout knows of an object: its chart, its identity and its class,
/// all fixed before the layout runs. Never its body, which may hold secrets.
///
/// `namespace` is the object's final `metadata.namespace` (the chart's
/// default applied). It is `None` for a cluster-scoped object, and also for
/// a namespaced object that neither it nor its chart puts in a namespace:
/// see [`namespace`](Self::namespace).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutEntry<'a> {
    pub(crate) chart: &'a str,
    pub(crate) api_version: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) namespace: Option<&'a str>,
    pub(crate) name: &'a str,
}

impl<'a> LayoutEntry<'a> {
    /// The name of the chart the object belongs to.
    pub fn chart(&self) -> &'a str {
        self.chart
    }

    /// `group/version`, or `version` for the core group (`v1`).
    pub fn api_version(&self) -> &'a str {
        self.api_version
    }

    /// The API group, `""` for the core group.
    pub fn group(&self) -> &'a str {
        self.api_version.rsplit_once('/').map_or("", |(group, _)| group)
    }

    /// The version of the API group.
    pub fn version(&self) -> &'a str {
        self.api_version.rsplit_once('/').map_or(self.api_version, |(_, version)| version)
    }

    /// The kind: `Deployment`.
    pub fn kind(&self) -> &'a str {
        self.kind
    }

    /// The object's final namespace: its own, or its chart's for a
    /// namespaced kind.
    ///
    /// `None` for a cluster-scoped object, and for a namespaced object that
    /// neither it nor its chart puts in a namespace (its namespace then
    /// depends on the context of the request that creates it, such as the
    /// client's default namespace). A layout cannot tell the two
    /// apart: a directory for "no namespace" receives both. To check a
    /// convention once the app is rendered, [`App::render`](crate::App::render)
    /// gives each object with its file and
    /// [`ApiObject::namespaced`](crate::ApiObject::namespaced).
    ///
    /// In an app that synthesizes, it is a DNS label. A layout also runs
    /// when synthesis is about to fail, so it can be given an invalid
    /// namespace, which is reported apart.
    pub fn namespace(&self) -> Option<&'a str> {
        self.namespace
    }

    /// `metadata.name`. The name of a hand-written object may hold any
    /// character (`:`, `/`, `..`, uppercase): encode it
    /// ([`OutputPath::encode`]) or filter it before using it in a path.
    pub fn name(&self) -> &'a str {
        self.name
    }

    /// Whether the object is a `CustomResourceDefinition`
    /// (`apiextensions.k8s.io`), from its identity, not from a file name.
    pub fn is_custom_resource_definition(&self) -> bool {
        object::is_custom_resource_definition(self.group(), self.kind)
    }

    /// The file name [`Layout::FilePerResource`](crate::Layout::FilePerResource)
    /// gives this object, for a layout that keeps the built-in file names
    /// in directories of its own. It is computed by the same function as
    /// the built-in layout, so the two never differ.
    ///
    /// - It is `<kind>-<name>.yaml`, the kind in kebab case: a `-` before
    ///   each capital that follows a lowercase letter or a digit, or that
    ///   starts a word after an acronym, then everything in lowercase
    ///   (`NetworkPolicy` → `network-policy`, `HTTPRoute` → `http-route`,
    ///   `CSIDriver` → `csi-driver`).
    /// - Every byte outside `[a-z0-9.-]`, and a leading `.`, is written
    ///   `%XX`, as by [`OutputPath::encode`]: `system:Admin` gives
    ///   `system%3A%41dmin`.
    /// - Past 244 bytes, the name is cut, never inside a `%XX`, and ends
    ///   with `-` and 16 hexadecimal digits of a stable hash of the whole
    ///   `<kind>-<name>`, then `.yaml`.
    ///
    /// The result is always a valid component of an [`OutputPath`]. Since
    /// renaming files changes the history of a deployed repository, this
    /// rule only changes with a new major version.
    ///
    /// ```
    /// use cdk8s_core::{App, LayoutEntry, OutputPath};
    ///
    /// // The built-in names, one directory per namespace.
    /// let app = App::new().custom_layout(|o: &LayoutEntry| {
    ///     let dir = OutputPath::encode(o.namespace().unwrap_or("cluster"));
    ///     OutputPath::in_dir(dir, o.resource_file_name())
    /// });
    /// ```
    pub fn resource_file_name(&self) -> String {
        crate::names::resource_file_name(self.kind, self.name)
    }
}

/// A path relative to the output directory: `<file>.yaml` or
/// `<dir>/<file>.yaml`, given component by component.
///
/// Built freely; the core checks it when the app is synthesized. Each
/// component must be made of `[A-Za-z0-9._-]` and `%XX`, must not start with
/// `.` (so never `.`, `..` or a hidden file), and must be at most 244 bytes.
/// The file name must end with `.yaml`. A separator inside a component
/// (`/`, `\`), a drive (`C:`) or an absolute path is therefore refused, never
/// interpreted. Use [`OutputPath::encode`] for text that may hold anything.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutputPath {
    components: Vec<String>,
}

impl OutputPath {
    /// `<name>`, at the root of the output directory.
    pub fn file(name: impl Into<String>) -> Self {
        Self { components: vec![name.into()] }
    }

    /// `<dir>/<name>`.
    pub fn in_dir(dir: impl Into<String>, name: impl Into<String>) -> Self {
        Self { components: vec![dir.into(), name.into()] }
    }

    /// `text` made safe as one component, as the built-in layouts do:
    /// `[a-z0-9.-]` kept, every other byte (uppercase letters included) and a
    /// leading `.` written `%XX`. Reversible, so distinct texts stay distinct.
    ///
    /// ```
    /// use cdk8s_core::OutputPath;
    /// assert_eq!(OutputPath::encode("system:Admin"), "system%3A%41dmin");
    /// assert_eq!(OutputPath::encode("../x"), "%2E.%2Fx");
    /// ```
    pub fn encode(text: &str) -> String {
        crate::names::path_safe(text)
    }

    /// The components of the path, as given: they are checked when the app
    /// is synthesized.
    pub fn components(&self) -> impl Iterator<Item = &str> {
        self.components.iter().map(String::as_str)
    }

    fn problem(&self) -> Option<&'static str> {
        output::rel_problem(&self.components.iter().map(String::as_str).collect::<Vec<_>>())
    }

    fn rel(&self) -> String {
        self.components.join("/")
    }
}

/// `/`-separated.
impl fmt::Display for OutputPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.rel())
    }
}

/// Where each object of an app is written, one object per file
/// ([`App::custom_layout`](crate::App::custom_layout)).
///
/// The layout only chooses paths: object identities, contents and the
/// writer's rules do not change. When the app is synthesized, the core
///
/// 1. calls [`path`](Self::path) for every object, and refuses any path that
///    breaks the rules of [`OutputPath`];
/// 2. for each set of objects given the same path, calls
///    [`disambiguate`](Self::disambiguate) for each of them, once; a `None`,
///    or paths that still collide, are refused;
/// 3. refuses two paths that differ only in case (`a/Web.yaml`,
///    `a/web.yaml`), which a case-insensitive file system would take for one
///    file.
///
/// Every refusal is a problem of the synthesis, reported with the others,
/// before the file system is touched. The result does not depend on the
/// order objects or charts were added, provided the layout is a function of
/// its [`LayoutEntry`].
///
/// A closure `Fn(&LayoutEntry) -> OutputPath` is a layout without
/// disambiguation:
///
/// ```
/// use cdk8s_core::{App, LayoutEntry, OutputPath};
///
/// // `<chart>/<namespace>.<kind>.<name>.yaml`, CRDs in `<chart>-crds/`
/// let app = App::new().custom_layout(|o: &LayoutEntry| {
///     let dir = if o.is_custom_resource_definition() { format!("{}-crds", o.chart()) } else { o.chart().to_owned() };
///     let stem = format!("{}.{}.{}", o.namespace().unwrap_or("_cluster"), o.kind(), o.name());
///     OutputPath::in_dir(dir, format!("{}.yaml", OutputPath::encode(&stem)))
/// });
/// ```
pub trait OutputLayout {
    /// The path of one object.
    fn path(&self, entry: &LayoutEntry<'_>) -> OutputPath;

    /// Another path for an object whose [`path`](Self::path) is also another
    /// object's, or `None` (the default) to refuse the collision.
    fn disambiguate(&self, entry: &LayoutEntry<'_>) -> Option<OutputPath> {
        let _ = entry;
        None
    }
}

impl<F: Fn(&LayoutEntry<'_>) -> OutputPath> OutputLayout for F {
    fn path(&self, entry: &LayoutEntry<'_>) -> OutputPath {
        self(entry)
    }
}

/// One object to place: its entry, its construct path (for problems) and
/// whether it clashes by identity with another object (already a problem).
pub(crate) struct Placed<'a> {
    pub(crate) entry: LayoutEntry<'a>,
    pub(crate) object_path: &'a str,
    pub(crate) identity_clash: bool,
}

/// The path of each object, in the order given, or `None` where a problem
/// was recorded. See [`OutputLayout`] for the rules. The one collision rule
/// of custom layouts and of `Layout::FilePerResource`; `hint` ends the
/// message of a collision.
pub(crate) fn place(
    layout: &dyn OutputLayout,
    objects: &[Placed<'_>],
    hint: &str,
    problems: &mut Vec<Problem>,
) -> Vec<Option<PathBuf>> {
    let checked = |path: OutputPath, object: &Placed<'_>, problems: &mut Vec<Problem>| match path.problem() {
        Some(problem) => {
            problems.push(Problem::new(object.object_path, format!("its output path {problem}")));
            None
        }
        None => Some(path),
    };
    let mut paths: Vec<Option<OutputPath>> =
        objects.iter().map(|o| checked(layout.path(&o.entry), o, problems)).collect();

    // Sets of objects sharing a path, members by construct path: independent of
    // insertion order. Objects clashing by identity are reported already.
    let shared = |paths: &[Option<OutputPath>]| -> Vec<Vec<usize>> {
        let mut by_path: BTreeMap<&OutputPath, Vec<usize>> = BTreeMap::new();
        for (i, path) in paths.iter().enumerate() {
            if let Some(path) = path
                && !objects[i].identity_clash
            {
                by_path.entry(path).or_default().push(i);
            }
        }
        let mut sets: Vec<Vec<usize>> = by_path.into_values().filter(|set| set.len() > 1).collect();
        for set in &mut sets {
            set.sort_by_key(|&i| objects[i].object_path);
        }
        sets
    };

    for set in shared(&paths) {
        let others: Vec<_> = set.iter().map(|&i| layout.disambiguate(&objects[i].entry)).collect();
        if others.iter().all(Option::is_some) {
            for (&i, other) in set.iter().zip(others) {
                paths[i] = other.and_then(|p| checked(p, &objects[i], problems));
            }
        } else {
            report_collision(&set, &paths, objects, problems, hint);
            set.iter().for_each(|&i| paths[i] = None);
        }
    }
    for set in shared(&paths) {
        report_collision(&set, &paths, objects, problems, &format!(" after disambiguation{hint}"));
        set.iter().for_each(|&i| paths[i] = None);
    }

    // Paths are unique here: each belongs to one object.
    let rels: BTreeMap<String, usize> =
        paths.iter().enumerate().filter_map(|(i, p)| p.as_ref().map(|p| (p.rel(), i))).collect();
    let mut conflicting = BTreeSet::new();
    for (first, second) in output::case_conflicts(rels.keys().map(String::as_str)) {
        // `second` may be a directory: the problem goes to the first object below it.
        let below = rels.iter().find(|(rel, _)| **rel == second || rel.starts_with(&format!("{second}/")));
        if let Some((rel, &i)) = below {
            conflicting.insert(i);
            let message = format!(
                "its output path {rel} differs only in case from {first}, which a case-insensitive file system takes \
                 for the same entry"
            );
            problems.push(Problem::new(objects[i].object_path, message));
        }
    }
    paths
        .into_iter()
        .enumerate()
        .map(|(i, p)| p.filter(|_| !conflicting.contains(&i)).map(|p| p.rel().into()))
        .collect()
}

fn report_collision(
    set: &[usize],
    paths: &[Option<OutputPath>],
    objects: &[Placed<'_>],
    problems: &mut Vec<Problem>,
    end: &str,
) {
    let first = set[0];
    let path = paths[first].as_ref().map(OutputPath::rel).unwrap_or_default();
    for &i in &set[1..] {
        let message = format!("its output path {path} is also the path of {}{end}", objects[first].object_path);
        problems.push(Problem::new(objects[i].object_path, message));
    }
}
