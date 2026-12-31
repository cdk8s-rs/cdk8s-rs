//! App-wide transforms: every object, whatever its Rust type, version or
//! origin, with an identity that cannot change, and nothing written when
//! one fails.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::{fs, panic};

use cdk8s_core::{ApiObject, App, Chart, Error, Layout, LayoutEntry, OutputPath, Resource};
use serde::Serialize;
use serde_json::{Map, Value, json};

#[derive(Clone, Debug, Default, Serialize)]
struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
}

/// A kind the core knows nothing of: its body is free JSON.
macro_rules! kind {
    ($ty:ident, $api:literal, $kind:literal, $namespaced:literal) => {
        #[derive(Clone, Debug, Default, Serialize)]
        struct $ty {
            metadata: Meta,
            #[serde(skip_serializing_if = "Value::is_null")]
            spec: Value,
        }

        impl Resource for $ty {
            const API_VERSION: &'static str = $api;
            const KIND: &'static str = $kind;
            const NAMESPACED: bool = $namespaced;

            fn name(&self) -> Option<&str> {
                self.metadata.name.as_deref()
            }

            fn set_name(&mut self, name: String) {
                self.metadata.name = Some(name);
            }
        }

        impl $ty {
            fn named(name: &str, spec: Value) -> Self {
                Self { metadata: Meta { name: Some(name.to_owned()), namespace: None }, spec }
            }
        }
    };
}

kind!(Job, "batch/v1", "Job", true);
kind!(Volume, "v1", "PersistentVolumeClaim", true);
kind!(Agent, "example.com/v1beta1", "Agent", true);
kind!(ReleaseV1, "release.example.com/v1", "Release", true);
kind!(ReleaseV2, "release.example.com/v2", "Release", true);
kind!(OtherRelease, "other.example.com/v1", "Release", true);
kind!(Crd, "apiextensions.k8s.io/v1", "CustomResourceDefinition", false);
kind!(Pool, "example.com/v1", "Pool", false);

/// The files of `app` in memory, or its problems.
fn synthesize(app: &App) -> Result<BTreeMap<String, String>, Vec<String>> {
    match app.synthesize() {
        Ok(manifests) => Ok(manifests.into_iter().map(|m| (m.path.display().to_string(), m.contents)).collect()),
        Err(Error::Invalid(problems)) => Err(problems.iter().map(ToString::to_string).collect()),
        Err(other) => panic!("{other}"),
    }
}

fn app_with(transforms: impl FnOnce(App) -> App, charts: Vec<Chart>) -> App {
    let mut app = transforms(App::new());
    for chart in charts {
        app.add(chart);
    }
    app
}

/// What a lock-based pinning could look like, outside the core: every
/// `image` key, a string or `{repository, tag}`, gets the digest the lock
/// gives; a pinned image is left as it is.
fn pin_images(map: &mut Map<String, Value>, lock: &BTreeMap<String, String>) {
    for (key, value) in map.iter_mut() {
        match (key.as_str(), value) {
            ("image", Value::String(image)) => {
                if let Some(digest) = lock.get(image.as_str()).filter(|_| !image.contains('@')) {
                    *image = format!("{image}@{digest}");
                }
            }
            ("image", Value::Object(image)) => {
                let (Some(Value::String(repository)), Some(Value::String(tag))) =
                    (image.get("repository"), image.get("tag"))
                else {
                    continue;
                };
                if let Some(digest) = lock.get(&format!("{repository}:{tag}")).filter(|_| !tag.contains('@')) {
                    let pinned = format!("{tag}@{digest}");
                    image.insert("tag".to_owned(), pinned.into());
                }
            }
            (_, Value::Object(inner)) => pin_images(inner, lock),
            (_, Value::Array(items)) => {
                for item in items.iter_mut().filter_map(Value::as_object_mut) {
                    pin_images(item, lock);
                }
            }
            _ => {}
        }
    }
}

fn lock() -> BTreeMap<String, String> {
    [("registry.example.com/web:1.0", "sha256:aaa"), ("registry.example.com/agent:2.0", "sha256:bbb")]
        .into_iter()
        .map(|(image, digest)| (image.to_owned(), digest.to_owned()))
        .collect()
}

fn pinning(app: App) -> App {
    let lock = lock();
    app.transform("pin-images", move |object| {
        if !object.is_custom_resource_definition() {
            pin_images(object.json_mut(), &lock);
        }
        Ok(())
    })
}

#[cfg(feature = "k8s-openapi")]
#[test]
fn an_image_is_pinned_in_a_deployment() {
    use k8s_openapi::api::apps::v1::{Deployment, DeploymentSpec};
    use k8s_openapi::api::core::v1::{Container, PodSpec, PodTemplateSpec};

    let container = |name: &str, image: &str| Container {
        name: name.to_owned(),
        image: Some(image.to_owned()),
        ..Default::default()
    };
    let deployment = Deployment {
        spec: DeploymentSpec {
            template: PodTemplateSpec {
                spec: Some(PodSpec {
                    init_containers: Some(vec![container("init", "registry.example.com/web:1.0")]),
                    containers: vec![
                        container("web", "registry.example.com/web:1.0"),
                        // Pinned already, by its chart: left as it is.
                        container("sidecar", "registry.example.com/web:1.0@sha256:fff"),
                        // Not in the lock.
                        container("other", "registry.example.com/other:3"),
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("web", deployment);
    let files = synthesize(&app_with(pinning, vec![chart])).unwrap();
    let yaml = &files["shop/deployment-shop-web.yaml"];
    assert_eq!(yaml.matches("image: registry.example.com/web:1.0@sha256:aaa\n").count(), 2, "{yaml}");
    assert!(yaml.contains("image: registry.example.com/web:1.0@sha256:fff\n"), "{yaml}");
    assert!(yaml.contains("image: registry.example.com/other:3\n"), "{yaml}");
}

#[test]
fn an_image_is_pinned_in_a_kind_the_core_does_not_know() {
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add(
        "agent",
        Agent::named("agent", json!({"image": {"repository": "registry.example.com/agent", "tag": "2.0"}})),
    );
    // A CRD's schema has `image` properties that are not images.
    let schema = json!({"versions": [{"schema": {"properties": {"image": "registry.example.com/web:1.0"}}}]});
    chart.add("crd", Crd::named("agents.example.com", schema));
    let files = synthesize(&app_with(pinning, vec![chart])).unwrap();
    assert!(files["shop/agent-agent.yaml"].contains("    tag: 2.0@sha256:bbb\n"), "{files:?}");
    let crd = &files["shop/custom-resource-definition-agents.example.com.yaml"];
    assert!(crd.contains("image: registry.example.com/web:1.0\n"), "{crd}");
}

#[test]
fn a_group_and_kind_match_every_version_and_every_rust_type() {
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("one", ReleaseV1::named("one", Value::Null));
    chart.add("two", ReleaseV2::named("two", Value::Null));
    // The same kind in another group.
    chart.add("other", OtherRelease::named("other", Value::Null));
    let app = App::new().transform("mark-releases", |object| {
        if (object.group(), object.kind()) == ("release.example.com", "Release") {
            object.set_annotation("example.com/marked", "yes");
        }
        Ok(())
    });
    let app = app_with(|_| app, vec![chart]);
    let files = synthesize(&app).unwrap();
    let marked: Vec<_> =
        files.iter().filter(|(_, yaml)| yaml.contains("example.com/marked: \"yes\"")).map(|(p, _)| p).collect();
    assert_eq!(marked, ["shop/release-one.yaml", "shop/release-two.yaml"]);
}

/// Annotations on every object of listed group and kinds, in every chart:
/// a rule that keeps some objects, another that recreates others.
#[test]
fn objects_of_listed_kinds_are_annotated_in_every_chart() {
    const KEPT: [(&str, &str); 2] = [("", "PersistentVolumeClaim"), ("release.example.com", "Release")];
    let mut data = Chart::new("data").namespace("db");
    data.add("volume", Volume::named("data", Value::Null));
    data.add("release", ReleaseV2::named("db", Value::Null));
    data.add("job", Job::named("migrate", Value::Null));
    let mut web = Chart::new("web").namespace("web");
    web.add("job", Job::named("seed", Value::Null));
    web.add("agent", Agent::named("agent", Value::Null));

    let app = App::new()
        .transform("keep", |object| {
            if KEPT.contains(&(object.group(), object.kind())) {
                object.set_annotation("example.com/keep", "true");
            }
            Ok(())
        })
        .transform("recreate-jobs", |object| {
            if (object.group(), object.kind()) == ("batch", "Job") {
                object.set_annotation("example.com/recreate", "true");
            }
            Ok(())
        });
    let files = synthesize(&app_with(|_| app, vec![data, web])).unwrap();
    let with = |annotation: &str| -> Vec<&str> {
        files.iter().filter(|(_, yaml)| yaml.contains(annotation)).map(|(p, _)| p.as_str()).collect()
    };
    assert_eq!(with("example.com/keep: \"true\""), ["data/persistent-volume-claim-data.yaml", "data/release-db.yaml"]);
    assert_eq!(with("example.com/recreate: \"true\""), ["data/job-migrate.yaml", "web/job-seed.yaml"]);
    assert_eq!(files.len(), 5);
}

#[test]
fn a_transform_sees_the_object_as_it_will_be_written() {
    let mut chart = Chart::new("shop").namespace("prod").label("team", "shop");
    let job = chart.add("job", Job::named("migrate", Value::Null));
    chart.patch(&job, |object| {
        object.set_annotation("example.com/patched", "yes");
    });
    let seen = Rc::new(RefCell::new(Vec::new()));
    let record = Rc::clone(&seen);
    let app = App::new().transform("record", move |object| {
        let metadata = &object.json()["metadata"];
        record.borrow_mut().push((
            object.path().to_owned(),
            object.namespace().map(str::to_owned),
            metadata["labels"]["team"].clone(),
            metadata["annotations"]["example.com/patched"].clone(),
        ));
        Ok(())
    });
    synthesize(&app_with(|_| app, vec![chart])).unwrap();
    assert_eq!(*seen.borrow(), [("shop/job".to_owned(), Some("prod".to_owned()), json!("shop"), json!("yes"))]);
}

#[test]
fn a_transform_that_keeps_the_identity_keeps_paths_and_layout_entries() {
    fn build(transformed: bool) -> (BTreeMap<String, String>, Vec<String>) {
        let entries = Rc::new(RefCell::new(Vec::new()));
        let record = Rc::clone(&entries);
        let mut app = App::new().custom_layout(move |o: &LayoutEntry| {
            record.borrow_mut().push(format!("{} {} {:?} {}", o.api_version(), o.kind(), o.namespace(), o.name()));
            OutputPath::in_dir(o.chart(), format!("{}.yaml", OutputPath::encode(&format!("{}-{}", o.kind(), o.name()))))
        });
        if transformed {
            app = app.transform("edit", |object| {
                object.set_label("example.com/edited", "yes");
                object.json_mut().insert("spec".to_owned(), json!({"edited": true}));
                Ok(())
            });
        }
        let mut chart = Chart::new("shop").namespace("prod");
        chart.add("job", Job::named("migrate", Value::Null));
        chart.add("pool", Pool::named("pool", Value::Null));
        app.add(chart);
        let files = synthesize(&app).unwrap();
        let entries = entries.borrow().clone();
        (files, entries)
    }
    let (plain, plain_entries) = build(false);
    let (edited, edited_entries) = build(true);
    assert_eq!(edited_entries, plain_entries);
    assert_eq!(plain_entries, ["batch/v1 Job Some(\"prod\") migrate", "example.com/v1 Pool None pool"]);
    assert_eq!(edited.keys().collect::<Vec<_>>(), plain.keys().collect::<Vec<_>>());
    for (path, yaml) in &edited {
        for line in ["apiVersion:", "kind:", "  name:", "  namespace:"] {
            let fields =
                |text: &str| text.lines().filter(|l| l.starts_with(line)).map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(fields(yaml), fields(&plain[path]), "{path}");
        }
        assert!(yaml.contains("example.com/edited: \"yes\"") && yaml.contains("edited: true"), "{yaml}");
    }
}

const IMMUTABLE: &str = "the identity of an object (apiVersion, kind, metadata.name, metadata.namespace) cannot change";

/// The problems of one namespaced Job and one cluster-scoped Pool, edited by
/// `edit`.
fn violation(edit: impl Fn(&mut ApiObject) + 'static) -> Vec<String> {
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("job", Job::named("migrate", Value::Null));
    chart.add("pool", Pool::named("pool", Value::Null));
    let app = App::new().transform("t", move |object| {
        edit(object);
        Ok(())
    });
    synthesize(&app_with(|_| app, vec![chart])).unwrap_err()
}

fn metadata(object: &mut ApiObject) -> &mut Map<String, Value> {
    object.json_mut().get_mut("metadata").and_then(Value::as_object_mut).unwrap()
}

#[test]
fn a_transform_cannot_change_any_part_of_the_identity() {
    let job = |field: &str, verb: &str| format!("shop/job: transform \"t\" {verb} {field}; {IMMUTABLE}");
    let pool = |field: &str, verb: &str| format!("shop/pool: transform \"t\" {verb} {field}; {IMMUTABLE}");

    // The version alone is part of the exact apiVersion.
    let version = violation(|o| {
        if o.kind() == "Job" {
            o.json_mut().insert("apiVersion".to_owned(), "batch/v2".into());
        }
    });
    assert_eq!(version, [job("apiVersion", "changed")]);

    let api_version = violation(|o| {
        o.json_mut().remove("apiVersion");
    });
    assert_eq!(api_version, [job("apiVersion", "removed"), pool("apiVersion", "removed")]);

    let kind = violation(|o| {
        if o.kind() == "Job" {
            o.json_mut().insert("kind".to_owned(), "CronJob".into());
        }
    });
    assert_eq!(kind, [job("kind", "changed")]);

    let renamed = violation(|o| {
        if o.kind() == "Job" {
            metadata(o).insert("name".to_owned(), "NAME-MARKER".into());
        }
    });
    assert_eq!(renamed, [job("metadata.name", "changed")]);

    let unnamed = violation(|o| {
        if o.kind() == "Job" {
            metadata(o).remove("name");
        }
    });
    assert_eq!(unnamed, [job("metadata.name", "removed")]);

    let moved = violation(|o| {
        if o.kind() == "Job" {
            metadata(o).insert("namespace".to_owned(), "other".into());
        }
    });
    assert_eq!(moved, [job("metadata.namespace", "changed")]);

    // The same text, but not the same JSON value: not the exact value.
    let retyped = violation(|o| {
        if o.kind() == "Job" {
            metadata(o).insert("namespace".to_owned(), json!(["prod"]));
        }
    });
    assert_eq!(retyped, [job("metadata.namespace", "changed")]);

    let unset = violation(|o| {
        if o.kind() == "Job" {
            metadata(o).remove("namespace");
        }
    });
    assert_eq!(unset, [job("metadata.namespace", "removed")]);

    // A cluster-scoped object has no namespace, and keeps none.
    let added = violation(|o| {
        if o.kind() == "Pool" {
            metadata(o).insert("namespace".to_owned(), "prod".into());
        }
    });
    assert_eq!(added, [pool("metadata.namespace", "added")]);

    let several = violation(|o| {
        if o.kind() == "Job" {
            metadata(o).insert("name".to_owned(), "x".into());
            metadata(o).insert("namespace".to_owned(), "y".into());
        }
    });
    assert_eq!(several, [job("metadata.name", "changed"), job("metadata.namespace", "changed")]);
}

#[test]
fn metadata_must_remain_an_object_and_its_loss_is_not_a_panic() {
    let expected = "shop/job: transform \"t\": metadata must remain a JSON object";
    let removed = violation(|o| {
        if o.kind() == "Job" {
            o.json_mut().remove("metadata");
        }
    });
    assert_eq!(removed, [expected]);
    let replaced = violation(|o| {
        if o.kind() == "Job" {
            o.json_mut().insert("metadata".to_owned(), "oops".into());
        }
    });
    assert_eq!(replaced, [expected]);
}

#[test]
fn an_identity_restored_by_the_same_transform_is_kept() {
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("job", Job::named("migrate", Value::Null));
    let app = App::new().transform("t", |object| {
        let name = metadata(object).insert("name".to_owned(), "tmp".into()).unwrap();
        metadata(object).insert("name".to_owned(), name);
        Ok(())
    });
    assert!(synthesize(&app_with(|_| app, vec![chart])).is_ok());
}

#[test]
fn problems_never_show_what_a_transform_wrote_into_the_identity() {
    let problems = violation(|o| {
        metadata(o).insert("name".to_owned(), "NAME-MARKER\n- forged: line".into());
    });
    assert_eq!(problems.len(), 2);
    for problem in &problems {
        assert!(!problem.contains("MARKER") && !problem.contains('\n'), "{problem}");
    }
}

/// Three transforms over three objects; the second fails on `b` only.
#[test]
fn a_failing_transform_stops_the_chain_for_its_object_only() {
    let third = Rc::new(RefCell::new(Vec::new()));
    let visited = Rc::clone(&third);
    let mut chart = Chart::new("shop").namespace("prod");
    for id in ["a", "b", "c"] {
        chart.add(id, Job::named(id, Value::Null));
    }
    let app = App::new()
        .transform("first", |object| {
            object.set_label("example.com/first", "yes");
            Ok(())
        })
        .transform("second", |object| match object.name() {
            "b" => Err("no digest for this image".to_owned()),
            _ => Ok(()),
        })
        .transform("third", move |object| {
            visited.borrow_mut().push(object.name().to_owned());
            Ok(())
        });
    let problems = synthesize(&app_with(|_| app, vec![chart])).unwrap_err();
    assert_eq!(problems, ["shop/b: transform \"second\": no digest for this image"]);
    assert_eq!(*third.borrow(), ["a", "c"]);
}

#[test]
fn every_failing_object_is_reported_and_an_identity_change_also_stops_the_chain() {
    let last = Rc::new(RefCell::new(Vec::new()));
    let visited = Rc::clone(&last);
    let mut chart = Chart::new("shop").namespace("prod");
    for id in ["a", "b", "c", "d"] {
        chart.add(id, Job::named(id, Value::Null));
    }
    let app = App::new()
        .transform("check", |object| match object.name() {
            "a" | "c" => Err(format!("object {} refused", object.name())),
            // An error and an identity change: both are reported.
            "d" => {
                metadata(object).insert("namespace".to_owned(), "elsewhere".into());
                Err("moved".to_owned())
            }
            _ => Ok(()),
        })
        .transform("rename", |object| {
            if object.name() == "b" {
                metadata(object).insert("name".to_owned(), "z".into());
            }
            Ok(())
        })
        .transform("last", move |object| {
            visited.borrow_mut().push(object.name().to_owned());
            Ok(())
        });
    let problems = synthesize(&app_with(|_| app, vec![chart])).unwrap_err();
    assert_eq!(
        problems,
        [
            "shop/a: transform \"check\": object a refused".to_owned(),
            format!("shop/b: transform \"rename\" changed metadata.name; {IMMUTABLE}"),
            "shop/c: transform \"check\": object c refused".to_owned(),
            "shop/d: transform \"check\": moved".to_owned(),
            format!("shop/d: transform \"check\" changed metadata.namespace; {IMMUTABLE}"),
        ]
    );
    assert!(last.borrow().is_empty(), "{:?}", last.borrow());
}

#[test]
fn transform_names_must_be_non_empty_and_unique_and_then_none_runs() {
    let runs = Rc::new(RefCell::new(0));
    let counter = |runs: &Rc<RefCell<i32>>| {
        let runs = Rc::clone(runs);
        move |_: &mut ApiObject| {
            *runs.borrow_mut() += 1;
            Ok(())
        }
    };
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("job", Job::named("migrate", Value::Null));
    let app = App::new()
        .transform("pin", counter(&runs))
        .transform("", counter(&runs))
        .transform("pin", counter(&runs))
        .transform("other", counter(&runs));
    let problems = synthesize(&app_with(|_| app, vec![chart])).unwrap_err();
    assert_eq!(
        problems,
        ["transforms: a transform has an empty name", "transforms: transform \"pin\" is registered twice"]
    );
    assert_eq!(*runs.borrow(), 0);
}

#[test]
fn metadata_added_by_a_transform_is_validated() {
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("job", Job::named("migrate", Value::Null));
    let app = App::new().transform("t", |object| {
        object.set_label("bad key!", "x");
        object.set_annotation("example.com/ok", "fine");
        Ok(())
    });
    assert_eq!(synthesize(&app_with(|_| app, vec![chart])).unwrap_err(), ["shop/job: invalid label key \"bad key!\""]);
}

#[test]
fn resource_validate_is_not_run_again_after_a_transform() {
    #[derive(Serialize)]
    struct Bounded {
        metadata: Meta,
        replicas: i64,
    }
    impl Resource for Bounded {
        const API_VERSION: &'static str = "example.com/v1";
        const KIND: &'static str = "Bounded";
        const NAMESPACED: bool = true;

        fn name(&self) -> Option<&str> {
            self.metadata.name.as_deref()
        }

        fn set_name(&mut self, name: String) {
            self.metadata.name = Some(name);
        }

        fn validate(&self, problems: &mut Vec<cdk8s_core::Problem>) {
            if self.replicas > 10 {
                problems.push(cdk8s_core::Problem::new("replicas", "must be at most 10"));
            }
        }
    }
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("b", Bounded { metadata: Meta::default(), replicas: 5 });
    let app = App::new().transform("t", |object| {
        object.json_mut().insert("replicas".to_owned(), 50.into());
        Ok(())
    });
    let files = synthesize(&app_with(|_| app, vec![chart])).unwrap();
    assert!(files["shop/bounded-shop-b.yaml"].contains("replicas: 50\n"));
}

type Edit = Box<dyn Fn(&mut ApiObject) -> Result<(), String>>;

/// Everything under `root`, as text.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path.clone());
                out.insert(path, "dir".to_owned());
            } else {
                out.insert(path.clone(), fs::read_to_string(&path).unwrap());
            }
        }
    }
    out
}

#[test]
fn nothing_is_written_when_a_transform_fails_or_panics() {
    let outdir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("transform_writes_nothing");
    let _ = fs::remove_dir_all(&outdir);
    let app = |transform: Edit| {
        let mut chart = Chart::new("shop").namespace("prod");
        chart.add("job", Job::named("migrate", Value::Null));
        chart.add("other", Job::named("other", Value::Null));
        let mut app = App::new().outdir(&outdir).transform("t", transform);
        app.add(chart);
        app
    };

    // A first, successful run fills the directory.
    app(Box::new(|object| {
        object.set_label("run", "first");
        Ok(())
    }))
    .synth()
    .unwrap();
    let before = snapshot(&outdir);
    assert_eq!(before.len(), 4, "{before:?}");

    // A change to every object, then a failure on one: nothing is written.
    let failing = app(Box::new(|object| {
        object.set_label("run", "second");
        if object.name() == "other" { Err("refused".to_owned()) } else { Ok(()) }
    }));
    let Err(Error::Invalid(problems)) = failing.synth() else { panic!("synthesis must fail") };
    assert_eq!(problems.len(), 1);
    assert_eq!(snapshot(&outdir), before);

    // An identity change: the same.
    let renaming = app(Box::new(|object| {
        metadata(object).insert("name".to_owned(), "renamed".into());
        Ok(())
    }));
    assert!(matches!(renaming.synth(), Err(Error::Invalid(_))));
    assert_eq!(snapshot(&outdir), before);

    // A panic is not caught, and happens before anything is written.
    let panicking = app(Box::new(|object| {
        object.set_label("run", "third");
        if object.name() == "other" {
            panic!("transform panicked");
        }
        Ok(())
    }));
    let result = panic::catch_unwind(panic::AssertUnwindSafe(|| panicking.synth()));
    assert!(result.is_err());
    assert_eq!(snapshot(&outdir), before);
}

/// Transforms that do not commute, objects in two charts with a dependency
/// that reverses insertion order.
fn ordered(transforms: &[&'static str], charts: &[&str], visits: &Rc<RefCell<Vec<String>>>) -> App {
    let mut app = App::new();
    for &name in transforms {
        let visits = Rc::clone(visits);
        app = app.transform(name, move |object| {
            visits.borrow_mut().push(format!("{name} {}", object.path()));
            let metadata = metadata(object);
            let annotations = metadata.entry("annotations").or_insert_with(|| json!({}));
            let trail = annotations.get("example.com/trail").and_then(Value::as_str).unwrap_or_default();
            let trail = format!("{trail}{name};");
            annotations["example.com/trail"] = trail.into();
            Ok(())
        });
    }
    for &name in charts {
        let mut chart = Chart::new(name).namespace(name);
        let first = chart.add("first", Job::named("first", Value::Null));
        let second = chart.add("second", Job::named("second", Value::Null));
        chart.depends_on(&first, &second);
        app.add(chart);
    }
    app
}

#[test]
fn transforms_run_in_their_order_on_objects_in_a_fixed_order_and_are_deterministic() {
    let visits = Rc::new(RefCell::new(Vec::new()));
    let app = ordered(&["a", "b", "c"], &["one", "two"], &visits);
    let first = synthesize(&app).unwrap();
    // Each object through every transform, charts in order, objects in output order.
    assert_eq!(
        *visits.borrow(),
        [
            "a one/second",
            "b one/second",
            "c one/second",
            "a one/first",
            "b one/first",
            "c one/first",
            "a two/second",
            "b two/second",
            "c two/second",
            "a two/first",
            "b two/first",
            "c two/first",
        ]
    );
    assert!(first["one/job-first.yaml"].contains("example.com/trail: a;b;c;\n"), "{first:?}");

    // The same app, again: the same output.
    assert_eq!(synthesize(&app).unwrap(), first);
    // The order of the charts does not change one-file-per-object output.
    assert_eq!(synthesize(&ordered(&["a", "b", "c"], &["two", "one"], &visits)).unwrap(), first);
    // The order of the transforms does, deterministically.
    let reversed = synthesize(&ordered(&["c", "b", "a"], &["one", "two"], &visits)).unwrap();
    assert!(reversed["one/job-first.yaml"].contains("example.com/trail: c;b;a;\n"));
    assert_eq!(synthesize(&ordered(&["c", "b", "a"], &["one", "two"], &visits)).unwrap(), reversed);
}

#[test]
fn a_transform_that_changes_nothing_changes_no_output() {
    let build = |transformed: bool| {
        let mut chart = Chart::new("shop").namespace("prod").label("team", "shop").annotation("example.com/a", "b");
        let job = chart.add("job", Job::named("migrate", json!({"image": "registry.example.com/web:1.0"})));
        chart.add("pool", Pool::named("pool", Value::Null));
        chart.patch(&job, |object| {
            object.set_annotation("example.com/patched", "yes");
        });
        let mut app = App::new().layout(Layout::FilePerChart);
        if transformed {
            app = app.transform("nothing", |_| Ok(()));
        }
        app.add(chart);
        synthesize(&app)
    };
    assert_eq!(build(true), build(false));
}

#[test]
fn debug_shows_transform_names_never_closures_or_what_they_capture() {
    const MARKER: &str = "CAPTURED-MARKER";
    let captured = MARKER.to_owned();
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("job", Job::named("migrate", json!({"token": "BODY-MARKER"})));
    let mut app = App::new().transform("pin-images", move |object| {
        object.set_annotation("example.com/captured", captured.clone());
        Ok(())
    });
    app.add(chart);
    for debug in [format!("{app:?}"), format!("{app:#?}")] {
        assert!(debug.contains("\"pin-images\""), "{debug}");
        assert!(!debug.contains("MARKER"), "{debug}");
    }
    // Positive control: the closure did capture the marker.
    assert!(synthesize(&app).unwrap()["shop/job-migrate.yaml"].contains(MARKER));
}

#[cfg(feature = "include")]
#[test]
fn imported_objects_are_transformed_like_the_others() {
    use cdk8s_core::{Include, Kinds};

    cdk8s_core::untyped_resource!(ReleaseV3, "release.example.com/v3", "Release", namespaced);

    let yaml = "\
apiVersion: release.example.com/v3
kind: Release
metadata:
  name: imported
spec:
  image: registry.example.com/web:1.0
";
    let mut chart = Chart::new("shop").namespace("prod");
    chart.construct("vendor", Include::new(yaml, Kinds::new().with::<ReleaseV3>()));
    chart.add("own", ReleaseV1::named("own", json!({"image": "registry.example.com/web:1.0"})));
    let app = pinning(App::new()).transform("mark-releases", |object| {
        if (object.group(), object.kind()) == ("release.example.com", "Release") {
            object.set_annotation("example.com/marked", "yes");
        }
        Ok(())
    });
    let files = synthesize(&app_with(|_| app, vec![chart])).unwrap();
    assert_eq!(files.len(), 2);
    for yaml in files.values() {
        assert!(yaml.contains("example.com/marked: \"yes\""), "{yaml}");
        assert!(yaml.contains("image: registry.example.com/web:1.0@sha256:aaa\n"), "{yaml}");
    }
}

#[test]
fn a_transform_name_cannot_forge_a_problem_line() {
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("job", Job::named("migrate", Value::Null));
    let app = App::new()
        .transform("t\n  - shop/other: forged", |object| {
            metadata(object).remove("name");
            Ok(())
        })
        .transform("t\n  - shop/other: forged", |_| Ok(()));
    let duplicate = synthesize(&app_with(|_| app, vec![chart])).unwrap_err();
    assert_eq!(duplicate, ["transforms: transform \"t\\n  - shop/other: forged\" is registered twice"]);

    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("job", Job::named("migrate", Value::Null));
    let app = App::new().transform("t\n  - shop/other: forged", |object| {
        metadata(object).remove("name");
        Ok(())
    });
    let problems = synthesize(&app_with(|_| app, vec![chart])).unwrap_err();
    assert_eq!(
        problems,
        [format!("shop/job: transform \"t\\n  - shop/other: forged\" removed metadata.name; {IMMUTABLE}")]
    );
}

/// The problems of one Job whose transform fails with `message`.
fn failing_with(message: &'static str) -> Vec<String> {
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("job", Job::named("migrate", Value::Null));
    let app = App::new().transform("check", move |_| Err(message.to_owned()));
    synthesize(&app_with(|_| app, vec![chart])).unwrap_err()
}

#[test]
fn an_error_message_stays_on_one_line_and_ordinary_text_is_kept() {
    let cases = [
        ("no digest for \"web:1.0\" — été", r#"no digest for "web:1.0" — été"#),
        ("a\nb", r"a\nb"),
        ("a\rb", r"a\rb"),
        ("a\r\nb", r"a\r\nb"),
        ("a\tb", r"a\tb"),
        ("a\u{0}b\u{7}c\u{1b}[31md\u{7f}e\u{85}f", r"a\0b\u{7}c\u{1b}[31md\u{7f}e\u{85}f"),
        ("a\u{2028}b\u{2029}c", r"a\u{2028}b\u{2029}c"),
        // A backslash is escaped too: `\n` always means a line break.
        (r"C:\path\n", r"C:\\path\\n"),
    ];
    for (message, shown) in cases {
        assert_eq!(failing_with(message), [format!("shop/job: transform \"check\": {shown}")], "{message:?}");
    }
}

#[test]
fn an_error_message_cannot_forge_a_problem_line() {
    let forged = "refused\n  - shop/other: forged problem\r  - shop/more: forged too";
    let problems = failing_with(forged);
    assert_eq!(problems.len(), 1);
    // The whole report, as `Display` prints it: one line per problem.
    let mut chart = Chart::new("shop").namespace("prod");
    chart.add("job", Job::named("migrate", Value::Null));
    let mut app = App::new().transform("check", move |_| Err(forged.to_owned()));
    app.add(chart);
    let report = app.synthesize().unwrap_err().to_string();
    assert_eq!(report.lines().count(), 2, "{report}");
    assert_eq!(report.lines().filter(|l| l.trim_start().starts_with("- ")).count(), 1, "{report}");
    assert!(!report.contains('\r'), "{report}");
    assert!(
        report.ends_with(
            r#"  - shop/job: transform "check": refused\n  - shop/other: forged problem\r  - shop/more: forged too"#
        ),
        "{report}"
    );
}

#[test]
fn a_literal_backslash_n_and_a_line_break_are_told_apart() {
    let literal = failing_with(r"a\nb");
    let line_break = failing_with("a\nb");
    assert_eq!(literal, [r#"shop/job: transform "check": a\\nb"#]);
    assert_eq!(line_break, [r#"shop/job: transform "check": a\nb"#]);
    assert_ne!(literal, line_break);
    // A backslash before an escape stays distinct from the escape alone.
    assert_eq!(failing_with("\\\n"), [r#"shop/job: transform "check": \\\n"#]);
}
