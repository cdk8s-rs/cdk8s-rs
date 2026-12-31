//! A generated batch, with its registry, used as a consumer would: the
//! committed files under `fixtures/batch/` (and `fixtures/batch-builtin/`)
//! are compiled into this test, with warnings denied, and used with
//! `cdk8s_core::Kinds` and `Include`.
//!
//! Regenerate them after changing the generator, then review the diff:
//! `UPDATE_GOLDEN=1 cargo test -p cdk8s-crdgen --test batch_consumer`

#![deny(warnings)]

#[path = "fixtures/batch/mod.rs"]
mod crds;

#[path = "fixtures/batch-builtin/mod.rs"]
mod builtin;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use cdk8s_core::{App, Chart, Error, Include, Kinds, Layout};
use cdk8s_crdgen::{BatchOptions, Input, generate_batch};
use k8s_openapi::api::core::v1::ConfigMap;

/// (directory under `tests/fixtures`, inputs) of each committed batch.
const BATCHES: [(&str, &[(&str, &str)]); 2] = [
    (
        "batch",
        &[
            ("widgets.yaml", include_str!("fixtures/widgets.yaml")),
            ("defaults.yaml", include_str!("fixtures/defaults.yaml")),
            ("keywords.yaml", include_str!("fixtures/keywords.yaml")),
            ("console.yaml", include_str!("fixtures/batch-inputs/console.yaml")),
        ],
    ),
    ("batch-builtin", &[("ingresses.yaml", include_str!("fixtures/batch-inputs/ingresses.yaml"))]),
];

/// Every file under `dir`, relative to it, with `/` separators.
fn files_under(dir: &Path, prefix: &str, found: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = format!("{prefix}{}", entry.file_name().to_str().unwrap());
        if entry.file_type().unwrap().is_dir() {
            files_under(&entry.path(), &format!("{name}/"), found);
        } else {
            found.insert(name);
        }
    }
}

#[test]
fn committed_batches_are_up_to_date() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for (dir, sources) in BATCHES {
        let inputs: Vec<Input<'_>> = sources.iter().map(|(source, yaml)| Input::new(source, yaml)).collect();
        let batch = generate_batch(&inputs, &BatchOptions::new().registry(true)).unwrap();
        let root = fixtures.join(dir);
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            let _ = fs::remove_dir_all(&root);
            for file in batch.files() {
                let path = root.join(file.path());
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, file.contents()).unwrap();
            }
        }
        let mut committed = BTreeSet::new();
        files_under(&root, "", &mut committed);
        let generated: BTreeSet<String> = batch.files().map(|f| f.path().to_owned()).collect();
        assert_eq!(committed, generated, "fixtures/{dir} has other files; regenerate it (see this file's header)");
        for file in batch.files() {
            let on_disk = fs::read_to_string(root.join(file.path())).unwrap();
            assert!(on_disk == file.contents(), "fixtures/{dir}/{} is stale; regenerate it", file.path());
        }
    }
}

const WIDGETS: &str = "\
apiVersion: example.com/v1
kind: Widget
metadata: {name: w1}
spec: {size: 3, mode: fast}
---
apiVersion: example.com/v1alpha1
kind: Widget
metadata: {name: w0}
spec: {size: 1}
---
apiVersion: cdk8s.test/v1
kind: Widget
metadata: {name: w2}
---
apiVersion: example.com/v1
kind: Console
metadata: {name: c}
spec: {lines: 2}
---
apiVersion: example.com/type
kind: Keyword
metadata: {name: k}
";

const CONFIG_MAP: &str = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: settings}\n";

fn synth(chart: Chart) -> Result<String, Error> {
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    Ok(app.synthesize()?.remove(0).contents)
}

fn problems(chart: Chart) -> Vec<String> {
    match synth(chart) {
        Err(Error::Invalid(problems)) => problems.iter().map(ToString::to_string).collect(),
        other => panic!("expected problems, got {other:?}"),
    }
}

#[test]
fn the_registry_works_without_the_built_in_kinds() {
    let mut chart = Chart::new("app");
    let objects = chart.construct("crds", Include::new(WIDGETS, crds::kinds::register(Kinds::new())));
    let w1 = objects.get::<crds::widgets_example_com::v1::Widget>("w1").unwrap();
    assert_eq!(chart.get(&w1).spec.as_ref().map(|s| s.size), Some(3));
    // A deprecated served version is registered.
    #[allow(deprecated)]
    {
        let w0 = objects.get::<crds::widgets_example_com::v1alpha1::Widget>("w0").unwrap();
        assert_eq!(chart.get(&w0).metadata.name.as_deref(), Some("w0"));
    }
    // One kind in two groups: two types.
    assert!(objects.get::<crds::widgets_cdk8s_test::v1::Widget>("w2").is_ok());
    // A device-name CRD, and a version that is a Rust keyword.
    let console = objects.get::<crds::con_example_com::v1::Console>("c").unwrap();
    assert_eq!(chart.get(&console).spec.as_ref().and_then(|s| s.lines), Some(2));
    assert!(objects.get::<crds::keywords_example_com::r#type::Keyword>("k").is_ok());
    assert!(synth(chart).unwrap().contains("name: w1"));

    // Without the built-in kinds, a ConfigMap is refused: nothing is guessed.
    let mut chart = Chart::new("app");
    chart.construct("vendor", Include::new(CONFIG_MAP, crds::kinds::register(Kinds::new())));
    let problems = problems(chart);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("ConfigMap v1 is not registered in Kinds"), "{}", problems[0]);
}

#[test]
fn the_registry_extends_the_built_in_kinds() {
    let yaml = format!("{WIDGETS}---\n{CONFIG_MAP}");
    let mut chart = Chart::new("app");
    let objects = chart.construct("all", Include::new(yaml, crds::kinds::register(Kinds::kubernetes())));
    assert!(objects.get::<ConfigMap>("settings").is_ok());
    assert!(objects.get::<crds::widgets_example_com::v1::Widget>("w1").is_ok());
    assert!(synth(chart).is_ok());
}

#[test]
fn registering_twice_changes_nothing() {
    let once = crds::kinds::register(Kinds::new());
    let twice = crds::kinds::register(crds::kinds::register(Kinds::new()));
    assert_eq!(format!("{once:?}"), format!("{twice:?}"));
    let mut chart = Chart::new("app");
    chart.construct("crds", Include::new(WIDGETS, twice));
    assert!(synth(chart).is_ok());
}

#[test]
fn unserved_versions_are_not_registered() {
    let yaml = "apiVersion: example.com/v0\nkind: Widget\nmetadata: {name: old}\n";
    let mut chart = Chart::new("app");
    chart.construct("crds", Include::new(yaml, crds::kinds::register(Kinds::new())));
    let problems = problems(chart);
    assert!(problems[0].contains("Widget example.com/v0 is not registered in Kinds"), "{problems:?}");
}

#[test]
fn a_crd_redefining_a_built_in_kind_conflicts_with_kubernetes() {
    let yaml = "apiVersion: networking.k8s.io/v1\nkind: Ingress\nmetadata: {name: web}\n";
    // Alone, the generated type imports the object.
    let mut chart = Chart::new("app");
    let objects = chart.construct("vendor", Include::new(yaml, builtin::kinds::register(Kinds::new())));
    assert!(objects.get::<builtin::ingresses_networking_k8s_io::v1::Ingress>("web").is_ok());
    assert!(synth(chart).is_ok());

    // With the built-in kinds, the conflict is reported, and nothing is imported.
    let mut chart = Chart::new("app");
    chart.construct("vendor", Include::new(yaml, builtin::kinds::register(Kinds::kubernetes())));
    let problems = problems(chart);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("Ingress networking.k8s.io/v1 is registered twice in Kinds ("), "{}", problems[0]);
    assert!(problems[0].ends_with("use Kinds::replace to choose one"), "{}", problems[0]);
}
