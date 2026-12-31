# cdk8s-helm

Use a Helm chart in a [cdk8s-rs](https://github.com/cdk8s-rs/cdk8s-rs) application.

`cdk8s-helm` runs the Helm binary on a chart of your project, and imports what it renders as typed Rust objects. They
join the objects you write yourself: you can read them, change them, or refer to them. It is built on
[`cdk8s-core`](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/crates/cdk8s-core/README.md), which does not need Helm:
without a chart to reuse, you do not need this crate.

cdk8s-rs is an independent, unofficial implementation of the ideas of [cdk8s](https://github.com/cdk8s-team/cdk8s). It is
not affiliated with that project, nor with Helm. It is a prototype: the API can still change.

## Requirements

- Rust 1.89 or later.
- A Helm 4 binary, where your program runs. The crate is tested with **Helm 4.3.3**. You give the exact version in your
  code, and another one is refused, so that everybody renders with the same Helm.
- The chart as a directory, with its dependencies in `charts/`. `helm pull --untar` gives you one.

Rendering needs no cluster and no network.

## Installation

The crate is not on crates.io yet, so use it from a clone of the repository:

```bash
git clone https://github.com/cdk8s-rs/cdk8s-rs
cargo new hello
cd hello
cargo add --path ../cdk8s-rs/crates/cdk8s-core --features k8s-openapi
cargo add --path ../cdk8s-rs/crates/cdk8s-helm --features k8s-openapi
cargo add k8s-openapi@0.29 --features latest
cargo add serde_json
```

## Example

Any chart will do. This one is the chart that Helm creates for a new project:

```bash
mkdir charts
helm create charts/web
```

The program renders it with two values, then changes the Deployment with its Rust type:

```rust
use cdk8s_core::{App, Chart};
use cdk8s_helm::{Cluster, Helm, HelmChart};
use k8s_openapi::api::apps::v1::Deployment;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // `helm` from the PATH, its exact version, and the Kubernetes version to render for.
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.37.0"))?;

    let mut chart = Chart::new("shop");
    let values = json!({ "replicaCount": 2, "image": { "tag": "1.29" } });
    // The chart directory, the namespace, the values. This chart has a test pod: leave it out.
    let web = chart.construct("web", HelmChart::new(&helm, "charts/web", "demo", values).omit_tests());

    // If the render failed, there is no object here, and `synth` below returns the error.
    if let Ok(deployment) = web.objects().get::<Deployment>("web") {
        chart.get_mut(&deployment).spec.revision_history_limit = Some(3);
    }

    let mut app = App::new();
    app.add(chart);
    for manifest in app.synth()? {
        println!("dist/{}", manifest.path.display());
    }
    Ok(())
}
```

`cargo run` prints:

```text
dist/shop/deployment-web.yaml
dist/shop/service-account-web.yaml
dist/shop/service-web.yaml
```

The names come from the chart. The release is named after the id of the construct, `web`, unless you call
`release_name`.

## Main options

| Method of `HelmChart` | Effect |
|---|---|
| `omit_tests()` | Leaves out the test hooks |
| `hooks(Hooks::…)` | What to do with the other hooks: `Reject` them (the default), `Omit` them, or keep the install and upgrade ones as ordinary objects with `KeepInstallUpgrade` |
| `crds(Crds::…)` | `Include` the `crds/` directory of the chart (the default), `Omit` it, or keep `Only` it |
| `exclude::<T>(name)` | Leaves out one object, for instance to replace it with yours |
| `expect_version(…)`, `expect_digest(…)` | Fails if the chart is not the one you expect. `chart_digest` gives the digest |
| `kinds(…)` | The Rust type of each kind. Needed if the chart renders custom resources, or without the `k8s-openapi` feature |
| `skip_determinism_check(reason)` | See below |

`Helm::builder` sets a time limit for Helm, 120 seconds by default, and a maximum size for its output.

The only feature, `k8s-openapi`, is off by default. It makes the built-in Kubernetes kinds the default of `kinds`.

## What to expect

- **All or nothing.** If one object cannot be imported, or if Helm leaves one out without failing, the synthesis fails
  and nothing is written.
- **Two renders.** Each chart is rendered twice, and the synthesis fails if the results differ. A chart that generates a
  password or prints the date would otherwise change your manifests on every run. Give the value yourself, or call
  `skip_determinism_check` and say why. This finds a chart that varies; it does not prove that a chart never will.
- **No Helm release.** The output is plain YAML: `helm list`, `helm upgrade` and `helm rollback` do not know it. A hook
  that you keep becomes an ordinary object, without order or deletion policy.
- **Secrets.** Error messages never quote your values or Helm's output, because they may hold secrets. What Helm said is
  in `Rendered::sensitive_diagnostics`. A Secret rendered by the chart is written with the other manifests.

## Limits

- A packaged chart (`.tgz`) must be unpacked first, and nothing is downloaded.
- Values are not typed: a wrong key is only found if the chart has a schema.
- Running Helm on Windows is not tested. The check that compares two renders is weaker there.

## Learn more

- The [tutorial, part 2](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/docs/tutorial/README.md#part-2-existing-yaml-and-helm-charts)
- [`examples/shop`](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/examples/shop/README.md), which wraps a chart in a
  construct
- The documentation of the crate (`cargo doc --open`): the exact rules on hooks, exclusions, errors and determinism

## License

Apache License 2.0. See the `LICENSE` and `NOTICE` files of the crate.
