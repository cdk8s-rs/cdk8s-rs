//! Names generated for objects added without one, and the names
//! `Scope::name` and `Scope::name_for` give constructs.

use cdk8s_core::{App, Chart, Construct, Error, Resource, Scope};
use serde::Serialize;

#[derive(Default, Serialize)]
struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Default, Serialize)]
struct ConfigMap {
    metadata: Meta,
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

/// Nests one construct per segment of `path`, then adds an unnamed object
/// with `id`. Returns the name the reference gives and the one written into
/// the object.
struct Nested<'a> {
    path: &'a [&'a str],
    id: &'a str,
}

impl Construct for Nested<'_> {
    type Output = (String, Option<String>);

    fn build(self, scope: &mut Scope<'_>) -> Self::Output {
        match self.path.split_first() {
            Some((first, rest)) => scope.construct(first, Nested { path: rest, id: self.id }),
            None => {
                let object = scope.add(self.id, ConfigMap::default());
                (object.name().to_owned(), scope.get(&object).metadata.name.clone())
            }
        }
    }
}

fn generated(chart: &str, path: &[&str], id: &str) -> String {
    let mut chart = Chart::new(chart);
    let (name, written) = match path.split_first() {
        Some((first, rest)) => chart.construct(first, Nested { path: rest, id }),
        None => {
            let object = chart.add(id, ConfigMap::default());
            (object.name().to_owned(), chart.get(&object).metadata.name.clone())
        }
    };
    assert_eq!(written.as_deref(), Some(name.as_str()), "the name in the object is the reference's");
    name
}

/// The pinned table: (chart, construct path, id, name generated today).
fn pinned() -> Vec<(&'static str, Vec<String>, String, &'static str)> {
    let a = |n: usize| "a".repeat(n);
    let x60 = "x".repeat(60);
    let x60_b = format!("{x60}-b");
    let path = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    vec![
        ("shop", path(&[]), "web".into(), "shop-web"),
        ("shop", path(&["web"]), "deployment".into(), "shop-web-deployment"),
        ("shop", path(&["team", "web", "api"]), "deployment".into(), "shop-team-web-api-deployment"),
        // `-` at a segment boundary or inside an id: the same name.
        ("shop", path(&["a-b"]), "c".into(), "shop-a-b-c"),
        ("shop", path(&["a"]), "b-c".into(), "shop-a-b-c"),
        ("shop-a", path(&[]), "b".into(), "shop-a-b"),
        ("shop", path(&["a"]), "b".into(), "shop-a-b"),
        // Case folding.
        ("shop", path(&[]), "Web".into(), "shop-web"),
        ("shop", path(&[]), "WEB".into(), "shop-web"),
        // Other characters become `-`, runs are merged, ends are trimmed.
        ("shop", path(&[]), "a_b".into(), "shop-a-b"),
        ("shop", path(&[]), "a.b".into(), "shop-a-b"),
        ("shop", path(&[]), "a b".into(), "shop-a-b"),
        ("shop", path(&[]), "a--b".into(), "shop-a-b"),
        ("shop", path(&[]), "-web".into(), "shop-web"),
        ("shop", path(&[]), "web_".into(), "shop-web"),
        ("shop", path(&[]), "café".into(), "shop-caf"),
        // An id empty after cleaning, then a name empty after cleaning.
        ("shop", path(&[]), "___".into(), "shop"),
        ("_", path(&[]), "!".into(), "0d5328c8"),
        // 62 and 63 characters are kept; 64 is cut and hashed, unless the
        // cut part is a trailing `-`.
        ("shop", path(&[]), a(57), "shop-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ("shop", path(&[]), a(58), "shop-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ("shop", path(&[]), format!("{}_", a(58)), "shop-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ("shop", path(&[]), a(59), "shop-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-45f7ad51"),
        ("shop", path(&[]), a(195), "shop-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-8435e2b9"),
        // Long names: the hash covers the joined text before cleaning, so
        // case makes a difference, and a moved `-` does not.
        ("shop", path(&[]), "A".repeat(59), "shop-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-7b59c471"),
        (
            "shop",
            path(&[x60_b.as_str()]),
            "c".into(),
            "shop-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx-f0fa576b",
        ),
        (
            "shop",
            path(&[x60.as_str()]),
            "b-c".into(),
            "shop-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx-f0fa576b",
        ),
    ]
}

#[test]
fn generated_names_are_pinned() {
    for (chart, path, id, expected) in &pinned() {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        assert!(expected.len() <= 63, "{expected}");
        assert_eq!(generated(chart, &path, id), *expected, "chart {chart:?}, path {path:?}, id {id:?}");
    }
}

/// Runs `f` in the scope at `path` under the chart's root, building one
/// construct per segment.
struct At<'a, F> {
    path: &'a [&'a str],
    f: F,
}

impl<T, F: FnOnce(&mut Scope<'_>) -> T> Construct for At<'_, F> {
    type Output = T;

    fn build(self, scope: &mut Scope<'_>) -> T {
        match self.path.split_first() {
            Some((first, rest)) => scope.construct(first, At { path: rest, f: self.f }),
            None => (self.f)(scope),
        }
    }
}

fn at<T>(chart: &mut Chart, path: &[&str], f: impl FnOnce(&mut Scope<'_>) -> T) -> T {
    At { path, f }.build(&mut chart.scope())
}

fn synth(charts: Vec<Chart>) -> Result<Vec<String>, Vec<String>> {
    let mut app = App::new();
    for chart in charts {
        app.add(chart);
    }
    match app.synthesize() {
        Ok(manifests) => Ok(manifests.into_iter().map(|m| m.contents).collect()),
        Err(Error::Invalid(problems)) => Err(problems.iter().map(ToString::to_string).collect()),
        Err(e) => panic!("{e}"),
    }
}

/// A construct that names its object after where it is used, as
/// `Scope::name` gives it, or after its id alone.
struct Web {
    by_path: bool,
}

impl Construct for Web {
    type Output = ();

    fn build(self, scope: &mut Scope<'_>) {
        let name = if self.by_path { scope.name() } else { scope.id().to_owned() };
        scope.add("config", ConfigMap { metadata: Meta { name: Some(name) } });
    }
}

#[test]
fn name_for_is_the_name_add_generates() {
    for (chart, path, id, expected) in &pinned() {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        let mut chart = Chart::new(*chart);
        let (before, added, after) = at(&mut chart, &path, |scope| {
            let before = scope.name_for(id);
            let added = scope.add(id, ConfigMap::default()).name().to_owned();
            (before, added, scope.name_for(id))
        });
        assert_eq!(
            (before.as_str(), added.as_str(), after.as_str()),
            (*expected, *expected, *expected),
            "{path:?} {id:?}"
        );
    }
}

#[test]
fn a_scope_s_name_is_what_its_parent_gives_for_its_id() {
    let path = ["team", "web", "api"];
    let expected = ["shop", "shop-team", "shop-team-web", "shop-team-web-api"];
    for depth in 0..=path.len() {
        let name = at(&mut Chart::new("shop"), &path[..depth], |scope| scope.name());
        assert_eq!(name, expected[depth], "{:?}", &path[..depth]);
        if depth > 0 {
            let from_parent = at(&mut Chart::new("shop"), &path[..depth - 1], |scope| scope.name_for(path[depth - 1]));
            assert_eq!(name, from_parent, "{:?}", &path[..depth]);
        }
    }
    // At the root, the chart's name, cleaned as generated names are.
    assert_eq!(Chart::new("My_Shop").scope().name(), "my-shop");
}

#[test]
fn a_construct_named_after_its_path_is_unique_where_its_id_is_not() {
    let charts = |by_path: bool| {
        let mut shop = Chart::new("shop").namespace("prod");
        shop.construct("web", Web { by_path });
        at(&mut shop, &["team"], |scope| scope.construct("web", Web { by_path }));
        let mut admin = Chart::new("admin").namespace("prod");
        admin.construct("web", Web { by_path });
        vec![shop, admin]
    };

    let manifests = synth(charts(true)).unwrap().concat();
    for name in ["shop-web", "shop-team-web", "admin-web"] {
        assert!(manifests.contains(&format!("  name: {name}\n")), "{name}: {manifests}");
    }

    // Control: named after their id alone, the three are one identity.
    assert_eq!(
        synth(charts(false)).unwrap_err(),
        [
            "shop/team/web/config: ConfigMap \"web\" is already defined by shop/web/config",
            "admin/web/config: ConfigMap \"web\" is already defined by shop/team/web/config",
        ]
    );
}

#[test]
fn a_long_derived_name_keeps_the_length_rule() {
    let id = "s".repeat(55);
    let (name, scope_name, added) = at(&mut Chart::new("shop"), &[id.as_str()], |scope| {
        let name = scope.name_for("config");
        (name, scope.name(), scope.add("config", ConfigMap::default()).name().to_owned())
    });
    assert_eq!(scope_name.len(), 60);
    assert_eq!(name, added);
    assert_eq!(name.len(), 63);
    assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'), "{name}");
    let (prefix, hash) = name.rsplit_once('-').unwrap();
    assert!(scope_name.starts_with(prefix), "{name}");
    assert!(hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit()), "{name}");
}

#[test]
fn name_and_name_for_register_check_and_report_nothing() {
    let twice = |query: bool| {
        let mut chart = Chart::new("shop");
        if query {
            let scope = chart.scope();
            assert_eq!((scope.name(), scope.name_for("x")), ("shop".to_owned(), "shop-x".to_owned()));
        }
        chart.add("x", ConfigMap::default());
        chart.add("x", ConfigMap::default());
        synth(vec![chart]).unwrap_err()
    };
    let problems = twice(true);
    assert_eq!(problems, twice(false));
    assert_eq!(problems.iter().filter(|p| p.ends_with(": duplicate id in this scope")).count(), 1, "{problems:?}");

    // Ids that add refuses: name_for gives a name and reports nothing.
    let mut chart = Chart::new("shop");
    chart.add("x", ConfigMap::default());
    let names: Vec<String> = ["", "a/b", "x"].iter().map(|id| chart.scope().name_for(id)).collect();
    assert_eq!(names, ["shop", "shop-a-b", "shop-x"]);
    let mut queried_only = Chart::new("shop");
    let _ = (queried_only.scope().name_for(""), queried_only.scope().name_for("a/b"));
    assert_eq!(synth(vec![queried_only]).unwrap(), Vec::<String>::new());

    // add writes that same name, and reports the id.
    let empty = chart.add("", ConfigMap::default());
    let slash = chart.add("a/b", ConfigMap::default());
    let taken = chart.add("x", ConfigMap::default());
    assert_eq!([empty.name(), slash.name(), taken.name()], ["shop", "shop-a-b", "shop-x"]);
    let problems = synth(vec![chart]).unwrap_err();
    for expected in [
        "shop/: ids must be non-empty and must not contain '/'",
        "shop/a/b: ids must be non-empty and must not contain '/'",
        "shop/x: duplicate id in this scope",
    ] {
        assert!(problems.contains(&expected.to_owned()), "{expected}: {problems:?}");
    }
}

#[test]
fn paths_that_join_to_the_same_text_still_clash() {
    let mut chart = Chart::new("shop");
    at(&mut chart, &["a-b"], |scope| scope.construct("c", Web { by_path: true }));
    at(&mut chart, &["a"], |scope| scope.construct("b-c", Web { by_path: true }));
    assert_eq!(
        synth(vec![chart]).unwrap_err(),
        ["shop/a/b-c/config: ConfigMap \"shop-a-b-c\" is already defined by shop/a-b/c/config"]
    );
}
