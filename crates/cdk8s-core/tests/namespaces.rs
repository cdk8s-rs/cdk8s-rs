//! Where an object's namespace comes from, when it may still change, and
//! the namespace a reference gives (`ObjectRef::namespace`).

use std::thread;

use cdk8s_core::{ApiObject, App, Chart, Error, Layout, LayoutEntry, ObjectRef, OutputPath, Problem, Resource};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Default, Serialize)]
struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
}

#[derive(Default, Serialize)]
struct Deployment {
    metadata: Meta,
    replicas: i32,
}

impl Resource for Deployment {
    const API_VERSION: &'static str = "apps/v1";
    const KIND: &'static str = "Deployment";
    const NAMESPACED: bool = true;

    fn name(&self) -> Option<&str> {
        self.metadata.name.as_deref()
    }

    fn set_name(&mut self, name: String) {
        self.metadata.name = Some(name);
    }
}

fn deployment(namespace: Option<&str>) -> Deployment {
    Deployment { metadata: Meta { namespace: namespace.map(str::to_owned), ..Meta::default() }, replicas: 1 }
}

/// Synthesizes `chart`, after checking that `render` gives the same
/// problems, or none.
fn synth(chart: Chart) -> Result<String, Vec<String>> {
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    let lines = |problems: &[Problem]| problems.iter().map(ToString::to_string).collect::<Vec<_>>();
    match (app.render(), app.synthesize()) {
        (Ok(_), Ok(_)) => {}
        (Err(Error::Invalid(a)), Err(Error::Invalid(b))) => assert_eq!(lines(&a), lines(&b)),
        (a, b) => panic!("{a:?} but {b:?}"),
    }
    match app.synthesize() {
        Ok(manifests) => Ok(manifests.into_iter().map(|m| m.contents).collect()),
        Err(Error::Invalid(problems)) => Err(problems.iter().map(ToString::to_string).collect()),
        Err(e) => panic!("{e}"),
    }
}

/// The output of a chart `shop` holding one Deployment `shop-web` in
/// `namespace`.
fn expected(namespace: &str) -> String {
    format!(
        "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: shop-web\n  namespace: {namespace}\nreplicas: 1\n"
    )
}

/// Every change of namespace after `add` is allowed, and is what the output
/// shows: the chart's namespace set later, `get_mut`, a patch.
#[test]
fn a_namespace_may_change_after_add() {
    // The chart's namespace set after the object was added, with or
    // without a namespace before.
    let mut chart = Chart::new("shop");
    chart.add("web", deployment(None));
    let chart = chart.namespace("x");
    assert_eq!(synth(chart).unwrap(), expected("x"));

    let mut chart = Chart::new("shop").namespace("a");
    chart.add("web", deployment(None));
    let chart = chart.namespace("b");
    assert_eq!(synth(chart).unwrap(), expected("b"));

    // The object's own namespace changed with `get_mut`.
    let mut chart = Chart::new("shop").namespace("prod");
    let web = chart.add("web", deployment(Some("edge")));
    chart.get_mut(&web).metadata.namespace = Some("other".into());
    assert_eq!(synth(chart).unwrap(), expected("other"));

    // The object's own namespace set by a patch.
    let mut chart = Chart::new("shop").namespace("prod");
    let web = chart.add("web", deployment(None));
    chart.patch(&web, |object| {
        object.json_mut()["metadata"]["namespace"] = "own".into();
    });
    assert_eq!(synth(chart).unwrap(), expected("own"));
}

const EMPTY: &str = "must not be empty: leave it out to use the chart's namespace";
const LABEL: &str = "must be a DNS label (RFC 1123): [a-z0-9-], 63 at most";

/// Strings that are not a namespace, with the rule each breaks. Kubernetes
/// 1.35.0 refuses each of them as the name of a Namespace.
fn invalid() -> Vec<(String, &'static str)> {
    let labels = ["Prod", "Bad NS!", "../x", "a/b", "a.b", "a_b", "-a", "a-", "a\nb", "é", " "];
    let mut all: Vec<_> = labels.iter().map(|ns| ((*ns).to_owned(), LABEL)).collect();
    all.extend([(String::new(), EMPTY), ("a".repeat(64), LABEL)]);
    all
}

fn set_namespace(value: Value) -> impl Fn(&mut ApiObject) + 'static {
    move |object| object.json_mut()["metadata"]["namespace"] = value.clone()
}

/// An object's own namespace is checked whether its type or a patch sets it,
/// whatever its chart's, and once: also when a reference handed it out.
#[test]
fn an_invalid_own_namespace_is_one_problem() {
    for (namespace, rule) in invalid() {
        let refused = Err(vec![format!("shop/web: invalid metadata.namespace: it {rule}")]);
        for chart_namespace in [None, Some("prod")] {
            for read in [false, true] {
                for patched in [false, true] {
                    let case = format!("{namespace:?} chart {chart_namespace:?} read {read} patched {patched}");
                    let mut chart = Chart::new("shop");
                    if let Some(chart_namespace) = chart_namespace {
                        chart = chart.namespace(chart_namespace);
                    }
                    let web = chart.add("web", deployment((!patched).then_some(namespace.as_str())));
                    if patched {
                        chart.patch(&web, set_namespace(namespace.as_str().into()));
                    }
                    if read {
                        web.namespace();
                    }
                    assert_eq!(synth(chart), refused, "{case}");
                }
            }
        }
    }
}

#[test]
fn an_own_namespace_that_is_not_a_string_is_one_problem() {
    for value in [json!(42), json!(true), json!(["a"]), json!({"a": "b"})] {
        for (chart_namespace, read) in [(None, None), (Some("prod"), Some("prod"))] {
            assert_eq!(
                read_then_patch(chart_namespace, None, read, set_namespace(value.clone())),
                Err(vec!["shop/web: invalid metadata.namespace: it must be a string".to_owned()]),
                "{value} {chart_namespace:?}"
            );
        }
    }
}

/// `null` is no namespace, as for Kubernetes: the chart's applies.
#[test]
fn a_null_namespace_is_none() {
    for (chart_namespace, output) in [(Some("prod"), "prod"), (None, "null")] {
        let mut chart = Chart::new("shop");
        if let Some(namespace) = chart_namespace {
            chart = chart.namespace(namespace);
        }
        let web = chart.add("web", deployment(None));
        chart.patch(&web, set_namespace(Value::Null));
        assert_eq!(synth(chart), Ok(expected(output)));
    }
}

/// The chart reports its own namespace, once whatever its objects.
#[test]
fn an_invalid_chart_namespace_is_one_problem() {
    for (namespace, rule) in invalid() {
        let rule = if namespace.is_empty() { "must not be empty: do not set it to have none" } else { rule };
        let mut chart = Chart::new("shop").namespace(&namespace);
        let web = chart.add("web", deployment(None));
        web.namespace();
        chart.add("role", ClusterRole::default());
        assert_eq!(synth(chart), Err(vec![format!("shop: invalid namespace {namespace:?}: it {rule}")]));
    }
}

/// A cluster-scoped object has no namespace at all, valid or not.
#[test]
fn any_namespace_of_a_cluster_scoped_object_is_one_problem() {
    let role = |value: Value| {
        let mut chart = Chart::new("shop").namespace("prod");
        let role = chart.add("role", ClusterRole::default());
        assert_eq!(role.namespace(), None);
        chart.patch(&role, set_namespace(value));
        synth(chart)
    };
    for value in [json!("x"), json!(""), json!("Bad NS!"), json!(42)] {
        assert_eq!(
            role(value.clone()),
            Err(vec!["shop/role: ClusterRole is cluster-scoped and cannot have a namespace".to_owned()]),
            "{value}"
        );
    }
}

/// The reference, the identity, the layout, the JSON and the YAML agree.
#[test]
fn a_valid_namespace_is_the_same_everywhere() {
    let longest = "a".repeat(63);
    for namespace in ["prod", "a-b", "1a", "123", "a--b", &longest] {
        for own in [false, true] {
            let mut chart = Chart::new("shop").namespace(if own { "other" } else { namespace });
            let web = chart.add("web", deployment(own.then_some(namespace)));
            assert_eq!(web.namespace(), Some(namespace));
            let mut app = App::new()
                .custom_layout(|o: &LayoutEntry| OutputPath::in_dir(o.namespace().unwrap_or("none"), "web.yaml"));
            app.add(chart);
            let rendered = app.render().unwrap();
            assert_eq!(rendered[0].identity().namespace(), Some(namespace));
            assert_eq!(rendered[0].object().namespace(), Some(namespace));
            assert_eq!(rendered[0].file().to_str().unwrap(), format!("{namespace}/web.yaml"));
            let manifests = app.synthesize().unwrap();
            let written = if namespace == "123" { "\"123\"" } else { namespace };
            assert_eq!(manifests[0].contents, expected(written));
        }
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

const MOVED: &str = "namespace changed after a reference gave it out: set the namespace in the object before \
                     adding it, and the chart's namespace before adding objects";

/// The problems of synthesis when the object at `path` moved after its
/// namespace was read, and nothing else is wrong.
fn moved(path: &str) -> Result<String, Vec<String>> {
    Err(vec![format!("{path}: {MOVED}")])
}

fn outcome(app: &App) -> Result<String, Vec<String>> {
    match app.synthesize() {
        Ok(manifests) => Ok(manifests.into_iter().map(|m| m.contents).collect()),
        Err(Error::Invalid(problems)) => Err(problems.iter().map(ToString::to_string).collect()),
        Err(e) => panic!("{e}"),
    }
}

/// A chart `shop` with namespace `a` and an unnamed Deployment `web`
/// without one of its own.
fn shop_a() -> (Chart, ObjectRef<Deployment>) {
    let mut chart = Chart::new("shop").namespace("a");
    let web = chart.add("web", deployment(None));
    (chart, web)
}

#[test]
fn a_reference_gives_the_namespace_of_the_output() {
    // From the chart.
    let mut chart = Chart::new("shop").namespace("shop");
    let web = chart.add("web", deployment(None));
    assert_eq!(web.namespace(), Some("shop"));
    assert_eq!(synth(chart), Ok(expected("shop")));

    // The object's own.
    let mut chart = Chart::new("shop").namespace("shop");
    let web = chart.add("web", deployment(Some("edge")));
    assert_eq!(web.namespace(), Some("edge"));
    assert_eq!(synth(chart), Ok(expected("edge")));

    // A cluster-scoped kind, in a chart with a namespace.
    let mut chart = Chart::new("shop").namespace("shop");
    let role = chart.add("role", ClusterRole::default());
    assert_eq!(role.namespace(), None);
    assert_eq!(
        synth(chart),
        Ok("apiVersion: rbac.authorization.k8s.io/v1\nkind: ClusterRole\nmetadata:\n  name: shop-role\n".to_owned())
    );

    // Neither the object nor the chart has one.
    let mut chart = Chart::new("shop");
    let web = chart.add("web", deployment(None));
    assert_eq!(web.namespace(), None);
    assert_eq!(
        synth(chart),
        Ok("apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: shop-web\nreplicas: 1\n".to_owned())
    );

    // An own namespace "" is none, and refused.
    let mut chart = Chart::new("shop").namespace("prod");
    let web = chart.add("web", deployment(Some("")));
    assert_eq!(web.namespace(), None);
    assert_eq!(synth(chart), Err(vec![format!("shop/web: invalid metadata.namespace: it {EMPTY}")]));

    // A cluster-scoped object that sets one: returned, and reported once,
    // by the rule of cluster-scoped kinds.
    let mut chart = Chart::new("shop").namespace("shop");
    let role = chart.add("role", ClusterRole { metadata: Meta { namespace: Some("x".into()), ..Meta::default() } });
    assert_eq!(role.namespace(), Some("x"));
    assert_eq!(
        synth(chart),
        Err(vec!["shop/role: ClusterRole is cluster-scoped and cannot have a namespace".to_owned()])
    );
}

/// Capture at `add`: a read constrains every change made since the `add`,
/// before or after the read.
#[test]
fn the_namespace_is_fixed_when_the_object_is_added() {
    // The chart's namespace set after the add, then read.
    let (chart, web) = shop_a();
    let chart = chart.namespace("b");
    assert_eq!(web.namespace(), Some("a"));
    assert_eq!(synth(chart), moved("shop/web"));

    // Read, then the chart's namespace set.
    let (chart, web) = shop_a();
    assert_eq!(web.namespace(), Some("a"));
    let chart = chart.namespace("b");
    assert_eq!(synth(chart), moved("shop/web"));

    // An own namespace: the chart's does not move it.
    let mut chart = Chart::new("shop").namespace("a");
    let web = chart.add("web", deployment(Some("edge")));
    assert_eq!(web.namespace(), Some("edge"));
    let chart = chart.namespace("b");
    assert_eq!(web.namespace(), Some("edge"));
    assert_eq!(synth(chart), Ok(expected("edge")));

    // get_mut, then read.
    let (mut chart, web) = shop_a();
    chart.get_mut(&web).metadata.namespace = Some("x".into());
    assert_eq!(web.namespace(), Some("a"));
    assert_eq!(synth(chart), moved("shop/web"));

    // Read, then a patch.
    let (mut chart, web) = shop_a();
    assert_eq!(web.namespace(), Some("a"));
    chart.patch(&web, |object| object.json_mut()["metadata"]["namespace"] = "x".into());
    assert_eq!(synth(chart), moved("shop/web"));
}

#[test]
fn setting_the_same_namespace_again_is_no_change() {
    let (mut chart, web) = shop_a();
    assert_eq!(web.namespace(), Some("a"));
    chart.patch(&web, |object| object.json_mut()["metadata"]["namespace"] = "a".into());
    assert_eq!(synth(chart), Ok(expected("a")));

    let mut chart = Chart::new("shop").namespace("a");
    let web = chart.add("web", deployment(Some("edge")));
    assert_eq!(web.namespace(), Some("edge"));
    chart.get_mut(&web).metadata.namespace = Some("edge".into());
    assert_eq!(synth(chart), Ok(expected("edge")));

    let (chart, web) = shop_a();
    assert_eq!(web.namespace(), Some("a"));
    assert_eq!(synth(chart.namespace("a")), Ok(expected("a")));
}

/// A way to read the namespace of the Deployment of [`shop_a`].
type Read = fn(&mut Chart, &ObjectRef<Deployment>);

/// Reads through `read`, then moves the object with `get_mut`.
fn read_then_move(read: impl FnOnce(&mut Chart, &ObjectRef<Deployment>)) -> Result<String, Vec<String>> {
    let (mut chart, web) = shop_a();
    read(&mut chart, &web);
    chart.get_mut(&web).metadata.namespace = Some("x".into());
    synth(chart)
}

#[test]
fn every_reference_to_an_object_shares_its_read() {
    // Control: without a read, the change is allowed.
    assert_eq!(read_then_move(|_, _| {}), Ok(expected("x")));

    let reads: [(&str, Read); 6] = [
        ("the reference add returned", |_, web| assert_eq!(web.namespace(), Some("a"))),
        ("a clone", |_, web| assert_eq!(web.clone().namespace(), Some("a"))),
        ("a clone of a clone", |_, web| assert_eq!(web.clone().clone().namespace(), Some("a"))),
        ("iter", |chart, _| {
            for (web, _) in chart.iter::<Deployment>() {
                assert_eq!(web.namespace(), Some("a"));
            }
        }),
        ("iter_mut", |chart, _| {
            for (web, _) in chart.iter_mut::<Deployment>() {
                assert_eq!(web.namespace(), Some("a"));
            }
        }),
        ("refs", |chart, _| assert_eq!(chart.refs::<Deployment>()[0].namespace(), Some("a"))),
    ];
    for (through, read) in reads {
        assert_eq!(read_then_move(read), moved("shop/web"), "read through {through}");
    }

    // A patch instead of get_mut.
    let (mut chart, web) = shop_a();
    assert_eq!(chart.refs::<Deployment>()[0].namespace(), Some("a"));
    chart.patch(&web, |object| object.json_mut()["metadata"]["namespace"] = "x".into());
    assert_eq!(synth(chart), moved("shop/web"));

    // After App::add: the change was made before, the read after.
    let (mut chart, web) = shop_a();
    chart.get_mut(&web).metadata.namespace = Some("x".into());
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    assert_eq!(app.charts()[0].refs::<Deployment>()[0].namespace(), Some("a"));
    assert_eq!(outcome(&app), moved("shop/web"));
}

#[test]
fn a_read_in_another_thread_is_seen_by_synthesis() {
    let result = read_then_move(|_, web| {
        let web = web.clone();
        thread::spawn(move || assert_eq!(web.namespace(), Some("a"))).join().unwrap();
    });
    assert_eq!(result, moved("shop/web"));
}

/// Reads the namespace of a Deployment added with `own` in a chart with
/// `chart_namespace`, then patches it with `edit`.
fn read_then_patch(
    chart_namespace: Option<&str>,
    own: Option<&str>,
    read: Option<&str>,
    edit: impl Fn(&mut ApiObject) + 'static,
) -> Result<String, Vec<String>> {
    let mut chart = Chart::new("shop");
    if let Some(namespace) = chart_namespace {
        chart = chart.namespace(namespace);
    }
    let web = chart.add("web", deployment(own));
    assert_eq!(web.namespace(), read);
    chart.patch(&web, edit);
    synth(chart)
}

fn remove_namespace(object: &mut ApiObject) {
    object.json_mut()["metadata"].as_object_mut().unwrap().remove("namespace");
}

/// The check compares with the namespace of the final identity: after
/// patches and the chart's default.
#[test]
fn the_check_uses_the_final_identity() {
    let no_namespace = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: shop-web\nreplicas: 1\n";
    // An own namespace set by a patch replaces the chart's.
    assert_eq!(read_then_patch(Some("a"), None, Some("a"), set_namespace("b".into())), moved("shop/web"));
    // A removed own namespace gets the chart's, or none.
    assert_eq!(read_then_patch(Some("a"), Some("edge"), Some("edge"), remove_namespace), moved("shop/web"));
    assert_eq!(read_then_patch(None, Some("edge"), Some("edge"), remove_namespace), moved("shop/web"));
    // `null`: refused once read, whatever the identity says; replaced by the
    // chart's namespace when there is one.
    assert_eq!(read_then_patch(None, None, None, set_namespace(Value::Null)), moved("shop/web"));
    assert_eq!(read_then_patch(Some("a"), None, Some("a"), set_namespace(Value::Null)), Ok(expected("a")));
    // Not read: no constraint, as before.
    let mut chart = Chart::new("shop");
    let web = chart.add("web", deployment(Some("edge")));
    chart.patch(&web, remove_namespace);
    assert_eq!(synth(chart), Ok(no_namespace.to_owned()));

    // A transform cannot move it either.
    let (chart, web) = shop_a();
    assert_eq!(web.namespace(), Some("a"));
    let mut app = App::new().layout(Layout::SingleFile).transform("move", |object| {
        object.json_mut()["metadata"]["namespace"] = "z".into();
        Ok(())
    });
    app.add(chart);
    let problems = outcome(&app).unwrap_err();
    let transform = "shop/web: transform \"move\" changed metadata.namespace; the identity of an object (apiVersion, \
                     kind, metadata.name, metadata.namespace) cannot change";
    assert!(problems.contains(&transform.to_owned()), "{problems:?}");
}

#[test]
fn a_read_after_a_synthesis_is_checked_by_the_next_one() {
    let (chart, web) = shop_a();
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart.namespace("b"));
    assert_eq!(outcome(&app), Ok(expected("b")));
    assert_eq!(web.namespace(), Some("a"));
    assert_eq!(outcome(&app), moved("shop/web"));
}

#[test]
fn references_stay_clone_send_and_sync() {
    fn clone_send_sync<T: Clone + Send + Sync>() {}
    clone_send_sync::<ObjectRef<Deployment>>();
}

#[test]
fn the_problem_shows_no_namespace() {
    const MARKER: &str = "marker-7f3a9c";
    let app = |moved: bool| {
        let mut chart = Chart::new("shop");
        let web = chart.add("web", deployment(Some(MARKER)));
        assert_eq!(web.namespace(), Some(MARKER));
        if moved {
            chart.patch(&web, |object| object.json_mut()["metadata"]["namespace"] = "other".into());
        }
        let mut app = App::new();
        app.add(chart);
        app
    };
    // Control: the marker is in the output.
    let manifests = app(false).synthesize().unwrap();
    assert!(manifests.iter().any(|m| m.contents.contains(MARKER)));

    let error = app(true).synthesize().unwrap_err();
    let Error::Invalid(problems) = &error else { panic!("{error}") };
    assert_eq!(problems.iter().map(ToString::to_string).collect::<Vec<_>>(), [format!("shop/web: {MOVED}")]);
    for shown in [error.to_string(), format!("{error:?}"), format!("{error:#?}")] {
        assert!(!shown.contains(MARKER) && !shown.contains("other"), "{shown}");
    }
}

/// The value may come from anywhere: only its field is named.
#[test]
fn an_invalid_own_namespace_is_not_shown() {
    const MARKER: &str = "Marker-7F3A9C";
    for value in [json!(MARKER), json!([MARKER])] {
        let mut chart = Chart::new("shop");
        let web = chart.add("web", deployment(None));
        chart.patch(&web, set_namespace(value));
        let mut app = App::new();
        app.add(chart);
        let error = app.render().unwrap_err();
        for shown in [error.to_string(), format!("{error:?}"), format!("{error:#?}")] {
            assert!(shown.contains("metadata.namespace") && !shown.contains(MARKER), "{shown}");
        }
    }
}

#[cfg(feature = "include")]
mod include {
    use cdk8s_core::{Chart, Include, Kinds, Manifests, Resource};

    use super::{EMPTY, MOVED, deployment, invalid, moved, synth};

    cdk8s_core::untyped_resource!(pub Monitor, "example.com/v1", "Monitor", namespaced);
    cdk8s_core::untyped_resource!(pub Pool, "example.com/v1", "Pool", cluster);

    fn kinds() -> Kinds {
        Kinds::new().with::<Monitor>().with::<Pool>()
    }

    fn document(kind: &str, name: &str, namespace: Option<&str>) -> String {
        let namespace = namespace.map(|ns| format!("  namespace: {ns}\n")).unwrap_or_default();
        format!("---\napiVersion: example.com/v1\nkind: {kind}\nmetadata:\n  name: {name}\n{namespace}")
    }

    /// The namespace of each object of the output, by name.
    fn written(output: &str) -> Vec<(String, Option<String>)> {
        let manifests = Manifests::parse(output).unwrap();
        manifests.iter().map(|d| (d.name().unwrap().to_owned(), d.namespace().map(str::to_owned))).collect()
    }

    #[test]
    fn an_imported_object_s_reference_gives_its_namespace_in_the_document() {
        let mut chart = Chart::new("shop").namespace("prod");
        let targeted = [
            document("Monitor", "one", None),
            document("Monitor", "two", Some("other")),
            document("Pool", "four", None),
        ]
        .concat();
        let objects = chart.construct("targeted", Include::new(targeted, kinds()).namespace("web"));
        let defaulted = chart.construct("defaulted", Include::new(document("Monitor", "three", None), kinds()));

        let expected = [("one", Some("web")), ("two", Some("other")), ("three", Some("prod")), ("four", None)];
        let output = written(&synth(chart).unwrap());
        for (name, namespace) in expected {
            let found = output.iter().find(|(n, _)| n == name).unwrap();
            assert_eq!(found.1.as_deref(), namespace, "{name} in the output");
        }
        for (objects, name, namespace) in
            [(&objects, "one", "web"), (&objects, "two", "other"), (&defaulted, "three", "prod")]
        {
            assert_eq!(objects.get::<Monitor>(name).unwrap().namespace(), Some(namespace), "{name}");
            assert_eq!(objects.get_in::<Monitor>(namespace, name).unwrap().namespace(), Some(namespace), "{name}");
        }
        assert_eq!(objects.get::<Pool>("four").unwrap().namespace(), None);
    }

    #[test]
    fn an_imported_reference_shares_its_object_s_read() {
        let read_then_move = |read: fn(&cdk8s_core::Objects)| {
            let mut chart = Chart::new("shop").namespace("prod");
            let objects = chart.construct("vendor", Include::new(document("Monitor", "one", None), kinds()));
            read(&objects);
            chart.patch(&objects.get::<Monitor>("one").unwrap(), |object| {
                object.json_mut()["metadata"]["namespace"] = "x".into();
            });
            synth(chart)
        };
        assert!(read_then_move(|_| {}).is_ok());
        type Read = fn(&cdk8s_core::Objects);
        let reads: [(&str, Read); 3] = [
            ("get", |objects| assert_eq!(objects.get::<Monitor>("one").unwrap().namespace(), Some("prod"))),
            ("get_in", |objects| {
                assert_eq!(objects.get_in::<Monitor>("prod", "one").unwrap().namespace(), Some("prod"))
            }),
            ("refs", |objects| assert_eq!(objects.refs::<Monitor>()[0].namespace(), Some("prod"))),
        ];
        for (through, read) in reads {
            assert_eq!(read_then_move(read), moved("shop/vendor/monitor-one"), "read through {through}");
        }
    }

    /// The target namespace has one rule, in both modes and whatever the
    /// documents, and is reported once.
    #[test]
    fn an_invalid_target_namespace_is_one_problem() {
        let streams = [
            vec![document("Monitor", "one", None), document("Monitor", "two", Some("other"))],
            vec![document("Pool", "one", None)],
            vec![],
        ];
        for (namespace, rule) in invalid() {
            for documents in &streams {
                for all_or_nothing in [false, true] {
                    let case = format!("{namespace:?} {} {all_or_nothing}", documents.len());
                    let mut chart = Chart::new("shop").namespace("prod");
                    let mut include = Include::new(documents.concat(), kinds()).namespace(&namespace);
                    if all_or_nothing {
                        include = include.all_or_nothing();
                    }
                    let objects = chart.construct("vendor", include);
                    assert_eq!(objects.refused(), all_or_nothing, "{case}");
                    assert_eq!(objects.len(), if all_or_nothing { 0 } else { documents.len() }, "{case}");
                    // Added with the chart's namespace: they can be looked up
                    // and read, and add no problem.
                    if let Ok(one) = objects.get::<Monitor>("one") {
                        assert_eq!(one.namespace(), Some("prod"), "{case}");
                    }
                    assert_eq!(
                        synth(chart),
                        Err(vec![format!(
                            "shop/vendor: the namespace {namespace:?} given to Include::namespace is invalid: it {rule}"
                        )]),
                        "{case}"
                    );
                }
            }
        }
    }

    /// An import writes the chart's namespace into its objects: an invalid
    /// one is still the chart's problem only.
    #[test]
    fn an_invalid_chart_namespace_is_not_repeated_by_an_import() {
        for all_or_nothing in [false, true] {
            let mut chart = Chart::new("shop").namespace("Prod");
            let documents = [document("Monitor", "one", None), document("Monitor", "two", None)].concat();
            let mut include = Include::new(documents, kinds());
            if all_or_nothing {
                include = include.all_or_nothing();
            }
            let objects = chart.construct("vendor", include);
            assert_eq!(objects.get::<Monitor>("one").unwrap().namespace(), Some("Prod"));
            let problems = synth(chart).unwrap_err();
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(problems[0].starts_with("shop: invalid namespace \"Prod\""), "{problems:?}");
        }
    }

    #[test]
    fn an_empty_namespace_in_a_document_is_one_problem() {
        for all_or_nothing in [false, true] {
            let mut chart = Chart::new("shop").namespace("prod");
            let mut include = Include::new(document("Monitor", "one", Some("\"\"")), kinds());
            if all_or_nothing {
                include = include.all_or_nothing();
            }
            chart.construct("vendor", include);
            assert_eq!(
                synth(chart),
                Err(vec![format!(
                    "shop/vendor: document 1 (line 2): Monitor one has an invalid namespace: it {EMPTY}"
                )])
            );
        }
    }

    #[test]
    fn an_import_without_a_namespace_follows_the_chart_until_read() {
        let mut chart = Chart::new("shop");
        let objects = chart.construct("vendor", Include::new(document("Monitor", "one", None), kinds()));
        let one = objects.get::<Monitor>("one").unwrap();
        let chart = chart.namespace("late");
        assert_eq!(one.namespace(), None);
        assert_eq!(synth(chart), Err(vec![format!("{}: {MOVED}", one.path())]));
    }

    /// The existing split, which stays allowed: imported objects keep the
    /// namespace written at the import, and their references agree.
    #[test]
    fn a_chart_s_namespace_set_after_an_import_mixes_namespaces() {
        let mut chart = Chart::new("shop").namespace("prod");
        let objects = chart.construct("vendor", Include::new(document("Monitor", "one", None), kinds()));
        chart.add("web", deployment(None));
        let chart = chart.namespace("new");
        assert_eq!(objects.get::<Monitor>("one").unwrap().namespace(), Some("prod"));
        let output = written(&synth(chart).unwrap());
        assert_eq!(
            output,
            [("one".to_owned(), Some("prod".to_owned())), ("shop-web".to_owned(), Some("new".to_owned()))]
        );
    }

    /// One rule: the reference, the import's prediction and the output.
    #[test]
    fn the_reference_the_prediction_and_the_output_agree() {
        for namespaced in [true, false] {
            for own in [None, Some("own")] {
                for chart_namespace in [None, Some("chart")] {
                    for target in [None, Some("target")] {
                        let case = format!(
                            "namespaced {namespaced}, own {own:?}, chart {chart_namespace:?}, target {target:?}"
                        );
                        let kind = if namespaced { "Monitor" } else { "Pool" };
                        let yaml = document(kind, "one", own);
                        let default = target.or(chart_namespace);
                        let manifests = Manifests::parse(&yaml).unwrap();
                        let predicted = manifests.iter().next().unwrap().identity(namespaced, default).unwrap();

                        let mut chart = Chart::new("shop");
                        if let Some(namespace) = chart_namespace {
                            chart = chart.namespace(namespace);
                        }
                        let mut include = Include::new(yaml, kinds());
                        if let Some(target) = target {
                            include = include.namespace(target);
                        }
                        let objects = chart.construct("vendor", include);
                        let (read, path) = if namespaced {
                            let one = objects.get::<Monitor>("one").unwrap();
                            (one.namespace().map(str::to_owned), one.path().to_owned())
                        } else {
                            let one = objects.get::<Pool>("one").unwrap();
                            (one.namespace().map(str::to_owned), one.path().to_owned())
                        };
                        assert_eq!(read.as_deref(), predicted.namespace(), "{case}");

                        match synth(chart) {
                            Ok(output) => assert_eq!(written(&output), [("one".to_owned(), read)], "{case}"),
                            Err(problems) => {
                                assert!(!namespaced && own.is_some(), "{case}: {problems:?}");
                                assert_eq!(
                                    problems,
                                    [format!("{path}: {} is cluster-scoped and cannot have a namespace", Pool::KIND)],
                                    "{case}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
