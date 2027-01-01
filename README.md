# cdk8s-rs

Define Kubernetes applications in Rust, and synthesize them into deterministic YAML.

You describe your objects with typed Rust code, group them into charts and reusable constructs, and run your program: it
writes the manifests. You then apply them with the tool you already use. Synthesis needs no cluster and no network, and
the same input gives the same bytes.

The approach comes from [cdk8s](https://github.com/cdk8s-team/cdk8s). **cdk8s-rs is an independent, unofficial
implementation, not affiliated with the cdk8s project or endorsed by it.** It is written in Rust from the ground up, with
no Node.js, npm or jsii, and it is not compatible with cdk8s code. [The comparison](docs/CDK8S_COMPARISON.md) says what
each project does better.

> **Status: prototype.** It works and it is tested, but the API can still change. The first version on crates.io,
> 0.1.0, is being prepared.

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

```bash
cargo new hello
cd hello
cargo add cdk8s-core --features k8s-openapi
cargo add k8s-openapi@0.29 --features latest
```

If Cargo does not find `cdk8s-core`, version 0.1.0 is not published yet. Clone this repository next to your project, and
replace `cdk8s-core` with `--path ../cdk8s-rs/crates/cdk8s-core` in the command.

Put the program above in `src/main.rs`, then run it:

```bash
cargo run
```

`k8s-openapi` provides the Kubernetes types. Its version must be 0.29, the one `cdk8s-core` uses. `latest` selects the
types of Kubernetes 1.37; `v1_33` to `v1_37` select a given version. The types change a little from one to another.

The [tutorial](docs/tutorial/README.md) goes on from here, step by step: references between objects, reusable constructs,
types generated from a CRD, existing YAML and Helm charts.

## The crates

| Crate | What it does | You need it |
|---|---|---|
| [`cdk8s-core`](crates/cdk8s-core/README.md) | The engine: apps, charts, constructs, synthesis, output files. Can also import existing YAML as typed objects | Always |
| [`cdk8s-helm`](crates/cdk8s-helm/README.md) | Renders a local Helm chart with the Helm binary, and imports the result as typed objects | To reuse Helm charts |
| [`cdk8s-crdgen`](crates/cdk8s-crdgen/README.md) | A command line tool and a library: turns the YAML of a CRD into Rust types | To use custom resources with types |

All the objects end up in the charts of `cdk8s-core`, whatever they come from:

```text
Kubernetes types (k8s-openapi) ─────────────┐
CRD YAML ───> cdk8s-crdgen ───> Rust types ─┤
existing YAML ──────────────────────────────┼──> cdk8s-core ───> dist/*.yaml
Helm chart ─> cdk8s-helm ───────────────────┘
```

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

[Apache License 2.0](LICENSE). The third-party material in this repository is listed in [NOTICE](NOTICE).
