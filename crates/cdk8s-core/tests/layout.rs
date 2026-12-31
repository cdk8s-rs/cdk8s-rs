//! Custom output layouts (`App::custom_layout`): the paths a layout may give,
//! the collisions the core refuses, and the writer's rules, unchanged.
//! The writer itself is tested in `tests/writer.rs` and `src/output.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use cdk8s_core::{App, Chart, Error, Layout, LayoutEntry, Manifest, OutputLayout, OutputPath, Resource};
use serde::Serialize;

#[derive(Clone, Default, Serialize)]
struct Meta {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
}

macro_rules! kind {
    ($name:ident, $api:literal, $kind:literal, $namespaced:literal) => {
        #[derive(Clone, Default, Serialize)]
        struct $name {
            metadata: Meta,
        }
        impl Resource for $name {
            const API_VERSION: &'static str = $api;
            const KIND: &'static str = $kind;
            const NAMESPACED: bool = $namespaced;
            fn name(&self) -> Option<&str> {
                Some(&self.metadata.name)
            }
            fn set_name(&mut self, name: String) {
                self.metadata.name = name;
            }
        }
    };
}

kind!(ConfigMap, "v1", "ConfigMap", true);
kind!(Secret, "v1", "Secret", true);
kind!(Role, "rbac.authorization.k8s.io/v1", "Role", true);
kind!(RoleBinding, "rbac.authorization.k8s.io/v1", "RoleBinding", true);
kind!(ClusterRole, "rbac.authorization.k8s.io/v1", "ClusterRole", false);
kind!(Crd, "apiextensions.k8s.io/v1", "CustomResourceDefinition", false);
// Same kind name, another group: not a CRD.
kind!(FakeCrd, "example.com/v1", "CustomResourceDefinition", false);
kind!(HttpRoute, "gateway.networking.k8s.io/v1", "HTTPRoute", true);
// The same group, and a kind that differs only in case.
kind!(HttpRouteOtherCase, "gateway.networking.k8s.io/v1", "HttpRoute", true);
kind!(Gateway, "gateway.networking.k8s.io/v1", "Gateway", true);
kind!(GatewayClass, "gateway.networking.k8s.io/v1", "GatewayClass", false);
kind!(Service, "v1", "Service", true);
kind!(KnativeService, "serving.knative.dev/v1", "Service", true);

fn meta(name: &str, namespace: Option<&str>) -> Meta {
    Meta { name: name.into(), namespace: namespace.map(Into::into) }
}

fn paths(manifests: &[Manifest]) -> Vec<String> {
    manifests.iter().map(|m| m.path.to_str().unwrap().to_owned()).collect()
}

fn problems(error: Error) -> Vec<String> {
    match error {
        Error::Invalid(problems) => problems.iter().map(ToString::to_string).collect(),
        other => panic!("expected problems, got {other:?}"),
    }
}

/// `<chart>/<Kind>.<name>.yaml`, the name encoded.
fn kind_dot_name(o: &LayoutEntry) -> OutputPath {
    OutputPath::in_dir(o.chart(), format!("{}.{}.yaml", o.kind(), OutputPath::encode(o.name())))
}

// ---------------------------------------------------------------------------
// The layout of cdk8s-gitops 0.35.1 `CustomApp` (`resourceFileName`,
// `splitCollidingFiles`, `moveCrds`), one chart per app directory.

/// `[Kind, namespace?, name].join(".")`, every character outside
/// `[0-9a-zA-Z-_.]` removed, then `.k8s.yaml`. CRDs in `<app>-crds/`; the
/// namespace only for objects whose file would collide.
struct CustomAppLayout;

impl CustomAppLayout {
    fn file(parts: &[&str]) -> String {
        let name: String =
            parts.join(".").chars().filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c)).collect();
        format!("{name}.k8s.yaml")
    }

    fn dir(o: &LayoutEntry) -> String {
        if o.is_custom_resource_definition() { format!("{}-crds", o.chart()) } else { o.chart().to_owned() }
    }
}

impl OutputLayout for CustomAppLayout {
    fn path(&self, o: &LayoutEntry) -> OutputPath {
        OutputPath::in_dir(Self::dir(o), Self::file(&[o.kind(), o.name()]))
    }

    fn disambiguate(&self, o: &LayoutEntry) -> Option<OutputPath> {
        let namespace = o.namespace()?;
        Some(OutputPath::in_dir(Self::dir(o), Self::file(&[o.kind(), namespace, o.name()])))
    }
}

fn custom_app_charts() -> Vec<Chart> {
    let mut xo = Chart::new("xo-ccm");
    xo.add("cr", ClusterRole { metadata: meta("system:xenorchestra-cloud-controller-manager", None) });
    xo.add(
        "rb",
        RoleBinding {
            metadata: meta(
                "system:xenorchestra-cloud-controller-manager:extension-apiserver-authentication-reader",
                Some("kube-system"),
            ),
        },
    );
    let mut cert = Chart::new("cert-manager");
    cert.add("crd", Crd { metadata: meta("certificates.cert-manager.io", None) });
    cert.add("role", Role { metadata: meta("cert-manager-startupapicheck:create-cert", Some("cert-manager")) });
    // A SharedSecret: the same Secret in two namespaces
    let mut shared = Chart::new("monitoring");
    shared.add("a", Secret { metadata: meta("registry", Some("victoria-metrics")) });
    shared.add("b", Secret { metadata: meta("registry", Some("node-exporter")) });
    vec![xo, cert, shared]
}

#[test]
fn the_custom_app_layout_is_reproduced_without_changing_identities() {
    let app = |layout: Option<CustomAppLayout>| {
        let mut app = match layout {
            Some(layout) => App::new().custom_layout(layout),
            None => App::new().layout(Layout::SingleFile),
        };
        for chart in custom_app_charts() {
            app.add(chart);
        }
        app
    };
    let custom = app(Some(CustomAppLayout)).synthesize().unwrap();
    // The file names cdk8s-gitops gives these objects; manifests are sorted by
    // path, component by component.
    assert_eq!(
        paths(&custom),
        [
            "cert-manager/Role.cert-manager-startupapicheckcreate-cert.k8s.yaml",
            "cert-manager-crds/CustomResourceDefinition.certificates.cert-manager.io.k8s.yaml",
            "monitoring/Secret.node-exporter.registry.k8s.yaml",
            "monitoring/Secret.victoria-metrics.registry.k8s.yaml",
            "xo-ccm/ClusterRole.systemxenorchestra-cloud-controller-manager.k8s.yaml",
            "xo-ccm/RoleBinding.systemxenorchestra-cloud-controller-managerextension-apiserver-authentication-reader.k8s.yaml",
        ]
    );
    // The same documents as in one file: only paths change, identities and
    // contents do not.
    let single = app(None).synthesize().unwrap();
    let documents: BTreeSet<_> = single[0].contents.split("\n---\n").map(|d| d.trim_end().to_owned()).collect();
    assert_eq!(custom.iter().map(|m| m.contents.trim_end().to_owned()).collect::<BTreeSet<_>>(), documents);
    assert_eq!(documents.len(), 6);

    // What G1 is for: the default layout refuses the same Secret in two namespaces.
    let mut default = App::new();
    for chart in custom_app_charts() {
        default.add(chart);
    }
    assert_eq!(
        problems(default.synthesize().unwrap_err()),
        [collision("monitoring/b", "monitoring/secret-registry.yaml", "monitoring/a")]
    );
}

#[test]
fn the_custom_app_layout_writes_through_the_writer() {
    let sandbox = Sandbox::new("custom-app");
    let mut app = App::new().outdir(sandbox.dist()).custom_layout(CustomAppLayout);
    for chart in custom_app_charts() {
        app.add(chart);
    }
    let written = app.synth().unwrap();
    let index = sandbox.read("dist/.generated-files");
    for manifest in &written {
        let rel = manifest.path.to_str().unwrap();
        assert_eq!(sandbox.read(&format!("dist/{rel}")), manifest.contents);
        assert!(index.contains(&format!("  {rel}\n")), "{rel} not in the index:\n{index}");
    }
    // Run again: nothing to change.
    let before = sandbox.snapshot();
    app.synth().unwrap();
    assert_eq!(sandbox.snapshot(), before);
}

// ---------------------------------------------------------------------------
// Collisions.

/// The problem `Layout::FilePerResource` reports for `object`.
fn collision(object: &str, path: &str, other: &str) -> String {
    format!(
        "{object}: its output path {path} is also the path of {other}; put the objects in different charts, or choose \
         their paths with App::custom_layout"
    )
}

type Add = fn(&mut Chart);

/// Two different objects to which `Layout::FilePerResource` gives one file
/// name, one row per reason: the file name, then what adds `a` and `b`.
const SAME_FILE: [(&str, Add, Add); 4] = [
    // The boundary between the kind and the name.
    (
        "gateway-class-x.yaml",
        |chart| drop(chart.add("a", Gateway { metadata: meta("class-x", None) })),
        |chart| drop(chart.add("b", GatewayClass { metadata: meta("x", None) })),
    ),
    // The API group.
    (
        "service-web.yaml",
        |chart| drop(chart.add("a", Service { metadata: meta("web", None) })),
        |chart| drop(chart.add("b", KnativeService { metadata: meta("web", None) })),
    ),
    // The namespace.
    (
        "config-map-web.yaml",
        |chart| drop(chart.add("a", ConfigMap { metadata: meta("web", Some("one")) })),
        |chart| drop(chart.add("b", ConfigMap { metadata: meta("web", Some("two")) })),
    ),
    // The case of the kind.
    (
        "http-route-web.yaml",
        |chart| drop(chart.add("a", HttpRoute { metadata: meta("web", None) })),
        |chart| drop(chart.add("b", HttpRouteOtherCase { metadata: meta("web", None) })),
    ),
];

fn shop_of(adds: &[Add]) -> Chart {
    let mut chart = Chart::new("shop").namespace("prod");
    adds.iter().for_each(|add| add(&mut chart));
    chart
}

#[test]
fn file_per_resource_refuses_two_objects_with_one_path() {
    for (file, a, b) in SAME_FILE {
        // Whatever the order, `b` is reported, and `a` named.
        for order in [[a, b], [b, a]] {
            let mut app = App::new().layout(Layout::FilePerResource);
            app.add(shop_of(&order));
            let expected = [collision("shop/b", &format!("shop/{file}"), "shop/a")];
            assert_eq!(problems(app.render().unwrap_err()), expected);
            assert_eq!(problems(app.synthesize().unwrap_err()), expected);
        }
    }
}

#[test]
fn objects_that_would_share_a_file_are_accepted_elsewhere() {
    for (file, a, b) in SAME_FILE {
        // The layouts that put several objects in a file write both.
        for (layout, path) in [(Layout::FilePerChart, "shop.yaml"), (Layout::SingleFile, "manifests.yaml")] {
            let mut app = App::new().layout(layout);
            app.add(shop_of(&[a, b]));
            let manifests = app.synthesize().unwrap();
            assert_eq!(paths(&manifests), [path]);
            assert_eq!(manifests[0].contents.matches("apiVersion: ").count(), 2, "{file}: {}", manifests[0].contents);
        }
        // Two charts are two directories.
        let mut app = App::new().layout(Layout::FilePerResource);
        for (name, add) in [("one", a), ("two", b)] {
            let mut chart = Chart::new(name).namespace("prod");
            add(&mut chart);
            app.add(chart);
        }
        assert_eq!(paths(&app.synthesize().unwrap()), [format!("one/{file}"), format!("two/{file}")]);
        // A custom layout can tell them apart, by their whole identity.
        let mut app = App::new().custom_layout(|o: &LayoutEntry| {
            let parts = [o.group(), o.kind(), o.namespace().unwrap_or_default(), o.name()];
            OutputPath::in_dir(o.chart(), format!("o_{}.yaml", parts.map(OutputPath::encode).join("_")))
        });
        app.add(shop_of(&[a, b]));
        assert_eq!(app.synthesize().unwrap().len(), 2, "{file}");
    }
}

#[test]
fn file_per_resource_names_one_object_for_every_other() {
    let app = |order: [&str; 3]| {
        let mut chart = Chart::new("shop");
        for id in order {
            chart.add(id, ConfigMap { metadata: meta("web", Some(id)) });
        }
        let mut app = App::new().layout(Layout::FilePerResource);
        app.add(chart);
        app
    };
    for order in [["x", "y", "z"], ["z", "y", "x"], ["y", "z", "x"]] {
        assert_eq!(
            problems(app(order).synthesize().unwrap_err()),
            [
                collision("shop/y", "shop/config-map-web.yaml", "shop/x"),
                collision("shop/z", "shop/config-map-web.yaml", "shop/x"),
            ]
        );
    }
}

#[test]
fn a_file_per_resource_collision_touches_nothing() {
    let sandbox = Sandbox::new("file-per-resource-collision");
    let app = |adds: &[Add]| {
        let mut app = App::new().outdir(sandbox.dist()).layout(Layout::FilePerResource);
        app.add(shop_of(adds));
        app
    };
    let (file, a, b) = SAME_FILE[0];
    app(&[a]).synth().unwrap();
    assert!(sandbox.read(&format!("dist/shop/{file}")).contains("kind: Gateway\n"));

    // `refused` checks that the previous output is still there, unchanged.
    let refused = app(&[a, b]);
    assert_eq!(sandbox.refused(&refused), refused.render().unwrap_err().to_string());
    fs::remove_dir_all(sandbox.dist()).unwrap();
    sandbox.refused(&refused);
    assert!(!sandbox.dist().exists());
}

#[test]
fn same_kind_and_name_in_two_namespaces() {
    let chart = || {
        let mut chart = Chart::new("shop");
        chart.add("a", ConfigMap { metadata: meta("config", Some("one")) });
        chart.add("b", ConfigMap { metadata: meta("config", Some("two")) });
        chart
    };
    // Without disambiguation: refused, naming both objects.
    let mut app = App::new().custom_layout(kind_dot_name);
    app.add(chart());
    assert_eq!(
        problems(app.synthesize().unwrap_err()),
        ["shop/b: its output path shop/ConfigMap.config.yaml is also the path of shop/a"]
    );
    // With it: both files, and nobody else renamed.
    let mut app = App::new().custom_layout(CustomAppLayout);
    app.add(chart());
    let mut other = chart();
    other.add("c", ConfigMap { metadata: meta("alone", Some("one")) });
    let mut app2 = App::new().custom_layout(CustomAppLayout);
    app2.add(other);
    assert_eq!(
        paths(&app.synthesize().unwrap()),
        ["shop/ConfigMap.one.config.k8s.yaml", "shop/ConfigMap.two.config.k8s.yaml"]
    );
    assert_eq!(
        paths(&app2.synthesize().unwrap()),
        ["shop/ConfigMap.alone.k8s.yaml", "shop/ConfigMap.one.config.k8s.yaml", "shop/ConfigMap.two.config.k8s.yaml"]
    );
}

#[test]
fn different_kinds_with_the_same_name() {
    let mut chart = Chart::new("shop");
    chart.add("a", ConfigMap { metadata: meta("web", Some("one")) });
    chart.add("b", Secret { metadata: meta("web", Some("one")) });
    let mut app = App::new().custom_layout(kind_dot_name);
    app.add(chart);
    assert_eq!(paths(&app.synthesize().unwrap()), ["shop/ConfigMap.web.yaml", "shop/Secret.web.yaml"]);
}

#[test]
fn a_disambiguation_that_still_collides_is_refused() {
    struct Same;
    impl OutputLayout for Same {
        fn path(&self, _: &LayoutEntry) -> OutputPath {
            OutputPath::file("all.yaml")
        }
        fn disambiguate(&self, _: &LayoutEntry) -> Option<OutputPath> {
            Some(OutputPath::file("again.yaml"))
        }
    }
    let mut chart = Chart::new("shop");
    chart.add("a", ConfigMap { metadata: meta("a", Some("one")) });
    chart.add("b", ConfigMap { metadata: meta("b", Some("one")) });
    let mut app = App::new().custom_layout(Same);
    app.add(chart);
    assert_eq!(
        problems(app.synthesize().unwrap_err()),
        ["shop/b: its output path again.yaml is also the path of shop/a after disambiguation"]
    );
}

#[test]
fn a_disambiguated_path_is_checked_too() {
    struct Bad;
    impl OutputLayout for Bad {
        fn path(&self, _: &LayoutEntry) -> OutputPath {
            OutputPath::file("all.yaml")
        }
        fn disambiguate(&self, o: &LayoutEntry) -> Option<OutputPath> {
            Some(OutputPath::file(format!("../{}.yaml", o.name())))
        }
    }
    let mut chart = Chart::new("shop");
    chart.add("a", ConfigMap { metadata: meta("a", Some("one")) });
    chart.add("b", ConfigMap { metadata: meta("b", Some("one")) });
    let mut app = App::new().custom_layout(Bad);
    app.add(chart);
    assert_eq!(
        problems(app.synthesize().unwrap_err()),
        [
            "shop/a: its output path has a path component starting with '.' ('.', '..' or a hidden file)",
            "shop/b: its output path has a path component starting with '.' ('.', '..' or a hidden file)",
        ]
    );
}

#[test]
fn paths_differing_only_in_case_are_refused() {
    // Files: `shop/web.yaml` and `shop/Web.yaml`
    let mut chart = Chart::new("shop");
    chart.add("a", ConfigMap { metadata: meta("web", Some("one")) });
    chart.add("b", ConfigMap { metadata: meta("Web", Some("one")) });
    let mut app = App::new().custom_layout(|o: &LayoutEntry| OutputPath::in_dir("shop", format!("{}.yaml", o.name())));
    app.add(chart);
    assert_eq!(
        problems(app.synthesize().unwrap_err()),
        ["shop/a: its output path shop/web.yaml differs only in case from shop/Web.yaml, which a \
             case-insensitive file system takes for the same entry"]
    );
    // Directories: `Shop/a.yaml` and `shop/b.yaml`, from the names `Shop.a` and `shop.b`
    let mut chart = Chart::new("shop");
    chart.add("a", ConfigMap { metadata: meta("Shop.a", Some("one")) });
    chart.add("b", ConfigMap { metadata: meta("shop.b", Some("one")) });
    let mut app = App::new().custom_layout(|o: &LayoutEntry| {
        let (dir, file) = o.name().split_once('.').unwrap();
        OutputPath::in_dir(dir, format!("{file}.yaml"))
    });
    app.add(chart);
    assert_eq!(
        problems(app.synthesize().unwrap_err()),
        ["shop/b: its output path shop/b.yaml differs only in case from Shop, which a case-insensitive file system \
             takes for the same entry"]
    );
}

#[test]
fn objects_clashing_by_identity_are_reported_once() {
    for mut app in [App::new().custom_layout(kind_dot_name), App::new().layout(Layout::FilePerResource)] {
        let mut chart = Chart::new("shop");
        chart.add("a", ConfigMap { metadata: meta("web", Some("one")) });
        chart.add("b", ConfigMap { metadata: meta("web", Some("one")) });
        app.add(chart);
        assert_eq!(problems(app.synthesize().unwrap_err()), ["shop/b: ConfigMap \"web\" is already defined by shop/a"]);
    }
}

// ---------------------------------------------------------------------------
// Classification and determinism.

#[test]
fn crds_are_classified_by_identity_not_by_name() {
    let mut chart = Chart::new("app");
    chart.add("crd", Crd { metadata: meta("widgets.example.com", None) });
    chart.add("fake", FakeCrd { metadata: meta("gadgets.example.com", None) });
    // A file name that looks like a CRD's
    chart.add("cm", ConfigMap { metadata: meta("CustomResourceDefinition.x", Some("one")) });
    let mut app = App::new().custom_layout(CustomAppLayout);
    app.add(chart);
    assert_eq!(
        paths(&app.synthesize().unwrap()),
        [
            "app/ConfigMap.CustomResourceDefinition.x.k8s.yaml",
            "app/CustomResourceDefinition.gadgets.example.com.k8s.yaml",
            "app-crds/CustomResourceDefinition.widgets.example.com.k8s.yaml",
        ]
    );
}

#[test]
fn layout_entries_carry_the_final_identity() {
    use std::cell::RefCell;
    use std::rc::Rc;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let record = Rc::clone(&seen);
    let mut chart = Chart::new("shop").namespace("default-ns");
    chart.add("cm", ConfigMap { metadata: meta("web", None) });
    chart.add("cr", ClusterRole { metadata: meta("reader", None) });
    chart.add("crd", Crd { metadata: meta("widgets.example.com", None) });
    let mut app = App::new().custom_layout(move |o: &LayoutEntry| {
        record.borrow_mut().push(format!(
            "{} {} {} {} {:?} {} {}",
            o.chart(),
            o.api_version(),
            o.group(),
            o.version(),
            o.namespace(),
            o.kind(),
            o.is_custom_resource_definition()
        ));
        kind_dot_name(o)
    });
    app.add(chart);
    app.synthesize().unwrap();
    let mut seen = seen.borrow().clone();
    seen.sort();
    assert_eq!(
        seen,
        [
            "shop apiextensions.k8s.io/v1 apiextensions.k8s.io v1 None CustomResourceDefinition true",
            "shop rbac.authorization.k8s.io/v1 rbac.authorization.k8s.io v1 None ClusterRole false",
            "shop v1  v1 Some(\"default-ns\") ConfigMap false",
        ]
    );
}

#[test]
fn output_does_not_depend_on_insertion_order() {
    let objects = [("a", "web", "one"), ("b", "web", "two"), ("c", "api", "one"), ("d", "web", "three")];
    let build = |order: &[usize]| {
        let mut first = Chart::new("first");
        let mut second = Chart::new("second");
        for &i in order {
            let (id, name, ns) = objects[i];
            first.add(id, ConfigMap { metadata: meta(name, Some(ns)) });
            second.add(id, Secret { metadata: meta(name, Some(ns)) });
        }
        let mut app = App::new().custom_layout(CustomAppLayout);
        if order[0] == 0 {
            app.add(first).add(second);
        } else {
            app.add(second).add(first);
        }
        app.synthesize()
    };
    let reference = build(&[0, 1, 2, 3]).unwrap();
    for order in [[3, 2, 1, 0], [1, 3, 0, 2], [2, 0, 3, 1]] {
        assert_eq!(build(&order).unwrap(), reference, "{order:?}");
    }
    // Collisions are reported the same way too.
    let collide = |order: &[&str]| {
        let mut chart = Chart::new("shop");
        for id in order {
            chart.add(id, ConfigMap { metadata: meta("same", Some(id)) });
        }
        let mut app = App::new().custom_layout(kind_dot_name);
        app.add(chart);
        problems(app.synthesize().unwrap_err())
    };
    assert_eq!(collide(&["x", "y", "z"]), collide(&["z", "x", "y"]));
    assert_eq!(
        collide(&["z", "y", "x"]),
        [
            "shop/y: its output path shop/ConfigMap.same.yaml is also the path of shop/x",
            "shop/z: its output path shop/ConfigMap.same.yaml is also the path of shop/x",
        ]
    );
}

// ---------------------------------------------------------------------------
// Paths a layout may not give.

fn refused_path(path: OutputPath) -> Vec<String> {
    let mut chart = Chart::new("shop");
    chart.add("a", ConfigMap { metadata: meta("web", Some("one")) });
    let mut app = App::new().custom_layout(move |_: &LayoutEntry| path.clone());
    app.add(chart);
    problems(app.synthesize().unwrap_err())
}

#[test]
fn traversal_absolute_and_platform_paths_are_refused() {
    let component = "shop/a: its output path has a path component";
    for (path, reason) in [
        (OutputPath::in_dir("..", "a.yaml"), "starting with '.' ('.', '..' or a hidden file)"),
        (OutputPath::in_dir(".", "a.yaml"), "starting with '.' ('.', '..' or a hidden file)"),
        (OutputPath::file(".generated-files"), "starting with '.' ('.', '..' or a hidden file)"),
        (OutputPath::file(".a.yaml"), "starting with '.' ('.', '..' or a hidden file)"),
        (OutputPath::file("../a.yaml"), "starting with '.' ('.', '..' or a hidden file)"),
        (OutputPath::file("/etc/a.yaml"), "has a path separator inside a component"),
        (OutputPath::in_dir("a/b", "c.yaml"), "has a path separator inside a component"),
        (OutputPath::file("a\\b.yaml"), "has a path separator inside a component"),
        (OutputPath::file("C:\\a.yaml"), "with a character outside [A-Za-z0-9._-] and %XX"),
        (OutputPath::in_dir("C:", "a.yaml"), "with a character outside [A-Za-z0-9._-] and %XX"),
        (OutputPath::file("a b.yaml"), "with a character outside [A-Za-z0-9._-] and %XX"),
        (OutputPath::file("café.yaml"), "with a character outside [A-Za-z0-9._-] and %XX"),
        (OutputPath::file("a%2.yaml"), "with a character outside [A-Za-z0-9._-] and %XX"),
    ] {
        let expected = if reason.starts_with("has a path separator") {
            format!("shop/a: its output path {reason}")
        } else {
            format!("{component} {reason}")
        };
        assert_eq!(refused_path(path.clone()), [expected], "{path:?}");
    }
}

#[test]
fn empty_long_and_misnamed_paths_are_refused() {
    let at = |reason: &str| vec![format!("shop/a: its output path {reason}")];
    assert_eq!(refused_path(OutputPath::file("")), at("has an empty path component"));
    assert_eq!(refused_path(OutputPath::in_dir("", "a.yaml")), at("has an empty path component"));
    assert_eq!(
        refused_path(OutputPath::file(format!("{}.yaml", "x".repeat(240)))),
        at("has a path component longer than 244 bytes")
    );
    assert_eq!(refused_path(OutputPath::file("a.yml")), at("does not name a <file>.yaml"));
    assert_eq!(refused_path(OutputPath::file("a.yaml.txt")), at("does not name a <file>.yaml"));
    // Control: the same object with a valid path
    let mut chart = Chart::new("shop");
    chart.add("a", ConfigMap { metadata: meta("web", Some("one")) });
    let mut app = App::new().custom_layout(|_: &LayoutEntry| OutputPath::file("x.yaml"));
    app.add(chart);
    assert_eq!(paths(&app.synthesize().unwrap()), ["x.yaml"]);
}

#[test]
fn unusual_names_stay_distinct_once_encoded() {
    let mut chart = Chart::new("shop");
    for (id, name) in [("a", "system:Admin"), ("b", "system:admin"), ("c", "../x"), ("d", "café"), ("e", "a_b")] {
        chart.add(id, ConfigMap { metadata: meta(name, Some("one")) });
    }
    let mut app = App::new().custom_layout(kind_dot_name);
    app.add(chart);
    assert_eq!(
        paths(&app.synthesize().unwrap()),
        [
            "shop/ConfigMap.%2E.%2Fx.yaml",
            "shop/ConfigMap.a%5Fb.yaml",
            "shop/ConfigMap.caf%C3%A9.yaml",
            "shop/ConfigMap.system%3A%41dmin.yaml",
            "shop/ConfigMap.system%3Aadmin.yaml",
        ]
    );
}

// ---------------------------------------------------------------------------
// The writer, with a custom layout.

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("layout").join(name);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("dist")).unwrap();
        Self { root }
    }

    fn dist(&self) -> PathBuf {
        self.root.join("dist")
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.root.join(rel)).unwrap()
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, String> {
        let mut out = BTreeMap::new();
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path.strip_prefix(&self.root).unwrap().to_path_buf();
                let meta = fs::symlink_metadata(&path).unwrap();
                let node = if meta.file_type().is_symlink() {
                    format!("link to {}", fs::read_link(&path).unwrap().display())
                } else if meta.is_dir() {
                    stack.push(path);
                    "dir".to_owned()
                } else {
                    fs::read_to_string(&path).unwrap()
                };
                out.insert(rel, node);
            }
        }
        out
    }

    /// Runs `synth()`, expects it to fail, and checks that nothing changed.
    fn refused(&self, app: &App) -> String {
        let before = self.snapshot();
        let error = app.synth().expect_err("synth must refuse");
        assert_eq!(self.snapshot(), before, "a refused synth changed the sandbox: {error}");
        error.to_string().replace(std::path::MAIN_SEPARATOR, "/")
    }
}

fn shop(names: &[(&str, &str)]) -> Chart {
    let mut chart = Chart::new("shop");
    for (id, name) in names {
        chart.add(id, ConfigMap { metadata: meta(name, Some("one")) });
    }
    chart
}

#[test]
fn a_layout_failure_touches_nothing() {
    let sandbox = Sandbox::new("layout-failure");
    let mut app = App::new().outdir(sandbox.dist()).custom_layout(kind_dot_name);
    app.add(shop(&[("a", "web")]));
    app.synth().unwrap();

    // A collision on the next run: the previous output stays as it was.
    let mut chart = Chart::new("shop");
    chart.add("a", ConfigMap { metadata: meta("web", Some("one")) });
    chart.add("b", ConfigMap { metadata: meta("web", Some("two")) });
    let mut app = App::new().outdir(sandbox.dist()).custom_layout(kind_dot_name);
    app.add(chart);
    let error = sandbox.refused(&app);
    assert!(error.contains("is also the path of shop/a"), "{error}");

    // Not even the output directory is created.
    let fresh = Sandbox::new("layout-failure-fresh");
    fs::remove_dir(fresh.dist()).unwrap();
    let mut app = App::new().outdir(fresh.dist()).custom_layout(|_: &LayoutEntry| OutputPath::file("../x.yaml"));
    app.add(shop(&[("a", "web")]));
    fresh.refused(&app);
    assert!(!fresh.dist().exists());
}

#[test]
fn switching_layouts_replaces_the_files_in_one_run() {
    let sandbox = Sandbox::new("switch");
    let mut app = App::new().outdir(sandbox.dist());
    app.add(shop(&[("a", "web")]));
    app.synth().unwrap();
    assert!(sandbox.root.join("dist/shop/config-map-web.yaml").exists());

    let mut app = App::new().outdir(sandbox.dist()).custom_layout(CustomAppLayout);
    app.add(shop(&[("a", "web")]));
    app.synth().unwrap();
    assert!(!sandbox.root.join("dist/shop/config-map-web.yaml").exists(), "the old file is stale");
    assert!(sandbox.read("dist/shop/ConfigMap.web.k8s.yaml").contains("name: web"));
}

#[test]
fn hand_edited_and_unknown_files_are_still_protected() {
    let sandbox = Sandbox::new("protected");
    let mut app = App::new().outdir(sandbox.dist()).custom_layout(CustomAppLayout);
    app.add(shop(&[("a", "web")]));
    app.synth().unwrap();

    sandbox.write("dist/shop/ConfigMap.web.k8s.yaml", "edited\n");
    let mut changed = App::new().outdir(sandbox.dist()).custom_layout(CustomAppLayout);
    changed.add(shop(&[("a", "web"), ("b", "api")]));
    let error = sandbox.refused(&changed);
    assert!(error.contains("ConfigMap.web.k8s.yaml: was modified since synth wrote it"), "{error}");

    let sandbox = Sandbox::new("unknown");
    sandbox.write("dist/shop/ConfigMap.web.k8s.yaml", "mine\n");
    let error = sandbox.refused(&app.outdir(sandbox.dist()));
    assert!(error.contains("ConfigMap.web.k8s.yaml: exists and was not written by synth"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_linked_directory_is_still_refused() {
    let sandbox = Sandbox::new("linked");
    fs::create_dir_all(sandbox.root.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(sandbox.root.join("elsewhere"), sandbox.root.join("dist/shop")).unwrap();
    let mut app = App::new().outdir(sandbox.dist()).custom_layout(CustomAppLayout);
    app.add(shop(&[("a", "web")]));
    let error = sandbox.refused(&app);
    assert!(error.contains("shop: is a symbolic link; synth never follows links"), "{error}");
    assert!(fs::read_dir(sandbox.root.join("elsewhere")).unwrap().next().is_none());
}

#[test]
fn a_rename_that_only_changes_case_needs_the_old_file_gone() {
    let sandbox = Sandbox::new("case-rename");
    let upper = |o: &LayoutEntry| OutputPath::in_dir("shop", format!("{}.yaml", o.name().to_uppercase()));
    let lower = |o: &LayoutEntry| OutputPath::in_dir("shop", format!("{}.yaml", o.name()));
    let mut app = App::new().outdir(sandbox.dist()).custom_layout(upper);
    app.add(shop(&[("a", "web")]));
    app.synth().unwrap();

    // On a case-insensitive file system, writing shop/web.yaml would replace
    // shop/WEB.yaml, and deleting the stale WEB.yaml would delete it.
    let mut app = App::new().outdir(sandbox.dist()).custom_layout(lower);
    app.add(shop(&[("a", "web")]));
    let error = sandbox.refused(&app);
    assert!(
        error.contains("shop/web.yaml: differs only in case from shop/WEB.yaml, which synth wrote before"),
        "{error}"
    );

    // Once the old file is deleted, its entry is forgotten.
    fs::remove_file(sandbox.root.join("dist/shop/WEB.yaml")).unwrap();
    app.synth().unwrap();
    assert!(sandbox.read("dist/shop/web.yaml").contains("name: web"));
    assert!(!sandbox.read("dist/.generated-files").contains("WEB"));
}

/// Objects whose built-in file names exercise every rule: acronyms, encoded
/// characters, and names long enough to be cut at every offset of a `%XX`.
fn naming_chart() -> Chart {
    let mut chart = Chart::new("names").namespace("ns");
    chart.add("route", HttpRoute { metadata: meta("storefront", None) });
    chart.add("admin", ClusterRole { metadata: meta("system:Admin", None) });
    for pad in 205..215 {
        let name = format!("{}{}", "a".repeat(pad), "B".repeat(20));
        chart.add(&format!("long-{pad}"), ConfigMap { metadata: meta(&name, None) });
    }
    chart
}

#[test]
fn resource_file_name_is_the_built_in_file_name() {
    let mut builtin = App::new().layout(Layout::FilePerResource);
    builtin.add(naming_chart());
    let mut custom = App::new()
        .custom_layout(|o: &LayoutEntry| OutputPath::in_dir(OutputPath::encode(o.chart()), o.resource_file_name()));
    custom.add(naming_chart());
    let (builtin, custom) = (paths(&builtin.synthesize().unwrap()), paths(&custom.synthesize().unwrap()));
    assert_eq!(builtin, custom);
    assert!(builtin.contains(&"names/http-route-storefront.yaml".to_owned()), "{builtin:?}");
    assert!(builtin.contains(&"names/cluster-role-system%3A%41dmin.yaml".to_owned()), "{builtin:?}");
}

#[test]
fn long_encoded_names_are_written() {
    // A cut inside a `%XX` gave a name the writer refused; every one is written now.
    // Resolved: the writer refuses a link in the path, such as macOS's `/var`.
    let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
    let outdir = temp.join(format!("cdk8s-layout-long-names-{}", std::process::id()));
    let _ = fs::remove_dir_all(&outdir);
    let mut app = App::new().outdir(&outdir);
    app.add(naming_chart());
    let written = app.synth().unwrap();
    assert_eq!(written.len(), 12);
    for manifest in &written {
        assert!(outdir.join(&manifest.path).is_file(), "{}", manifest.path.display());
        assert!(manifest.path.file_name().unwrap().len() <= 244);
    }
    fs::remove_dir_all(&outdir).unwrap();
}
