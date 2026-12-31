//! `App::render`: every object as synthesis writes it, with its chart and
//! its file, from the same pipeline as `App::synthesize`.

use std::collections::BTreeMap;
use std::path::Path;

use cdk8s_core::{App, Chart, Error, Identity, Layout, LayoutEntry, OutputPath, RenderedObject, Resource};
use serde::Serialize;

#[derive(Default, Serialize)]
struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    labels: BTreeMap<String, String>,
}

#[derive(Default, Serialize)]
struct ConfigMap {
    metadata: Meta,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    data: BTreeMap<String, String>,
}

impl ConfigMap {
    fn named(name: &str) -> Self {
        Self { metadata: Meta { name: Some(name.into()), ..Meta::default() }, ..Self::default() }
    }

    fn in_namespace(name: &str, namespace: &str) -> Self {
        let mut config = Self::named(name);
        config.metadata.namespace = Some(namespace.into());
        config
    }
}

impl Resource for ConfigMap {
    const API_VERSION: &'static str = "v1";
    const KIND: &'static str = "ConfigMap";
    const NAMESPACED: bool = true;

    fn name(&self) -> Option<&str> {
        self.metadata.name.as_deref()
    }

    fn set_name(&mut self, name: String) {
        self.metadata.name = Some(name);
    }
}

#[derive(Default, Serialize)]
struct ClusterRole {
    metadata: Meta,
}

impl Resource for ClusterRole {
    const API_VERSION: &'static str = "rbac.authorization.k8s.io/v1";
    const KIND: &'static str = "ClusterRole";
    const NAMESPACED: bool = false;

    fn name(&self) -> Option<&str> {
        self.metadata.name.as_deref()
    }

    fn set_name(&mut self, name: String) {
        self.metadata.name = Some(name);
    }
}

/// Two charts: `web` in `prod`, with a label, a dependency added in reverse
/// order, a patch, an object in a namespace of its own and a cluster-scoped
/// one; `ops`, with no namespace, and an object that sets none. The app
/// labels every object.
fn charts() -> Vec<Chart> {
    let mut web = Chart::new("web").namespace("prod").label("team", "shop");
    let second = web.add("second", ConfigMap::named("second"));
    let first = web.add("first", ConfigMap::named("first"));
    web.depends_on(&second, &first);
    web.patch(&first, |object| {
        object.set_annotation("example.com/patched", "yes");
    });
    web.add("other", ConfigMap::in_namespace("other", "elsewhere"));
    web.add("reader", ClusterRole { metadata: Meta { name: Some("reader".into()), ..Meta::default() } });
    let mut ops = Chart::new("ops");
    ops.add("loose", ConfigMap::named("loose"));
    vec![web, ops]
}

fn app(layout: Layout) -> App {
    let mut app = App::new().layout(layout).transform("mark", |object| {
        object.set_label("example.com/rendered", "true");
        Ok(())
    });
    for chart in charts() {
        app.add(chart);
    }
    app
}

/// `<namespace or _cluster>/<chart>.<kind>.<name>.yaml`
fn by_namespace(o: &LayoutEntry) -> OutputPath {
    let dir = o.namespace().map_or_else(|| "_cluster".to_owned(), OutputPath::encode);
    OutputPath::in_dir(dir, format!("{}.{}", o.chart(), o.resource_file_name()))
}

fn custom() -> App {
    let mut app = App::new().custom_layout(by_namespace);
    for chart in charts() {
        app.add(chart);
    }
    app
}

fn summary(rendered: &[RenderedObject]) -> Vec<(&str, &str, &str, &Path)> {
    rendered.iter().map(|r| (r.chart(), r.object().kind(), r.object().name(), r.file())).collect()
}

fn problems(result: Result<impl std::fmt::Debug, Error>) -> Vec<String> {
    match result {
        Err(Error::Invalid(problems)) => problems.iter().map(ToString::to_string).collect(),
        other => panic!("expected problems, got {other:?}"),
    }
}

#[test]
fn objects_come_in_output_order_with_their_chart_and_file() {
    let p = Path::new;
    let cases = [
        (
            app(Layout::FilePerResource),
            [
                p("web/config-map-first.yaml"),
                p("web/config-map-second.yaml"),
                p("web/config-map-other.yaml"),
                p("web/cluster-role-reader.yaml"),
                p("ops/config-map-loose.yaml"),
            ],
        ),
        (app(Layout::FilePerChart), [p("web.yaml"), p("web.yaml"), p("web.yaml"), p("web.yaml"), p("ops.yaml")]),
        (app(Layout::SingleFile), [p("manifests.yaml"); 5]),
        (
            custom(),
            [
                p("prod/web.config-map-first.yaml"),
                p("prod/web.config-map-second.yaml"),
                p("elsewhere/web.config-map-other.yaml"),
                p("_cluster/web.cluster-role-reader.yaml"),
                p("_cluster/ops.config-map-loose.yaml"),
            ],
        ),
    ];
    for (app, files) in cases {
        let rendered = app.render().unwrap();
        // Charts in insertion order, then dependency order: `first` before
        // `second`, although added after it.
        let expected: Vec<_> = [
            ("web", "ConfigMap", "first"),
            ("web", "ConfigMap", "second"),
            ("web", "ConfigMap", "other"),
            ("web", "ClusterRole", "reader"),
            ("ops", "ConfigMap", "loose"),
        ]
        .into_iter()
        .zip(files)
        .map(|((chart, kind, name), file)| (chart, kind, name, file))
        .collect();
        assert_eq!(summary(&rendered), expected);
    }
}

#[test]
fn every_file_of_the_synthesis_holds_its_objects_and_only_them() {
    for app in [app(Layout::FilePerResource), app(Layout::FilePerChart), app(Layout::SingleFile), custom()] {
        let rendered = app.render().unwrap();
        let manifests = app.synthesize().unwrap();
        let mut files: BTreeMap<&Path, usize> = BTreeMap::new();
        for object in &rendered {
            *files.entry(object.file()).or_default() += 1;
        }
        let written: BTreeMap<&Path, usize> = manifests
            .iter()
            .map(|m| (m.path.as_path(), m.contents.lines().filter(|l| *l == "---").count() + 1))
            .collect();
        assert_eq!(files, written);
    }
}

#[test]
fn the_json_is_the_final_one() {
    let rendered = app(Layout::FilePerResource).render().unwrap();
    let json = |name: &str| rendered.iter().find(|r| r.object().name() == name).unwrap().object().json().clone();
    let first = json("first");
    // The patch, the chart's label and namespace, the app's transform.
    assert_eq!(first["metadata"]["annotations"]["example.com/patched"], "yes");
    assert_eq!(first["metadata"]["labels"]["team"], "shop");
    assert_eq!(first["metadata"]["labels"]["example.com/rendered"], "true");
    assert_eq!(first["metadata"]["namespace"], "prod");
    // Its own namespace wins over the chart's.
    assert_eq!(json("other")["metadata"]["namespace"], "elsewhere");
    // apiVersion and kind come from the Rust type.
    assert_eq!((first["apiVersion"].as_str(), first["kind"].as_str()), (Some("v1"), Some("ConfigMap")));
}

#[test]
fn namespaced_tells_a_cluster_scoped_object_from_one_without_a_namespace() {
    let rendered = app(Layout::FilePerResource).render().unwrap();
    let find = |name: &str| rendered.iter().find(|r| r.object().name() == name).unwrap();
    let facts = |name: &str| {
        let r = find(name);
        (r.object().namespaced(), r.object().namespace(), r.identity())
    };
    assert_eq!(facts("first"), (true, Some("prod"), Identity::new("v1", "ConfigMap", Some("prod"), "first")));
    assert_eq!(facts("other"), (true, Some("elsewhere"), Identity::new("v1", "ConfigMap", Some("elsewhere"), "other")));
    // Both have no namespace: only `namespaced` tells them apart.
    assert_eq!(facts("loose"), (true, None, Identity::new("v1", "ConfigMap", None, "loose")));
    assert_eq!(
        facts("reader"),
        (false, None, Identity::new("rbac.authorization.k8s.io/v1", "ClusterRole", None, "reader"))
    );
}

#[test]
fn render_fails_whenever_synthesis_does_with_the_same_problems() {
    // Each app has problems of one stage: configuration, rendering, the
    // app-wide identity check, a built-in layout, a custom layout.
    let mut cases: Vec<App> = Vec::new();

    let mut duplicate = App::new();
    duplicate.add(Chart::new("web"));
    duplicate.add(Chart::new("web"));
    cases.push(duplicate);

    let mut failing = App::new().transform("refuse", |_| Err("refused".into()));
    let mut chart = Chart::new("web");
    chart.add("a", ConfigMap::named("a"));
    failing.add(chart);
    cases.push(failing);

    let mut clash = App::new();
    for name in ["one", "two"] {
        let mut chart = Chart::new(name).namespace("prod");
        chart.add("same", ConfigMap::named("same"));
        clash.add(chart);
    }
    cases.push(clash);

    // The same kind and name in two namespaces of one chart: one file.
    let mut collision = App::new();
    let mut chart = Chart::new("web");
    chart.add("a", ConfigMap::in_namespace("same", "a"));
    chart.add("b", ConfigMap::in_namespace("same", "b"));
    collision.add(chart);
    cases.push(collision);

    let mut refused = App::new().custom_layout(|_: &LayoutEntry| OutputPath::file("../escape.yaml"));
    let mut chart = Chart::new("web");
    chart.add("a", ConfigMap::named("a"));
    refused.add(chart);
    cases.push(refused);

    let expected = [
        "web: duplicate chart name",
        "web/a: transform \"refuse\": refused",
        "two/same: ConfigMap \"same\" is already defined by one/same",
        "web/b: its output path web/config-map-same.yaml is also the path of web/a",
        "web/a: its output path",
    ];
    for (app, expected) in cases.into_iter().zip(expected) {
        let rendered = problems(app.render());
        assert_eq!(rendered, problems(app.synthesize()));
        assert!(rendered.iter().any(|p| p.starts_with(expected)), "{expected:?} not in {rendered:?}");
    }
}

#[test]
fn render_writes_nothing_and_gives_the_same_objects_each_time() {
    let dir = std::env::temp_dir().join(format!("cdk8s-render-{}", std::process::id()));
    let app = app(Layout::FilePerResource).outdir(&dir);
    let first = app.render().unwrap();
    assert_eq!(app.render().unwrap(), first);
    assert!(!dir.exists(), "render touched the file system");
    // The object, kept.
    let object = first.into_iter().next().unwrap().into_object();
    assert_eq!(object.json()["metadata"]["name"], "first");
}

#[test]
fn debug_never_shows_the_json() {
    let mut chart = Chart::new("web");
    let mut config = ConfigMap::named("settings");
    config.data.insert("password".into(), "VALUE-MARKER".into());
    config.data.insert("KEY-MARKER".into(), "x".into());
    chart.add("settings", config);
    let mut app = App::new();
    app.add(chart);
    let rendered = app.render().unwrap();
    for text in [format!("{rendered:?}"), format!("{rendered:#?}"), format!("{:?}", rendered[0])] {
        assert!(!text.contains("VALUE-MARKER") && !text.contains("KEY-MARKER"), "{text}");
        // What it shows instead: the chart, the identity, the file.
        assert!(text.contains("web") && text.contains("settings") && text.contains("config-map-settings.yaml"));
    }
    // The control: the JSON holds them.
    let json = serde_json::to_string(rendered[0].object().json()).unwrap();
    assert!(json.contains("VALUE-MARKER") && json.contains("KEY-MARKER"));
}

/// The YAML synthesis writes is the JSON render gives, read as Kubernetes
/// reads it, in the same order.
#[cfg(feature = "include")]
mod include {
    use std::path::PathBuf;

    use cdk8s_core::{Include, Kinds, Manifests};

    use super::*;

    cdk8s_core::untyped_resource!(Secret, "v1", "Secret", namespaced);

    const IMPORTED: &str = "\
apiVersion: v1
kind: Secret
metadata:
  name: imported
stringData:
  token: abc
---
apiVersion: v1
kind: Secret
metadata:
  name: placed
  namespace: own
";

    fn with_import(layout: Layout) -> App {
        let mut app = app(layout);
        let mut vendor = Chart::new("vendor");
        vendor.construct("secrets", Include::new(IMPORTED, Kinds::new().with::<Secret>()).namespace("vendored"));
        app.add(vendor);
        app
    }

    #[test]
    fn the_yaml_written_is_the_json_rendered() {
        for layout in [Layout::FilePerResource, Layout::FilePerChart, Layout::SingleFile] {
            let app = with_import(layout);
            let rendered = app.render().unwrap();
            let mut by_file: BTreeMap<PathBuf, Vec<serde_json::Value>> = BTreeMap::new();
            for object in &rendered {
                by_file
                    .entry(object.file().to_owned())
                    .or_default()
                    .push(serde_json::Value::Object(object.object().json().clone()));
            }
            let written: BTreeMap<PathBuf, Vec<serde_json::Value>> = app
                .synthesize()
                .unwrap()
                .into_iter()
                .map(|m| {
                    let documents = Manifests::parse(&m.contents).unwrap();
                    (m.path, documents.iter().map(|d| d.body_sensitive().clone()).collect())
                })
                .collect();
            assert_eq!(by_file, written, "{layout:?}");
        }
    }

    #[test]
    fn imported_objects_are_rendered_like_the_others() {
        let rendered = with_import(Layout::FilePerResource).render().unwrap();
        let imported: Vec<_> = rendered
            .iter()
            .filter(|r| r.chart() == "vendor")
            .map(|r| (r.identity(), r.object().namespaced(), r.file().to_owned()))
            .collect();
        assert_eq!(
            imported,
            [
                (
                    Identity::new("v1", "Secret", Some("vendored"), "imported"),
                    true,
                    PathBuf::from("vendor/secret-imported.yaml")
                ),
                (
                    Identity::new("v1", "Secret", Some("own"), "placed"),
                    true,
                    PathBuf::from("vendor/secret-placed.yaml")
                ),
            ]
        );
        // The app's transform reached them too.
        assert!(rendered.iter().all(|r| r.object().json()["metadata"]["labels"]["example.com/rendered"] == "true"));
    }

    /// Strings that YAML can misread or change: each is a value, a list item
    /// and a key of the object below.
    const HARD_STRINGS: &[&str] = &[
        // Empty, spaces, line breaks.
        "",
        " ",
        "   ",
        "\n",
        "\n\n",
        " \n ",
        // Not strings when unquoted, in YAML 1.1 or 1.2.
        "true",
        "y",
        "No",
        "off",
        "null",
        "~",
        "0777",
        "0o17",
        "0x1F",
        "1e3",
        "1_000",
        "1.20",
        ".inf",
        "12:30",
        "2024-01-01",
        // YAML syntax.
        "a: b",
        "a:",
        "a #b",
        "#a",
        "- a",
        "---",
        "...",
        "a\n---\nb\n",
        "{a}",
        "*a",
        "it's",
        "\"a\"",
        "a\\nb",
        // Spaces and line breaks around the text.
        " a ",
        "a\nb",
        "a\nb\n",
        "a\nb\n\n\n",
        "  a\nb\n",
        "a \n b \n",
        "\n  a\n",
        // Tabs.
        "\ta",
        "\ta\nb\n",
        "\t\ta\n\tb\n\n",
        " \ta\nb",
        "a\n\tb\n",
        // Other line breaks, control characters, Unicode.
        "a\rb",
        "a\r\nb\r\n",
        "a\u{85}b\u{2028}c",
        "\u{0}\u{1b}[0m\u{7f}",
        "\u{feff}a",
        "é 日本語 😀\n",
    ];

    /// An app with one object that holds each of `strings` everywhere a
    /// string can be, and that object's JSON, written here by hand rather
    /// than taken from `App::render`.
    fn with_strings(strings: &[&str]) -> (App, serde_json::Value) {
        let keys: BTreeMap<&str, &str> = strings.iter().map(|s| (*s, *s)).collect();
        let nested: Vec<_> = strings.iter().map(|s| serde_json::json!([{"a": s, "b": [s]}])).collect();
        let serde_json::Value::Object(mut body) = serde_json::json!({
            "metadata": {"name": "strings"},
            "keys": keys,
            "list": strings,
            "nested": nested,
        }) else {
            unreachable!()
        };
        let mut chart = Chart::new("strings");
        chart.add("strings", Secret(body.clone()));
        let mut app = App::new().layout(Layout::SingleFile);
        app.add(chart);
        body.insert("apiVersion".into(), "v1".into());
        body.insert("kind".into(), "Secret".into());
        (app, body.into())
    }

    /// The only object of `yaml`, read as Kubernetes reads it, is `expected`.
    fn assert_reads_as(yaml: &str, expected: &serde_json::Value) {
        let documents = Manifests::parse(yaml).unwrap();
        let read: Vec<_> = documents.iter().map(|d| d.body_sensitive()).collect();
        assert_eq!(read, [expected], "\n{yaml}");
    }

    #[test]
    fn hard_strings_are_read_back_unchanged() {
        let (app, expected) = with_strings(HARD_STRINGS);
        let manifests = app.synthesize().unwrap();
        assert_eq!(manifests.len(), 1);
        assert_reads_as(&manifests[0].contents, &expected);
    }

    /// `CDK8S_KUBECTL` names a kubectl executable, whose `kustomize` command
    /// reads the YAML, writes it again and reads it back.
    #[test]
    #[ignore = "needs CDK8S_KUBECTL"]
    fn kustomize_keeps_the_strings_that_start_with_a_tab() {
        let kubectl = std::env::var("CDK8S_KUBECTL").expect("CDK8S_KUBECTL names a kubectl executable");
        let (app, expected) =
            with_strings(&["\tx\ny\n", "\tx\ny", "\t\tx\n\n\n", "  \tx\ny\n", "\t\n", "\n\tx\n", "x\n\ty\n", "\tx"]);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("render-kustomize");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("strings.yaml"), &app.synthesize().unwrap()[0].contents).unwrap();
        std::fs::write(dir.join("kustomization.yaml"), "resources: [strings.yaml]\n").unwrap();
        let output = std::process::Command::new(kubectl).arg("kustomize").arg(&dir).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_reads_as(&String::from_utf8(output.stdout).unwrap(), &expected);
    }
}
