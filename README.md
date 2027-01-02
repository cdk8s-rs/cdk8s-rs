# cdk8s-rs

Define Kubernetes applications in Rust, and synthesize them into deterministic YAML.

You describe your objects with typed Rust code, group them into charts and reusable constructs, and run your program: it
writes the manifests. You then apply them with the tool you already use. Synthesis needs no cluster and no network, and
the same input gives the same bytes.

The approach comes from [cdk8s](https://github.com/cdk8s-team/cdk8s). **cdk8s-rs is an independent, unofficial
implementation, not affiliated with the cdk8s project or endorsed by it.** It is written in Rust from the ground up, with
no Node.js, npm or jsii, and it is not compatible with cdk8s code. [The comparison](docs/CDK8S_COMPARISON.md) says what
each project does better.

> **Status: prototype.** It works and it is tested, but the API can still change. The three crates are on crates.io:
> [`cdk8s-core`](https://crates.io/crates/cdk8s-core), [`cdk8s-helm`](https://crates.io/crates/cdk8s-helm) and
> [`cdk8s-crdgen`](https://crates.io/crates/cdk8s-crdgen).

## A first program

```rust
use std::collections::BTreeMap;

use cdk8s_core::{App, Chart};
use k8s_openapi::api::core::v1::ConfigMap;

fn main() -> Result<(), cdk8s_core::Error> {
    // A chart is a group of objects. Its namespace and labels go to each of them.
    let mut chart = Chart::new("hello").namespace("demo").label("app.kubernetes.io/part-of", "hello");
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

It writes `dist/hello/config-map-hello-config.yaml`:

```yaml
apiVersion: v1
data:
  greeting: hi
kind: ConfigMap
metadata:
  labels:
    app.kubernetes.io/part-of: hello
  name: hello-config
  namespace: demo
```

## Getting started

You need Rust 1.89 or later. Helm is only needed to render Helm charts.

### With the template (recommended)

[cargo-generate](https://github.com/cargo-generate/cargo-generate) creates a small project that works: a web service made
of a Deployment, a ServiceAccount and a Service, with a test and a README that says what to do next.

```bash
cargo install --locked cargo-generate
cargo generate cdk8s-rs/cdk8s-rs templates/app
```

The first command takes a few minutes, and needs a more recent Rust than cdk8s-rs: 1.98 for cargo-generate 0.26.1. With
an older one, or to save time, take the program from its
[releases](https://github.com/cargo-generate/cargo-generate/releases).

The second asks for the name of the project, and nothing else: it is the name of the chart and of the namespace too, in
kebab case (`my_app` gives `my-app`). Names that Cargo, Kubernetes or Windows reserve are refused. Then, in the new
directory:

```bash
cargo run     # writes dist/<name>.yaml
```

In a script or a CI, give the name with `--name my-app`. Nothing else names the project: the variable
`CARGO_GENERATE_VALUE_PROJECT_NAME` alone is not enough, and a `project-name` from `--define`, `--values-file` or the
configuration of cargo-generate is ignored. Without `--force`, cargo-generate converts `MyApp` to `my-app`.

On Windows, a long name can exceed the 260 characters that the linker accepts for a path. If so, work in a short
directory, and set `CARGO_TARGET_DIR` to another one.

The project is yours, under the [0BSD license](templates/app/LICENSE), and needs nothing from this repository.

### By hand

```bash
cargo new hello
cd hello
cargo add cdk8s-core --features k8s-openapi
cargo add k8s-openapi@0.29 --features latest
```

Put the program above in `src/main.rs`, then run it:

```bash
cargo run
```

`k8s-openapi` provides the Kubernetes types. Its version must be 0.29, the one `cdk8s-core` uses. `latest` selects the
types of Kubernetes 1.37; `v1_33` to `v1_37` select a given version. The types change a little from one to another.

### Next

The [tutorial](docs/tutorial/README.md) goes further, step by step: references between objects, reusable constructs,
types generated from a CRD, existing YAML and Helm charts.

## The crates

| Crate | What it does | You need it |
|---|---|---|
| [`cdk8s-core`](crates/cdk8s-core/README.md) | The engine: apps, charts, constructs, synthesis, output files. Can also import existing YAML as typed objects | Always |
| [`cdk8s-helm`](crates/cdk8s-helm/README.md) | Renders a local Helm chart with the Helm binary, and imports the result as typed objects | To reuse Helm charts |
| [`cdk8s-crdgen`](crates/cdk8s-crdgen/README.md) | A command line tool and a library: turns the YAML of a CRD into Rust types | To use custom resources with types |

All the objects end up in the charts of `cdk8s-core`, whatever they come from:

![CRDs go through cdk8s-crdgen and Helm charts through cdk8s-helm; Kubernetes types and existing manifests go straight to cdk8s-core, which writes the YAML files of dist](docs/images/overview.svg)

`cdk8s-core` depends on neither of the other two. `cdk8s-helm` is built on it. `cdk8s-crdgen` runs before your program is
compiled, and its output uses `cdk8s-core`.

## A complete example

[`examples/shop`](examples/shop/README.md) is a small online shop that uses the three crates: its own constructs, types
generated from the CRDs of cert-manager and the Gateway API, a local Helm chart, imported YAML, a rule that pins every
image, and a custom file layout. It needs a clone of this repository, here next to your project, and Helm 4.3.3 in the
`PATH`:

```bash
cd ../cdk8s-rs/examples/shop
cargo run
```

## What it does not do

- It does not apply the manifests: use kubectl, Argo CD, Flux…
- It has no library of high-level constructs such as cdk8s-plus: you write yours.
- It downloads nothing: charts, CRDs and YAML are files of your project.
- It does not check everything the API server checks. A server-side dry run in your CI remains useful.

[The comparison with cdk8s](docs/CDK8S_COMPARISON.md#5-limits-and-scope-of-cdk8s-rs) lists the known limits.

## Versions

The three crates share one version number, `0.x.y`. A patch release (`y`) is compatible. A new minor version (`x`) can
break: update the three crates together, and generate the Rust types of your CRDs again. The details and the exceptions
are in [ARCHITECTURE.md](docs/ARCHITECTURE.md#versions-and-compatibility).

The CI runs every check on Linux, and the tests on macOS and Windows too. It does not test running Helm on Windows
([details](docs/ARCHITECTURE.md#rust-version-and-platforms)).

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) says how to report a bug, build the project, run its tests and propose a change.
[ARCHITECTURE.md](docs/ARCHITECTURE.md) explains the design and its trade-offs.

To report a vulnerability, follow [SECURITY.md](SECURITY.md): please do not describe it in a public issue.

## License

[Apache License 2.0](LICENSE). The third-party material in this repository is listed in [NOTICE](NOTICE). The files that
the template copies into your project are under the [0BSD license](templates/app/LICENSE).
