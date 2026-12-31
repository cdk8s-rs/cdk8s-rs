//! What another crate can do with the public types a later version may extend
//! (`#[non_exhaustive]`). What it cannot do is in the doctests of the crate.

use std::path::PathBuf;

use cdk8s_core::{App, Chart, Error, Layout, Manifest, Problem, Resource};
use serde::Serialize;

#[derive(Serialize)]
struct Widget {
    metadata: Metadata,
    count: serde_json::Value,
}

#[derive(Serialize)]
struct Metadata {
    name: Option<String>,
}

impl Resource for Widget {
    const API_VERSION: &'static str = "example.com/v1";
    const KIND: &'static str = "Widget";
    const NAMESPACED: bool = false;

    fn name(&self) -> Option<&str> {
        self.metadata.name.as_deref()
    }

    fn set_name(&mut self, name: String) {
        self.metadata.name = Some(name);
    }

    fn validate(&self, problems: &mut Vec<Problem>) {
        if self.count == 0 {
            problems.push(Problem::new("count", "must be at least 1"));
        }
    }
}

fn app(count: &str, layout: Layout) -> App {
    let count = serde_json::from_str(count).unwrap();
    let mut chart = Chart::new("shop");
    chart.add("one", Widget { metadata: Metadata { name: None }, count });
    let mut app = App::new().layout(layout);
    app.add(chart);
    app
}

#[test]
fn every_layout_can_be_named_and_compared() {
    assert_eq!(Layout::default(), Layout::FilePerResource);
    for (layout, path) in [
        (Layout::FilePerResource, "shop/widget-shop-one.yaml"),
        (Layout::FilePerChart, "shop.yaml"),
        (Layout::SingleFile, "manifests.yaml"),
    ] {
        assert_eq!(app("1", layout).synthesize().unwrap()[0].path, PathBuf::from(path), "{layout:?}");
    }
}

#[test]
fn the_fields_of_a_manifest_can_be_read_moved_and_destructured() {
    let manifests = app("1", Layout::SingleFile).synthesize().unwrap();
    assert!(manifests[0].contents.starts_with("apiVersion: example.com/v1\n"));
    let moved: Vec<(PathBuf, String)> = manifests.clone().into_iter().map(|m| (m.path, m.contents)).collect();
    for (Manifest { path, contents, .. }, moved) in manifests.into_iter().zip(moved) {
        assert_eq!((path, contents), moved);
    }
}

/// The same problems from `render` and from `synthesize`.
#[test]
fn the_fields_of_a_problem_can_be_read_and_destructured() {
    let app = app("0", Layout::SingleFile);
    for error in [app.render().unwrap_err(), app.synthesize().unwrap_err()] {
        let Error::Invalid(problems) = error else { panic!("{error:?}") };
        assert_eq!(problems, [Problem::new("shop/one: count", "must be at least 1")]);
        assert_eq!(problems[0].path, "shop/one: count");
        let Problem { message, .. } = problems.into_iter().next().unwrap();
        assert_eq!(message, "must be at least 1");
    }
}

/// The case `Error::Yaml` documents. Without `arbitrary_precision`, serde_json
/// rounds the integer when it reads it, and there is no error.
#[test]
fn only_yaml_refuses_an_integer_beyond_64_bits() {
    let beyond = "18446744073709551616";
    let app = app(beyond, Layout::SingleFile);
    assert_eq!(app.render().unwrap().len(), 1);
    let rounded = serde_json::from_str::<serde_json::Value>(beyond).unwrap().is_f64();
    match app.synthesize() {
        Ok(_) => assert!(rounded),
        Err(Error::Yaml(message)) => assert!(!rounded && message.contains("does not fit in 64 bits"), "{message}"),
        Err(error) => panic!("{error}"),
    }
}
