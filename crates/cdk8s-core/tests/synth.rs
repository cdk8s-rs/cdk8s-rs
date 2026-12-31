//! Chart and app behaviour, using small hand-written resource types so the
//! core is tested independently of any Kubernetes type crate.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use cdk8s_core::{App, Chart, Construct, Error, GENERATED_FILES_INDEX, Layout, ObjectRef, Problem, Resource, Scope};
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

impl Meta {
    fn named(name: &str) -> Self {
        Self { name: Some(name.into()), ..Default::default() }
    }
}

#[derive(Default, Serialize)]
struct ConfigMap {
    metadata: Meta,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    data: BTreeMap<String, String>,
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

#[derive(Serialize)]
struct Widget {
    metadata: Meta,
    replicas: i32,
}

impl Resource for Widget {
    const API_VERSION: &'static str = "example.com/v1";
    const KIND: &'static str = "Widget";
    const NAMESPACED: bool = true;

    fn name(&self) -> Option<&str> {
        self.metadata.name.as_deref()
    }

    fn set_name(&mut self, name: String) {
        self.metadata.name = Some(name);
    }

    fn validate(&self, problems: &mut Vec<Problem>) {
        if self.replicas > 10 {
            problems.push(Problem::new("replicas", "must be at most 10"));
        }
    }
}

fn single_file(chart: Chart) -> String {
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    let manifests = app.synthesize().expect("synthesis succeeds");
    assert_eq!(manifests.len(), 1);
    manifests.into_iter().next().unwrap().contents
}

fn problems(app: &App) -> Vec<String> {
    match app.synthesize() {
        Err(Error::Invalid(problems)) => problems.iter().map(ToString::to_string).collect(),
        other => panic!("expected validation problems, got {other:?}"),
    }
}

fn problems_of(chart: Chart) -> Vec<String> {
    let mut app = App::new();
    app.add(chart);
    problems(&app)
}

#[test]
fn chart_metadata_is_merged_and_object_values_win() {
    let mut chart =
        Chart::new("shop").namespace("prod").label("team", "a").label("tier", "web").annotation("owner", "me");
    let mut metadata = Meta::named("cfg");
    metadata.labels.insert("tier".into(), "backend".into());
    chart.add("cfg", ConfigMap { metadata, ..Default::default() });

    assert_eq!(
        single_file(chart),
        "\
apiVersion: v1
kind: ConfigMap
metadata:
  annotations:
    owner: me
  labels:
    team: a
    tier: backend
  name: cfg
  namespace: prod
"
    );
}

#[test]
fn namespace_is_only_applied_to_namespaced_kinds() {
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("role", ClusterRole { metadata: Meta::named("reader") });
    assert!(!single_file(chart).contains("namespace"));
}

#[test]
fn explicit_namespace_on_cluster_scoped_kind_is_an_error() {
    let mut chart = Chart::new("shop");
    let metadata = Meta { namespace: Some("prod".into()), ..Meta::named("reader") };
    chart.add("role", ClusterRole { metadata });
    assert_eq!(problems_of(chart), ["shop/role: ClusterRole is cluster-scoped and cannot have a namespace"]);
}

#[test]
fn names_are_generated_from_construct_paths() {
    struct Pair;
    impl Construct for Pair {
        type Output = (ObjectRef<ConfigMap>, String);
        fn build(self, scope: &mut Scope<'_>) -> Self::Output {
            (scope.add("config", ConfigMap::default()), scope.path())
        }
    }

    let mut chart = Chart::new("shop");
    let (config, path) = chart.construct("Front_End", Pair);
    assert_eq!(config.name(), "shop-front-end-config");
    assert_eq!(path, "shop/Front_End");
    assert_eq!(chart.objects().next().unwrap().path, "shop/Front_End/config");
}

#[test]
fn dependencies_reorder_objects_deterministically() {
    let mut chart = Chart::new("shop");
    let a = chart.add("a", ConfigMap::default());
    chart.add("b", ConfigMap::default());
    let c = chart.add("c", ConfigMap::default());
    chart.depends_on(&a, &c);

    let yaml = single_file(chart);
    let order: Vec<_> = yaml.lines().filter_map(|l| l.strip_prefix("  name: ")).collect();
    assert_eq!(order, ["shop-b", "shop-c", "shop-a"]);
}

#[test]
fn dependency_cycles_are_reported() {
    let mut chart = Chart::new("shop");
    let a = chart.add("a", ConfigMap::default());
    let b = chart.add("b", ConfigMap::default());
    chart.depends_on(&a, &b);
    chart.depends_on(&b, &a);
    assert_eq!(problems_of(chart), ["shop: dependency cycle involving shop/a, shop/b"]);
}

#[test]
fn cross_chart_dependencies_are_rejected() {
    let mut one = Chart::new("one");
    let mut two = Chart::new("two");
    let a = one.add("a", ConfigMap::default());
    let b = two.add("b", ConfigMap::default());
    one.depends_on(&a, &b);
    assert_eq!(problems_of(one), ["one: dependencies between objects of different charts are not supported"]);
}

#[test]
fn all_problems_are_reported_together() {
    let mut chart = Chart::new("Bad Chart").namespace("prod");
    chart.add("x", ConfigMap::default());
    chart.add("x", ConfigMap::default());
    chart.add("w", Widget { metadata: Meta::named("w"), replicas: 11 });
    let mut metadata = Meta::named("labelled");
    metadata.labels.insert("bad key!".into(), "ok".into());
    chart.add("labelled", ConfigMap { metadata, ..Default::default() });

    assert_eq!(
        problems_of(chart),
        [
            "Bad Chart/x: duplicate id in this scope",
            // Validation runs during synthesis, after the chart-level checks.
            "Bad Chart: chart names must be DNS labels (lowercase alphanumerics and '-')",
            "Bad Chart/w: replicas: must be at most 10",
            "Bad Chart/labelled: invalid label key \"bad key!\"",
            "Bad Chart/x: ConfigMap \"bad-chart-x\" is already defined by Bad Chart/x",
        ]
    );
}

#[test]
fn identical_objects_across_charts_clash() {
    let mut app = App::new();
    for name in ["one", "two"] {
        let mut chart = Chart::new(name).namespace("prod");
        chart.add("cfg", ConfigMap { metadata: Meta::named("shared"), ..Default::default() });
        app.add(chart);
    }
    app.add(Chart::new("one"));
    assert_eq!(
        problems(&app),
        ["one: duplicate chart name", "two/cfg: ConfigMap \"shared\" is already defined by one/cfg"]
    );
}

#[test]
fn patch_is_an_escape_hatch() {
    let mut chart = Chart::new("shop");
    let cfg = chart.add("cfg", ConfigMap::default());
    chart.patch(&cfg, |object| {
        object.set_label("patched", "yes").json_mut().insert("immutable".into(), true.into());
    });
    let yaml = single_file(chart);
    assert!(yaml.contains("immutable: true\n"), "{yaml}");
    assert!(yaml.contains("patched: \"yes\"\n"), "{yaml}");
}

fn sample_app(outdir: PathBuf, objects: &[&str]) -> App {
    let mut chart = Chart::new("shop");
    for id in objects {
        chart.add(id, ConfigMap::default());
    }
    chart.add("admin", ClusterRole::default());
    let mut app = App::new().outdir(outdir);
    app.add(chart);
    app
}

#[test]
fn layouts_name_files_predictably() {
    let mut app = sample_app(PathBuf::new(), &["a", "b"]);
    let paths =
        |app: &App| app.synthesize().unwrap().into_iter().map(|m| m.path.display().to_string()).collect::<Vec<_>>();

    assert_eq!(
        paths(&app),
        ["shop/cluster-role-shop-admin.yaml", "shop/config-map-shop-a.yaml", "shop/config-map-shop-b.yaml"]
    );
    app = app.layout(Layout::FilePerChart);
    assert_eq!(paths(&app), ["shop.yaml"]);
    app = app.layout(Layout::SingleFile);
    assert_eq!(paths(&app), ["manifests.yaml"]);
}

#[test]
fn synthesis_is_deterministic() {
    let build = || sample_app(PathBuf::new(), &["z", "a", "m"]).layout(Layout::SingleFile).synthesize().unwrap();
    assert_eq!(build(), build());
}

#[test]
fn synth_writes_files_and_removes_only_stale_generated_ones() {
    let outdir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("synth_writes_files");
    let _ = fs::remove_dir_all(&outdir);
    fs::create_dir_all(&outdir).unwrap();
    fs::write(outdir.join("README.md"), "user file").unwrap();

    sample_app(outdir.clone(), &["a", "b"]).synth().unwrap();
    assert!(outdir.join("shop/config-map-shop-b.yaml").is_file());

    // `b` is removed from the app: its file must disappear, user files must not.
    sample_app(outdir.clone(), &["a"]).synth().unwrap();
    assert!(!outdir.join("shop/config-map-shop-b.yaml").exists());
    assert!(outdir.join("shop/config-map-shop-a.yaml").is_file());
    assert_eq!(fs::read_to_string(outdir.join("README.md")).unwrap(), "user file");
    let index = fs::read_to_string(outdir.join(GENERATED_FILES_INDEX)).unwrap();
    let listed: Vec<_> = index.lines().skip(1).map(|line| line.split_once("  ").unwrap().1).collect();
    assert_eq!(listed, ["shop/cluster-role-shop-admin.yaml", "shop/config-map-shop-a.yaml"]);

    // Switching layout removes the now-empty chart directory.
    sample_app(outdir.clone(), &["a"]).layout(Layout::FilePerChart).synth().unwrap();
    assert!(!outdir.join("shop").exists());
    assert!(outdir.join("shop.yaml").is_file());
}
