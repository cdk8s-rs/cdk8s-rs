# cdk8s-rs tutorial: from a Namespace to a Helm chart

This tutorial builds a small project step by step. Part 1 generates
Kubernetes manifests in Rust with `cdk8s-core`, then uses a CRD through
`cdk8s-crdgen`. Part 2 brings in what already exists: YAML manifests, then
a Helm chart rendered with `cdk8s-helm`. Every step shows the expected
result.

The tutorial is tested: each program lives in
[`examples/tutorial/steps`](../../examples/tutorial/steps), and
`cargo test -p tutorial` checks that the code and outputs below match what
the current repository produces. The `<!-- check: … -->` comments in this
file drive that test; keep them when editing. The commands install the
crates published on crates.io, which can be a little behind this page between
two releases.

The [summary](#summary) lists each concept and the steps that show it.

## Contents

Part 1: Rust objects and CRDs

1. [Create the project](#1-create-the-project)
2. [Add the dependencies](#2-add-the-dependencies)
3. [A Namespace](#3-a-namespace)
4. [A generated name](#4-a-generated-name)
5. [A fixed name](#5-a-fixed-name)
6. [Use one object's name in another](#6-use-one-objects-name-in-another)
7. [Order objects with `depends_on`](#7-order-objects-with-depends_on)
8. [Write the files](#8-write-the-files)
9. [A rule over every object of a type](#9-a-rule-over-every-object-of-a-type)
10. [A reusable construct](#10-a-reusable-construct)
11. [Report errors](#11-report-errors)
12. [The construct returns its objects](#12-the-construct-returns-its-objects)
13. [`patch`, the escape hatch](#13-patch-the-escape-hatch)
14. [Generate types from a CRD](#14-generate-types-from-a-crd)
15. [Use the generated type](#15-use-the-generated-type)
16. [Required fields cannot be forgotten](#16-required-fields-cannot-be-forgotten)

[Part 2: existing YAML and Helm charts](#part-2-existing-yaml-and-helm-charts)

17. [Import existing YAML](#17-import-existing-yaml)
18. [Render a Helm chart](#18-render-a-helm-chart)
19. [Hooks and tests](#19-hooks-and-tests)
20. [Edit the rendered objects](#20-edit-the-rendered-objects)
21. [CRDs in their own chart](#21-crds-in-their-own-chart)
22. [Pin the vendored chart](#22-pin-the-vendored-chart)
23. [When Helm fails](#23-when-helm-fails)
24. [Leave out an object of the chart](#24-leave-out-an-object-of-the-chart)
25. [Your own file layout](#25-your-own-file-layout)
26. [A rule over every object of the app](#26-a-rule-over-every-object-of-the-app)

Appendix: [Kubernetes versions](#appendix-kubernetes-versions), [summary](#summary).

Requirements: a Rust toolchain with `cargo`, 1.89 or later; for steps 18 to 26, Helm 4.3.3.

---

## 1. Create the project

You do not need a copy of the `cdk8s-rs` repository. Create the project
where you like:

<!-- check: skip -->

```sh
cargo new demo
cd demo
cargo run          # prints "Hello, world!"
```

## 2. Add the dependencies

<!-- check: skip -->

```sh
cargo add cdk8s-core --features k8s-openapi
cargo add k8s-openapi@0.29 --features latest
cargo build
```

- **`cdk8s-core`** is the engine. Its `k8s-openapi` feature makes it accept
  every `k8s-openapi` type.
- **`k8s-openapi`** has one Rust type per standard Kubernetes object,
  generated from the official OpenAPI specification. It contains types only:
  no client and no network calls. `latest` selects the most recent API
  version it knows; see the [appendix](#appendix-kubernetes-versions).

An `unused dependency` warning is expected until `main.rs` uses them.

## 3. A Namespace

`src/main.rs`:

<!-- check: source step03 -->

```rust
use cdk8s_core::{App, Chart};
use k8s_openapi::api::core::v1::Namespace;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

fn main() {
    // The Namespace, built with the official Kubernetes types.
    let namespace = Namespace {
        metadata: ObjectMeta { name: Some("demo".to_string()), ..Default::default() },
        ..Default::default()
    };

    // A chart: a group of objects.
    let mut chart = Chart::new("hello");
    chart.add("my-namespace", namespace);

    // The app: all the charts.
    let mut app = App::new();
    app.add(chart);

    // Render to YAML in memory, then print it.
    let manifests = app.synthesize().unwrap();
    for manifest in manifests {
        println!("{}", manifest.contents);
    }
}
```

Output of `cargo run`:

<!-- check: stdout step03 -->

```yaml
apiVersion: v1
kind: Namespace
metadata:
  name: demo
```

- `Namespace { … }` is a plain Rust struct. `..Default::default()` leaves
  the other fields empty.
- `"my-namespace"` is an **id inside the program**, used in error messages.
  It is not the Kubernetes name.
- `apiVersion` and `kind` are written nowhere: they come from the Rust
  type, so they cannot be wrong.
- Empty fields are not written to the YAML.

**Where to find a type?** The path follows the `apiVersion`:

| Object | `apiVersion` | Rust path |
|---|---|---|
| Namespace | `v1` ("core" group) | `k8s_openapi::api::core::v1::Namespace` |
| Deployment | `apps/v1` | `k8s_openapi::api::apps::v1::Deployment` |
| Ingress | `networking.k8s.io/v1` | `k8s_openapi::api::networking::v1::Ingress` |

`ObjectMeta` follows the Go package path
`k8s.io/apimachinery/pkg/apis/meta/v1`. Documentation: <https://docs.rs/k8s-openapi>.

## 4. A generated name

Replace the Namespace block with:

<!-- check: snippet step04 -->

```rust
    let namespace = Namespace::default();
```

and remove the `ObjectMeta` import, which is now unused. Output:

<!-- check: stdout step04 -->

```yaml
apiVersion: v1
kind: Namespace
metadata:
  name: hello-my-namespace
```

In `chart.add`, the crate:

1. reads the name with `Resource::name()`; it is empty;
2. builds a name from the path (`hello` + `my-namespace`) and writes it with
   `Resource::set_name()`;
3. records that name: it is now **fixed**.

A generated name is stable (same code, same name). It is unique as long as
no two paths give the same text once cleaned: the rule lowercases, turns
every character other than letters and digits into `-`, and joins the ids
with `-`, so `a-b/c` and `a/b-c`, or `Web` and `web`, give one name.
Synthesis reports two objects of one kind with one name in one namespace.
Ids that are lowercase, such as `my-namespace`, avoid most of these cases.

## 5. A fixed name

<!-- check: source step05 -->

```rust
use cdk8s_core::{App, Chart};
use k8s_openapi::api::core::v1::Namespace;

fn main() {
    let mut chart = Chart::new("hello");

    // add() returns a "reference" to the object stored in the chart.
    let ns = chart.add("my-namespace", Namespace::default());

    // Change the object AFTER adding it: rename it.
    chart.get_mut(&ns).metadata.name = Some("other".to_string());

    let mut app = App::new();
    app.add(chart);

    // Print the error instead of unwrap().
    match app.synthesize() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("{}", manifest.contents);
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
```

Output:

<!-- check: stdout step05 -->

```
ERROR: synthesis failed with 1 problem(s):
  - hello/my-namespace: renamed from "hello-my-namespace" to "other" after registration; names are fixed when an object is added
```

- `chart.get_mut(&ns)` gives access to the **actual Rust `Namespace`**
  stored in the chart: the chart keeps typed objects until synthesis.
- `hello/my-namespace` locates the faulty object (chart / id).
- Renaming after `add` is a **synthesis error**, never a panic. The crate
  collects every problem and reports them all at once.
- Why fix the name? Other objects may already use it (next step); a rename
  would leave them pointing at nothing.

## 6. Use one object's name in another

<!-- check: source step06 -->

```rust
use std::collections::BTreeMap;

use cdk8s_core::{App, Chart};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

fn main() {
    let mut chart = Chart::new("hello");

    // 1. The Namespace, with a generated name.
    let ns = chart.add("my-namespace", Namespace::default());

    // 2. A ConfigMap INSIDE that Namespace.
    let config = ConfigMap {
        metadata: ObjectMeta { namespace: Some(ns.name().to_string()), ..Default::default() },
        data: Some(BTreeMap::from([("color".to_string(), "blue".to_string())])),
        ..Default::default()
    };
    chart.add("config", config);

    let mut app = App::new();
    app.add(chart);

    match app.synthesize() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("# {}", manifest.path.display());
                println!("{}", manifest.contents);
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
```

Output:

<!-- check: stdout step06 -->

```yaml
# hello/config-map-hello-config.yaml
apiVersion: v1
data:
  color: blue
kind: ConfigMap
metadata:
  name: hello-config
  namespace: hello-my-namespace

# hello/namespace-hello-my-namespace.yaml
apiVersion: v1
kind: Namespace
metadata:
  name: hello-my-namespace
```

- `ns.name()`: the reference knows the fixed name. You never copy
  `"hello-my-namespace"` by hand.
- A reference also knows the object's namespace: `ObjectRef::namespace()`.
  Had the program kept the reference `chart.add("config", config)` returns,
  its `namespace()` would give `Some("hello-my-namespace")`, the ConfigMap's
  own; for an object without one, it gives the chart's
  (`Chart::new(…).namespace(…)`), and `None` for a cluster-scoped kind such
  as `Namespace`. The value is fixed when the object is added. Once it has
  been read, a later change (`get_mut`, a `patch`, or, for an object that
  took the chart's, the chart's namespace set afterwards) is a synthesis
  error, as a rename is in step 5: set namespaces before adding objects.
- Files are `<chart>/<kind>-<name>.yaml`, one per object.
- Everything is sorted, files and YAML keys alike: the same code always
  gives the same YAML, byte for byte. This matters for GitOps.
- **Trap:** in alphabetical order, the ConfigMap comes before the Namespace.

## 7. Order objects with `depends_on`

<!-- check: source step07 -->

```rust
use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Layout};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

fn main() {
    let mut chart = Chart::new("hello");

    // 1. The Namespace, with a generated name.
    let ns = chart.add("my-namespace", Namespace::default());

    // 2. A ConfigMap INSIDE that Namespace.
    let config = ConfigMap {
        metadata: ObjectMeta { namespace: Some(ns.name().to_string()), ..Default::default() },
        data: Some(BTreeMap::from([("color".to_string(), "blue".to_string())])),
        ..Default::default()
    };
    let cm = chart.add("config", config);

    // 3. The ConfigMap depends on the Namespace: it is written after it.
    chart.depends_on(&cm, &ns);

    // 4. One file per chart, objects in dependency order.
    let mut app = App::new().layout(Layout::FilePerChart);
    app.add(chart);

    match app.synthesize() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("# {}", manifest.path.display());
                println!("{}", manifest.contents);
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
```

Output:

<!-- check: stdout step07 -->

```yaml
# hello.yaml
apiVersion: v1
kind: Namespace
metadata:
  name: hello-my-namespace
---
apiVersion: v1
data:
  color: blue
kind: ConfigMap
metadata:
  name: hello-config
  namespace: hello-my-namespace
```

- `chart.depends_on(&cm, &ns)` reads "`cm` depends on `ns`".
- Without dependencies, the insertion order is kept; `depends_on`
  **guarantees** the order even if the code is reorganized. A cycle (A
  depends on B, which depends on A) is reported as an error.
- Layouts: `FilePerResource` (default), `FilePerChart`, `SingleFile`, or
  your own with `App::custom_layout` (one object per file, at the path you
  choose; see [step 25](#25-your-own-file-layout)).

## 8. Write the files

Replace the final `match` with:

<!-- check: snippet step08 -->

```rust
    match app.synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("written: dist/{}", manifest.path.display());
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
```

Output:

<!-- check: stdout step08 -->

```
written: dist/hello.yaml
```

- `synthesize()` renders the YAML in memory; `synth()` also writes it to
  `dist/`.
- `dist/.generated-files` lists the files written, each with the SHA-256
  of its content (`sha256sum dist/hello.yaml` prints the same value). On
  the next run, a file that is no longer produced is deleted.

`dist/.generated-files`:

<!-- check: file step08 dist/.generated-files -->

```
# cdk8s-rs generated files, format 1. Do not edit: synth() uses it to tell its files from yours.
03c02af17a5c961beed0e88364c0b6ba1e8acb85269c468b2644ca285142cfc1  hello.yaml
```

Try it: remove `.layout(Layout::FilePerChart)`, run again, then
`ls -R dist`. The per-object files appear and `hello.yaml` disappears. Then
put `Layout::FilePerChart` back.

`synth()` only overwrites or deletes files it wrote itself and that nobody
has changed since. Try it: add a line to `dist/hello.yaml` and run again.

<!-- check: skip -->

```
ERROR: refusing to write the output directory, 1 problem(s):
  - dist/hello.yaml: was modified since synth wrote it; refusing to overwrite it. Restore it, or delete it to regenerate it
```

Nothing was written. Delete `dist/hello.yaml` and run again: it comes
back. A file you add yourself, such as `dist/README.md`, is never touched.
A `dist/` written by an older version of cdk8s-rs, whose
`.generated-files` has no checksums, is refused the same way: check the
files it lists, delete `dist/.generated-files` (or the whole `dist/` if it
holds only generated files) and run again.
The same refusal protects against symbolic links in `dist/`. If a run
fails, `dist/` is left exactly as it was. The design is described in
`docs/ARCHITECTURE.md`, section "Output writer".

## 9. A rule over every object of a type

Add, between `chart.depends_on(&cm, &ns);` and the layout comment:

<!-- check: snippet step09 -->

```rust
    // Rule: every ConfigMap in the chart gets a label.
    for (_, config_map) in chart.iter_mut::<ConfigMap>() {
        let labels = config_map.metadata.labels.get_or_insert_with(BTreeMap::new);
        labels.insert("managed-by".to_string(), "cdk8s-rs".to_string());
    }
```

In `dist/hello.yaml`, the ConfigMap gains a label:

<!-- check: file step09 dist/hello.yaml -->

```yaml
metadata:
  labels:
    managed-by: cdk8s-rs
  name: hello-config
```

- `iter_mut::<ConfigMap>()` visits **only** the ConfigMaps; the Namespace
  is skipped.
- `(_, config_map)`: the reference (unused) and the actual `ConfigMap`.
- `get_or_insert_with(BTreeMap::new)` creates the label map if there is
  none yet.
- The compiler checks everything: `config_map.metdata` does not compile,
  where a typo in raw JSON (`json["metadata"]["labels"]…`) would pass
  silently.

## 10. A reusable construct

A construct is a reusable building block: here, a team space.

<!-- check: source step10 -->

```rust
use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Construct, Layout, Scope};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

/// A team space: a Namespace and its ConfigMap.
struct TeamSpace {
    color: String,
}

impl Construct for TeamSpace {
    type Output = ();

    fn build(self, scope: &mut Scope<'_>) -> Self::Output {
        let ns = scope.add("namespace", Namespace::default());

        let config = ConfigMap {
            metadata: ObjectMeta { namespace: Some(ns.name().to_string()), ..Default::default() },
            data: Some(BTreeMap::from([("color".to_string(), self.color)])),
            ..Default::default()
        };
        let cm = scope.add("config", config);
        scope.depends_on(&cm, &ns);
    }
}

fn main() {
    let mut chart = Chart::new("hello");

    // Two teams, one line each.
    chart.construct("team-a", TeamSpace { color: "blue".to_string() });
    chart.construct("team-b", TeamSpace { color: "red".to_string() });

    // Rule: every ConfigMap in the chart gets a label.
    for (_, config_map) in chart.iter_mut::<ConfigMap>() {
        let labels = config_map.metadata.labels.get_or_insert_with(BTreeMap::new);
        labels.insert("managed-by".to_string(), "cdk8s-rs".to_string());
    }

    let mut app = App::new().layout(Layout::FilePerChart);
    app.add(chart);

    match app.synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("written: dist/{}", manifest.path.display());
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
```

Output: 4 objects in `dist/hello.yaml`.

| Object | Generated name | Data |
|---|---|---|
| Namespace | `hello-team-a-namespace` | |
| ConfigMap | `hello-team-a-config` | `color: blue` |
| Namespace | `hello-team-b-namespace` | |
| ConfigMap | `hello-team-b-config` | `color: red` |

<!-- check: file step10 dist/hello.yaml -->

```yaml
data:
  color: red
kind: ConfigMap
metadata:
  labels:
    managed-by: cdk8s-rs
  name: hello-team-b-config
  namespace: hello-team-b-namespace
```

- `struct TeamSpace`: the parameters of the construct.
- `impl Construct`: the recipe, in `build`.
- Inside a construct, objects are added with `scope.add`: the scope knows
  where it is in the tree.
- Names follow the tree (chart → construct → object), so the same id
  `"namespace"` works in both teams without a clash.
- To name something yourself after where the construct is used (a label
  value, a Helm release), use `scope.name()`: `hello-team-a` in the first
  team. `scope.name_for("config")` gives the name `scope.add("config", …)`
  generates, `hello-team-a-config`. Both only compute a name: `name_for`
  does not check the id, which `add` still does. A name built from
  `scope.id()` alone (`team-a`) would clash if the construct were used
  twice with one id, under two parents.
- The `iter_mut` rule also sees objects created inside constructs.

## 11. Report errors

At the start of `build`, before `let ns = …`:

<!-- check: snippet step11 -->

```rust
        if !["blue", "red", "green"].contains(&self.color.as_str()) {
            scope.report(format!("unknown color {:?}", self.color));
        }
```

And in `main`, two deliberately wrong lines:

<!-- check: snippet step11 -->

```rust
    chart.construct("team-c", TeamSpace { color: "purple".to_string() });
    chart.construct("team-a", TeamSpace { color: "green".to_string() });
```

Output:

<!-- check: stdout step11 -->

```
ERROR: synthesis failed with 6 problem(s):
  - hello/team-c: unknown color "purple"
  - hello/team-a: duplicate id in this scope
  - hello/team-a/namespace: duplicate id in this scope
  - hello/team-a/config: duplicate id in this scope
  - hello/team-a/namespace: Namespace "hello-team-a-namespace" is already defined by hello/team-a/namespace
  - hello/team-a/config: ConfigMap "hello-team-a-config" is already defined by hello/team-a/config
```

- `scope.report` records a problem without panicking, at the construct's
  path.
- All problems arrive together: you fix everything in one pass.
- The duplicate produces several lines. They are consequences of the same
  mistake: duplicated ids, then objects with the same name in the cluster.
- **No file is written** while any error remains.

Then remove the two wrong lines; keep the check.

## 12. The construct returns its objects

<!-- check: source step12 -->

```rust
use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Construct, Layout, ObjectRef, Scope};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

/// A team space: a Namespace and its ConfigMap.
struct TeamSpace {
    color: String,
}

/// What the construct returns: references to the objects it created.
struct TeamSpaceRefs {
    namespace: ObjectRef<Namespace>,
    config: ObjectRef<ConfigMap>,
}

impl Construct for TeamSpace {
    type Output = TeamSpaceRefs;

    fn build(self, scope: &mut Scope<'_>) -> Self::Output {
        if !["blue", "red", "green"].contains(&self.color.as_str()) {
            scope.report(format!("unknown color {:?}", self.color));
        }

        let ns = scope.add("namespace", Namespace::default());

        let config = ConfigMap {
            metadata: ObjectMeta { namespace: Some(ns.name().to_string()), ..Default::default() },
            data: Some(BTreeMap::from([("color".to_string(), self.color)])),
            ..Default::default()
        };
        let cm = scope.add("config", config);
        scope.depends_on(&cm, &ns);

        TeamSpaceRefs { namespace: ns, config: cm }
    }
}

fn main() {
    let mut chart = Chart::new("hello");

    // Two teams, one line each.
    let team_a = chart.construct("team-a", TeamSpace { color: "blue".to_string() });
    let team_b = chart.construct("team-b", TeamSpace { color: "red".to_string() });

    // Special case: only team B gets an extra entry.
    let config_b = chart.get_mut(&team_b.config);
    config_b.data.get_or_insert_with(BTreeMap::new).insert("size".to_string(), "large".to_string());

    // An object can also be read without changing it.
    println!("team A namespace: {}", team_a.namespace.name());

    // Rule: every ConfigMap in the chart gets a label.
    for (_, config_map) in chart.iter_mut::<ConfigMap>() {
        let labels = config_map.metadata.labels.get_or_insert_with(BTreeMap::new);
        labels.insert("managed-by".to_string(), "cdk8s-rs".to_string());
    }

    let mut app = App::new().layout(Layout::FilePerChart);
    app.add(chart);

    match app.synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("written: dist/{}", manifest.path.display());
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
```

Only team B's ConfigMap has the extra entry:

<!-- check: file step12 dist/hello.yaml -->

```yaml
data:
  color: red
  size: large
```

- `TeamSpaceRefs` is what the construct hands back; each reference carries
  its object's type (`ObjectRef<ConfigMap>`).
- `chart.get_mut(&team_b.config)` returns a `ConfigMap`, so `.data` is
  right there. `chart.get_mut(&team_b.namespace).data` does not compile.

| Need | Tool |
|---|---|
| Add an object | `chart.add` / `scope.add` |
| Reusable building block | `Construct` + `chart.construct` |
| Change **one** object | `chart.get_mut(&reference)` |
| Change **every** object of a type | `chart.iter_mut::<Type>()` |
| Order objects | `depends_on` |
| Report an error | `scope.report` |

## 13. `patch`, the escape hatch

When the Rust type lacks a field (a newer Kubernetes version, a CRD with an
incomplete schema), `chart.patch` edits the final JSON directly. Before
`let mut app = …`:

<!-- check: snippet step13 -->

```rust
    // Escape hatch: edit the final JSON, during synthesis.
    chart.patch(&team_a.config, |object| {
        object.set_annotation("note", "added by a patch");
        object.json_mut().insert("imutable".to_string(), true.into());
    });

    // The patch has not run yet: the typed object does not see it.
    println!("annotations seen from Rust: {:?}", chart.get(&team_a.config).metadata.annotations);
```

(`imutable` is misspelled on purpose.) Output:

<!-- check: stdout step13 -->

```
team A namespace: hello-team-a-namespace
annotations seen from Rust: None
written: dist/hello.yaml
```

and in `dist/hello.yaml`:

<!-- check: file step13 dist/hello.yaml -->

```yaml
data:
  color: blue
imutable: true
kind: ConfigMap
metadata:
  annotations:
    note: added by a patch
```

- The typo goes through: patches are **deliberately unchecked**.
  Kubernetes decides at `kubectl apply` time.
- The patch runs during synthesis, on the JSON copy; the typed object is
  never changed.
- Guard rails: changing `metadata.name`, `apiVersion` or `kind`, or removing
  `metadata`, is a synthesis error. Try
  `object.json_mut().insert("kind".to_string(), "Secret".into());`.

**The right reflex:** `immutable` exists on the `ConfigMap` type. The right
code was `chart.get_mut(&team_a.config).immutable = Some(true);`, and the
compiler would have rejected the `.imutable` typo. Typed access first;
`patch` only when the type does not offer the field.

Then remove the `patch` block.

## 14. Generate types from a CRD

`k8s-openapi` does not know CRDs. `cdk8s-crdgen` generates their types.

`crds/team.yaml`:

<!-- check: input crds/team.yaml -->

```yaml
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata:
  name: teams.demo.example.com
spec:
  group: demo.example.com
  names:
    kind: Team
    plural: teams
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
                  enum: [blue, red, green]
                members:
                  type: integer
                  minimum: 1
                  maximum: 10
                description:
                  type: string
```

Install the generator, then run it:

<!-- check: skip -->

```sh
cargo install --locked cdk8s-crdgen
cdk8s-crdgen crds/team.yaml -o src/team.rs
```

| In the CRD | In `src/team.rs` |
|---|---|
| `kind`, `group`, `version` | `struct Team`, `API_VERSION = "demo.example.com/v1"`, `KIND = "Team"` |
| `scope: Namespaced` | `NAMESPACED = true` |
| `spec`, required at the root | `pub spec: TeamSpec` (without `required: [spec]`, it would be `Option<TeamSpec>`) |
| the `spec` object | `struct TeamSpec` |
| `color`, required | `pub color: TeamSpecColor` (no `Option`) |
| `enum: [blue, red, green]` | `enum TeamSpecColor { Blue, Red, Green }` |
| `members`, `description`, optional | `Option<i64>`, `Option<String>` |
| `minimum: 1`, `maximum: 10` | `impl Validate for TeamSpec`, checked during synthesis |
| every object | a builder: `TeamSpec::builder()`, one setter per field, `.build()` |

`impl Resource for Team` has `name()` and `set_name()`: a `Team` goes into
a chart just like a `Namespace`.

Note what is **not** generated: `Default`. `TeamSpecColor` has none because
the CRD declares no default color, and `TeamSpec` and `Team` have none
because they have required fields. See step 16.

## 15. Use the generated type

The generated code uses `serde`, so it must be a dependency of the project:

<!-- check: skip -->

```sh
cargo add serde --features derive
```

Without it: `cannot find module or crate serde` and
`cannot find attribute serde`.

`src/main.rs`:

<!-- check: source step15 -->

```rust
#[rustfmt::skip]
mod team;

use std::collections::BTreeMap;

use cdk8s_core::{App, Chart, Construct, Layout, ObjectRef, Scope};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use team::v1::{Team, TeamSpec, TeamSpecColor};

/// A team space: a Namespace, its ConfigMap and its Team object.
struct TeamSpace {
    color: TeamSpecColor,
    members: i64,
}

/// What the construct returns: references to the objects it created.
struct TeamSpaceRefs {
    namespace: ObjectRef<Namespace>,
    config: ObjectRef<ConfigMap>,
    team: ObjectRef<Team>,
}

impl Construct for TeamSpace {
    type Output = TeamSpaceRefs;

    fn build(self, scope: &mut Scope<'_>) -> Self::Output {
        let ns = scope.add("namespace", Namespace::default());

        let config = ConfigMap {
            metadata: ObjectMeta { namespace: Some(ns.name().to_string()), ..Default::default() },
            data: Some(BTreeMap::from([("members".to_string(), self.members.to_string())])),
            ..Default::default()
        };
        let cm = scope.add("config", config);
        scope.depends_on(&cm, &ns);

        // The CRD object, built with its generated builder.
        let team = Team::builder()
            .metadata(ObjectMeta { namespace: Some(ns.name().to_string()), ..Default::default() })
            .spec(TeamSpec::builder().color(self.color).members(self.members).build())
            .build();
        let team = scope.add("team", team);
        scope.depends_on(&team, &ns);

        TeamSpaceRefs { namespace: ns, config: cm, team }
    }
}

fn main() {
    let mut chart = Chart::new("hello");

    let team_a = chart.construct("team-a", TeamSpace { color: TeamSpecColor::Blue, members: 3 });
    let team_b = chart.construct("team-b", TeamSpace { color: TeamSpecColor::Red, members: 5 });

    // Typed edit of a CRD object.
    chart.get_mut(&team_b.team).spec.description = Some("the red team".to_string());

    println!("team A namespace: {}", team_a.namespace.name());
    println!("team B ConfigMap: {}", team_b.config.name());

    // Rule: every ConfigMap in the chart gets a label.
    for (_, config_map) in chart.iter_mut::<ConfigMap>() {
        let labels = config_map.metadata.labels.get_or_insert_with(BTreeMap::new);
        labels.insert("managed-by".to_string(), "cdk8s-rs".to_string());
    }

    let mut app = App::new().layout(Layout::FilePerChart);
    app.add(chart);

    match app.synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("written: dist/{}", manifest.path.display());
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
```

Team B's `Team`:

<!-- check: file step15 dist/hello.yaml -->

```yaml
apiVersion: demo.example.com/v1
kind: Team
metadata:
  name: hello-team-b-team
  namespace: hello-team-b-namespace
spec:
  color: red
  description: the red team
  members: 5
```

- `Team::builder()…build()` and `TeamSpec::builder()…build()` are the
  generated builders. Setters take anything convertible into the field's
  type, and optional ones wrap it in `Some`: `.members(self.members)` sets
  `members: Some(3)`.
- `mod team;` includes `src/team.rs`; `team::v1` is the CRD version.
  `#[rustfmt::skip]` keeps `cargo fmt` away from generated code, so that it
  stays exactly what the generator wrote.
- `TeamSpecColor` replaces the manual check from step 11:
  `TeamSpecColor::Purple` does not compile.
- `Team` works like `Namespace`: `add`, `depends_on`, `get_mut`…
- `description: None` does not appear in team A's YAML.

Schema validation: with `members: 42` for team B, the output is

<!-- check: stdout step15_invalid -->

```
team A namespace: hello-team-a-namespace
team B ConfigMap: hello-team-b-config
ERROR: synthesis failed with 1 problem(s):
  - hello/team-b/team: spec.members: must be at most 10
```

This is the CRD's `maximum: 10`, checked during synthesis: Rust types cannot
express "an integer between 1 and 10".

## 16. Required fields cannot be forgotten

`color` is required by the CRD. A builder only offers `build()` once every
required field is set, so this does not compile:

<!-- check: compile_fail -->

```rust
    let spec = TeamSpec::builder().members(2).build();
```

and the error names the missing field, `color`:

<!-- check: skip -->

```
error[E0277]: required field `cdk8s_core::__builder::Unset<color>` is not set
    |
    |     let spec = TeamSpec::builder().members(2).build();
    |                                               ^^^^^ call the setter for this field before `build()`
    |
    = note: `build()` needs every required field; the type above names the missing one
```

Setting it twice does not compile either:

<!-- check: compile_fail -->

```rust
    let spec = TeamSpec::builder().color(TeamSpecColor::Blue).color(TeamSpecColor::Red).build();
```

<!-- check: skip -->

```
error[E0277]: `cdk8s_core::__builder::Set<TeamSpecColor, color>`: this required field is already set
```

Fields stay public, so struct literals still work, but they must list every
field. There is no `Default` to hide a forgotten one: if every type had a
`Default`, an enum would default to its first variant, and this line would
compile and silently produce `color: blue`. It does not compile:

<!-- check: compile_fail -->

```rust
    let forgotten = Team { spec: TeamSpec { members: Some(2), ..Default::default() }, ..Default::default() };
```

<!-- check: skip -->

```
error[E0277]: the trait bound `TeamSpec: Default` is not satisfied
error[E0277]: the trait bound `Team: Default` is not satisfied
```

The rules:

- a type implements `Default` only when none of its fields is required;
- an enum has a default only when the schema declares one, and it is that
  value;
- `spec` and the other root fields are optional unless the schema requires
  them;
- a field that is required but has a schema default becomes `Option`: left
  out, it is omitted from the YAML, and the API server applies the default.
  It is never written as `null`, which would disable the default on a
  nullable field;
- every generated type has a builder, so construction looks the same at
  every level, with or without required fields.

---

## Part 2: existing YAML and Helm charts

Part 1 built every object in Rust. Real projects also have manifests
written by others and Helm charts. Part 2 brings them into the same chart,
as typed objects: the tools of part 1 (`get_mut`, `iter_mut`, `depends_on`,
collected errors, `synth`) then work on them too.

Part 2 does not need part 1: a project made by steps 1 and 2 is enough.
Each program of part 2 replaces `src/main.rs`; output files that a program
no longer produces are deleted from `dist/`, as in step 8.

## 17. Import existing YAML

Importing YAML is the `include` feature of `cdk8s-core`. Add it:

<!-- check: skip -->

```sh
cargo add cdk8s-core --features k8s-openapi,include
```

Then create `manifests/whoami.yaml`:

<!-- check: input manifests/whoami.yaml -->

```yaml
# Manifests written by someone else, as kubectl would apply them.
apiVersion: apps/v1
kind: Deployment
metadata:
  name: whoami
  labels:
    app: whoami
spec:
  replicas: 1
  selector:
    matchLabels:
      app: whoami
  template:
    metadata:
      labels:
        app: whoami
    spec:
      containers:
        - name: whoami
          image: traefik/whoami:v1.10
          ports:
            - containerPort: 80
---
apiVersion: v1
kind: Service
metadata:
  name: whoami
spec:
  selector:
    app: whoami
  ports:
    - port: 80
```

`src/main.rs`, a new program:

<!-- check: source step17 -->

```rust
use cdk8s_core::{App, Chart, Include, Kinds, Layout};
use k8s_openapi::api::apps::v1::Deployment;

fn main() {
    let mut chart = Chart::new("legacy").namespace("legacy");

    // YAML written by someone else, read as Kubernetes reads it, and added
    // as typed objects: a Deployment becomes a k8s-openapi `Deployment`.
    let yaml = include_str!("../manifests/whoami.yaml");
    let objects = chart.construct("whoami", Include::new(yaml, Kinds::kubernetes()));

    for object in objects.iter() {
        println!("imported: {} {} ({})", object.kind, object.name, object.path);
    }

    // A typed reference, as for an object added with `chart.add`.
    let deployment = objects.get::<Deployment>("whoami").unwrap();
    chart.get_mut(&deployment).spec.replicas = Some(3);

    let mut app = App::new().layout(Layout::FilePerChart);
    app.add(chart);

    match app.synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("written: dist/{}", manifest.path.display());
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
```

Output:

<!-- check: stdout step17 -->

```
imported: Deployment whoami (legacy/whoami/deployment-whoami)
imported: Service whoami (legacy/whoami/service-whoami)
written: dist/legacy.yaml
```

and in `dist/legacy.yaml`:

<!-- check: file step17 dist/legacy.yaml -->

```yaml
  name: whoami
  namespace: legacy
spec:
  replicas: 3
```

- `Include` is a construct. It parses the YAML, then reads each document
  as the Rust type that `Kinds` gives for its `apiVersion` and `kind`.
  `Kinds::kubernetes()` knows the `k8s-openapi` types; register your own,
  such as the `Team` of step 15, with `Kinds::new().with::<Team>()`.
- The objects keep their names (`whoami`): nothing is generated. The
  namespace they lack comes from the chart, and is written into them during
  the import: their references' `namespace()` gives it, and a namespace set
  on the chart later does not move them.
- `objects.get::<Deployment>("whoami")` returns the same `ObjectRef` as
  `chart.add`: `get_mut`, `depends_on` and the `iter_mut` rules all apply.
- A document that cannot be imported (an unknown kind, a field of the
  wrong type, a name already taken) is a problem of the synthesis, like the
  errors of step 11. With `Include::new(…).all_or_nothing()`, the other
  documents are not added either.
- `include_str!` embeds the file when the program is compiled;
  `std::fs::read_to_string` would read it when it runs.

## 18. Render a Helm chart

`cdk8s-helm` renders a **local** chart with the Helm executable, then
imports its output as in step 17. It needs Helm **4.3.3** on `PATH`:
`helm version` must print `v4.3.3`. (The CI downloads
`https://get.helm.sh/helm-v4.3.3-linux-amd64.tar.gz`.)

<!-- check: skip -->

```sh
cargo add cdk8s-helm --features k8s-openapi
cargo add serde_json
```

The chart of this tutorial is in the `cdk8s-rs` repository. Download it into
`charts/`:

<!-- check: skip -->

```sh
curl -L https://github.com/cdk8s-rs/cdk8s-rs/archive/refs/heads/main.tar.gz |
  tar -xz --strip-components=3 cdk8s-rs-main/examples/tutorial/charts
```

It contains `charts/web`:

<!-- check: skip -->

```
charts/web
├── Chart.yaml
├── values.yaml
├── crds/greetings.yaml               a CustomResourceDefinition
└── templates
    ├── configmap.yaml
    ├── deployment.yaml
    ├── service.yaml
    ├── migrate-job.yaml              a pre-install, pre-upgrade hook
    └── tests/test-connection.yaml    a test hook
```

Its values:

<!-- check: input charts/web/values.yaml -->

```yaml
replicas: 1
message: hello
image: traefik/whoami:v1.10
```

`src/main.rs`:

<!-- check: source step18 -->

```rust
use cdk8s_core::{App, Chart, Layout};
use cdk8s_helm::{Cluster, Helm, HelmChart};
use serde_json::json;

fn main() {
    // The Helm executable, checked once: exactly Helm 4.3.3, then a canary
    // chart that proves this binary reports what it drops.
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();

    let mut chart = Chart::new("shop");

    // The chart is rendered here, when the construct is built.
    let values = json!({ "replicas": 2, "message": "hello from Rust" });
    chart.construct("web", HelmChart::new(&helm, "charts/web", "shop", values));

    let mut app = App::new().layout(Layout::FilePerChart);
    app.add(chart);

    match app.synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("written: dist/{}", manifest.path.display());
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
```

Output:

<!-- check: stdout step18 -->

```
ERROR: synthesis failed with 3 problem(s):
  - shop/web: document 5 (line 71, from web/templates/tests/test-connection.yaml): Pod web-test is a Helm hook (test); Hooks::Reject refuses every hook
  - shop/web: document 6 (line 87, from web/templates/migrate-job.yaml): Job web-migrate is a Helm hook (pre-install, pre-upgrade); Hooks::Reject refuses every hook
  - shop/web: import: 2 document(s) of Helm's output refused; nothing is imported. To leave out the tests of the chart and keep the other refused hooks as ordinary objects, call both omit_tests() and hooks(Hooks::KeepInstallUpgrade); to leave out every hook, call hooks(Hooks::Omit)
```

The render worked, but the import is refused, and nothing is written.

- **The handle.** `Helm::new` finds `helm` in `PATH`, checks that it is
  exactly the version given, and renders a built-in canary chart: Helm 4
  drops some objects silently (exit code 0, a line on stderr), and the
  canary proves that this binary reports each drop, so that a drop always
  fails the build. `Cluster::new("1.33.0")` is the Kubernetes version
  templates see (`--kube-version`).
- **The render.** `HelmChart::new(&helm, chart, namespace, values)` is a
  construct. Helm runs in a private directory, with an environment of its
  own: no kubeconfig, no plugins, no cluster, no repository. The values are any
  `serde::Serialize`, sent on Helm's stdin, never in a file or on a command
  line.
- **Twice.** Helm renders the chart a second time, in the time zone
  Pacific/Kiritimati (UTC+14) instead of UTC, and the build fails
  (`NotDeterministic`) if their objects differ: a chart that draws a
  password with `randAlphaNum`, or prints the date, would otherwise change
  `dist/` on every run, silently. This chart renders the same twice. When
  no value removes the randomness, `.skip_determinism_check("why")` turns
  the check off for the chart. It is a detection, not a proof: a time to the
  second or a `lookup` branch can pass.
- **The release name** is the construct id, `web`: hence `web-test` and
  `web-migrate`, computed by the chart from `.Release.Name`.
- **The namespace** given to `HelmChart::new` is Helm's `--namespace`, and
  the namespace of the rendered namespaced objects that set none. A template
  that writes its own namespace keeps it. The reference of each rendered
  object (from what the construct returns, `.objects().get::<…>(…)`, as in
  step 20) gives the namespace it has in the output.
- **Why refuse hooks?** Helm runs a hook at a given moment (before an
  install, for a `helm test`), never as an ordinary object. Written to
  `dist/` and applied by `kubectl` or a GitOps tool, the test Pod would run
  at once, and the migration Job would run alongside the application
  rather than before it. So the default, `Hooks::Reject`, refuses every
  hook; the program has to say what it wants.
- The problems give the document, its line in Helm's output and the chart
  file it comes from.

## 19. Hooks and tests

Replace the `chart.construct` line with:

<!-- check: snippet step19 -->

```rust
    let web = chart.construct(
        "web",
        HelmChart::new(&helm, "charts/web", "shop", values)
            // Keep install and upgrade hooks, as ordinary objects.
            .hooks(Hooks::KeepInstallUpgrade)
            // Leave out the chart's test Pods.
            .omit_tests(),
    );

    for object in web.objects().iter() {
        println!("imported: {} {}", object.kind, object.name);
    }
    for omitted in web.omitted() {
        println!("omitted: {:?} from {}", omitted.name, omitted.source);
    }
```

and import `Hooks` with the others: `use cdk8s_helm::{Cluster, Helm,
HelmChart, Hooks};`. Output:

<!-- check: stdout step19 -->

```
imported: CustomResourceDefinition greetings.demo.example.com
imported: ConfigMap web-config
imported: Service web
imported: Deployment web
imported: Job web-migrate
omitted: Some("web-test") from web/templates/tests/test-connection.yaml
written: dist/shop.yaml
```

The Job is now an ordinary object, without its hook annotations:

<!-- check: file step19 dist/shop.yaml -->

```yaml
apiVersion: batch/v1
kind: Job
metadata:
  annotations: {}
  name: web-migrate
  namespace: shop
```

- `chart.construct` returns a `Rendered`: `objects()` are the imported
  objects (step 17's `Objects`), `omitted()` what a policy left out on
  purpose, with its source file.
- The policies:

| Policy | Hooks |
|---|---|
| `Hooks::Reject` (default) | every hook is refused, and the build fails |
| `Hooks::Omit` | Helm leaves every hook out (`--no-hooks`) |
| `Hooks::KeepInstallUpgrade` | hooks whose events are all `pre-`/`post-install` or `pre-`/`post-upgrade` become ordinary objects; a delete, rollback or test event is refused |
| `.omit_tests()`, with any of them | hooks whose events are all `test` are left out, and listed in `omitted()` |

- `KeepInstallUpgrade` removes `helm.sh/hook`, `helm.sh/hook-weight` and
  `helm.sh/hook-delete-policy`; the `annotations` mapping stays, even
  empty. Keep this policy for hooks that may run with the application,
  like this idempotent migration: nothing runs them first any more.
- A hook with a test event and another event is never left out by
  `omit_tests()`: both `Reject` and `KeepInstallUpgrade` refuse it.

## 20. Edit the rendered objects

The rendered objects are typed like any other. Replace the two `for` loops
with:

<!-- check: snippet step20 -->

```rust
    // The rendered Deployment is a k8s-openapi `Deployment`: a typed edit.
    let deployment = web.objects().get::<Deployment>("web").unwrap();
    if let Some(pod) = chart.get_mut(&deployment).spec.template.spec.as_mut() {
        pod.containers[0].image = Some("traefik/whoami:v1.11".to_string());
    }

    // The rules of step 9 see the chart's objects too.
    for (_, deployment) in chart.iter_mut::<Deployment>() {
        let labels = deployment.metadata.labels.get_or_insert_with(BTreeMap::new);
        labels.insert("managed-by".to_string(), "cdk8s-rs".to_string());
    }
```

with `use std::collections::BTreeMap;` and
`use k8s_openapi::api::apps::v1::Deployment;`. In `dist/shop.yaml`:

<!-- check: file step20 dist/shop.yaml -->

```yaml
kind: Deployment
metadata:
  labels:
    app: web
    managed-by: cdk8s-rs
  name: web
  namespace: shop
```

<!-- check: file step20 dist/shop.yaml -->

```yaml
        image: traefik/whoami:v1.11
```

- No values file or `--set` for this: the chart did not offer a value for
  the label, and does not need to. The compiler checks the edit, as in
  part 1.
- Prefer the chart's values when it has one (`replicas` here); edit the
  objects for what the chart does not expose.

## 21. CRDs in their own chart

Helm installs the files of a chart's `crds/` directory once, before
everything else, and never upgrades them. With plain manifests, the usual
answer is to apply the CRDs first, from their own file:

<!-- check: source step21 -->

```rust
use cdk8s_core::{App, Chart, Layout};
use cdk8s_helm::{Cluster, Crds, Helm, HelmChart, Hooks};
use serde_json::json;

fn main() {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();
    let values = json!({ "replicas": 2, "message": "hello from Rust" });

    // The CRDs of the chart's crds/ directory, in a chart of their own...
    let mut crds = Chart::new("shop-crds");
    crds.construct("web", HelmChart::new(&helm, "charts/web", "shop", values.clone()).crds(Crds::Only));

    // ...and everything else, without them.
    let mut chart = Chart::new("shop");
    chart.construct(
        "web",
        HelmChart::new(&helm, "charts/web", "shop", values)
            .crds(Crds::Omit)
            .hooks(Hooks::KeepInstallUpgrade)
            .omit_tests(),
    );

    let mut app = App::new().layout(Layout::FilePerChart);
    app.add(crds);
    app.add(chart);

    match app.synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("written: dist/{}", manifest.path.display());
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}
```

Output:

<!-- check: stdout step21 -->

```
written: dist/shop-crds.yaml
written: dist/shop.yaml
```

`dist/shop-crds.yaml` holds the CRD alone:

<!-- check: file step21 dist/shop-crds.yaml -->

```yaml
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata:
  name: greetings.demo.example.com
```

- `Crds::Include` (default) keeps everything, `Crds::Omit` leaves the
  `crds/` directories out (`--skip-crds`), `Crds::Only` keeps them alone.
- The choice is by **origin**, read from the `# Source:` line Helm writes
  before each document: a CRD written in `templates/` is an ordinary object
  and stays with the others. A template cannot fake that line, and the
  canary checks it on the Helm in use.
- `Crds::Only` needs no hook policy: the hooks are in `templates/`.
- The chart is rendered twice, once per construct. Apply
  `dist/shop-crds.yaml` first, then `dist/shop.yaml`.

## 22. Pin the vendored chart

The chart is a copy in the project. Pin its version and its content, so
that any change to it is an error until the program accepts it:

<!-- check: snippet step22 -->

```rust
/// The digest of `charts/web`, as `cdk8s_helm::chart_digest` printed it.
const WEB_DIGEST: &str = "cdk8s-helm-tree-v1:0e83b604c67d3376a8aad5f169bfda1c137c0ed8c8a076f023efb254c0b70b5e";

fn main() {
    // Prints the digest of the vendored chart: run once, copy it above.
    println!("digest: {}", cdk8s_helm::chart_digest("charts/web").unwrap());
```

<!-- check: snippet step22 -->

```rust
        HelmChart::new(&helm, "charts/web", "shop", values)
            .hooks(Hooks::KeepInstallUpgrade)
            .omit_tests()
            // Any change to the vendored chart is now an error.
            .expect_version("1.0.0")
            .expect_digest(WEB_DIGEST),
```

Output:

<!-- check: stdout step22 -->

```
digest: cdk8s-helm-tree-v1:0e83b604c67d3376a8aad5f169bfda1c137c0ed8c8a076f023efb254c0b70b5e
written: dist/shop.yaml
```

With `.expect_version("1.0.1")`:

<!-- check: stdout step22_wrong -->

```
digest: cdk8s-helm-tree-v1:0e83b604c67d3376a8aad5f169bfda1c137c0ed8c8a076f023efb254c0b70b5e
ERROR: synthesis failed with 1 problem(s):
  - shop/web: chart copy: the chart is version 1.0.0, and 1.0.1 is expected
```

- The digest covers the path and bytes of every file of the chart
  directory, not modes or dates. Change one byte of
  `charts/web/values.yaml` and the build fails, giving the new digest; if
  the change is wanted, copy it into `WEB_DIGEST`.
- Your digest differs if your copy of the chart differs. Once it is
  pinned, remove the `println!`.

## 23. When Helm fails

Helm's own errors can quote the values, and values can be secrets. So
`cdk8s-helm` never puts Helm's messages in its errors. In the program of
step 19, remove `message`, which the chart requires (`null` removes a value
in Helm):

<!-- check: snippet step23 -->

```rust
    let values = json!({ "replicas": 2, "message": null });
```

and replace the two `for` loops with:

<!-- check: snippet step23 -->

```rust
    if let Some(error) = web.error() {
        // Safe to print or log: no value, no Helm output.
        println!("error: {error}");
        println!("stage: {:?}, kind: {:?}, exit code: {:?}", error.stage(), error.kind(), error.exit_code());

        // Helm's own message may quote values: shown only on request.
        if let Some(diagnostics) = error.sensitive_diagnostics() {
            for line in diagnostics.error_lines_sensitive() {
                println!("helm said: {line}");
            }
        }
    }
```

Output:

<!-- check: stdout step23 -->

```
error: render: `helm template` failed (exit code 1): the template web/templates/configmap.yaml:6:14 stopped the render (`fail` or `required`); Helm's messages are not shown, since they may contain values
stage: Render, kind: Failed, exit code: Some(1)
helm said: execution error at (web/templates/configmap.yaml:6:14): message is required
ERROR: synthesis failed with 1 problem(s):
  - shop/web: render: `helm template` failed (exit code 1): the template web/templates/configmap.yaml:6:14 stopped the render (`fail` or `required`); Helm's messages are not shown, since they may contain values
```

- `web.error()` is set as soon as the construct is built, before
  synthesis; synthesis reports the same problem.
- The error still says where to look: the template and its line, checked
  against the chart's files, never Helm's text. When Helm refuses the values
  against the chart's `values.schema.json`, it names the place in the values
  instead (`/config/maxMemory`), through the property names the schema
  declares. `error.render_failure()` gives the same facts as data.
- `stage()` and `kind()` are enums, `exit_code()` Helm's exit code: enough
  to decide what to do in code.
- What can show the values or Helm's output has *sensitive* in its name
  (`sensitive_diagnostics`, `error_lines_sensitive`, `stderr_sensitive`):
  calling it is a choice, visible in the code. Helm's message is harmless
  here, but nothing tells `cdk8s-helm` so in general.

## 24. Leave out an object of the chart

Sometimes a chart renders an object that must not come from it: another
tool manages it, or the cluster already has it. Say that something else
manages the chart's ConfigMap: `exclude` leaves it out of the import. In
the program of step 19, add one line to the `HelmChart`:

<!-- check: snippet step24 -->

```rust
        HelmChart::new(&helm, "charts/web", "shop", values)
            .hooks(Hooks::KeepInstallUpgrade)
            .omit_tests()
            // Another tool manages this ConfigMap: leave the chart's out.
            .exclude::<ConfigMap>("web-config"),
```

with `use k8s_openapi::api::core::v1::ConfigMap;`, and print the reason of
each omitted object:

<!-- check: snippet step24 -->

```rust
    for omitted in web.omitted() {
        println!("omitted: {:?} {:?} ({:?})", omitted.kind, omitted.name, omitted.reason);
    }
```

Output:

<!-- check: stdout step24 -->

```
imported: CustomResourceDefinition greetings.demo.example.com
imported: Service web
imported: Deployment web
imported: Job web-migrate
omitted: Some("ConfigMap") Some("web-config") (Excluded)
omitted: Some("Pod") Some("web-test") (TestHook)
written: dist/shop.yaml
```

- The object is named by its **exact identity**: the type gives the API
  group and the kind, the name is the one Helm rendered, and the namespace
  is the release namespace (`shop`) for a namespaced kind, none for a
  cluster-scoped one. The version is not compared. There are no patterns
  and no predicates: each exclusion names one object.
- The excluded document is never read as `ConfigMap`; its kind does not
  even have to be in `Kinds`. It is listed in `omitted()` with the reason
  `Excluded`, and nothing of its content reaches a message.
- The Deployment still reads `web-config` (`envFrom`): the ConfigMap must
  now come from the tool that manages it. To write your own object under
  that name instead, exclude the chart's and add yours with `chart.add`;
  without the exclusion, the two would collide.
- For an object that the chart places outside the release namespace, use
  `.exclude_in::<Kind>("other-namespace", "name")`.
- An exclusion prevails over the hook and CRD policies: a hook that
  `Hooks::Reject` would refuse can be excluded. It never hides an anomaly
  of the render, such as a hook with an unknown event.

An exclusion must match **exactly one** document of Helm's output, so that
a typo or a new version of the chart cannot make it silently do nothing.
With `"web-configmap"` instead of `"web-config"`:

<!-- check: stdout step24_unmatched -->

```
omitted: Some("Pod") Some("web-test") (TestHook)
ERROR: synthesis failed with 2 problem(s):
  - shop/web: exclusion of ConfigMap shop/web-configmap matches no document of Helm's output
  - shop/web: import: 1 exclusion(s) do not match exactly one document of Helm's output; nothing is imported
```

Nothing is imported and nothing is written. An exclusion that matches
several documents (a chart that renders the same object twice) fails the
same way, and the message lists each document with its line in Helm's
output.

Some mistakes are found before Helm even runs. A CustomResourceDefinition
is cluster-scoped, so it has no namespace; adding
`.exclude_in::<CustomResourceDefinition>("shop", "greetings.demo.example.com")`
(with `use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1::CustomResourceDefinition;`)
gives:

<!-- check: stdout step24_cluster_scoped -->

```
ERROR: synthesis failed with 2 problem(s):
  - shop/web: exclusion of CustomResourceDefinition.apiextensions.k8s.io shop/greetings.demo.example.com: CustomResourceDefinition is cluster-scoped; use exclude, without a namespace
  - shop/web: setup: 1 problem(s) with the exclusions; Helm was not run
```

An empty name or namespace, and the same object excluded twice, are
refused the same way. In code, `error.kind()` is `ErrorKind::Exclusion`
in both cases; `error.stage()` tells them apart: `Setup` before Helm runs,
`Import` after.

## 25. Your own file layout

Step 21 rendered the chart twice to write its CRDs to a file of their own.
A custom layout does it with one render: it chooses the path of every
object. In the program of step 24, replace the `let mut app = …` line
with:

<!-- check: snippet step25 -->

```rust
    // CRDs in crds/, to apply first; every other object in a directory
    // named after its namespace. One object per file.
    let mut app = App::new().custom_layout(|object: &LayoutEntry| {
        let dir = match object.namespace() {
            _ if object.is_custom_resource_definition() => "crds".to_string(),
            Some(namespace) => OutputPath::encode(namespace),
            None => "cluster".to_string(),
        };
        let file = OutputPath::encode(&format!("{}-{}", object.kind().to_lowercase(), object.name()));
        OutputPath::in_dir(dir, format!("{file}.yaml"))
    });
```

and the first import with
`use cdk8s_core::{App, Chart, LayoutEntry, OutputPath};`. Output:

<!-- check: stdout step25 -->

```
imported: CustomResourceDefinition greetings.demo.example.com
imported: Service web
imported: Deployment web
imported: Job web-migrate
omitted: Some("ConfigMap") Some("web-config") (Excluded)
omitted: Some("Pod") Some("web-test") (TestHook)
written: dist/crds/customresourcedefinition-greetings.demo.example.com.yaml
written: dist/shop/deployment-web.yaml
written: dist/shop/job-web-migrate.yaml
written: dist/shop/service-web.yaml
```

The previous `dist/shop.yaml` is deleted: `synth()` wrote it, and no object
goes there any more (step 8).

- The closure receives a `LayoutEntry`: the object's chart, API version,
  kind, namespace and name, never its body. It returns an `OutputPath`,
  a directory and a file name.
- `namespace()` is `None` for a cluster-scoped object, and also for a
  namespaced object that neither it nor its chart puts in a namespace: the
  closure cannot tell them apart, and `cluster/` would receive both. Here
  every namespaced object has one (`dist/shop/`). To check such a
  convention, `app.render()` gives every object, before anything is
  written, with its file and `object().namespaced()`.
- `is_custom_resource_definition()` comes from the object's identity
  (`apiextensions.k8s.io`), not from a file name.
- `OutputPath::encode` makes any text safe as a path component, as the
  built-in layouts do: a name with `/`, `..` or uppercase letters cannot
  escape `dist/` or clash with another on a case-insensitive file system.
  Paths are checked anyway: a component with another character, or two
  objects given the same path, is a problem of the synthesis, reported
  before anything is written.
- The layout only chooses paths: objects, their contents and the writer's
  rules are those of the other layouts. To resolve paths that collide on
  purpose, implement the `OutputLayout` trait and its `disambiguate`
  method instead of a closure.

## 26. A rule over every object of the app

The rules of step 9 (`iter_mut::<ConfigMap>()`) are typed: one Rust type,
one chart. Some rules hold for every object, whatever its type, its version
or where it comes from: every image pulled from a mirror, a label on every
Job. `App::transform` runs such a rule on the JSON of every object of the
app, when it is synthesized. In the program of step 24, replace the
`let mut app = …` line with:

<!-- check: snippet step26 -->

```rust
    // Rules over every object of the app, whatever its type and origin.
    let mut app = App::new()
        .layout(Layout::FilePerChart)
        .transform("mirror-images", |object| {
            if !object.is_custom_resource_definition() {
                mirror_images(object.json_mut());
            }
            Ok(())
        })
        .transform("label-jobs", |object| {
            if (object.group(), object.kind()) == ("batch", "Job") {
                object.set_label("example.com/runs", "once");
            }
            Ok(())
        });
```

add, after `main`:

<!-- check: snippet step26 -->

```rust
/// Every `image` key, at any depth: pulled from the mirror.
fn mirror_images(map: &mut Map<String, Value>) {
    for (key, value) in map.iter_mut() {
        match value {
            Value::String(image) if key == "image" => *image = format!("mirror.example.com/{image}"),
            Value::Object(inner) => mirror_images(inner),
            Value::Array(items) => items.iter_mut().filter_map(Value::as_object_mut).for_each(mirror_images),
            _ => {}
        }
    }
}
```

and import `Map` and `Value`: `use serde_json::{Map, Value, json};`. In
`dist/shop.yaml`, the Deployment rendered by Helm now pulls from the mirror:

<!-- check: file step26 dist/shop.yaml -->

```yaml
        image: mirror.example.com/traefik/whoami:v1.10
```

and the Job has the label and its image from the mirror:

<!-- check: file step26 dist/shop.yaml -->

```yaml
kind: Job
metadata:
  annotations: {}
  labels:
    example.com/runs: once
  name: web-migrate
  namespace: shop
spec:
  template:
    spec:
      containers:
      - command:
        - echo
        - migrated
        image: mirror.example.com/busybox:1.37
```

- A transform receives an `ApiObject`: `group()`, `kind()`, `name()`,
  `namespace()`, `set_label`, `set_annotation`, and `json_mut()` for
  everything else. It picks its objects itself: `("batch", "Job")` matches
  every Job, whatever its version or Rust type.
- It sees every object of the app, from Rust, `Include` or Helm, as it will
  be written: after `patch` and the chart's labels and namespace. The objects
  a chart left out (the excluded ConfigMap, the test Pod) are not there.
- The CRD is skipped with `is_custom_resource_definition()`: its schema may
  describe `image` fields that are not images.
- Transforms run in the order they are added. A transform returns `Ok(())`,
  or `Err(message)` to fail the synthesis; the problem gives the object and
  the transform's name. Names must be non-empty and unique.
- Like `patch`, a transform is not checked by the type: `Resource::validate`
  (the CRD's `maximum: 10` of step 15) is not run again. Names, labels and
  annotations are.

A transform cannot change what identifies an object: `apiVersion`, `kind`,
`metadata.name` and `metadata.namespace`. Add a third transform that
prefixes every name:

<!-- check: snippet step26_rename -->

```rust
        .transform("prefix-names", |object| {
            let name = format!("shop-{}", object.name());
            object.json_mut()["metadata"]["name"] = name.into();
            Ok(())
        });
```

Output:

<!-- check: stdout step26_rename -->

```
imported: CustomResourceDefinition greetings.demo.example.com
imported: Service web
imported: Deployment web
imported: Job web-migrate
omitted: Some("ConfigMap") Some("web-config") (Excluded)
omitted: Some("Pod") Some("web-test") (TestHook)
ERROR: synthesis failed with 4 problem(s):
  - shop/web/custom-resource-definition-greetings.demo.example.com: transform "prefix-names" changed metadata.name; the identity of an object (apiVersion, kind, metadata.name, metadata.namespace) cannot change
  - shop/web/service-web: transform "prefix-names" changed metadata.name; the identity of an object (apiVersion, kind, metadata.name, metadata.namespace) cannot change
  - shop/web/deployment-web: transform "prefix-names" changed metadata.name; the identity of an object (apiVersion, kind, metadata.name, metadata.namespace) cannot change
  - shop/web/job-web-migrate: transform "prefix-names" changed metadata.name; the identity of an object (apiVersion, kind, metadata.name, metadata.namespace) cannot change
```

Names are fixed when an object is added (step 5): the Deployment already
reads `web-config` by name, and other objects may point at the others. An
object is named where it is made: its `add`, the release name of a
`HelmChart`, or `exclude` and an object of your own (step 24). As for any
problem, nothing is written.

---

## Appendix: Kubernetes versions

`k8s-openapi` 0.29 supports Kubernetes **1.33 to 1.37** (`earliest` = 1.33,
`latest` = 1.37). To target a specific cluster:

<!-- check: skip -->

```toml
k8s-openapi = { version = "0.29", features = ["v1_33"] }
```

A field missing from that version does not compile. Only one version at a
time: two version features make `k8s-openapi` fail to build. `cdk8s-core`
selects none; the final program decides.

The crate follows a **sliding window**: each release adds the new
Kubernetes version and usually drops the oldest (about 5 versions supported
in recent releases).

| k8s-openapi | Kubernetes |
|---|---|
| 0.25 | 1.30 → 1.33 |
| 0.26 | 1.30 → 1.34 |
| 0.27 | 1.31 → 1.35 |
| 0.28 | 1.32 → 1.36 |
| 0.29 | 1.33 → 1.37 |

`cdk8s-core` is tied to `k8s-openapi` 0.29
([below](#align-k8s-openapi-with-cdk8s-core)). For an older cluster, use
`v1_33` and stick to fields that exist there (empty fields are not
written), or write your own type implementing `Resource`:

<!-- check: skip -->

```rust
#[derive(serde::Serialize)]
struct MyObject { metadata: ObjectMeta, /* … */ }

impl cdk8s_core::Resource for MyObject {
    const API_VERSION: &'static str = "example.io/v1beta1";
    const KIND: &'static str = "MyObject";
    const NAMESPACED: bool = true;
    fn name(&self) -> Option<&str> { self.metadata.name.as_deref() }
    fn set_name(&mut self, name: String) { self.metadata.name = Some(name); }
}
```

### Align `k8s-openapi` with `cdk8s-core`

Your program and `cdk8s-core` must use the same minor version of
`k8s-openapi`: 0.29. Do not update `k8s-openapi` alone.

**Cargo accepts two versions.** Before 1.0, Cargo treats two minor versions,
such as 0.28 and 0.29, as incompatible, so it does not choose one for both. If
your program asks for one and `cdk8s-core` for the other, it selects the two
crates side by side, without an error of its own.

**Rust does not mix them.** The `ConfigMap` of one version and the `ConfigMap`
of the other have the same name but are two types. `cdk8s-core` implements
`Resource` for the types of its own version only, so `chart.add` refuses
yours. You see one of these errors:

- `None of the v1_* features are enabled on the k8s-openapi crate`, although
  you enabled one: it is on your version, and the one of `cdk8s-core` has none;
- the trait `cdk8s_core::Resource` is not implemented for `ConfigMap`, although
  it is a standard type.

**To check**, list the crates present in several versions. `k8s-openapi` must
not be among them:

<!-- check: skip -->

```sh
cargo tree --duplicates
```

**To fix it**, ask for the version of `cdk8s-core` in every crate of yours
that uses `k8s-openapi`, the ones that hold generated code included. Only the
final program selects a Kubernetes version:

<!-- check: skip -->

```toml
k8s-openapi = { version = "0.29", features = ["latest"] }
```

To move to a newer `k8s-openapi`, wait for a `cdk8s-core` that depends on it:
that is always a new minor version of `cdk8s-core`. Then update both together.

## Summary

| Concept | Steps |
|---|---|
| Adding objects, generated and fixed names | 3 to 6 |
| The namespace of a reference (`ObjectRef::namespace`) | 6, 17, 18 |
| Construct names (`Scope::name`, `Scope::name_for`) | 10 |
| Typed objects (`get`, `get_mut`, `iter_mut`) | 5, 9, 12 |
| Constructs, dependencies, collected errors | 7, 10, 11 |
| Writing to `dist/`, safely | 8 |
| `patch` and its guard rails | 13 |
| CRD generator | 14, 15 |
| Required fields cannot be forgotten, builders | 15, 16 |
| Importing YAML as typed objects (`Include`, `Kinds`) | 17 |
| Rendering a local Helm chart (`Helm`, `HelmChart`) | 18, 20 |
| Hook and test policies | 18, 19 |
| CRDs by origin | 21 |
| Pinning a vendored chart | 22 |
| Safe errors, sensitive diagnostics on request | 23 |
| Leaving out a rendered object by its identity (`exclude`, `exclude_in`) | 24 |
| Layouts, built-in and custom (`Layout`, `App::custom_layout`) | 7, 8, 25 |
| Rules over every object of the app (`App::transform`) | 26 |
