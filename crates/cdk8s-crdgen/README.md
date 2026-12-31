# cdk8s-crdgen

Generate Rust types from Kubernetes CustomResourceDefinitions, for
[cdk8s-rs](https://github.com/cdk8s-rs/cdk8s-rs).

A custom resource written by hand in YAML fails late: a wrong field or a missing value only shows when you apply it.
`cdk8s-crdgen` reads the YAML of a CRD and writes Rust types for it, so that the compiler checks your custom resources
like the built-in ones. It is a command line tool, and a library.

The generated types are made for
[`cdk8s-core`](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/crates/cdk8s-core/README.md), which writes the manifests.

cdk8s-rs is an independent, unofficial implementation of the ideas of [cdk8s](https://github.com/cdk8s-team/cdk8s). It is
not affiliated with that project. It is a prototype: the API can still change.

## Installation

You need Rust 1.89 or later. The crate is not on crates.io yet, so install the tool from a clone of the repository:

```bash
git clone https://github.com/cdk8s-rs/cdk8s-rs
cargo install --locked --path cdk8s-rs/crates/cdk8s-crdgen
```

The project that holds the generated code needs these dependencies:

```bash
cargo new hello
cd hello
cargo add --path ../cdk8s-rs/crates/cdk8s-core --features k8s-openapi
cargo add k8s-openapi@0.29 --features latest
cargo add serde --features derive
```

Add `serde_json` too if a field of the CRD has no precise type.

## Example

Save this CRD as `widgets.yaml`:

```yaml
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata:
  name: widgets.example.com
spec:
  group: example.com
  names:
    kind: Widget
    plural: widgets
  scope: Namespaced
  versions:
    - name: v1
      served: true
      storage: true
      schema:
        openAPIV3Schema:
          type: object
          required: [spec]
          properties:
            spec:
              type: object
              required: [color]
              properties:
                color:
                  type: string
                  enum: [red, green]
                size:
                  type: integer
                  minimum: 1
                  maximum: 10
```

Generate the types:

```bash
cdk8s-crdgen widgets.yaml -o src/widgets.rs
```

Use them in `src/main.rs`:

```rust
#[rustfmt::skip]
mod widgets;

use cdk8s_core::{App, Chart};
use widgets::v1::{Widget, WidgetSpec, WidgetSpecColor};

fn main() -> Result<(), cdk8s_core::Error> {
    let mut chart = Chart::new("hello").namespace("demo");
    let spec = WidgetSpec::builder().color(WidgetSpecColor::Red).size(3).build();
    chart.add("first", Widget::builder().spec(spec).build());

    let mut app = App::new();
    app.add(chart);
    println!("{}", app.synthesize()?[0].contents);
    Ok(())
}
```

`cargo run` prints:

```yaml
apiVersion: example.com/v1
kind: Widget
metadata:
  name: hello-first
  namespace: demo
spec:
  color: red
  size: 3
```

Without `.color(…)`, the program does not compile. With `.size(30)`, the synthesis fails:
`hello/first: spec.size: must be at most 10`.

Commit the generated file, and do not edit it: generate it again when the CRD changes.

## What is generated

Each served version of the CRD becomes a module (`v1`, `v1beta1`…), with:

- the resource, which implements `cdk8s_core::Resource`;
- a struct for each nested object, and an enum for each list of allowed strings;
- a builder for each struct, whose `build()` only compiles when every required field is set;
- checks for the numeric ranges, the lengths and the numbers of items, which run during the synthesis.

A required field is a plain value. An optional field is an `Option`, and so is a required field with a default. A field
that you leave out is absent from the YAML, so that the API server applies its default.

A deprecated version is marked `#[deprecated]`. `status` is left out, since it belongs to the controller.

## Input

One or more YAML files. Each can hold several CRDs, of `apiextensions.k8s.io/v1`, and nothing else: another kind of
object in the file is an error. The tool does not download them, and does not read them from a cluster. Give it the file that the operator publishes, or save one with
`kubectl get crd widgets.example.com -o yaml`.

## Limits

This is not a general OpenAPI generator: it reads the structural schemas of CRDs. Some parts of them are not turned into
types or checks:

- `pattern`, `format` and the CEL rules (`x-kubernetes-validations`) are copied into the documentation of the fields, not
  checked;
- `oneOf`, `anyOf`, `allOf`, `not` and enums of numbers are not checked;
- a field without a precise schema becomes a `serde_json::Value`, or a map of them.

A server-side dry run, on a cluster that has the CRD, finds what remains. A CRD with a name that cannot be written in Rust
is refused.

Large CRDs give a lot of code. Keep the generated types in a crate of their own, so that they are only compiled when they
change.

## Many CRDs

With `-o`, all the CRDs go into one file. With `--out-dir`, each one gets its own module, and an index declares them, so
that a change to one CRD only changes its file:

```bash
cdk8s-crdgen crds/*.yaml --out-dir src/crds --registry
```

`mod crds;` then gives you `crds::widgets_example_com::v1::Widget`: the module is named after the CRD, with `_` for `.`
and `__` for `-`. `--registry` also writes `kinds.rs`, which lets `Include` import existing YAML with these types. It
needs the `include` feature of `cdk8s-core`.

In your CI, `--check` writes nothing, and fails if the files are not up to date:

```bash
cdk8s-crdgen crds/*.yaml --out-dir src/crds --registry --check
```

### Command line

```text
cdk8s-crdgen <crd.yaml>... [-o <out.rs>] [--include-unserved]
cdk8s-crdgen <crd.yaml>... --out-dir <dir> [--registry] [--include-unserved] [--check]
```

| Option | Effect |
|---|---|
| `-o <file>` | Writes one file. Without it and without `--out-dir`, the code goes to the standard output |
| `--out-dir <dir>` | Writes one module per CRD into `<dir>` |
| `--registry` | Also writes `kinds.rs` |
| `--include-unserved` | Also generates the versions that the API server does not serve |
| `--check` | Compares, and writes nothing |

### Rules of the output directory

`<dir>` belongs to the tool. It creates the missing files and replaces the modified ones, but it never deletes anything.
If it finds any other entry, it writes nothing and says which:

- **stale**: the module of a CRD that you removed, or `kinds.rs` without `--registry`. The tool prints the commands that
  delete it. Check the file, then run them yourself;
- **unexpected**: a file or a directory that is not a generated one. Move it elsewhere;
- **refused**: a symbolic link or a special file. A link in the path of `<dir>` is refused too, even one of the system,
  such as `/tmp` on macOS. A path relative to your project avoids this.

The whole batch is generated before `<dir>` is read. If a CRD has a problem, nothing is written.

| Exit code | With `--out-dir` | With `--out-dir --check` |
|---|---|---|
| 0 | Written, or already up to date | Up to date |
| 1 | – | There are differences |
| 2 | Any failure | Any failure |

If the writing itself fails, some files may already be there: run `--check` to see. Without `--out-dir`, any failure gives
the exit code 1.

## As a library

`cdk8s_crdgen::generate` returns the code for one YAML text, and `generate_batch` the files of a batch. Both work in
memory.

## Versions

The first line of a generated file gives the version of the tool. The file compiles with that version of `cdk8s-core` and
its later patch releases. After a new minor version, update the three crates of cdk8s-rs together, and generate the files
again. The
[rules on versions](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/docs/ARCHITECTURE.md#versions-and-compatibility) have
the details.

## Learn more

- The [tutorial](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/docs/tutorial/README.md#14-generate-types-from-a-crd)
  generates and uses a type
- The [mapping rules](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/docs/ARCHITECTURE.md#mapping-rules), from each kind
  of schema to its Rust type
- [`examples/shop-crds`](https://github.com/cdk8s-rs/cdk8s-rs/tree/main/examples/shop-crds), the types of cert-manager
  and the Gateway API in their own crate

## License

Apache License 2.0. See the `LICENSE` and `NOTICE` files of the crate.
