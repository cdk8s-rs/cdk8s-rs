use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::chart::Chart;
use crate::layout::{self, LayoutEntry, OutputLayout, OutputPath, Placed};
use crate::object::{ApiObject, Identity, rendered_identity};
use crate::output::{self, Faults};
use crate::resource::Problem;
use crate::transform::{self, Transform};
use crate::{Error, names, yaml};

/// How synthesized objects are split into files.
///
/// A later version may add layouts: a `match` on it needs a `_` arm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Layout {
    /// `<chart>/<kind>-<name>.yaml`, one object per file. Diff-friendly and
    /// stable: adding an object never renames another file.
    ///
    /// The path holds less than the identity of an object, so two different
    /// objects of one chart can get the same one:
    ///
    /// - the `-` also appears in kinds and names: a `Gateway` named
    ///   `class-x` and a `GatewayClass` named `x` are both
    ///   `gateway-class-x.yaml`;
    /// - the API group is left out: a `Service` of the core group and one
    ///   of `serving.knative.dev`, with one name;
    /// - the namespace is left out: one kind and name in two namespaces;
    /// - the case of the kind is lost: `HTTPRoute` and `HttpRoute`.
    ///
    /// Synthesis refuses them, naming both objects and the path, and writes
    /// nothing. Put the objects in different charts, or choose the paths
    /// with [`App::custom_layout`]: one directory per namespace for
    /// instance, as in the example of
    /// [`LayoutEntry::resource_file_name`].
    #[default]
    FilePerResource,
    /// `<chart>.yaml`, objects in dependency order.
    FilePerChart,
    /// `manifests.yaml`, all charts in insertion order, objects in
    /// dependency order.
    SingleFile,
}

/// A synthesized file, relative to the output directory.
///
/// Its `Debug` shows the path, the size and the number of documents, never
/// the contents, which may hold secrets. Compare `contents` directly to see
/// them in a test failure.
///
/// A later version may add fields: read these by name.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Manifest {
    /// The file, relative to the output directory: `shop/deployment-web.yaml`,
    /// with `/` on every platform.
    pub path: PathBuf,
    /// The YAML of the file: one document per object, `---` between them.
    pub contents: String,
}

impl std::fmt::Debug for Manifest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Documents are joined with `---` lines, with none before the first.
        let separators = self.contents.lines().filter(|l| *l == "---").count();
        let documents = if self.contents.is_empty() { 0 } else { separators + 1 };
        f.debug_struct("Manifest")
            .field("path", &self.path)
            .field("bytes", &self.contents.len())
            .field("documents", &documents)
            .finish_non_exhaustive()
    }
}

/// A complete Kubernetes application: a set of charts synthesized together.
///
/// Its `Debug` shows the names of its transforms, never their closures.
#[derive(Debug)]
pub struct App {
    outdir: PathBuf,
    layout: Chosen,
    transforms: Vec<Transform>,
    charts: Vec<Chart>,
}

/// An object of the app as [`App::render`] gives it: its final JSON, the
/// chart it belongs to and the file the layout writes it to.
///
/// The JSON ([`object`](Self::object), then [`ApiObject::json`]) is what
/// synthesis writes. **It may hold secrets**: the data of a Secret, values
/// a Helm chart rendered. `Debug`, `{:#?}` included, shows the chart, the
/// identity and the file, never the JSON.
#[derive(Clone, PartialEq)]
pub struct RenderedObject {
    chart: String,
    object: ApiObject,
    file: PathBuf,
}

impl RenderedObject {
    /// The name of the cdk8s [`Chart`] that holds the object, whatever its
    /// source: for an object imported with `Include` or rendered from a
    /// Helm chart, the cdk8s chart that holds it, not the name of the
    /// source.
    pub fn chart(&self) -> &str {
        &self.chart
    }

    /// The object as it is written: after its patches, the chart's labels,
    /// annotations and namespace, and the app's transforms.
    pub fn object(&self) -> &ApiObject {
        &self.object
    }

    /// The object, for code that keeps it.
    pub fn into_object(self) -> ApiObject {
        self.object
    }

    /// The object's identity in the cluster, as synthesis checks it across
    /// the app: group, kind, final namespace and name.
    pub fn identity(&self) -> Identity {
        rendered_identity(&self.object)
    }

    /// The file the object is written to, relative to the output
    /// directory: the [`Manifest::path`] of the manifest that holds it.
    /// With [`Layout::FilePerChart`] and [`Layout::SingleFile`], several
    /// objects share a file, in the order [`App::render`] gives them.
    pub fn file(&self) -> &Path {
        &self.file
    }
}

impl std::fmt::Debug for RenderedObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderedObject")
            .field("chart", &self.chart)
            .field("identity", &self.identity())
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

/// The paths of [`Layout::FilePerResource`].
fn file_per_resource(entry: &LayoutEntry<'_>) -> OutputPath {
    OutputPath::in_dir(names::path_safe(entry.chart()), entry.resource_file_name())
}

/// What to do about two objects [`file_per_resource`] gives one path.
const FILE_PER_RESOURCE_COLLISION_HINT: &str =
    "; put the objects in different charts, or choose their paths with App::custom_layout";

/// The layout of an app: built in, or the application's.
enum Chosen {
    Builtin(Layout),
    Custom(Box<dyn OutputLayout>),
}

impl std::fmt::Debug for Chosen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Builtin(layout) => layout.fmt(f),
            Self::Custom(_) => f.write_str("Custom"),
        }
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    /// An app writing [`Layout::FilePerResource`] output to `dist/`.
    pub fn new() -> Self {
        Self {
            outdir: PathBuf::from("dist"),
            layout: Chosen::Builtin(Layout::default()),
            transforms: Vec::new(),
            charts: Vec::new(),
        }
    }

    /// The directory [`synth`](Self::synth) writes to, `dist` (relative to
    /// the current directory) by default. [`synthesize`](Self::synthesize)
    /// does not use it.
    pub fn outdir(mut self, outdir: impl Into<PathBuf>) -> Self {
        self.outdir = outdir.into();
        self
    }

    /// A built-in layout, in place of any layout chosen before.
    pub fn layout(mut self, layout: Layout) -> Self {
        self.layout = Chosen::Builtin(layout);
        self
    }

    /// The application's own layout, one object per file, in place of any
    /// layout chosen before. See [`OutputLayout`] for the paths it may give
    /// and the checks the core makes before anything is written; the writer
    /// then applies its usual rules (`docs/ARCHITECTURE.md`, "Output writer").
    pub fn custom_layout(mut self, layout: impl OutputLayout + 'static) -> Self {
        self.layout = Chosen::Custom(Box::new(layout));
        self
    }

    /// Adds a transform: `transform` runs on the JSON of every object of the
    /// app, at synthesis, for rules that hold whatever the object's Rust
    /// type, version or origin (written in Rust, imported with `Include`,
    /// rendered by a Helm chart): pinning images, annotating every object of
    /// a group and kind.
    ///
    /// ```
    /// use cdk8s_core::App;
    ///
    /// // Every Job of the app, whatever its version or Rust type.
    /// let app = App::new().transform("annotate-jobs", |object| {
    ///     if (object.group(), object.kind()) == ("batch", "Job") {
    ///         object.set_annotation("example.com/owner", "platform");
    ///     }
    ///     Ok(())
    /// });
    /// ```
    ///
    /// Each object passes through the transforms in the order they were
    /// added; the objects are visited chart by chart, in the order the
    /// charts were added, then in their output order. A transform sees the
    /// object as it will be written: after its patches
    /// ([`Chart::patch`](crate::Chart::patch)) and after the chart's labels,
    /// annotations and namespace.
    ///
    /// - **The identity cannot change.** `apiVersion`, `kind`,
    ///   `metadata.name` and `metadata.namespace` must keep their exact
    ///   value, or their absence, and `metadata` must remain an object.
    ///   A change is a problem of the synthesis, naming the transform and
    ///   the field.
    /// - **Checks.** [`Resource::validate`](crate::Resource::validate) is
    ///   not run again: like a patch, a transform is not checked against the
    ///   object's type. Names, labels and annotations still are.
    /// - **Errors.** An `Err` is a problem of the synthesis, with the
    ///   object's path, the transform's name and the message, which should
    ///   not quote a value of the object. The message stays on one line:
    ///   control characters (`\n`, `\r`, `\t`, `\u{1b}`…) and the Unicode
    ///   line and paragraph separators are written as escapes (`\n`), and a
    ///   backslash as `\\`, so that `\n` always means an escaped line
    ///   break; the rest is kept as it is. A transform that fails or changes
    ///   the identity stops the chain for that object; the other objects go
    ///   through every transform, so that every problem is reported at once.
    ///   A panic is not caught.
    /// - **Names.** `name` must be non-empty and unique in the app;
    ///   otherwise synthesis fails and no transform runs.
    ///
    /// Synthesis fails on any problem, so nothing is written:
    /// [`synth`](Self::synth) calls the writer only after a successful
    /// synthesis. The core visits objects in a fixed order; the output is
    /// deterministic as long as the transforms are.
    pub fn transform(
        mut self,
        name: impl Into<String>,
        transform: impl Fn(&mut ApiObject) -> Result<(), String> + 'static,
    ) -> Self {
        self.transforms.push(Transform::new(name.into(), Box::new(transform)));
        self
    }

    /// Adds a chart. Chart names must be unique in the app, which
    /// synthesis checks; the order of charts is the order of
    /// [`Layout::SingleFile`] and does not change other layouts' files.
    pub fn add(&mut self, chart: Chart) -> &mut Self {
        self.charts.push(chart);
        self
    }

    /// The charts, in the order they were added.
    pub fn charts(&self) -> &[Chart] {
        &self.charts
    }

    /// Synthesizes every chart in memory, without touching the file system.
    /// It is [`render`](Self::render), written as YAML.
    ///
    /// Returns all problems found (invalid objects, cycles, name clashes…)
    /// at once. The manifests are sorted by path.
    pub fn synthesize(&self) -> Result<Vec<Manifest>, Error> {
        // Each file holds its objects in output order.
        let mut files: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
        for RenderedObject { object, file, .. } in self.render()? {
            files.entry(file).or_default().push(yaml::to_document(&Value::Object(object.body))?);
        }
        Ok(files.into_iter().map(|(path, docs)| Manifest { path, contents: yaml::join_documents(&docs) }).collect())
    }

    /// Every object of the app as synthesis writes it, without YAML and
    /// without touching the file system: its final JSON, its chart and its
    /// file.
    ///
    /// The objects come in output order: the charts in the order they were
    /// added, then each chart's objects in dependency order, which is the
    /// order of [`Layout::SingleFile`]. [`synthesize`](Self::synthesize) is
    /// this, written as YAML: the two cannot disagree. Rendering fails, with
    /// every problem at once ([`Error::Invalid`]), whenever synthesis would,
    /// a path the layout refuses included; there is no partial result.
    /// Synthesis can only fail further while writing YAML ([`Error::Yaml`]).
    ///
    /// ```
    /// use cdk8s_core::{App, Chart, Identity};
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
    /// let mut chart = Chart::new("hello").namespace("demo");
    /// chart.add("config", ConfigMap { data: [("greeting".into(), "hi".into())].into(), ..Default::default() });
    /// let mut app = App::new();
    /// app.add(chart);
    ///
    /// let rendered = app.render()?;
    /// assert_eq!(rendered[0].chart(), "hello");
    /// assert_eq!(rendered[0].identity(), Identity::new("v1", "ConfigMap", Some("demo"), "hello-config"));
    /// assert_eq!(rendered[0].file().to_str(), Some("hello/config-map-hello-config.yaml"));
    /// // The final JSON: the chart's namespace is applied.
    /// assert_eq!(rendered[0].object().json()["metadata"]["namespace"], "demo");
    /// # Ok::<(), cdk8s_core::Error>(())
    /// ```
    pub fn render(&self) -> Result<Vec<RenderedObject>, Error> {
        let mut problems = Vec::new();

        let mut chart_names = BTreeSet::new();
        for chart in &self.charts {
            if !chart_names.insert(chart.name()) {
                problems.push(Problem::new(chart.name(), "duplicate chart name"));
            }
        }

        // Transforms that cannot be told apart run on nothing.
        let configuration = transform::configuration_problems(&self.transforms);
        let transforms = if configuration.is_empty() { self.transforms.as_slice() } else { &[] };
        problems.extend(configuration);

        let rendered: Vec<_> =
            self.charts.iter().map(|chart| (chart, chart.render(transforms, &mut problems))).collect();

        // Two objects with the same identity would overwrite each other in the cluster.
        let mut identities = BTreeMap::new();
        let mut clashing = BTreeSet::new();
        for (_, objects) in &rendered {
            for object in objects {
                if let Some(first) = identities.insert(rendered_identity(object), object.path()) {
                    clashing.insert(object.path());
                    let message = format!("{} {:?} is already defined by {first}", object.kind(), object.name());
                    problems.push(Problem::new(object.path(), message));
                }
            }
        }

        let files = self.place_all(&rendered, &clashing, &mut problems);
        if !problems.is_empty() {
            return Err(Error::Invalid(problems));
        }
        // Without a problem, the layout placed every object.
        let objects = rendered.into_iter().flat_map(|(chart, objects)| objects.into_iter().map(move |o| (chart, o)));
        Ok(objects
            .zip(files)
            .filter_map(|((chart, object), file)| {
                Some(RenderedObject { chart: chart.name().to_owned(), object, file: file? })
            })
            .collect())
    }

    /// The file of each object, in output order, or `None` where a problem
    /// was recorded: the layout's rules, custom or built in.
    fn place_all(
        &self,
        rendered: &[(&Chart, Vec<ApiObject>)],
        clashing: &BTreeSet<&str>,
        problems: &mut Vec<Problem>,
    ) -> Vec<Option<PathBuf>> {
        let objects = rendered.iter().flat_map(|(chart, objects)| objects.iter().map(move |o| (*chart, o)));
        let place = |layout: &dyn OutputLayout, hint: &str, problems: &mut Vec<Problem>| {
            let placed: Vec<_> = objects
                .clone()
                .map(|(chart, object)| Placed {
                    entry: LayoutEntry {
                        chart: chart.name(),
                        api_version: object.api_version(),
                        kind: object.kind(),
                        namespace: object.namespace(),
                        name: object.name(),
                    },
                    object_path: object.path(),
                    identity_clash: clashing.contains(object.path()),
                })
                .collect();
            layout::place(layout, &placed, hint, problems)
        };
        match &self.layout {
            Chosen::Custom(custom) => place(custom.as_ref(), "", problems),
            Chosen::Builtin(Layout::FilePerResource) => {
                place(&file_per_resource, FILE_PER_RESOURCE_COLLISION_HINT, problems)
            }
            Chosen::Builtin(Layout::FilePerChart) => {
                objects.map(|(chart, _)| Some(PathBuf::from(names::file_name(chart.name(), ".yaml")))).collect()
            }
            Chosen::Builtin(Layout::SingleFile) => objects.map(|_| Some(PathBuf::from("manifests.yaml"))).collect(),
        }
    }

    /// Synthesizes the app and writes it to the output directory.
    ///
    /// Files written by a previous run that are no longer produced are
    /// deleted. The writer only overwrites or deletes files it wrote itself
    /// and that nobody modified since, as recorded with their SHA-256 in
    /// [`GENERATED_FILES_INDEX`](crate::GENERATED_FILES_INDEX); anything else is reported as
    /// [`Error::Output`]. It never follows symbolic links. Unchanged files are
    /// not rewritten.
    ///
    /// On error, the output directory is left as it was. If the process is
    /// killed instead, the next `synth()` finishes the job. See
    /// `docs/ARCHITECTURE.md`, section "Output writer", for the guarantees
    /// and their limits.
    pub fn synth(&self) -> Result<Vec<Manifest>, Error> {
        let manifests = self.synthesize()?;
        output::write(&self.outdir, &manifests, &mut Faults::default())?;
        Ok(manifests)
    }
}
