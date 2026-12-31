# cdk8s-rs — Architecture proposal

Status: prototype · Last reviewed: 2026-12-22

cdk8s-rs is a Rust-native framework for defining Kubernetes applications in
code and synthesizing them into plain, deterministic YAML. It is inspired by
[cdk8s](https://github.com/cdk8s-team/cdk8s) but is **not** a port or a
binding: there is no Node.js, npm, jsii or TypeScript runtime anywhere in the
toolchain.

---

## 0. Research summary

### 0.1 How cdk8s works

| Concept | cdk8s (TypeScript) |
|---|---|
| Construct tree | Built on the generic `constructs` library shared with AWS CDK. Every node has a scope (parent), an `id`, a path (`chart/web/deployment`), children, dependencies and validations. The tree is mutable and shared; any node can reach any other. |
| `App` | Root of the tree. `synth()` walks every chart and writes YAML into `outdir` (default `dist/`). Output modes: file per chart (default), file per resource, single file, folder per chart. |
| `Chart` | A scope that owns API objects. Props: `namespace`, `labels`, `disableResourceNameHashes`. Chart labels are merged into every object; the namespace is applied to objects. |
| `ApiObject` (L0) | Untyped object: `apiVersion`, `kind`, `metadata`, and free-form props. Supports JSON patches (`addJsonPatch`) as an escape hatch. `toJson()` resolves lazy values, merges metadata, sorts keys and removes `undefined`. |
| Imported types (L1) | `cdk8s import` downloads the Kubernetes OpenAPI document for a given version, or reads CRD YAML. It generates one class per kind (`KubeDeployment`, …) using `json2jsii`, then `jsii-srcmak` for other languages. Generated code is checked into `imports/`. |
| cdk8s-plus (L2) | Hand-written, intent-based constructs (`Deployment.exposeViaService()`, …) per Kubernetes minor version. |
| Names | If `metadata.name` is not set, a name is derived from the construct path plus a short hash (`chart-web-deployment-c8f3a1b2`). |
| Dependencies | `a.node.addDependency(b)`. At synthesis, objects inside a chart are sorted topologically. Chart-level dependencies order the chart files (numeric prefix). |
| Validation | `node.addValidation()` plus pluggable policy validation in the CLI. |
| Other | `Include` (import existing YAML), `Helm` (shells out to `helm template`), lazy values / resolvers. |

The reason for a native rewrite rather than bindings is jsii. Every non-TS
language calls into a Node.js process at runtime, so a Python, Go or Java
cdk8s app needs Node.js. jsii also limits the type system to the lowest
common denominator: no sum types, no generics, no ownership semantics.

### 0.2 Rust ecosystem

| Crate | Version (Dec 2026) | Role | Verdict |
|---|---|---|---|
| `k8s-openapi` | 0.29 (k8s 1.33–1.37 via features) | Generated, serde-ready types for every built-in kind. Serializes `apiVersion`/`kind` automatically. ~100M downloads. | **Reuse** for built-in kinds. |
| `kube` / `kube-core` | 5.3 | Client, runtime, `#[derive(CustomResource)]` (Rust type → CRD, the opposite direction to what we need). | **Not needed.** Synthesis must not touch a cluster. Interop is possible later. |
| `kopium` | 0.24 | CRD YAML → Rust (kube-rs org). Mature heuristics. | **Studied, not used.** Output targets kube's derive macro. The library depends on kube 4 / k8s-openapi 0.28 (a version behind), tokio and deprecated `serde_yaml`. It does not preserve validation constraints. |
| `typify` | 0.11 | JSON Schema → Rust (Oxide). | **Not used.** Generic JSON Schema with no knowledge of `x-kubernetes-*`. Heavy dependencies. |
| `serde_yaml` | 0.9.34+deprecated | YAML | **Rejected:** deprecated since 2024. |
| `serde_yml` | 0.0.13 | YAML | **Rejected:** unsound and archived (RUSTSEC-2025-0068). |
| `serde-saphyr` | 3.1 | Pure-Rust YAML serde | **Use.** Actively maintained. Quotes YAML-1.1-ambiguous scalars correctly (`"y"`, `"on"`, `"1.20"`, `"null"`). Uses block literals for multi-line strings. Verified in a probe before choosing. |
| `serde_json` | 1.0 | In-memory object model | **Use.** |
| `quote` + `prettyplease` | 1.0 / 0.3 | Code generation | **Use** in the generator only. Both use syn 3, the same as `serde_derive`, so there is no duplicate syn. |
| `heck` | 0.5 | Case conversion | **Use** in the generator only. |
| `thiserror` | 2.0 | Error types | **Use.** |

### 0.3 What we reuse and what we build

| Reuse | Build from scratch |
|---|---|
| Built-in Kubernetes types (`k8s-openapi`) | Construct tree, App/Chart/Scope (small, Rust-shaped, not the `constructs` library) |
| YAML emission (`serde-saphyr`) | Deterministic synthesis pipeline (canonical ordering, metadata merge, naming, topo sort, output layouts) |
| JSON model (`serde_json`) | CRD → Rust generator (`cdk8s-crdgen`), targeting our own traits and emitting validation |
| `ObjectMeta`, `IntOrString` (from `k8s-openapi`) | Validation trait and diagnostics |

---

## 1. Architecture overview

```
        user crates (e.g. examples/shop + examples/shop-crds)
 ┌──────────────────────────────────────────────────────────────┐
 │  fn main() { app().synth() }                                  │
 │                                                              │
 │  WebService (impl Construct)    shop-crds (generated crate)   │
 │        │                              │                       │
 └────────┼──────────────────────────────┼───────────────────────┘
          │ uses                          │ impl Resource + Validate
 ┌────────▼──────────────────────────────▼───────────────────────┐
 │ cdk8s-core                                                    │
 │  Resource / Validate traits   ← blanket impl for k8s-openapi  │
 │  App ─ Chart ─ Scope ─ Construct                              │
 │  typed entries (dyn ErasedResource) + ObjectRef<R> handles    │
 │  synth: validate → JSON → patches → metadata → transforms     │
 │         → metadata checks → sort → YAML                       │
 └───────────────────────────────────────────────────────────────┘
          ▲ generates code against
 ┌────────┴──────────────┐        ┌───────────────────────────┐
 │ cdk8s-crdgen (lib+CLI)│ reads  │ vendored CRD YAML         │
 │  CRD → IR → Rust      │◄───────│ crds/cert-manager…yaml    │
 └───────────────────────┘        └───────────────────────────┘
```

### Synthesis pipeline

1. **Registration** (`scope.add(id, typed_resource)`):
   1. If `Resource::name()` is empty, the name `Scope::name_for(id)` gives is generated and written back with `Resource::set_name`.
   2. The name is fixed from now on: it is the object's identity, and `ObjectRef::name()` returns it.
   3. The object's effective namespace is captured: its own, else the chart's at that time for a namespaced kind. `ObjectRef::namespace()` returns it (see [The namespace of a reference](#the-namespace-of-a-reference)).
   4. The value is stored with its Rust type (`Box<dyn ErasedResource>`), and a typed `ObjectRef<R>` is returned.

   Until synthesis, objects can be read and changed with their types
   (`get`, `get_mut`, `iter`, `iter_mut`, `refs`), and given untyped JSON
   `patch`es for fields their type does not model.

   Problems are recorded, not raised, so construction code stays free of
   `?`. Everything is reported together at synthesis.
2. **Rendering** (per chart, per object):
   1. Validate the final typed value with `Resource::validate`, and refuse its NaN and infinite numbers (see [Numbers](#numbers)).
   2. Serialize it to JSON, and stamp `apiVersion`/`kind` from the trait constants.
   3. Apply the object's patches, in order. Patched content is deliberately unchecked: it bypasses `Resource::validate`, which only sees the typed value.
   4. Enforce the framework's invariants, as synthesis problems, never panics: `apiVersion` and `kind` must still match the Rust type, `metadata` must be an object, and `metadata.name` must be the name fixed at registration. Changes are reported, not undone.
   5. Merge chart labels and annotations (the object's own values win).
   6. Check the namespace the object sets itself, then apply the chart namespace to *namespaced* kinds that set none (see [Valid namespaces](#valid-namespaces)). Setting a namespace on a cluster-scoped kind is an error.
   7. Run the app's transforms, in order (see [App-wide transforms](#app-wide-transforms)). Their identity (`apiVersion`, `kind`, `metadata.name`, `metadata.namespace`) cannot change.
   8. Validate names, label keys and label values.
   9. If a reference handed out the object's namespace, check that the namespace of its final identity is the one captured at registration.
3. **Ordering:** stable topological sort (Kahn's algorithm, ties broken by insertion order). Cycles are errors. Each chart is ordered before its objects are rendered, so they are rendered, and transformed, in this order.
4. **Global checks:** chart names are unique (checked before any chart is rendered), and no two objects share the same identity (group, kind, namespace, name) across the whole app (checked once every chart is rendered).
5. **Placement:** each object is given its file by the `Layout` enum, or by the application's `OutputLayout` (see [Custom layouts](#custom-layouts)).

   Steps 2 to 5 are `App::render()`, which also reports the problems recorded at registration. It returns every object in output order (charts in the order they were added, then each chart's order), with its final JSON, its chart and its file; or every problem at once, never a partial result. It writes nothing.
6. **Emission** (`App::synthesize()`, from what `render()` returned: nothing is rendered or placed a second time):
   1. Every value is serialized with keys sorted, whatever serde_json features other crates enable.
   2. The documents of each file are joined with `---`, in output order.
7. **Writing** (`App::synth()`): the files are written, and files that a previous run generated but this run did not are deleted. See [Output writer](#output-writer).

### Custom layouts

`App::custom_layout` takes an `OutputLayout`: the application chooses the path
of each object, one object per file, and `cdk8s-core` checks every path. The
core holds no project convention. A complete convention
(`<Kind>.<name>.k8s.yaml`, CRDs in `<app>-crds/`, the namespace added on
collision) takes a few lines of test code in `crates/cdk8s-core/tests/layout.rs`,
which shows the API is enough.

- **What the layout sees**: a `LayoutEntry`, the chart name and the object's
  final identity (`apiVersion`, group, version, kind, namespace after the
  chart default, name) and `is_custom_resource_definition()`, decided from
  the group and kind. Never the body: no YAML is parsed again, and no secret
  reaches the layout. The namespace is `None` both for a cluster-scoped
  object and for a namespaced object that neither it nor its chart puts in
  a namespace: the layout cannot tell them apart. After rendering,
  `App::render()` can: it gives each object with its file, and
  `ApiObject::namespaced()` its scope.
- **What it returns**: an `OutputPath`, given component by component
  (`OutputPath::file`, `OutputPath::in_dir`). It is not interpreted: a
  component holding `/` or `\`, `..`, a drive or an absolute path is refused,
  with the rule broken. `OutputPath::encode` gives the built-in layouts'
  encoding for text that may hold anything, and
  `LayoutEntry::resource_file_name` the file name of `FilePerResource`,
  computed by the same function, to keep it in directories of the layout's
  own.
- **Collisions**: objects given one path are offered `disambiguate`, once,
  each; a `None` or paths that still collide are refused, naming both objects.
  Then paths that differ only in case are refused. Objects that clash by
  identity are reported as such, once.
- **When**: all of it in `synthesize()`, with the other problems, so a refused
  layout never reaches the writer, which then applies its own rules unchanged.
- **Determinism**: the problems and the paths do not depend on the order of
  charts and objects, provided the layout is a function of its `LayoutEntry`
  (collision sets are ordered by construct path).

### Path collisions

`FilePerResource` and the custom layouts write one object per file, and share
one rule, `layout::place`: two objects given the same path are refused, before
anything is written. `render()`, `synthesize()` and `synth()` report the same
problem, which names the path and both objects, whatever the order they were
added in. `FilePerChart` and `SingleFile` put several objects in a file on
purpose, and are not concerned.

The path of `FilePerResource`, `<chart>/<kind>-<name>.yaml`, holds less than the
identity of an object (group, kind, namespace, name). Different objects of one
chart collide on:

| What is lost | Example | File |
|---|---|---|
| The boundary between kind and name | `Gateway` `class-x`, `GatewayClass` `x` | `gateway-class-x.yaml` |
| The API group | `Service` `web` of the core group and of `serving.knative.dev` | `service-web.yaml` |
| The namespace | `ConfigMap` `web` in `one` and in `two` | `config-map-web.yaml` |
| The case of the kind | `HTTPRoute` `web`, `HttpRoute` `web` | `http-route-web.yaml` |

They are refused rather than renamed. A more complete name for every object
would rename files that are already deployed, and one for the colliding objects
only would rename the file of an object when another is added. The message gives
the ways out: different charts, or a custom layout.

### App-wide transforms

`App::transform(name, closure)` edits the JSON of every object of the app,
at synthesis, whatever its Rust type, version or origin (written in Rust,
imported with `Include`, rendered by `HelmChart`). It is for rules that a
typed `iter_mut::<R>()` would need one Rust type per kind and version for:
pinning every image, annotating every object of a group and kind. The core
holds no such rule: the closures are the application's.

- **What a transform sees**: an `ApiObject`, as it will be written: after the
  object's patches and the chart's labels, annotations and namespace. It
  selects objects itself (`group()`, `kind()`,
  `is_custom_resource_definition()`, the rule `LayoutEntry` uses). Objects a
  Helm chart left out (exclusions, policies) were never registered, and are
  never seen.
- **Order**: each object goes through the transforms in the order they were
  added. Objects are visited chart by chart, in the order the charts were
  added, then in output order (dependencies, then insertion).
- **Identity**: `apiVersion` (the exact value), `kind`, `metadata.name` and
  `metadata.namespace` (presence and exact value) are recorded before the
  first transform and compared after each one, and `metadata` must remain an
  object. A change is a problem that names the transform and the field, never
  the new value. There is no way to rename: an object is renamed where it is
  made (its `add`, its `HelmChart` namespace, or `HelmChart::exclude` and an
  object of one's own).
- **Patches keep their contract**: after a patch, `apiVersion`, `kind` and
  `metadata.name` are compared with the registration, and the namespace stays
  the object's own to set. The two checks share the comparison
  (`object::drift`), not their rules.
- **Checks**: `Resource::validate` is not run again, as for patches; names,
  labels and annotations are checked on the transformed object.
- **Errors**: a closure returns `Result<(), String>`. An `Err`, or a changed
  identity, is a problem with the object's path and the transform's name, and
  stops the chain for that object only: the other objects go through every
  transform, so that every problem is reported at once. The message is
  written on one line: its control characters and the Unicode line and
  paragraph separators are escaped (`\n`, `\u{1b}`), so that it cannot
  start a line of its own in the report, and so is a backslash (`\\`), so
  that `\n` in a report always means an escaped line break. A name that is empty
  or used twice is a problem too, and then no transform runs. A panic is not
  caught.
- **No partial output**: all of it happens in `synthesize()`, so a failure
  never reaches the writer, and a panic happens before it.
- **Determinism**: the core fixes the order of the transforms and of the
  objects. The output is deterministic as long as the closures are (no
  clock, no shared state that depends on earlier runs).
- **`Debug`** of `App` shows the transforms' names, never a closure or what
  it captured.

### Valid namespaces

A namespace must be a DNS label: `[a-z0-9]([-a-z0-9]*[a-z0-9])?`, 63
characters at most, so without a dot. It is the rule of Kubernetes
(`ValidateNamespaceName`); on 14 names, it gave the same answers as an API
server 1.35.0. One function, `names::namespace_problem`, applies it to:

| Namespace | Checked | An invalid one |
|---|---|---|
| `Chart::namespace` | at rendering | one problem of the chart |
| an object's own (its type, `get_mut`, a patch) | at rendering, after the patches and before the chart's is applied | one problem of the object, which shows no value |
| a document's own, in an import | at the import | one problem; the document is not added |
| `Include::namespace` | at the import, in both modes | one problem of the import |

`cdk8s-helm` checks the release namespace with its own copy of the rule,
before Helm runs.

- **`""` is refused**, everywhere. Kubernetes reads it as no namespace: the
  object would not get its chart's, and kubectl would put it in the namespace
  of its context, without an error. An object that must not get its chart's
  namespace belongs in a chart without one.
- **`null` is no namespace** in an object: the chart's applies. In the
  documents of an import, it is refused, like any value that is not a string.
- **`Include::namespace` without `all_or_nothing`:** the objects are added
  with the chart's namespace instead of the invalid one. Synthesis fails
  anyway, but code that looks them up still finds them, and they do not
  repeat the problem.
- **One cause, one problem.** An invalid namespace is not also reported as
  changed after a reference read it. A chart's invalid namespace, which an
  import writes into its objects, is the chart's problem only.
- **A layout may see an invalid namespace**, since it also runs when synthesis
  is about to fail: its path can then be a second problem.

Not checked: a namespace named in another field (`subjects`, `backendRefs`),
and the name of a `Namespace` object.

### The namespace of a reference

`ObjectRef::namespace()` gives the namespace an object has in the output, so
that a construct can copy it into another object (a route's `backendRefs`, a
binding's `subjects`) the way it copies `ObjectRef::name()`.

- **Captured at registration.** `add` computes it with the rules synthesis
  applies: the object's own namespace, else the chart's at that time for a
  namespaced kind, else none. `""`, which synthesis refuses, counts as none.
  A cluster-scoped object has none, unless it sets one, which synthesis
  reports anyway.
- **One value per object.** The value and a read marker are shared by every
  reference to the object: the one `add` returns, its clones, and those
  `iter`, `iter_mut`, `refs` and `Objects` give.
- **Checked once read.** A namespace can still change after `add`: the
  chart's set later, `get_mut`, a patch. If any reference has handed out the
  value, synthesis compares it with the namespace of the object's final
  identity (after patches, the chart's default and the transforms, as the
  identity check computes it) and fails with a problem at the object's path,
  which shows no namespace, if they differ or if `metadata.namespace` is
  `null`. An object whose namespace is never read is not checked: every
  sequence allowed before still is. A read after a synthesis is checked by
  the next one.
- **Imported and Helm objects.** The import writes the namespace into each
  namespaced document that has none (the `Include` namespace, else the
  chart's), so the value is the document's after the import. For a Helm
  chart, the release namespace is only that default: a namespace a template
  writes is kept, and its reference gives it.
- **Mixed namespaces stay allowed.** A chart's namespace set after an import
  leaves the imported objects in the old one; their references agree with
  the output.

### Determinism guarantees

- No timestamps, random values or hash maps in the output path. All metadata maps are `BTreeMap`, and key order is canonicalised at emission.
- Generated names come from construct paths (`Scope::name_for`). The hash suffix (only used when truncating to 63 characters) is FNV-1a, which is stable across Rust versions. `std`'s `DefaultHasher` is explicitly not stable. Distinct paths can give one name (`a-b/c` and `a/b-c`, `Web` and `web`): the identity check reports such a clash between two objects of one kind in one namespace.
- Object order is insertion order plus explicit dependencies.
- Golden-file tests in the example lock the exact bytes.
- No network or cluster access. CRDs are vendored files, and generated code is committed.
- Helm charts are rendered twice, in UTC then in Pacific/Kiritimati (UTC+14), and a chart whose two outputs differ fails the build (`ErrorKind::NotDeterministic`), unless `HelmChart::skip_determinism_check(reason)` turns the check off for it. The first render has `TZ=UTC`; for the second, `TZ` is the path of a time zone file written in Helm's private directory, so the check does not depend on the system's time zone files. This detects a chart that varies, it does not prove that one never will: a time to the second, a date to the day, a `lookup` branch or a repeated random draw can pass (§6, risk 14). The rustdoc of `cdk8s-helm` gives the details.

### YAML output

What synthesis writes is the JSON of the object, as one YAML document with
sorted keys. The values are the contract. The style below is the current one; it
depends on the versions of cdk8s-rs and of its dependencies.

**Styles.**

- A long string stays on one line: it is never folded (`>`).
- A string of several lines is a literal block (`|`), with an indentation
  indicator (`|2`) when its first line that is not empty starts with a space or
  a tab.
- When the string itself begins with a tab, it is in double quotes instead. The
  block would be valid YAML, but Kustomize can fail on it: it writes the block
  again without the indicator and cannot read the result (seen with
  `kubectl kustomize`, Kustomize 5.8.1).
- A string that YAML 1.1 or 1.2 would read as something else (`"y"`, `"0777"`,
  `"1e3"`, `"null"`) is quoted. So is one with characters that must be escaped,
  such as `\r`.

**Numbers.** A 64-bit integer or float that serde_json holds is written without
loss; the next section gives the cases where serde_json has already changed it,
and those that are refused. One limit is further down the line: for an object
without a Go type, such as a custom resource, the JSON decoder of apimachinery
(measured on v0.35.0) reads an integer from 2⁶³ to 2⁶⁴−1 as a float, and rounds
it. The YAML holds the exact integer; cdk8s-rs does not change it, and does not
refuse it. Write such a value as a string if the resource allows it.

**Updates of dependencies.** The golden files and the `Cargo.lock` of this
repository protect this repository only. An app that depends on cdk8s-rs
resolves its own versions, and a new version of `serde-saphyr` can change how a
value is written without changing the value: some of its past minor versions
did. An app that wants the same bytes from one build to the next should commit
its own `Cargo.lock`, and review the diff of its manifests when it updates it.

**What was checked.** Tests read back a list of difficult strings through
`Manifests::parse`, and run the core with serde_json's `preserve_order` and
`arbitrary_precision`. This covers the listed cases, not every string nor every
YAML reader. Known exceptions, left as they are: Kustomize refuses or changes
some control characters (U+007F to U+009F, U+FFFE, U+FFFF), even quoted.

### Numbers

A number is written as the `u64`, `i64` or `f64` that serde_json holds. Any
crate of the user's build can enable serde_json's `arbitrary_precision`, which
changes how serde_json holds numbers. Most numbers are written the same in both
builds: integers within 64 bits, and every finite `f64` of a Rust type,
`-0.0` included. These differences were found:

| Input | Without `arbitrary_precision` | With it |
|---|---|---|
| Integer beyond 64 bits, in JSON text | Rounded to an `f64` by serde_json when it reads it | Refused at synthesis |
| `f32` whose shortest decimal is not exact, such as `0.1` | Widened exactly: `0.10000000149011612` | Shortest decimal: `0.1` |
| `-0`, in JSON text | `-0.0` | `0` |
| Decimal in JSON text | serde_json may read a neighbour of the nearest `f64` | Nearest `f64` |

- **`f32`:** serde_json converts it before the YAML serializer runs, which can
  no longer tell it from an `f64`. Neither form is wrong: both read back as the
  same `f32`. Read as 64-bit floats, they differ by at most 6 × 10⁻⁸ of the
  value, and by more only for subnormal `f32` values (below about 1.2 × 10⁻³⁸).
  `Include` checks that a number comes back unchanged, so for a type with an
  `f32` field, the spelling it accepts follows the same rule. No k8s-openapi
  kind and no type generated by `cdk8s-crdgen` has an `f32` field; types
  written by hand should use `f64`.
- **`-0`:** both forms are zero; only the sign is lost. This concerns the text
  `-0` that an app reads as JSON, not a Rust `-0.0`.
- **Decimals in JSON text:** the difference is in the last binary digit. It was
  seen on random values over the whole range of `f64`, never on 100,000
  decimals from 0 to 100 with three digits after the point.

Widening each `f32` ourselves was tried and not kept: it needs a wrapper around
the serialization of every object, for a type that no provided kind uses.

**NaN and the infinities** do not exist in JSON, and serde_json writes `null`
for them without an error. In a manifest that `null` can remove a limit or
bring a default back; in the values of a Helm chart it removes the chart's own
value. Both are refused:

- At synthesis, each such field of a typed object is one problem, such as
  `c/crd: spec.limit: must be a finite number: …`.
- In a `HelmChart`, the values are checked before Helm starts, and one error
  (`ErrorKind::Values`) gives every path.

A message shows paths, never values. A map key is part of the path, in quotes
and escaped unless it is a plain identifier: `ratios["a/b"]`. A number, a
boolean or a unit variant used as a key is shown as serde_json writes it, so
the key `0` (`["0"]`) is not the first item of a list (`[0]`).

The check runs on the typed value, before its conversion to a
`serde_json::Value`, and is a serde `Serializer` that writes nothing
(`src/finite.rs`). It follows a value as serde_json does, for any `Serialize`,
and its tests compare the two. Its limits:

- **A number that is already `null`** cannot be told from a meant one, and is
  accepted: a NaN put in a `Value` (`json!(ratio)`, `Value::from(ratio)`) by an
  untyped object, a field of type `Value`, a patch, a transform, or a
  `Serialize` that goes through a `Value`.
- **A patch does not repair** the typed object: a NaN is refused even if a
  patch replaces the field, as for `Resource::validate`.
- **A key written twice**, which `#[serde(flatten)]` allows: a NaN is refused
  even if the last occurrence, the one that is kept, is finite.
- **`Serialize` runs once more**, for the check. One that gives something else
  the second time is not supported.

### What messages may show

A manifest or a value may hold a secret, and an error often ends in the log of
a CI. The `Display` and the `Debug` of the core's and of `cdk8s-helm`'s errors
follow one rule:

- they may show paths, keys, identities (`apiVersion`, `kind`, name,
  namespace), types, positions and counts;
- they never show the value of any other field, nor the text of a document. A
  value of the wrong type is given by its type: `metadata must be a JSON object,
  got a sequence`. It is left out rather than cut: a short secret would fit in
  what is kept.

A key or a name is shown as it is: a secret does not belong there.

A few messages quote a little more, because the fix needs it: the boolean that
Kubernetes reads in an unquoted scalar (`on`), what the files of a Helm chart
declare (a version, an unknown `helm.sh/hook` event, read before Helm gets the
values), an argument of the Helm command that is not valid, never the values,
and a malformed line of the writer's index.

The error of a type's own `Serialize` may quote a value, and is replaced by a
fixed sentence. Two messages of serde_json that hold no value, `key must be a
string` and `number out of range`, are recognized by equality.

**Messages the user writes are shown as they are**: those of `Scope::report`, of
`Resource::validate` and `Validate`, and the errors of transforms. Their author
answers for what they hold.

The rule covers what is shown, not the wording, which may change. It extends to
`Debug`: that of `Chart`, and so of `App`, shows the keys of the labels and
annotations, not their values. The `Debug` of a typed object is its type's
([Manifest import](#manifest-import)).

`cdk8s-crdgen` reads CRDs, usually public. The errors of a batch quote no value.
Those of `generate()`, and of the command line without `--out-dir`, may cite the
value that a CRD must fix, and never show the lines of the file.

### Manifest import

The `include` feature of `cdk8s-core` turns a YAML stream into typed
objects of a chart. It knows nothing of where the YAML comes from: a
vendored manifest, or the output of a tool such as Helm, rendered by another
crate.

```rust
let kinds = Kinds::kubernetes()            // feature k8s-openapi: every built-in kind
    .with::<ServiceMonitor>();             // a generated type, or untyped_resource!
let objects = chart.construct("vendor", Include::new(yaml, kinds).namespace("monitoring"));
let operator = objects.get::<Deployment>("prometheus-operator")?;   // ObjectRef<Deployment>
chart.get_mut(&operator).spec.replicas = Some(2);
```

**No dynamic objects.** Every document becomes the Rust type registered for
its `(apiVersion, kind)` in `Kinds`, and goes through `Scope::add`. From then
on it is an ordinary object: `get_mut`, `patch`, `depends_on` and `iter_mut`
work on it, and synthesis applies the usual checks. A kind without a full
Rust type is declared at compile time with `untyped_resource!`: fixed
`apiVersion`, `kind` and scope, and a JSON body kept as read. A kind that is
not registered is a problem; registering two types for one kind is a problem
unless `Kinds::replace` chooses one.

`Kinds::new()` and `with` need nothing but the `include` feature: a chart
that imports only custom resources, or its own types, does not depend on
k8s-openapi. `Kinds::kubernetes()` exists only with the `k8s-openapi`
feature too. It registers the built-in kinds of the k8s-openapi version the
binary selects, with `CustomResourceDefinition` untyped by default so that
its schema keeps its exact numbers. The list depends on two things:

- the k8s-openapi release: `scripts/gen-kinds.py` generates it from the
  k8s-openapi of `Cargo.lock`, and is pinned to 0.29.0 (Kubernetes 1.33 to
  1.37). It refuses any other release, so moving k8s-openapi means
  reviewing it, updating the pin and regenerating. CI runs
  `python3 scripts/gen-kinds.py --check`, which fails when the file differs
  from what the generator writes. A kind the list lacks is reported as
  unregistered, never guessed;
- the Kubernetes version feature the final binary enables on k8s-openapi
  (`v1_33` … `v1_37`, or `latest`): a kind that only some versions have is
  behind k8s-openapi's `k8s_if_*` macros, so the list has 88 to 100 kinds.

**Reading YAML as Kubernetes does.** kubectl and Helm read manifests with
`sigs.k8s.io/yaml`, which is YAML 1.1. Every stream is read twice: by
serde-saphyr with YAML 1.1 octals, and by a composer on the same parser's
events that applies the scalar rules of `yaml.v2` and the key conversion of
`sigs.k8s.io/yaml`. Integral floats below 2⁶³ become integers, as in
Kubernetes. Duplicate keys are found on the JSON key, after the conversion
Kubernetes applies, so two keys written differently cannot lose a value.
Any remaining difference is a problem, never a guess:

| Input | Kubernetes reads | Here |
|---|---|---|
| `0400`, `1.0`, `yes` | 256, 1, `true` | the same |
| `on:`, `y:` as unquoted keys | `"true"` | problem: quote the key |
| `8080:`, `1.5:` as unquoted keys | `"8080"`, `"1.5"` | the same |
| `08`, `1_000.5`, `TrUe` | 8, 1000.5, `"TrUe"` | problem: YAML 1.2 reads them differently |
| an integer beyond 64 bits | a rounded float | problem |
| `8080:` and `"8080":`, `0x1F90:` and `8080:`, `yes:` and `true:` | one key, one of the values, silently | problem: duplicate key |
| `1e6:` as an unquoted key | `"1e+06"` | problem: quote the key |
| an unquoted key beyond 2⁶³ | an error | problem |
| a merge key `<<`, an explicit tag other than `!!str` | its own rules | problem |

The tests compare both readings with the output of `sigs.k8s.io/yaml` v1.6.0
on 190 cases and on rendered charts
(`crates/cdk8s-core/tests/fixtures/yaml-compat`). Problems give lines and
paths, never values, which may be secrets; YAML errors do not quote the
source.

**Round trip.** Each object is deserialized into its type, serialized again
and compared with what was read, nulls removed on both sides. Two
differences are accepted, and only these:
- an integer that comes back as a float of equal value at `minimum`,
  `maximum` or `multipleOf` of a `CustomResourceDefinition` schema node
  (these fields are `float64` in Kubernetes);
- a number that comes back as the exact string `Quantity` makes of it, when
  that string is a valid quantity (`cpu: 1` and `cpu: "1"` are the same
  quantity).

Anything else, such as a field the type does not know, is a problem that
names the object, the path and the Rust type: the object is not added.

**Placement in the tree.** Objects are added in the stream's order. A
namespaced object without a namespace gets the `Include` namespace, or the
chart's (read with `Scope::namespace` when the construct is built), written
into it: its reference's `namespace()` gives it. Ids are
`<kind>-<name>` for objects in that namespace or cluster-scoped, and
`<kind>-<namespace>-<name>` otherwise. Names come from the documents:
`generateName` without a name, `kind: List` and documents that are not
mappings are problems.

**Lookups.** `Objects::get::<R>(name)` is an error when several namespaces
hold that name (`LookupError::Ambiguous`, which lists them);
`get_in::<R>(namespace, name)` is never ambiguous.

**Choosing documents first.** `Manifests::parse(yaml)` reads a stream with
the same rules, without adding anything. Each `Document` gives its line and
identity (`api_version`, `kind`, `namespace`, `name`, `annotation(key)`);
`Manifests::retain` leaves some out, and `Include::from_manifests` adds the
others. `Manifests::iter_mut` and `Document::remove_annotation` edit them
first. Their contents are reachable only through
`Document::body_sensitive()`, named so that each use shows.
`Document::identity(namespaced, default)` gives the `Identity` (group,
kind, namespace, name) a document would have once imported, with the
namespace rule of the import: code that chooses documents identifies them
as the import does. Nothing here knows Helm: `cdk8s-helm` uses it to apply
its hook and CRD policies and its exclusions before the import.

**All or nothing.** `Include::all_or_nothing()` first reads every document
as its type and checks it:
- the round trip;
- its id, against the other documents and the scope;
- its identity (group, kind, namespace, name, as synthesis computes it,
  with one shared function), against the other documents and the objects
  already in the chart.

The ids are checked with the same function `Scope::add` uses to register
them. Names and namespaces are checked too, since an id is made of them:
- an imported name must have 1 to 253 characters, our limit, which
  synthesis applies too;
- our import rules also refuse a name with `/` or `%`, and the names `.`
  and `..`;
- a namespace, whether a document's own or the one given to
  `Include::namespace`, must be a DNS label (see
  [Valid namespaces](#valid-namespaces)).

These are the import's rules, not Kubernetes' validation of names. The
rules of each kind (a DNS subdomain for most) are not checked, and remain
the API server's. Synthesis keeps its own, looser name rule for
hand-written objects: the writer encodes such names safely.

If any problem is found, every problem is reported, nothing is added, and
`Objects::refused()` is true: the chart is as it was, its problems aside.
Synthesis still checks identities across charts and after patches.

**Sensitive data.** Manifests may hold secrets, so nothing in the import
shows their contents:
- problems are fixed sentences over identities, paths, lines and counts.
  serde's and the YAML readers' own messages, which quote the value they
  refuse, are never shown, and no message is a filtered excerpt of one. A
  document is deserialized into its type through the import's own
  deserializer, whose structured error keeps the JSON path, the kind of
  value found and the name of a missing field (a `&'static str` of the
  type), never a value;
- other document text never reaches a problem raw:
  - an invalid label's value is not shown, only its key;
  - an explicit YAML tag is named only when it belongs to the YAML type
    repository (`!!binary`…), otherwise it is "a local tag";
  - a kind or apiVersion not validated yet is shown as it is only when it
    holds the characters identities use, and quoted and escaped otherwise;
  - an imported name with a control character is refused.

  So a document cannot forge a line of the problem list;
- `Debug` never shows a body. `Include` shows its size in bytes and lines,
  or its documents' identities. `Manifests` and `Document` show identities
  and lines. The types of `untyped_resource!` and `ApiObject` show their
  identity and their number of top-level keys. `Manifest` shows its path,
  size and number of documents;
- two things are out of reach and stay so. The `Debug` of a typed object is
  its type's: a k8s-openapi `Secret` prints its data, whether it was
  imported or written by hand. The written manifests are the product: a
  Secret in the app is in the output directory.

### Output writer

`synth()` usually writes into a directory that a GitOps tool deploys, and
deleting a file there deletes the resources from the cluster. The writer is
therefore designed around one rule: **it only changes what it can prove it
wrote, and it changes all of it or none of it.**

**Threat model.** The output directory and its index are content of the
repository: in CI on a pull request, an attacker controls them, including
symbolic links (git stores them), and the directories of the output path that
live in the repository. The app code is trusted. On Unix, a process that
replaces a directory by a link *while* `synth()` runs cannot redirect it
either (see "Links and races"). A concurrent process that edits file
*contents* during `synth()` is out of scope: it has the same rights as the
writer.

**File names.** In the built-in layouts, a path component never comes
verbatim from an object name. `<kind>-<name>` and `<chart>` keep `[a-z0-9.-]`,
and every other byte is percent-encoded, as is a leading `.`. A ConfigMap named `../x` is written to
`config-map-..%2Fx.yaml`, and a ClusterRole named `system:Admin` to
`cluster-role-system%3A%41dmin.yaml`. The result is therefore always one
component, never `..` and never hidden, so it cannot clash with the index or a
temporary file. The encoding is reversible, so distinct names stay distinct.
It is also lowercase apart from hex digits, so two names that differ only in
case cannot collide on a case-insensitive file system (macOS, Windows). A
component longer than 244 bytes (255, the usual limit, minus the temporary
file's additions) is truncated and suffixed with a stable hash.

Every generated path matches one rule: `<file>.yaml` or `<dir>/<file>.yaml`,
each component made of `[A-Za-z0-9._-]` and `%XX`, not starting with `.`, at
most 244 bytes. One function holds it (`output::rel_problem`); it checks the
paths a custom layout gives, the manifests the writer is given, and every
line of the index. Uppercase letters and `_` are allowed for custom layouts
(a project can name its files `ClusterRole.system….k8s.yaml`);
the built-in layouts never produce them.

**Case.** Since names may now differ only in case, the guarantee that they
never collide on a case-insensitive file system is kept by refusal instead of
by encoding: synthesis refuses two paths of one run that differ only in case,
files or directories (`a/Web.yaml` and `a/web.yaml`, or `Shop/` and `shop/`),
and the writer refuses them again, plus a new path that differs only in case
from a file it wrote before and that is still there. On such a file system,
writing the new file would replace the old one and deleting the stale one would
delete the new one. Deleting the old file by hand lifts the refusal.

**Index.** `.generated-files` lists what the writer owns:

```
# cdk8s-rs generated files, format 1. Do not edit: synth() uses it to tell its files from yours.
3b0c…5f1e  shop/deployment-web.yaml
```

Each line is a SHA-256 of the content the writer last wrote, and a path that
follows the rule above (or, in a transaction index, `*` and the temporary
file of such a path). Any line that does not parse, or names a path the writer
cannot generate (`.git/config`, `src/main.rs`, `a/b/c.yaml`, `notes.txt`…),
makes the whole run fail: the writer never guesses. An index written by an
older version, which has no hashes, is refused with instructions.

**Trust model of the index.** The index is not authenticated. It protects
against *accidents*: a file edited by hand, a file added by hand, a stale entry,
a truncated or corrupted index. It does not protect against a *forged* index.
Whoever can write `.generated-files` can add a well-formed line with the hash
of an existing file and make the writer treat that file as its own, and
delete it once it is stale. The path rule bounds the damage: only names a
layout could produce, inside the output directory and never through a link,
can be claimed. A file such as `dist/kustomization.yaml` is a name
`Layout::FilePerChart` could produce, so it can be claimed that way; since
custom layouts, so can `dist/Chart.yaml` or `dist/charts/Values_x.yaml`
(uppercase letters, `_`). `a/b/c.yaml`, `notes.txt` or a hidden file still
cannot. Changes to
`.generated-files` in a pull request deserve the same review as the manifests
themselves. Signing the index was not done: the key would have to live where CI
runs the pull request.

**What the writer may touch.** Before writing anything, it plans every change
from the index and the directory as it finds them. The plan fails, and the
directory is left untouched, on any of these problems:

| Situation | Decision |
|---|---|
| Any component of the output directory's path, or below it, is a symbolic link | refused, never followed |
| A path component that should be a directory is a file, or the reverse | refused |
| A file to write exists and is not in the index | adopted if its content is already the new one, refused otherwise |
| A file to write or delete is in the index but its content no longer matches the hash (edited by hand) | refused: restore it or delete it |
| A file the writer must write through (a temporary file) exists and is not its own | refused |
| A file to delete is missing | forgotten |
| Any other file not listed in the index | never overwritten, never deleted |

All problems are reported at once, sorted by path, so two runs on the same
input fail with the same message.

**Links and races.** The plan's checks alone would leave a window: a directory
checked during planning could be replaced by a link before the writer uses
it. The writer therefore does not rely on them.

- On **Unix** (Linux, macOS, the BSDs), the output directory is opened once,
  one component at a time from `/` or the current directory, each with
  `O_NOFOLLOW | O_DIRECTORY`, so a link anywhere in its path is refused. That
  descriptor is kept for the whole run. Every operation then starts from it and
  opens each directory below with `O_NOFOLLOW` again: `openat` with
  `O_NOFOLLOW` and `O_EXCL` to create files, `renameat`, `unlinkat` and
  `mkdirat` on directory descriptors. A directory replaced by a link at any
  moment makes the next operation fail, and the error triggers the rollback; it
  is never followed. A rename or deletion acts on the directory entry itself,
  so a file replaced by a link is replaced or removed as a link, inside the
  output directory. If the output directory itself is moved during the run,
  the writer keeps writing into it, at its new place. This uses `rustix`,
  which wraps these system calls without `unsafe` code in this crate.
- On **other platforms** (Windows), the standard library offers no directory
  descriptors. The writer checks every component with `symlink_metadata`
  immediately before each operation. That narrows the window but does not close
  it: a process that swaps a directory for a link (a junction on Windows)
  between the check and the operation can redirect it. It also does not flush
  directories, which Windows does not support. The CI runs the writer's
  tests on Windows, except those of links and permissions, which are written
  for Unix.

Refusing links in the output directory's *parents* has a cost. A path that
goes through a system link, such as macOS's `/tmp` → `/private/tmp`, is
refused. Pass the resolved path (`std::fs::canonicalize`) when that link is
intended.

**Per-file atomicity is not generation atomicity.** Each file is written to a
temporary file in the same directory (`.<name>.cdk8s-tmp`), flushed to disk,
then renamed over the target. A reader therefore sees either the old content
or the new content, never a truncated file. That says nothing about the
*set* of files: during a run, `shop/a.yaml` can be new while `shop/b.yaml` is
still old. Swapping the whole directory at once is not possible here. A
`rename` cannot atomically replace a non-empty directory. A symlink swap would
put a link into git. Both would also take the user's own files in the
directory with them. The writer therefore gives weaker guarantees, which
depend on the kind of failure.

The transaction index makes them possible. Before its first change, the writer
replaces the index, atomically and durably, with a *transaction index*. It
lists the old files, both hashes of every file about to change, and every
temporary file the run or its rollback may create (with `*` instead of a
hash). From then on, every file the writer may have left on disk is
recognised by the index on disk, whatever happens. The final index replaces it
only at the very end.

- **Errors** (invalid app, refused plan, I/O error such as a full disk). The
  directory is put back exactly as it was. Synthesis and planning fail before
  the first write. Once writing has started, every change to a file or a
  directory is logged, and on error:
  1. If the final index was already written, the transaction index is put
     back first. If that fails, nothing else is undone, so the files still
     match the final index.
  2. The log is replayed backwards: created files and directories are
     removed, and replaced or deleted files and directories are restored from
     the copy read during planning, each restored file atomically.
  3. The directories touched by the rollback are flushed.
  4. Only if every step above succeeded is the previous index restored, last
     (or removed, if there was none), and the directories created for the
     output directory itself removed.

  If any step fails, `synth()` returns `Error::Incomplete`. The transaction
  index stays on disk and still describes every file, and the next run finishes
  the job like after a crash. This is tested by failing every step of the
  rollback, for every step of the run.
- **Crashes** (killed process, power loss). The directory can be left half
  updated, but every file is complete, and the next run cleans up. The next
  `synth()` adopts or replaces each file the transaction index recognises,
  deletes the leftovers, and removes the directories they leave empty. This
  is tested by stopping the run at every step, then running again with the
  new app and with the previous one, and by stopping it at every pair of
  steps, then running again with the new app.

**Restored is not the same as durable.** After an I/O error, "restored" means
that the directory, as the operating system shows it, is back to its initial
state. "Durable" means that this state survives a power failure that follows.
On Unix, the writer makes both true before returning `Error::Io`:

- each restored file is flushed (`fsync`) before it is renamed into place, and
  its directory afterwards;
- every directory whose entries the rollback changed (files removed, files
  and directories recreated) is flushed;
- these flushes happen before the previous index is restored, and that index
  is flushed with its directory in turn.

A power failure *during* the rollback therefore finds the transaction index,
and the next run finishes the job. If a flush fails, the error is reported as
`Error::Incomplete` and the transaction index stays. On Windows, directories
are not flushed, so the restored state is visible but its durability depends
on the file system. On the normal path, the same rule holds: the directories
touched by the run are flushed before the final index is written.

The order of the steps is:

1. Open the output directory without following links.
2. Render and validate in memory. Any problem: stop, nothing touched.
3. Plan against the index and the directory, read only. Any problem: stop, nothing touched.
4. Nothing to change: stop, nothing touched (no rewrite, no mtime change).
5. Create the output directory if needed, and flush its parent.
6. Write the transaction index.
7. Remove temporary files left by a crashed run.
8. Create the missing directories, then write and flush every temporary file.
9. Rename the temporary files over their targets.
10. Delete the stale files, then the directories left empty by files no
    longer listed, including directories a crashed run created for files it
    never wrote.
11. Flush the touched directories, then write the final index.

In a GitOps pipeline, the atomic unit that matters is the git commit, so CI
must commit only when `synth()` succeeded. The writer guarantees that a failed
run leaves nothing worth committing: either the previous state, after an error,
or a state the next run repairs, after a crash or an incomplete rollback.

**Not covered.** File permissions are kept when a file is replaced. Ownership,
extended attributes and hard links are not. Two `synth()` processes writing
the same directory at the same time are not supported; an advisory lock is
future work. A concurrent process editing a file's content between planning
and writing can have that edit overwritten. Windows reserved names (`con`,
`nul`…) are not handled. A failing disk that reports a successful `fsync`
without writing is beyond any writer.

---

## 2. Crate structure

```
Cargo.toml                    workspace (resolver 3, edition 2024)
crates/
  cdk8s-core/                 framework; no Kubernetes definitions
    src/resource.rs           Resource, Validate, Problem (+ k8s-openapi bridge, feature-gated)
    src/object.rs             ApiObject, ObjectRef<R>
    src/chart.rs              Chart, Scope, Construct
    src/app.rs                App, Layout, Manifest, synth
    src/transform.rs          `App::transform`: app-wide transforms and their identity check
    src/layout.rs             OutputLayout, LayoutEntry, OutputPath: custom layouts
    src/builder.rs            `__builder`: typestate support for generated builders (hidden; generated code only)
    src/finite.rs             `__finite`: finds the NaN and infinite numbers of a value (hidden; the core and `cdk8s-helm` only)
    src/paths.rs              how a JSON path is written in messages
    src/graph.rs              stable topological sort
    src/names.rs              DNS-label generation, kind → kebab, label syntax checks
    src/yaml.rs               canonical YAML emission
  cdk8s-helm/                 Helm charts rendered by Helm 4 (`Helm`, `HelmChart`); depends on the core, never the reverse
    src/process/              private, synchronous process layer: run, sandbox, `helm version` / `helm template`, stderr records
    src/tree.rs               chart walk without following links, private copy, digest
    src/handle.rs             `Helm`: version check and canary when the handle is created
    src/chart.rs              `HelmChart` construct, `Rendered`
    src/policy.rs             `Hooks`, `Crds`: what becomes of each rendered document
    src/exclude.rs            `HelmChart::exclude`, `exclude_in`: objects left out by their exact identity
    src/origin.rs             where a document comes from (`crds/` or `templates/`), from `# Source:` lines
    src/precheck.rs           static checks before Helm runs; src/helmignore.rs: `.helmignore` as Helm applies it
    src/drops.rs              Helm's stderr read for dropped objects
    src/error.rs              safe `Error`, `SensitiveDiagnostics`
  cdk8s-crdgen/               CRD YAML → Rust source (library + `cdk8s-crdgen` CLI)
    src/crd.rs                minimal serde model of apiextensions/v1 CRDs
    src/ir.rs                 schema → intermediate representation (naming, types, constraints)
    src/shapes.rs             identical nested types of one CRD version generated once
    src/emit.rs               IR → tokens → prettyplease
    src/batch.rs              `generate_batch`: one module per CRD, the index, the `Kinds` registry
    src/identity.rs           a CRD's identity checked against the Kubernetes rules; its module name
    src/layout.rs             where a CRD's module goes in a batch, from its checked identity
    src/output.rs             a batch compared with its directory (`plan`) and written there (`Plan::apply`)
    src/output/               file system access: directory descriptors on Unix, checked paths elsewhere
    src/main.rs               the CLI: one file (`-o`) or a batch (`--out-dir`, `--registry`, `--check`)
examples/
  shop/                       sample app: constructs, generated CRD types, a local Helm chart, Include, transforms, layout
    tests/                    golden YAML, determinism, policies, the binary
  shop-crds/                  the shop's generated CRD types (a batch), in their own crate
    crds/                     vendored CRD YAML (pinned version)
    src/                      generated, committed Rust code
    tests/drift.rs            fails when the committed code is stale
  tutorial/                   the programs of docs/tutorial, checked against the document
scripts/
  gen-kinds.py                `Kinds::kubernetes()` from the pinned k8s-openapi
  check-boundaries.sh         the crate boundaries below, on the graph Cargo resolves (CI)
```

Why this split:

- **`cdk8s-core` has no mandatory Kubernetes dependency.** k8s-openapi support is a `k8s-openapi` cargo feature that adds a blanket `Resource` implementation. The core compiles and tests in seconds without choosing a Kubernetes version. Other type sources (generated CRDs, a future protobuf crate, hand-written types) are equal citizens.
- **The generator is a separate crate**, so user apps never compile syn, quote or prettyplease at runtime.
- **Generated code goes in its own crate**, one per project or CRD set (`shop-crds`). It is large and slow to compile (the full Kyverno CRD set alone takes 40 s and 1.6 GiB at peak, §5), and in its own crate it only recompiles when the CRDs or the generator change, not on every change to the app. Cargo builds independent crates in parallel, so several large generated crates multiply peak memory: CI caps parallel jobs (`CARGO_BUILD_JOBS=2`) to stay within an 8 GB machine. The whole workspace builds from scratch at 2.1 GiB peak with 4 jobs.
- **Helm lives in its own crate.** `cdk8s-helm` runs the Helm binary and knows hooks, charts and releases; the core's `include` feature only reads YAML. The dependency is one way, checked in CI. Its errors are safe to show: Helm's stderr, which can quote values even when Helm succeeds, is reachable only through `SensitiveDiagnostics`, whose accessors end in `_sensitive`. When `helm template` fails, the error still says what Helm reported, when it is a form Helm 4.3.3 writes: a template and its line, or the place in the values that the chart's `values.schema.json` refused, with only facts checked against the chart (`Error::render_failure`). Each chart is rendered a second time, in another time zone, and a render that varies fails the build; the problems count the differences and never show them, and nothing of the second render reaches a message. The rustdoc of `cdk8s-helm` gives its contract in detail.
- **A GitOps layer would live in this workspace, in its own crates.** It is
  deferred, and none of these crates exists:
  - `cdk8s-flux-crds` would hold the generated Flux types.
  - `cdk8s-gitops` would hold the constructs. It would be linked into the
    synthesis binary, so it links no network client, and Flux and
    k8s-openapi come into it only through its `k8s-openapi` feature, off by
    default.
  - `cdk8s-gitops-cli` would be the tool. It uses `cdk8s-gitops` without
    default features, and links no Kubernetes types, so it selects no
    Kubernetes version.

  The core, `cdk8s-helm` and `cdk8s-crdgen` never depend on these crates. A
  mechanism the layer needs enters a generic crate only if users without
  Flux would use it, and without GitOps vocabulary.
- **The boundaries are checked on the resolved graph.**
  `scripts/check-boundaries.sh` runs in the CI:
  - `cdk8s-core` depends on k8s-openapi only through its feature, and on no
    other crate of the workspace;
  - `cdk8s-helm` depends on no crate of the workspace but the core;
  - `cdk8s-crdgen` links no crate of the workspace: the core is only a
    dev-dependency, for the generated fixtures.

  It also has the rules of the deferred crates, which it reports as `skip:`
  while they do not exist, and it fails on a `cdk8s-*` crate it has no rules
  for. The rule on network clients compares names with a list of known
  crates: it is a guard, not a proof that no code reaches the network.
- **Every crate is extractable.** Its tests, fixtures and own documentation
  (README, rustdoc) stay in its directory. Every crate keeps `publish = false` and its local path
  dependencies until a publication is decided. The core is then published
  first, since the other two depend on it.
- **No facade crate yet.** It would only re-export. It can be added once the API stabilises.

### Versions and compatibility

`cdk8s-core`, `cdk8s-helm` and `cdk8s-crdgen` share one version number,
`0.x.y`, and are released together, even when one of them has not changed.
This makes one rule enough: **a patch release (`y`) is compatible; a new minor
version (`x`) can break, and the three crates are then updated together.**

| | Patch release, `0.x.y` to `0.x.z` | New minor version, `0.x` to `0.(x+1)` |
|---|---|---|
| Public Rust API | Compatible | Can break; the release notes list the changes |
| Generated code | Still compiles, nothing to regenerate | Regenerate it with the generator of the new version |
| `cdk8s-helm` with `cdk8s-core` | Helm `0.x.y` works with every core `0.x.z`, z ≥ y | Update both |
| k8s-openapi | Same minor version | Can change |
| Minimum Rust version | Same | Can rise; the release notes say so |
| Manifests | Same values, object names and file paths | Can change; the release notes say so |

Nothing is published yet: the contract starts with the first release.

**Generated code.** A file generated by `cdk8s-crdgen` `0.x.y` compiles with
`cdk8s-core` `0.x.z`, for every z ≥ y. Its first line gives `0.x.y`: the
oldest core it is meant for, not the generator one must keep using. An older
core may lack what it uses, and `cdk8s-core = "0.x.y"` in the crate that holds
it makes Cargo refuse that. The file uses the public `Resource`, `Validate`,
`Problem` and `Kinds`, and the hidden `__builder`. So a patch release does not
rename, remove or deprecate what generated code uses, does not change its
signature, and adds no required item to `Resource` or `Validate`. The output
of the generator can change in a patch release, as long as the files generated
before still compile. The rustdoc of `cdk8s-crdgen` says how to update the
generator and its files.

**Helm.** `cdk8s-helm` uses the public API of the core and one hidden function,
`__finite::non_finite_paths`, which follows the same rule. Types of the core
(`Kinds`, `Objects`, `Construct`) are also in the public API of `cdk8s-helm`,
so a new minor version of the core comes with one of Helm.

**k8s-openapi.** Its types are in the public API: the core implements
`Resource` for them, and generated code has `ObjectMeta` fields. For Rust, the
`ConfigMap` of two minor versions of k8s-openapi are two unrelated types. So a
program must use the minor version that `cdk8s-core` depends on (0.29 today),
and moving the core to another one takes a new minor version of the three
crates. This is how Rust treats any public dependency, so nothing here hides
k8s-openapi or accepts several of its minor versions. The
[tutorial](tutorial/README.md#align-k8s-openapi-with-cdk8s-core) shows the
errors of a mismatch and how to fix them.

**Manifests.** For the same input and configuration, a patch release keeps the
values, the names of the objects, and the paths of the files. It does not
promise the same bytes: the style of the YAML (quotes, indentation, form of the
strings) can change, see [YAML output](#yaml-output).

**Minimum Rust version.** The three crates share one, `rust-version` in the
workspace's `Cargo.toml`: 1.89 today. A patch release keeps it. Raising it
takes a new minor version of the three crates, and the release notes say so.

**Bug fixes.** A patch release can change an output that was wrong. The
release notes then say which one, and what changes.

**How it is checked.** `crates/cdk8s-core/tests/compatibility.rs` compiles
generated files that are never regenerated, and holds the signature that
`cdk8s-helm` calls. The fixtures of `cdk8s-crdgen` cannot do this: they follow
the generator, so a symbol renamed on both sides goes unnoticed. The test
covers what these files use, not the whole public API.

### Rust version and platforms

The minimum Rust version is 1.89 because `serde-saphyr`, the YAML library of
the three crates, needs it. Development uses a recent stable: the CI names an
exact version, 1.101.0 today, so that a new Rust release does not break it.
The examples are not published and declare no minimum, but the CI runs their
tests with it too.

| CI job | Platform | Rust | What runs |
|---|---|---|---|
| `check` | Linux | 1.101.0 | Every check, each feature set, the real Helm 4.3.3 |
| `msrv` | Linux | 1.89.0 | Each crate built alone; the workspace's tests, and the core's with `include` |
| `platforms` | macOS, Windows (MSVC) | 1.101.0 | Clippy and the workspace's tests |

The tests that run a fake Helm, a shell script, run on macOS and not on
Windows. So **nothing tests that `cdk8s-helm` runs Helm on Windows**: there,
the CI only shows that it compiles and that its tests without a process pass.
Two differences are known. Stopping Helm, after a timeout for example, kills
its whole process group on Unix, but only Helm itself on Windows. Helm also
ignores the time zone it is given there, which weakens the determinism check
(see the rustdoc of `cdk8s-helm`).

---

## 3. Dependency evaluation

| Crate | Used by | Why it is acceptable | Risk |
|---|---|---|---|
| serde 1 | all | Ecosystem standard | none |
| serde_json 1 | core, crdgen | Ecosystem standard, ordered `Map` | `preserve_order` feature unification could change map order; mitigated by explicit canonical sort. `arbitrary_precision`, enabled the same way, makes numbers serialize as a private structure; mitigated by writing each number as a `u64`, `i64` or `f64`, and refusing an integer beyond 64 bits. An `f32` and the JSON text `-0` can still be written differently: see [Numbers](#numbers). The core's tests also run with that feature. Known gap: with it, `cdk8s-helm` passes such integers in values, which Helm rounds |
| serde-saphyr 3.1 | core (serialize only), crdgen (deserialize) | Pure Rust, maintained, correct YAML 1.1 quoting | Younger than serde_yaml; formatting could change between versions → golden tests + lockfile |
| thiserror 2 | core | Zero runtime cost | none |
| rustix 1.1 (Unix only) | core | Safe wrappers for `openat`/`renameat`/`unlinkat` with `O_NOFOLLOW`; already the backend of `std`-adjacent crates such as `tempfile` | none beyond the build; Windows uses a weaker fallback |
| sha2 0.11 | core | RustCrypto, the standard pure-Rust SHA-256; the index's checksums match `sha256sum` | 8 small transitive crates (`digest`, `hybrid-array`, `typenum`…) |
| k8s-openapi 0.29 (optional) | core feature, user crates | The de facto standard | Exactly one Kubernetes version feature per binary; Option-heavy ergonomics |
| quote / proc-macro2 / syn 3 / prettyplease 0.3 | crdgen | Standard codegen stack | Build time of the generator only |
| heck 0.5 | crdgen | Tiny | none |

Core uses 6 direct dependencies on Unix (5 elsewhere), plus `k8s-openapi` when enabled.

---

## 4. API design

### 4.1 Traits

```rust
/// Anything that serializes to a Kubernetes object.
pub trait Resource: Serialize + 'static {
    const API_VERSION: &'static str;
    const KIND: &'static str;
    const NAMESPACED: bool;

    /// `metadata.name`. The chart captures an object's identity when it is
    /// added: it reads an explicit name, or writes a generated one back.
    fn name(&self) -> Option<&str>;
    fn set_name(&mut self, name: String);

    /// Schema checks the type system cannot express (ranges, lengths, …).
    fn validate(&self, problems: &mut Vec<Problem>) { /* default: nothing */ }
}

/// Field-level validation used by generated CRD types.
pub trait Validate {
    fn validate(&self, path: &str, problems: &mut Vec<Problem>);
}

/// Reusable component. Consumes its configuration and returns whatever
/// handles the caller may need to wire it to other components.
pub trait Construct {
    type Output;
    fn build(self, scope: &mut Scope<'_>) -> Self::Output;
}
```

All k8s-openapi kinds with standard `ObjectMeta` metadata implement
`Resource` through a blanket implementation (feature `k8s-openapi`); list and
subresource types are excluded. Generated CRD types implement it directly. The `NAMESPACED` constant comes from k8s-openapi's
`Scope` associated type, so the namespace is only applied where Kubernetes
accepts it. cdk8s cannot make this distinction.

The subresource types are those with the scope `SubResourceScope`: `Eviction`
(`policy/v1`), `TokenRequest` (`authentication.k8s.io/v1`) and `Scale`
(`autoscaling/v1`). Adding one to a chart is a compile error. They are requests
to an endpoint of another object (`pods/web/eviction`), which `kubectl` cannot
create from a manifest. Giving them a scope would not help: that of a `Scale`
is its parent's, and two parents of the same name in a namespace would give two
`Scale`s with one identity. A program that needs one all the same declares it
with `untyped_resource!` (feature `include`), and chooses its scope.

### 4.2 Building an app

```rust
use cdk8s_core::{App, Chart, Layout};

fn main() -> Result<(), cdk8s_core::Error> {
    let mut chart = Chart::new("shop")
        .namespace("shop")
        .label("app.kubernetes.io/part-of", "shop");

    // Reusable construct; returns typed handles.
    let web = chart.construct("web", WebService::new("nginx:1.27").port(8080).replicas(3));

    // Imported CRD: generated builders, fully typed, validated at synthesis.
    // `build()` only compiles once every required field is set.
    let tls = chart.add("tls", Certificate::builder()
        .metadata(ObjectMeta { name: Some("web-tls".into()), ..Default::default() })
        .spec(CertificateSpec::builder()
            .secret_name("web-tls")                    // required
            .issuer_ref(CertificateSpecIssuerRef::builder().name("letsencrypt").build())
            .private_key(CertificateSpecPrivateKey::builder()
                .algorithm(CertificateSpecPrivateKeyAlgorithm::Ecdsa) // enum, not a string
                .build())
            .build())
        .build());

    // The deployment mounts the TLS secret, so the certificate comes first.
    chart.depends_on(&web.deployment, &tls);

    // Registered objects keep their type: adjust a construct's output…
    chart.get_mut(&web.deployment).spec.replicas = Some(5);
    // …or apply a policy to every object of a kind, whoever created it.
    for (_, deployment) in chart.iter_mut::<Deployment>() {
        deployment.metadata.labels.get_or_insert_default().insert("team".into(), "shop".into());
    }

    let mut app = App::new().outdir("dist").layout(Layout::FilePerResource);
    app.add(chart);
    app.synth()?;
    Ok(())
}
```

### 4.3 A custom construct

```rust
pub enum Exposure {          // mutually exclusive → enum, not three booleans
    Namespace,               // ClusterIP; NetworkPolicy: same namespace only
    Namespaces(Vec<String>), // … plus the listed namespaces
    Public,                  // LoadBalancer; NetworkPolicy: allow all
}

pub struct WebService { image: String, port: u16, replicas: u32, exposure: Exposure, /* … */ }

impl WebService {
    pub fn new(image: impl Into<String>) -> Self { /* defaults */ }
    pub fn port(mut self, port: u16) -> Self { self.port = port; self }   // u16: a TCP port, enforced by the compiler
    pub fn replicas(mut self, n: u32) -> Self { self.replicas = n; self }
    pub fn expose(mut self, e: Exposure) -> Self { self.exposure = e; self }
}

pub struct WebServiceRefs {
    pub deployment: ObjectRef<Deployment>,
    pub service: ObjectRef<Service>,
    pub network_policy: ObjectRef<NetworkPolicy>,
}

impl Construct for WebService {
    type Output = WebServiceRefs;
    fn build(self, scope: &mut Scope<'_>) -> WebServiceRefs {
        if self.port == 0 {
            scope.report("port must be between 1 and 65535"); // construct-level validation
        }
        let name = scope.id().to_owned();
        let deployment = scope.add("deployment", Deployment { /* … */ });
        let service    = scope.add("service",    Service    { /* … */ });
        let network_policy = scope.add("network-policy", NetworkPolicy { /* … */ });
        WebServiceRefs { deployment, service, network_policy }
    }
}
```

Naming the objects after `scope.id()` suits a construct used once, at the
chart root, as in the shop. A construct that may be nested, or used in two
charts that share a namespace, names them with `scope.name()`
(`shop-storefront`), so that two uses with one id get different names;
`scope.name_for(id)` gives the name `add` would generate for `id`.

### 4.4 Design decisions and trade-offs

| Decision | Alternative | Why |
|---|---|---|
| **Build-then-register.** Typed values are constructed fully, then moved into the chart, which returns an `ObjectRef<R>` handle. | A cdk8s-style shared mutable tree (`Rc<RefCell<…>>`, parent pointers). | Fits ownership, needs no interior mutability, and gives clear lifetimes. After registration, objects are reached again through their handle (`chart.get_mut(&r)`). |
| **Typed storage until synthesis.** Entries hold `Box<dyn ErasedResource>`; typed access is a downcast through trait upcasting to `dyn Any`. JSON is kept only during synthesis. | Serialize to JSON at registration; per-type columns; JSON plus typed views. | Typed reads, edits and policies over a kind work for objects created by any construct; validation sees the final state. Costs: `Resource: 'static`; serialization moves into synthesis, apart from one at registration that reads the namespace and is not kept; a loop that adds objects must iterate over `refs()` rather than a borrow. |
| **Names are fixed at registration.** | Follow renames. | Constructs copy names into other objects immediately (secret refs, selectors), so a later rename cannot be propagated. A rename, typed or by patch, is a synthesis problem, so `ObjectRef::name()` is always the name in the output. |
| **Namespaces are captured at registration, and checked once read.** | Resolve the namespace when it is read, or forbid every change after `add`. | A value read can be copied at once, like a name, so it must not change afterwards. Forbidding every change would break sequences that were allowed (the chart's namespace set after `add`, a patch that sets one), so only an object whose namespace was read is checked. `ObjectRef::namespace()` is then always the namespace in the output, or synthesis fails. |
| **`Scope::name()` and `Scope::name_for(id)` share the rule of generated names.** | A free naming function, or a hash on every name as cdk8s does. | A construct names an object, a selector or a Helm release after where it is used, with the rule `add` applies (`add` calls `name_for`). No existing name changes. They only compute: `name_for` checks no id and reserves nothing. |
| **`ObjectRef<R>` is typed.** | An untyped id. | APIs can demand e.g. `&ObjectRef<Service>`, and it is free (a `PhantomData`). |
| **Deferred problems.** `add()` is infallible, and `synth()` returns all problems at once with construct paths. | `add()` returns `Result`. | Keeps construct code readable; users see every error in one run. |
| **The trait carries constants** (`API_VERSION`, `KIND`, `NAMESPACED`). | Read them from the serialized JSON. | A compile-time guarantee that only Kubernetes objects can be added, and namespace semantics without string matching. |
| **No lazy values or tokens.** | cdk8s `Lazy`. | Rust values are computed before registration, and handles expose names. Lazy resolution solves a JS problem we do not have. |
| **No automatic kind ordering** (Helm-style). | Sort Namespaces/CRDs first. | Explicit dependencies plus insertion order are predictable. A kind-priority preset can be added later. |
| **`FilePerResource` is the default:** `dist/<chart>/<kind>-<name>.yaml`. | `dist/deployment.yaml`. | Kind-only names collide as soon as there are two Deployments, and renaming files later breaks GitOps history. The chart folder avoids cross-chart collisions. The path is not the whole identity: two objects of one chart can get the same one, which synthesis refuses ([Path collisions](#path-collisions)). `FilePerChart` and `SingleFile` are also available. |
| **Stale-file cleanup via an index file.** | `rm -rf dist`. | GitOps needs deleted resources to disappear from the output. Deleting a whole directory chosen by a misconfigured path is dangerous. |

---

## 5. CRD generation strategy

### Workflow

```bash
# 1. Vendor the CRD at a pinned version, in the crate that holds the generated code
curl -L -o my-crds/crds/cert-manager.io_certificates.yaml https://…/v1.22.0/…
# 2. Generate and commit
cargo run -p cdk8s-crdgen -- my-crds/crds/cert-manager.io_certificates.yaml -o my-crds/src/cert_manager.rs
```

The generated code is **committed** (like cdk8s's `imports/`). It shows up in
code review, IDEs, `cargo doc` and grep. A drift test regenerates it during
`cargo test` and fails if it differs from the committed file, so it can never
silently go stale. For a batch (below), `--check` plays that role. Both also
fail after an update of the generator, whose version is in the header:
[Versions and compatibility](#versions-and-compatibility) says when to
regenerate. The library API (`cdk8s_crdgen::generate`) can also be called
from a `build.rs` by users who prefer not to commit generated code.

### Batches

```bash
cargo run -p cdk8s-crdgen -- my-crds/crds/*.yaml --out-dir my-crds/src/crds --registry          # write
cargo run -p cdk8s-crdgen -- my-crds/crds/*.yaml --out-dir my-crds/src/crds --registry --check  # in CI
```

A project that vendors many CRDs (an operator's, Flux's) generates them as a
batch, with `generate_batch` or the CLI's `--out-dir`:

- **One module per CRD, independent of the others.** A module has exactly
  the bytes `generate()` gives for its CRD alone, so adding, removing,
  reordering or updating another CRD never changes it: upgrading one CRD
  shows up as a diff of its file only. Unlike one file, where the CRDs share
  their version modules (`v1`, …), each CRD has its own. Shape sharing is
  unaffected: it never crosses CRDs.
- **Names from the checked identity.** A CRD's identity is checked against
  the Kubernetes rules before it names anything. Its module's file is
  `<metadata.name>/mod.rs` (prefixed with `_` when the plural is a Windows
  device name, such as `con`), and its Rust name is `metadata.name` with `.`
  written `_` and `-` written `__`, which no two CRD names share. An index,
  `mod.rs`, declares the modules. The whole batch is refused, with every
  problem reported, when a CRD is invalid or duplicated, or shares a group
  and kind with another, which the API server refuses too.
- **A generated registry.** With `--registry`, `kinds.rs` registers the root
  type of every served version, so `Include` imports the batch's kinds
  without a hand-written list. It never adds the built-in kinds: the app
  chooses `Kinds::kubernetes()` or not. A CRD that redefines a built-in kind
  conflicts with it, and `Kinds::replace` chooses one type; nothing is chosen
  silently.
- **The directory belongs to the batch, and nothing is removed.** Writing
  creates the missing files and replaces the modified ones; any other entry
  blocks it. The module of a CRD no longer in the batch is recognised as
  stale by its header, but the header is bytes anyone can write, and in CI
  on a pull request the directory is content an attacker controls. So
  cdk8s-crdgen prints the commands that remove a stale entry and never runs
  them, never follows a symbolic link, and never reads or writes a FIFO,
  socket or device.
- **`--check` is the drift test.** It compares without writing, and fails on
  any difference.

The kinds of difference, what writing guarantees (each file atomically, the
batch not), its concurrency windows and the permissions of written files are
the contract of `cdk8s_crdgen::output`, documented in its rustdoc.

### Mapping rules

| OpenAPI v3 (structural schema) | Rust |
|---|---|
| top-level `metadata` | `k8s_openapi::…::ObjectMeta` |
| top-level `status` | **omitted**: it is owned by the controller, not by manifests |
| top-level `spec` (and other top-level fields) | like any field: `T` if the root schema requires it, otherwise `Option<T>` |
| `type: object` + `properties` | `struct` named `<Parent><Field>` (e.g. `CertificateSpecPrivateKey`) |
| `required` field, not `nullable`, without `default` | `T` |
| any other field, including required ones that are `nullable` or have a `default` | `Option<T>` with `skip_serializing_if`: unset means absent, never `null`, so the API server applies the schema default |
| `type: string` + `enum` | `enum` whose variants are named by a deterministic rule (see [Enum variant names](#enum-variant-names)), each value kept as written with `#[serde(rename)]`; `Default` only when the schema declares a `default`, and it is that value |
| `type: string` | `String` (`format: date-time`/`byte` are documented and stay `String`) |
| `integer` (`int32` / `int64` / none) | `i32` / `i64` / `i64` |
| `number` | `f64` |
| `boolean` | `bool` |
| `array` | `Vec<T>` |
| `additionalProperties: <schema>` | `BTreeMap<String, T>` |
| `x-kubernetes-int-or-string` | `IntOrString` |
| `x-kubernetes-preserve-unknown-fields` without properties | `serde_json::Value` |
| `x-kubernetes-preserve-unknown-fields` with properties | struct + `#[serde(flatten)] extra_fields: BTreeMap<String, Value>` |
| `x-kubernetes-embedded-resource` | `serde_json::Value` |
| object without properties | `BTreeMap<String, Value>` |

Generated structs derive `Default` only when they have no required field, so
`Default` never invents a value: `..Default::default()` cannot hide a
forgotten required field or a made-up enum variant.

Every generated struct, root kinds included, also gets a **typestate
builder**: `Type::builder()`, one setter per field, then `build()`.

- Each required field is a type parameter of `<Type>Builder`, `Unset` until
  its setter runs. `build()` requires every parameter to be `Set`, and a
  required setter requires its parameter to be `Unset`. Bounds sit on the
  methods, so rustc reports E0277 with the messages of
  `cdk8s_core::__builder`, which name the field through a marker type in a
  hidden `<type>_fields` module:
  ``required field `cdk8s_core::__builder::Unset<issuer_ref>` is not set``
  and
  `` `cdk8s_core::__builder::Set<String, secret_name>`: this required field is already set ``.
- Setters take `impl Into<T>`; optional setters wrap the value in `Some`.
  `metadata` and `extra_fields` start from `Default`.
- Required setters repeat the field's documentation; optional setters link
  to the field.
- A setter named `build` would clash with `build()` and is renamed `build_`.
  Schema types that would take a builder's names (`<Type>Builder`,
  `<type>_fields`) get a numeric suffix.
- Fields stay `pub`: struct literals remain available, listing every field
  (or using `..Default::default()` where `Default` exists).

The cost is generated size. Builder methods are generic, so they are
compiled to machine code only where they are used, and build time grows far
less than size. Measured on a 59-CRD corpus (Cilium, Flux, Kyverno) and on
the full Kyverno crate (debug build of that crate alone, one build per
container, 2 runs each, identical):

| | Without builders | With builders |
|---|---|---|
| Generated lines, 59 CRDs (non-comment) | 90,098 (55,733) | 254,087 (200,603), 3.6× |
| Generated bytes, 59 CRDs | 4.4 MB | 11.0 MB |
| Kyverno crate build | 61 s | 67 s (+10 %) |
| Kyverno build peak memory | 2.27 GiB | 2.56 GiB (+13 %) |
| Kyverno `.rlib` | 83 MiB | 103 MiB |

### Enum variant names

Each value of a string enum becomes a variant whose name follows one rule,
and the value itself is kept exactly as written through
`#[serde(rename = "…")]`. Names depend only on the *set* of values, never on
their order, and are always distinct. The steps:

0. **Base name.** UpperCamelCase of the value's ASCII letters and digits
   (`slow-and-steady` → `SlowAndSteady`). The empty value is `Empty`. A value
   with no letter or digit is spelled out (`*` → `Asterisk`,
   `!=` → `ExclamationEquals`, a non-ASCII character `é` → `UE9`). A leading
   digit gets a `V` (`1st` → `V1st`), and `Self`, a keyword, becomes
   `SelfValue`.
1. **Collisions.** Values whose names collide *all* get a suffix taken from
   their own spelling: `Lower` (no uppercase letter), `Upper` (no lowercase
   letter), or `Title` (each run of letters is one capital, then lowercase
   letters). None keeps the bare name.
2. **Remaining collisions** (same spelling style, or none of the three):
   base name, `X`, then the value's UTF-8 bytes in hex
   (`1.0` → `V10X312E30`, `foo-bar` → `FooBarX666F6F2D626172`).
3. **Last resort:** `X` and the hex alone. It is injective, so names are
   always distinct.

A value moves to the next step only while its name collides with another.
The rule lives in `variant_idents` (`crates/cdk8s-crdgen/src/ir.rs`).

| Values | Variants |
|---|---|
| Kyverno `validationFailureAction`: `audit`, `enforce`, `Audit`, `Enforce` | `AuditLower`, `EnforceLower`, `AuditTitle`, `EnforceTitle` |
| Flux git reference: `head`, `HEAD` | `HeadLower`, `HeadUpper` |
| `fast`, `slow-and-steady`, `*` | `Fast`, `SlowAndSteady`, `Asterisk` |

Why no value keeps the bare name in a collision: if a later CRD version adds
`Audit` next to `audit`, code written against `Audit` (meaning `audit`) must
stop compiling. Giving `Audit` to the new value would instead make it
serialize `"Audit"` without any warning.

**API break.** This rule changes the generated Rust API, compared with the
previous numbering, and only for these cases:

| Before | After |
|---|---|
| The first spelling kept the bare name, the next got `_2`, `_3`… in schema order (`Audit` = `audit`, `Audit_2` = `Audit`), with a `non_camel_case_types` warning | every colliding value has a suffix: `AuditLower`, `AuditTitle` |
| A value without letters or digits was `Variant<position>` (`*` → `Variant4`) | spelled out: `Asterisk` |
| Duplicate values in an `enum` gave two variants | one variant |

Enums without collisions, symbols or duplicates keep their names, and the
serialized values never change. On the measured corpus (59 CRDs), Cilium is
unaffected, Flux changes one enum (`Head`/`Head_2`) and Kyverno eight
(`Audit`/`Audit_2`, `Enforce`/`Enforce_2`). Their 17 `non_camel_case_types`
warnings are gone. Code using the old names fails to compile, naming the
missing variant: rename `Audit` to `AuditLower` and `Audit_2` to `AuditTitle`,
and so on, by the value in its `#[serde(rename)]`.

### Shape sharing

A CRD often declares the same object many times: Kyverno repeats a
`LabelSelector` in hundreds of places. Identical nested structs of **one
CRD version** are generated once:

- **Equal means** the same Rust type, recursively (field names, required
  set, kinds, enum values and default, unknown-field handling), the same validation checks, **and** the same
  documentation, of the struct and of each field. Documentation is part of
  the developer API: two shapes whose descriptions say different things
  stay distinct types.
- **Scope: one CRD version.** Sharing never crosses CRDs, so a schema change
  in one CRD cannot change another CRD's types. Root kinds are never
  shared, and enums are only aliased together with the struct that holds
  them (their documentation names their JSON path).
- **Every former name stays valid.** The member with the smallest name is
  generated; each other one becomes `pub type <Name> = <Generated>;`, and its
  builder `pub type <Name>Builder = <Generated>Builder;`. Fields keep their
  per-path type names, so `Alias::builder()`, struct literals through the
  alias and the alias's enums all keep compiling.
- **Not a stability guarantee.** Two names resolving to one type is a
  consequence of today's schemas, documented on each alias. When one copy's
  schema changes, it becomes its own type again; code that relied on the
  two being interchangeable breaks, code that used each name for its own
  field does not.
- **Deterministic.** CRDs of a version are processed sorted by group and
  kind, so names, numeric suffixes and the choice of the generated member
  do not depend on the order of the input files.

Measured on the same corpus (debug build of each generated crate alone,
one build per container, 2 runs each):

| | Builders, no sharing | With sharing |
|---|---|---|
| Generated structs, 59 CRDs (incl. roots) | 2,436 | 1,428 (−41 %; 1,008 shared) |
| Kyverno: generated lines (non-comment) | 169,423 (132,296) | 111,886 (81,640) |
| Kyverno crate build | 67 s | 40 s (−41 %) |
| Kyverno build peak memory | 2.57 GiB | 1.58 GiB (−39 %) |
| Kyverno `.rlib` | 103 MiB | 61 MiB |
| Cilium: generated lines (non-comment) | 65,089 (52,773) | 33,647 (25,202) |
| Cilium crate build | 24 s | 9 s |
| Cilium build peak memory | 1.07 GiB | 0.50 GiB |
| Flux | no identical shapes | unchanged |

### Multiple versions

- Each served version becomes a module (`v1alpha1`, `v1`, …). Several CRDs in one file share version modules; in a batch, each CRD has its own.
- Unserved versions are skipped.
- `deprecated: true` becomes `#[deprecated(note = <deprecationWarning>)]` on the root type, so the **compiler warns** wherever a deprecated API version is used.

### Validation constraints

Constraints are preserved in three tiers:

1. **In the type system:**
   - `required` → not `Option`, and no `Default` on the struct
   - `enum` → Rust enum
   - `int32` → `i32`
   - int-or-string → `IntOrString`
2. **As generated runtime checks:** `impl Validate` for every struct that has checkable constraints, covering:
   - `minimum` and `maximum`, including the exclusive variants
   - `minLength` and `maxLength`, counted in code points like the API server
   - `minItems`, `maxItems`, `minProperties`, `maxProperties`

   Checks recurse through `Option`, `Vec` and maps. They run automatically during synthesis, on the final value, and report JSON paths, e.g. `shop/tls: spec.privateKey.size: must be at most 8192`.
3. **As documentation only:**
   - `pattern`: a regex engine would become a dependency of every user crate
   - `format`
   - `default` (its value; its presence makes the field `Option` and gives an enum its `Default`)
   - `x-kubernetes-validations` (CEL)

   These are copied into rustdoc. Recommended backstop: server-side dry-run or kubeconform in CI.

### Unknown fields and extensions

Deserialization ignores unknown fields, which matches API-server pruning. It
is only used for round-trip tests; synthesis only serializes. Explicit
preserve-unknown subtrees round-trip through `Value`. Vendor extensions that
don't affect types (`x-kubernetes-list-type`, …) are ignored.

### Third-party operators

Nothing is handwritten. Upgrading an operator means re-vendoring the YAML,
re-running the generator and reading the diff of the generated Rust. The
compiler then flags every call site affected by renamed or removed fields.

---

## 6. Technical risks

| # | Risk | Impact | Mitigation |
|---|---|---|---|
| 1 | **k8s-openapi ergonomics:** `Option` everywhere, verbose literals | DX for built-in kinds | Constructs (L2) hide it. Generated builders or a `cdk8s-plus`-like crate later. |
| 2 | **Generator coverage:** exotic schemas (`anyOf` on non-int-or-string, nullable required fields, huge CRDs like Crossplane's) | Compile errors or giant files | Golden tests on real-world CRDs. Unsupported constructs fall back to `serde_json::Value`, never panic. |
| 3 | **YAML formatting drift** after a serde-saphyr upgrade | Noisy GitOps diffs | Lockfile, golden tests, canonical key ordering done by us |
| 4 | **Trait coherence:** generated CRD types implement our `Resource`, not `k8s_openapi::Resource` (the blanket impl forbids both) | No direct `kube::Api<Certificate>` | Feature-gated `kube_core::Resource` impl in generated code later; out of scope for synthesis |
| 5 | **Incomplete validation:** patterns and CEL not enforced | Invalid manifests reach the cluster | Documented; recommend dry-run/kubeconform in CI. Optional `regex` feature later. |
| 6 | **Generated code is large**: typestate builders multiply generated lines by about 3.6 | Compile time and memory for big CRD sets (Kyverno) | Builder methods are generic and only compiled where used. Shape sharing within a CRD version removes 41 % of the types (Kyverno: 40 s, 1.6 GiB). Generated crates are built separately with a capped `-j` (step E). |
| 7 | **Strict enums** reject unknown values when *deserializing* newer objects | Forward compatibility | Synthesis only serializes; add an `Other(String)` variant option later if round-tripping matters. |
| 8 | **Name generation tied to construct paths:** renaming an id renames the resource | Unexpected recreate | Same as cdk8s; explicit names recommended for stateful objects |
| 9 | **One Kubernetes version per binary** (k8s-openapi feature) | Multi-cluster-version apps | Accept: synthesis targets one API version set; generate per-cluster binaries if needed |
| 10 | **Post-registration edits are untyped** (`ApiObject` JSON) | Typos not caught | Rarely needed; registration is the typed boundary. |
| 11 | **Helm's stderr.** `cdk8s-helm` accepts only Helm 4.3.3's exact drop record (counted, failing the build) and its exact deprecation record; every other record or line fails the render | A render fails on a Helm record not found in the source reading | Fail closed. The contract comes from reading Helm's source and from ten real charts. A value cannot forge a record: Go quotes line breaks (tested with the real Helm). |
| 12 | **Canary coverage.** The canary checks the exact drop records, the absence of other stderr, the origins (`crds/`, `templates/`, a subchart) and a forged marker, on one small chart | Behaviour specific to complex charts is not verified by it | Inherent: Helm is pinned (4.3.3), and the static checks and the checks of the output run on every chart. |
| 13 | **User data in import diagnostics.** Deserialization problems show the kind of value found, counts, `&'static` field names and a path of the type's own names, with `[…]` for any other key | Identities, and keys in round-trip and YAML problems, still come from the manifest | By contract: values and scalars are never shown; identities and those keys are shown, as documented. |
| 14 | **The determinism check is a detection.** `cdk8s-helm` compares two renders, in UTC then in Pacific/Kiritimati, of each chart | A time to the second passes when both renders fall in the same second, a date to the day or the year unless across a boundary, a `lookup` branch always, a random draw that repeats; a fixed instant formatted in the render's time zone is refused though stable | Documented in the rustdoc. The opt-out is per chart, with a required reason (`skip_determinism_check`). Comparing the output of two syntheses in CI, as the shop's tests do, catches what varies more slowly. |

---

## 7. Prototype scope and non-goals

In scope: App, Chart, Construct, Deployment, Service, NetworkPolicy, a
custom construct, the cert-manager `Certificate` CRD, deterministic YAML,
unit, integration and golden tests.

Added since the prototype:

- manifest import: `Include`, behind the core's `include` feature;
- local Helm charts rendered by Helm 4.3.3 (`cdk8s-helm`), with hook and CRD
  policies, explicit exclusions of rendered objects by their exact
  identity, and a determinism check (two renders compared);
- custom output layouts (`OutputLayout`);
- app-wide transforms of every object's JSON, which cannot change its
  identity (`App::transform`).

Deferred scope: a GitOps layer (`cdk8s-flux-crds`, `cdk8s-gitops`,
`cdk8s-gitops-cli`, [§ 2](#2-crate-structure)). The current goal is a credible
alternative to cdk8s, independent of any particular project.

Out of scope:

- Templating of our own, chart packaging, release management, and Helm's
  hook lifecycle. `cdk8s-helm` has Helm itself render local charts. By
  policy (`Hooks`), a hook is refused, left out, or kept as an ordinary
  object, with no ordering by weight, no waiting and no deletion policy.
- Cluster access
- GitOps controllers: Flux or Argo CD apply the files that cdk8s-rs writes
- General-purpose L2 construct libraries (a `cdk8s-plus`)

Not supported yet. These are gaps, not decisions:

- Dependencies between objects of different charts. `Chart::depends_on`
  records them as a synthesis problem.
- The Kubernetes limit of 52 characters on the name of a CronJob. Generated
  names have up to 63 characters for every kind, and synthesis does not warn.

[CDK8S_COMPARISON.md](CDK8S_COMPARISON.md#5-limits-and-scope-of-cdk8s-rs)
gives the consequences of these and of the other limits, and the
alternatives.
