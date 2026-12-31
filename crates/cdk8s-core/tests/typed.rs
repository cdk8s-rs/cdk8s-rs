//! Typed storage: objects keep their Rust type until synthesis.

use std::collections::BTreeMap;

use cdk8s_core::{ApiObject, App, Chart, Construct, Error, Layout, ObjectRef, Problem, Resource, Scope};
use serde::Serialize;

#[derive(Clone, Debug, Default, Serialize)]
struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

macro_rules! kind {
    ($ty:ident, $api:literal, $namespaced:literal) => {
        impl Resource for $ty {
            const API_VERSION: &'static str = $api;
            const KIND: &'static str = stringify!($ty);
            const NAMESPACED: bool = $namespaced;

            fn name(&self) -> Option<&str> {
                self.metadata.name.as_deref()
            }

            fn set_name(&mut self, name: String) {
                self.metadata.name = Some(name);
            }

            fn validate(&self, problems: &mut Vec<Problem>) {
                self.check(problems);
            }
        }
    };
}

#[derive(Clone, Debug, Default, Serialize)]
struct ConfigMap {
    metadata: Meta,
    data: BTreeMap<String, String>,
}
kind!(ConfigMap, "v1", true);
impl ConfigMap {
    fn check(&self, _: &mut Vec<Problem>) {}
}

#[derive(Clone, Debug, Default, Serialize)]
struct Widget {
    metadata: Meta,
    replicas: i32,
}
kind!(Widget, "example.com/v1", true);
impl Widget {
    fn check(&self, problems: &mut Vec<Problem>) {
        if self.replicas > 10 {
            problems.push(Problem::new("replicas", "must be at most 10"));
        }
    }
}

fn synth(chart: Chart) -> Result<String, Vec<String>> {
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    match app.synthesize() {
        Ok(m) => Ok(m.into_iter().next().unwrap().contents),
        Err(Error::Invalid(p)) => Err(p.iter().map(ToString::to_string).collect()),
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn heterogeneous_objects_keep_their_type() {
    let mut chart = Chart::new("shop");
    let cfg: ObjectRef<ConfigMap> = chart.add("cfg", ConfigMap::default());
    let widget: ObjectRef<Widget> = chart.add("w", Widget { replicas: 2, ..Default::default() });

    // Typed read-back; the generated name is in the object itself.
    assert_eq!(chart.get(&widget).replicas, 2);
    assert_eq!(chart.get(&cfg).metadata.name.as_deref(), Some("shop-cfg"));
    assert_eq!(cfg.name(), "shop-cfg");

    let kinds: Vec<_> = chart.objects().map(|o| (o.kind, o.name)).collect();
    assert_eq!(kinds, [("ConfigMap", "shop-cfg"), ("Widget", "shop-w")]);
}

#[test]
fn typed_mutation_reaches_the_output() {
    let mut chart = Chart::new("shop");
    let cfg = chart.add("cfg", ConfigMap::default());
    chart.get_mut(&cfg).data.insert("mode".into(), "prod".into());
    assert!(synth(chart).unwrap().contains("mode: prod"));
}

#[test]
fn policy_over_every_object_of_a_type() {
    let mut chart = Chart::new("shop");
    chart.add("a", Widget { replicas: 1, ..Default::default() });
    chart.add("cfg", ConfigMap::default());
    chart.add("b", Widget { replicas: 7, ..Default::default() });

    for (_, widget) in chart.iter_mut::<Widget>() {
        widget.replicas = widget.replicas.max(3);
    }
    let replicas: Vec<_> = chart.iter::<Widget>().map(|(r, w)| (r.name().to_owned(), w.replicas)).collect();
    assert_eq!(replicas, [("shop-a".to_owned(), 3), ("shop-b".to_owned(), 7)]);
}

#[test]
fn policy_that_adds_objects_iterates_over_refs() {
    let mut chart = Chart::new("shop");
    chart.add("a", Widget::default());
    chart.add("b", Widget::default());
    // `for (r, _) in chart.iter::<Widget>() { chart.add(..) }` does not compile:
    // the iterator borrows the chart. Collect the refs first.
    for widget in chart.refs::<Widget>() {
        let id = format!("{}-config", widget.path().rsplit('/').next().unwrap());
        let data = BTreeMap::from([("widget".to_owned(), widget.name().to_owned())]);
        let cfg = chart.add(&id, ConfigMap { data, ..Default::default() });
        chart.depends_on(&widget, &cfg);
    }
    assert_eq!(chart.objects().count(), 4);
    synth(chart).unwrap();
}

#[test]
fn validation_sees_the_final_state() {
    // Invalid when added, fixed afterwards: no problem.
    let mut chart = Chart::new("shop");
    let w = chart.add("w", Widget { replicas: 50, ..Default::default() });
    chart.get_mut(&w).replicas = 5;
    synth(chart).unwrap();

    // Valid when added, broken afterwards: reported, with the construct path.
    let mut chart = Chart::new("shop");
    let w = chart.add("w", Widget { replicas: 5, ..Default::default() });
    chart.get_mut(&w).replicas = 50;
    assert_eq!(synth(chart).unwrap_err(), ["shop/w: replicas: must be at most 10"]);
}

#[test]
fn names_are_fixed_at_registration() {
    let mut chart = Chart::new("shop");
    let cfg = chart.add("cfg", ConfigMap { metadata: Meta { name: Some("original".into()) }, ..Default::default() });
    let handed_out = cfg.name().to_owned(); // e.g. captured by another construct

    chart.get_mut(&cfg).metadata.name = Some("renamed".into());
    assert_eq!(
        synth(chart).unwrap_err(),
        [
            "shop/cfg: renamed from \"original\" to \"renamed\" after registration; names are fixed when an object is added"
        ]
    );
    assert_eq!(handed_out, "original");
}

#[test]
fn renaming_through_a_patch_is_caught_too() {
    let mut chart = Chart::new("shop");
    let cfg = chart.add("cfg", ConfigMap::default());
    chart.patch(&cfg, |object| {
        object.json_mut()["metadata"]["name"] = "sneaky".into();
    });
    assert_eq!(
        synth(chart).unwrap_err(),
        [
            "shop/cfg: renamed from \"shop-cfg\" to \"sneaky\" after registration; names are fixed when an object is added"
        ]
    );
}

#[test]
fn renaming_in_a_policy_is_caught_too() {
    let mut chart = Chart::new("shop");
    chart.add("a", Widget::default());
    for (_, widget) in chart.iter_mut::<Widget>() {
        widget.metadata.name = Some("renamed".into());
    }
    assert_eq!(
        synth(chart).unwrap_err(),
        ["shop/a: renamed from \"shop-a\" to \"renamed\" after registration; names are fixed when an object is added"]
    );
}

#[test]
fn a_set_name_that_does_not_store_is_reported() {
    #[derive(Serialize)]
    struct Forgetful {
        metadata: Meta,
    }
    impl Resource for Forgetful {
        const API_VERSION: &'static str = "v1";
        const KIND: &'static str = "Forgetful";
        const NAMESPACED: bool = true;

        fn name(&self) -> Option<&str> {
            self.metadata.name.as_deref()
        }

        fn set_name(&mut self, _: String) {}
    }

    let mut chart = Chart::new("shop");
    chart.add("f", Forgetful { metadata: Meta::default() });
    let problems = synth(chart).unwrap_err();
    assert_eq!(problems[0], "shop/f: Forgetful: Resource::set_name does not store the name read by Resource::name");
}

#[test]
fn constructs_read_and_change_their_objects_through_the_scope() {
    struct Scaled;
    impl Construct for Scaled {
        type Output = ObjectRef<Widget>;
        fn build(self, scope: &mut Scope<'_>) -> ObjectRef<Widget> {
            let widget = scope.add("w", Widget { replicas: 1, ..Default::default() });
            scope.get_mut(&widget).replicas += 1;
            assert_eq!(scope.get(&widget).replicas, 2);
            scope.patch(&widget, |object| {
                object.set_annotation("scaled", "true");
            });
            widget
        }
    }

    let mut chart = Chart::new("shop");
    let widget = chart.construct("scaled", Scaled);
    assert_eq!(chart.get(&widget).replicas, 2);
    assert_eq!(widget.path(), "shop/scaled/w");
    let yaml = synth(chart).unwrap();
    assert!(yaml.contains("replicas: 2\n"), "{yaml}");
    assert!(yaml.contains("scaled: \"true\"\n"), "{yaml}");
}

#[test]
fn problems_are_still_deferred_and_collected() {
    let mut chart = Chart::new("shop");
    chart.add("w", Widget { replicas: 11, ..Default::default() });
    chart.add("w", Widget::default()); // duplicate id
    chart.add("x", Widget { replicas: 12, ..Default::default() });
    assert_eq!(
        synth(chart).unwrap_err(),
        [
            "shop/w: duplicate id in this scope",
            "shop/w: replicas: must be at most 10",
            "shop/x: replicas: must be at most 10",
            "shop/w: Widget \"shop-w\" is already defined by shop/w",
        ]
    );
}

#[test]
#[should_panic(expected = "does not belong to chart")]
fn refs_are_checked_against_their_chart() {
    let mut one = Chart::new("one");
    let two = Chart::new("two");
    let cfg = one.add("cfg", ConfigMap::default());
    let _ = two.get(&cfg);
}

// Patches: their content is unchecked, the framework's invariants are not.

const FIXED_TYPE: &str = "apiVersion and kind are fixed by the Rust type";

fn patched(edit: impl Fn(&mut ApiObject) + 'static) -> Chart {
    let mut chart = Chart::new("shop");
    let widget = chart.add("w", Widget { replicas: 5, ..Default::default() });
    chart.patch(&widget, edit);
    chart
}

#[test]
fn patched_content_bypasses_typed_validation() {
    // The escape hatch is deliberate: `validate` sees the typed value (5), the patch writes 50.
    let yaml = synth(patched(|object| {
        object.json_mut()["replicas"] = 50.into();
    }))
    .unwrap();
    assert!(yaml.contains("replicas: 50\n"), "{yaml}");
}

#[test]
fn typed_reads_do_not_see_patches() {
    let mut chart = patched(|object| {
        object.json_mut()["replicas"] = 50.into();
    });
    let (widget, _) = chart.iter::<Widget>().next().unwrap();
    assert_eq!(chart.get(&widget).replicas, 5);
    chart.get_mut(&widget).replicas = 6;
    // Patches run at synthesis, after typed edits, so the patch wins.
    assert!(synth(chart).unwrap().contains("replicas: 50\n"));
}

#[test]
fn patching_kind_or_api_version_is_an_error() {
    let kind = synth(patched(|object| {
        object.json_mut()["kind"] = "Secret".into();
    }));
    assert_eq!(
        kind.unwrap_err(),
        [format!("shop/w: kind changed from \"Widget\" to \"Secret\" after registration; {FIXED_TYPE}")]
    );

    let api_version = synth(patched(|object| {
        object.json_mut()["apiVersion"] = 1.into();
    }));
    assert_eq!(
        api_version.unwrap_err(),
        [format!("shop/w: apiVersion changed from \"example.com/v1\" to a number after registration; {FIXED_TYPE}")]
    );
}

#[test]
fn removing_kind_and_api_version_is_an_error_and_writes_nothing() {
    let outdir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("patch_removes_identity");
    let _ = std::fs::remove_dir_all(&outdir);
    let mut app = App::new().outdir(&outdir);
    app.add(patched(|object| {
        object.json_mut().remove("apiVersion");
        object.json_mut().remove("kind");
    }));
    let Err(Error::Invalid(problems)) = app.synth() else { panic!("synthesis must fail") };
    let problems: Vec<_> = problems.iter().map(ToString::to_string).collect();
    assert_eq!(
        problems,
        [
            format!("shop/w: apiVersion \"example.com/v1\" was removed after registration; {FIXED_TYPE}"),
            format!("shop/w: kind \"Widget\" was removed after registration; {FIXED_TYPE}"),
        ]
    );
    assert!(!outdir.exists(), "nothing may be written when synthesis fails");
}

#[test]
fn a_namespaced_type_cannot_be_patched_into_a_cluster_scoped_kind() {
    let mut chart = Chart::new("shop").namespace("prod");
    let widget = chart.add("w", Widget::default());
    chart.patch(&widget, |object| {
        object.json_mut()["apiVersion"] = "rbac.authorization.k8s.io/v1".into();
        object.json_mut()["kind"] = "ClusterRole".into();
    });
    assert_eq!(
        synth(chart).unwrap_err(),
        [
            format!(
                "shop/w: apiVersion changed from \"example.com/v1\" to \"rbac.authorization.k8s.io/v1\" after registration; {FIXED_TYPE}"
            ),
            format!("shop/w: kind changed from \"Widget\" to \"ClusterRole\" after registration; {FIXED_TYPE}"),
        ]
    );
}

#[test]
fn missing_or_malformed_metadata_is_an_error_not_a_panic() {
    // No chart labels, annotations or namespace: nothing recreates `metadata`.
    let removed = synth(patched(|object| {
        object.json_mut().remove("metadata");
    }));
    assert_eq!(removed.unwrap_err(), ["shop/w: metadata is missing from the serialized object"]);

    // With chart labels, a malformed `metadata` must not be silently replaced.
    let mut chart = Chart::new("shop").label("team", "shop");
    let widget = chart.add("w", Widget::default());
    chart.patch(&widget, |object| {
        object.json_mut()["metadata"] = "oops".into();
    });
    assert_eq!(synth(chart).unwrap_err(), ["shop/w: metadata must be a JSON object, got a string"]);
}

#[test]
fn a_missing_or_non_string_name_is_one_error() {
    let non_string = synth(patched(|object| {
        object.json_mut()["metadata"]["name"] = 42.into();
    }));
    assert_eq!(
        non_string.unwrap_err(),
        ["shop/w: renamed from \"shop-w\" to a number after registration; names are fixed when an object is added"]
    );

    let missing = synth(patched(|object| {
        object.json_mut()["metadata"].as_object_mut().unwrap().remove("name");
    }));
    assert_eq!(
        missing.unwrap_err(),
        ["shop/w: metadata.name \"shop-w\" was removed after registration; names are fixed when an object is added"]
    );
}

#[test]
fn a_resource_that_does_not_serialize_metadata_is_an_error_not_a_panic() {
    #[derive(Serialize)]
    struct Unlabelled {
        #[serde(skip)]
        metadata: Meta,
    }
    impl Resource for Unlabelled {
        const API_VERSION: &'static str = "v1";
        const KIND: &'static str = "Unlabelled";
        const NAMESPACED: bool = true;

        fn name(&self) -> Option<&str> {
            self.metadata.name.as_deref()
        }

        fn set_name(&mut self, name: String) {
            self.metadata.name = Some(name);
        }
    }

    let mut chart = Chart::new("shop");
    chart.add("u", Unlabelled { metadata: Meta::default() });
    assert_eq!(synth(chart).unwrap_err(), ["shop/u: metadata is missing from the serialized object"]);
}

#[test]
fn metadata_added_by_a_patch_is_still_validated() {
    let invalid = synth(patched(|object| {
        object.set_label("bad key!", "x");
    }));
    assert_eq!(invalid.unwrap_err(), ["shop/w: invalid label key \"bad key!\""]);
}

// Patches keep their contract when the app has transforms (G3): the
// namespace stays theirs to set, and their problems are the same.

fn synth_with_a_transform(chart: Chart) -> Result<String, Vec<String>> {
    let mut app = App::new().layout(Layout::SingleFile).transform("nothing", |_| Ok(()));
    app.add(chart);
    match app.synthesize() {
        Ok(m) => Ok(m.into_iter().next().unwrap().contents),
        Err(Error::Invalid(p)) => Err(p.iter().map(ToString::to_string).collect()),
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn a_patch_may_still_set_the_object_s_own_namespace() {
    let chart = || {
        let mut chart = Chart::new("shop").namespace("prod");
        let widget = chart.add("w", Widget::default());
        chart.patch(&widget, |object| {
            object.json_mut()["metadata"]["namespace"] = "own".into();
        });
        chart
    };
    let yaml = synth(chart()).unwrap();
    assert!(yaml.contains("  namespace: own\n"), "{yaml}");
    assert_eq!(synth_with_a_transform(chart()).unwrap(), yaml);
}

#[test]
fn a_patch_that_namespaces_a_cluster_scoped_kind_is_still_refused_once() {
    #[derive(Default, Serialize)]
    struct Pool {
        metadata: Meta,
    }
    impl Resource for Pool {
        const API_VERSION: &'static str = "example.com/v1";
        const KIND: &'static str = "Pool";
        const NAMESPACED: bool = false;

        fn name(&self) -> Option<&str> {
            self.metadata.name.as_deref()
        }

        fn set_name(&mut self, name: String) {
            self.metadata.name = Some(name);
        }
    }
    let chart = || {
        let mut chart = Chart::new("shop");
        let pool = chart.add("p", Pool::default());
        chart.patch(&pool, |object| {
            object.json_mut()["metadata"]["namespace"] = "prod".into();
        });
        chart
    };
    let expected = ["shop/p: Pool is cluster-scoped and cannot have a namespace"];
    assert_eq!(synth(chart()).unwrap_err(), expected);
    assert_eq!(synth_with_a_transform(chart()).unwrap_err(), expected);
}

#[test]
fn patch_problems_are_the_same_with_transforms() {
    let edits: [fn(&mut ApiObject); 7] = [
        |o| o.json_mut()["kind"] = "Secret".into(),
        |o| o.json_mut()["apiVersion"] = 1.into(),
        |o| {
            o.json_mut().remove("apiVersion");
            o.json_mut().remove("kind");
        },
        |o| o.json_mut()["metadata"]["name"] = 42.into(),
        |o| {
            o.json_mut()["metadata"].as_object_mut().unwrap().remove("name");
        },
        |o| {
            o.json_mut().remove("metadata");
        },
        |o| {
            o.set_label("bad key!", "x");
        },
    ];
    for edit in edits {
        let without = synth(patched(edit)).unwrap_err();
        assert!(!without.is_empty());
        // Reported once: the transform starts from the patched object.
        assert_eq!(synth_with_a_transform(patched(edit)).unwrap_err(), without);
    }
}
