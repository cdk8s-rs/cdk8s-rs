# cdk8s-core

Define Kubernetes applications in Rust, and synthesize them into deterministic YAML.

This crate is the engine of [cdk8s-rs](https://github.com/cdk8s-rs/cdk8s-rs): apps, charts, reusable constructs,
synthesis and output files. It works alone. Two other crates complete it when you need them:
[`cdk8s-helm`](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/crates/cdk8s-helm/README.md) renders Helm charts, and
[`cdk8s-crdgen`](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/crates/cdk8s-crdgen/README.md) generates Rust types from
CRDs.

cdk8s-rs is an independent, unofficial implementation of the ideas of [cdk8s](https://github.com/cdk8s-team/cdk8s). It is
not affiliated with that project. It is a prototype: the API can still change.

## Installation

You need Rust 1.89 or later. The crate is not on crates.io yet, so use it from a clone of the repository:

```bash
git clone https://github.com/cdk8s-rs/cdk8s-rs
cargo new hello
cd hello
cargo add --path ../cdk8s-rs/crates/cdk8s-core --features k8s-openapi
cargo add k8s-openapi@0.29 --features latest
```

`k8s-openapi` provides the Kubernetes types. Its version must be 0.29, the one this crate uses, and your program must
select one version of Kubernetes: `latest` (1.37), or `v1_33` to `v1_37`. The types change a little from one version to
another; the examples below are written for `latest`.

## A first chart

```rust
use std::collections::BTreeMap;

use cdk8s_core::{App, Chart};
use k8s_openapi::api::core::v1::ConfigMap;

fn main() -> Result<(), cdk8s_core::Error> {
    let mut chart = Chart::new("hello").namespace("demo");
    chart.add(
        "config",
        ConfigMap {
            data: Some(BTreeMap::from([("greeting".to_owned(), "hi".to_owned())])),
            ..Default::default()
        },
    );

    let mut app = App::new();
    app.add(chart);
    for manifest in app.synth()? {
        println!("dist/{}", manifest.path.display());
    }
    Ok(())
}
```

`cargo run` writes `dist/hello/config-map-hello-config.yaml`:

```yaml
apiVersion: v1
data:
  greeting: hi
kind: ConfigMap
metadata:
  name: hello-config
  namespace: demo
```

The object had no name, so it got one from the chart and its id: `hello-config`. A name you set in `metadata.name` is
kept as it is.

## The main types

| Type | Role |
|---|---|
| `App` | The whole application: its charts, its output directory, its layout |
| `Chart` | A group of objects, with a namespace, labels and annotations for all of them |
| `Construct` | A trait for your own reusable groups of objects |
| `Scope` | What a construct adds its objects to |
| `Resource` | A trait for the types that are Kubernetes objects |
| `ObjectRef` | What `add` returns: gives the name of the object, and lets you read it, change it or depend on it |

## A reusable construct

A construct adds several objects and returns what the caller may need. Here, the Deployment uses the name of the
ConfigMap through its `ObjectRef`, so the two always agree:

```rust
use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Construct, ObjectRef, Scope};
use k8s_openapi::api::apps::v1::{Deployment, DeploymentSpec};
use k8s_openapi::api::core::v1::{
    ConfigMap, ConfigMapEnvSource, Container, EnvFromSource, PodSpec, PodTemplateSpec,
};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{LabelSelector, ObjectMeta};

/// A Deployment that gets its environment from a ConfigMap.
struct Worker {
    image: &'static str,
    replicas: i32,
    env: BTreeMap<String, String>,
}

impl Construct for Worker {
    type Output = ObjectRef<Deployment>;

    fn build(self, scope: &mut Scope<'_>) -> Self::Output {
        let env = scope.add("env", ConfigMap { data: Some(self.env), ..Default::default() });
        let labels = BTreeMap::from([("app.kubernetes.io/name".to_owned(), scope.id().to_owned())]);
        let deployment = Deployment {
            spec: DeploymentSpec {
                replicas: Some(self.replicas),
                selector: LabelSelector { match_labels: Some(labels.clone()), ..Default::default() },
                template: PodTemplateSpec {
                    metadata: Some(ObjectMeta { labels: Some(labels), ..Default::default() }),
                    spec: Some(PodSpec {
                        containers: vec![Container {
                            name: "worker".to_owned(),
                            image: Some(self.image.to_owned()),
                            env_from: Some(vec![EnvFromSource {
                                config_map_ref: Some(ConfigMapEnvSource {
                                    name: env.name().to_owned(),
                                    ..Default::default()
                                }),
                                ..Default::default()
                            }]),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let deployment = scope.add("deployment", deployment);
        scope.depends_on(&deployment, &env); // When both are in one file, the ConfigMap comes first.
        deployment
    }
}

fn main() -> Result<(), cdk8s_core::Error> {
    let mut chart = Chart::new("jobs").namespace("demo");
    let env = BTreeMap::from([("QUEUE".to_owned(), "mail".to_owned())]);
    let mail = chart.construct("mail", Worker { image: "ghcr.io/example/worker:1.2.0", replicas: 2, env });
    println!("the Deployment is named {}", mail.name());

    let mut app = App::new();
    app.add(chart);
    for manifest in app.synthesize()? {
        println!("# {}\n{}", manifest.path.display(), manifest.contents);
    }
    Ok(())
}
```

## Synthesis

- `App::synth` writes the files, to `dist/` unless you choose another directory with `App::outdir`. It deletes the files
  of a previous run that are no longer produced. It never overwrites or deletes a file it did not write, or that someone
  changed since.
- `App::synthesize` returns the YAML in memory, and touches no file.
- `App::render` returns the final JSON of each object, for your tests.

The three report every problem at once: an invalid name, two objects with the same identity, a dependency cycle, a value
that JSON cannot hold… If there is one, nothing is written.

To change objects after they are added, use `Chart::get_mut` and `Chart::iter_mut` for typed changes, `Chart::patch` for a
field the type does not have, and `App::transform` for a rule that applies to every object of the app.

## Layouts

`App::layout` chooses how the objects are split into files:

| Layout | Files |
|---|---|
| `Layout::FilePerResource` (default) | `<chart>/<kind>-<name>.yaml` |
| `Layout::FilePerChart` | `<chart>.yaml` |
| `Layout::SingleFile` | `manifests.yaml` |

`App::custom_layout` takes your own function, from an object to its path.

## Features

No feature is enabled by default.

| Feature | What it adds |
|---|---|
| `k8s-openapi` | Every type of `k8s-openapi` can be added to a chart. Without it, implement `Resource` for your own types |
| `include` | `Include` imports existing YAML as typed objects. `untyped_resource!` declares a kind that has no Rust type |

With both features, `Kinds::kubernetes()` gives `Include` all the built-in kinds:

```bash
cargo add --path ../cdk8s-rs/crates/cdk8s-core --features k8s-openapi,include
```

```rust
use cdk8s_core::{App, Chart, Include, Kinds};
use k8s_openapi::api::core::v1::Service;

const YAML: &str = "
apiVersion: v1
kind: Service
metadata:
  name: web
spec:
  selector:
    app: web
  ports:
    - port: 80
";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut chart = Chart::new("vendor").namespace("demo");
    let objects = chart.construct("web", Include::new(YAML, Kinds::kubernetes()));

    // The imported object has its Rust type: change it like any other.
    let service = objects.get::<Service>("web")?;
    chart.get_mut(&service).spec.get_or_insert_default().type_ = Some("NodePort".to_owned());

    let mut app = App::new();
    app.add(chart);
    println!("{}", app.synthesize()?[0].contents);
    Ok(())
}
```

## Limits

- Not everything the API server checks is checked: a server-side dry run in your CI remains useful.
- With `..Default::default()`, the compiler does not see that you forgot a required field of a built-in type.
- An object can only depend on objects of the same chart.
- A generated name can have 63 characters, and Kubernetes accepts at most 52 for a CronJob. Set `metadata.name` if yours
  is long.

## Learn more

- The [tutorial](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/docs/tutorial/README.md), from a Namespace to a Helm chart
- [`examples/shop`](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/examples/shop/README.md), a complete application
- The [design](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/docs/ARCHITECTURE.md), with the exact guarantees, and the
  [rules on versions](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/docs/ARCHITECTURE.md#versions-and-compatibility)

## License

Apache License 2.0. See the `LICENSE` and `NOTICE` files of the crate.
