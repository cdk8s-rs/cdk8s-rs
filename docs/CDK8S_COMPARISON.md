# cdk8s and cdk8s-rs compared

[cdk8s](https://github.com/cdk8s-team/cdk8s) and cdk8s-rs both define
Kubernetes applications in code and write them as YAML. cdk8s-rs takes its
main ideas from cdk8s (apps, charts, constructs, imported types), but it is a
separate implementation in Rust. It is a prototype, and it is not compatible
with cdk8s code.

This document is for someone who is choosing between the two, or who knows
cdk8s and discovers cdk8s-rs. [ARCHITECTURE.md](ARCHITECTURE.md) explains how
cdk8s-rs works and why.

- [1. Scope and method](#1-scope-and-method)
- [2. Direct comparison](#2-direct-comparison)
- [3. What cdk8s-rs adds](#3-what-cdk8s-rs-adds)
- [4. Differences in design](#4-differences-in-design)
- [5. Limits and scope of cdk8s-rs](#5-limits-and-scope-of-cdk8s-rs)
- [6. Sources, and what was not verified](#6-sources-and-what-was-not-verified)

## 1. Scope and method

| Project | What is compared | Version |
|---|---|---|
| cdk8s | The `cdk8s` library | 2.70.148 |
| | `cdk8s import`, from `cdk8s-cli` | 2.207.107 |
| | `constructs`, the library under it | 10.8.1 |
| cdk8s-rs | `cdk8s-core`, `cdk8s-helm` and `cdk8s-crdgen` | this repository |

Not compared:

- **cdk8s-plus**, a library of high-level constructs built on cdk8s;
- **the rest of the cdk8s CLI** (`init`, `synth`, validation plugins):
  [section 5](#5-limits-and-scope-of-cdk8s-rs) says what replaces it. The one
  exception is that `cdk8s synth` empties the output directory, which matters
  for the comparison of the output;
- **controllers and GitOps tools** that run in or against a cluster, such as
  Flux and Argo CD. Both projects stop once the YAML is written.

The statements about behaviour come from running both projects on the same
kind of input, or from reading their code.
[Section 6](#6-sources-and-what-was-not-verified) says which ones were only
read, and what was not verified.

Section 2 uses four results:

| Result | Meaning |
|---|---|
| **Equivalent** | Both meet the need, with no difference that matters in practice |
| **cdk8s goes further** | cdk8s covers a case, or catches a mistake, that cdk8s-rs does not |
| **cdk8s-rs goes further** | cdk8s-rs covers a case, or catches a mistake, that cdk8s does not |
| **Different design** | Both meet the need in different ways, each with its own costs |

There is no total: the rows do not have the same weight, and which ones matter
depends on the project.

## 2. Direct comparison

### Objects and types

| Capability | cdk8s | cdk8s-rs | Result |
|---|---|---|---|
| Kubernetes versions | `cdk8s import k8s@<version>` generates the types, with schemas from 1.14 to 1.38 | The `k8s-openapi` 0.29 crate, from 1.33 to 1.37, one version per program | cdk8s goes further |
| Required fields of built-in kinds | The TypeScript compiler refuses an object without them | A plain Rust struct refuses it too, but the usual `..Default::default()` hides it: a Deployment without a selector is written with `selector: {}` | cdk8s goes further |
| Required fields of a CRD | The TypeScript compiler refuses an object without them | The Rust compiler refuses it: the generated builder has no `build()` until they are all set, and the struct has no `Default` | Equivalent |
| Where a CRD can come from | A file, a URL, or a GitHub repository through doc.crds.dev | Local files | cdk8s goes further |
| Checking that generated code is up to date | Run the import again and compare | `cdk8s-crdgen --check` lists the differences and fails, for use in CI | cdk8s-rs goes further |
| String enums of a CRD | A TypeScript `enum` | A Rust `enum` | Equivalent |
| Integer enums of a CRD | A TypeScript `enum` | An `i64`: the allowed values are in its documentation, and are not checked | cdk8s goes further |
| Dates of a CRD | A `Date` | A `String`, not checked | cdk8s goes further |
| Integer-or-string fields of a CRD | A typed union when the schema spells it with a top-level `anyOf`, otherwise `any` | Always `IntOrString` | cdk8s-rs goes further |
| Numeric, length and item limits of a CRD | Not carried over: `size: 99` with a maximum of 3 is written | Checked at synthesis | cdk8s-rs goes further |
| `pattern` and CEL rules of a CRD | Not checked | Not checked; copied into the documentation of the field | Equivalent |
| `oneOf`, `anyOf`, `allOf` and `not` in a CRD | The fields are generated, the rule is dropped without a message | The same | Equivalent |
| Several versions of a CRD | One class per version; a deprecated one is not marked | One module per served version; using a deprecated one gives a compiler warning | cdk8s-rs goes further |

**About `oneOf`, `anyOf`, `allOf` and `not`.** In a valid
`apiextensions.k8s.io/v1` CRD, these can only restrict fields that are declared
outside them, for instance "set `a` or `b`". They cannot declare a type or a new
field, except in the integer-or-string pattern
([structural schemas](https://kubernetes.io/docs/tasks/extend-kubernetes/custom-resources/custom-resource-definitions/#specifying-a-structural-schema)).
So both generators keep every field and lose the rule, and the API server is
the first to report a violation. The two differ on a schema that does not
follow these rules, which an API server refuses in `v1`: for a `oneOf` of a
string and a boolean, cdk8s generates a union, and cdk8s-rs a free JSON value.

### Changing objects

| Capability | cdk8s | cdk8s-rs | Result |
|---|---|---|---|
| Editing an object after it is created | Methods for its metadata, and RFC 6902 JSON patches for the rest | Typed access to the whole object (`get_mut`), and closures on its JSON (`patch`); no RFC 6902 | Different design |
| Adding a field that the generated type does not know | A JSON patch works on a plain `ApiObject`. On an imported class, the field is dropped without a message | A `patch` closure adds it | cdk8s-rs goes further |
| One rule for many objects | Resolvers, called on every value of the app, or a walk through the construct tree | `iter_mut` for one type in a chart, or `App::transform`, called on the JSON of every object of the app | Different design |
| Leaving out an imported object | Remove it from the tree after the import. A name that matches nothing removes nothing, and says so only in the return value | Filter it before the import. A Helm exclusion must match exactly one object, or the build fails | Different design |
| Custom validation | `addValidation` on any construct; it runs at synthesis and sees the final state | `Resource::validate` at synthesis, but only on types you write yourself. Built-in kinds and CRD types take no custom validation, and a construct can only report problems while it is built | cdk8s goes further |
| Several errors at once | All the errors of `addValidation` together, with their paths. A dependency cycle, a duplicate id or a failed render stops at the first | Problems of all these kinds together, with their paths. Broken YAML stops at its first syntax error | cdk8s-rs goes further |

### Names, namespaces and labels

| Capability | cdk8s | cdk8s-rs | Result |
|---|---|---|---|
| Generated names | Path of the construct and a short hash, such as `shop-web-c8f3a1b2`: distinct paths give distinct names in practice. The hash can be turned off for a chart | Path only, such as `shop-web`, with a hash past 63 characters. Two paths can give one name (`a-b/c` and `a/b-c`): synthesis refuses it for two objects of one kind and namespace | Different design |
| Changing the naming rule | Override `generateObjectName` in a chart | Not possible: set each name | cdk8s goes further |
| Generated names of CronJobs | At most 52 characters, the Kubernetes limit | At most 63, as for other kinds: the API server refuses a CronJob between 53 and 63 | cdk8s goes further |
| Names for other uses | `Names.toDnsLabel` and `Names.toLabelValue`, with a length, a separator and extra parts | `Scope::name` and `Scope::name_for`: DNS labels, no options | cdk8s goes further |
| Default namespace of a chart | Written into every object without one, cluster-scoped ones such as a `ClusterRole` included | Written into namespaced kinds only | cdk8s-rs goes further |
| Labels and annotations of a chart | Labels; the object's own win | Labels and annotations; the object's own win | cdk8s-rs goes further |
| Syntax of namespaces, labels and annotation keys | Not checked: a namespace `Bad NS!` is written | Checked at synthesis. Object names are only checked for their length | cdk8s-rs goes further |

### Order and dependencies

In both projects, a dependency only orders the output. Neither waits for an
object to be ready in the cluster.

| Capability | cdk8s | cdk8s-rs | Result |
|---|---|---|---|
| Between two objects of a chart | `addDependency` orders them in the file | `depends_on` orders them in the file | Equivalent |
| Between two constructs | Yes: every object of one comes after every object of the other | No: declare each pair of objects | cdk8s goes further |
| Between two charts | Yes, with numbered file names (`0000-crds.k8s.yaml`) | No: refused with an error | cdk8s goes further |
| A chart inside a chart | Yes | No: an app is a flat list of charts | cdk8s goes further |

### Output

| Capability | cdk8s | cdk8s-rs | Result |
|---|---|---|---|
| Files | One per app, per chart (default) or per object, or a folder per chart. Any extension | One per app, per chart or per object in a folder per chart (default), or a path chosen for each object by a function of the app. The path must end in `.yaml` | cdk8s-rs goes further |
| Two objects with one file name | With one file per object, the second overwrites the first without a message: two ConfigMaps of one name in two namespaces leave one file | Refused with an error | cdk8s-rs goes further |
| The final objects as JSON, for a test or a tool | `Testing.synth(chart)` and `chart.toJson()` | `App::render()` | Equivalent |
| Where each final object belongs | Its chart and path are on the `ApiObject` in the tree. The file is not available | `App::render()` gives each object with its chart, its file and its identity (group, kind, namespace, name) | cdk8s-rs goes further |
| The YAML as text | `app.synthYaml()`, one text | `App::synthesize()`, one text per file | Equivalent |
| Same code, same output | Sorted keys and stable names | Sorted keys and stable names | Equivalent |
| Files left by an earlier run | `cdk8s synth` first deletes the whole output directory, files it did not write included. `app.synth()` alone keeps old files | Deletes only the files it wrote, and refuses to replace one that was edited since | cdk8s-rs goes further |

### Importing YAML

| Capability | cdk8s | cdk8s-rs | Result |
|---|---|---|---|
| Source | `Include` reads a file or a URL | `Include` takes the text, which the app reads from a file. No network | Different design |
| What an imported document becomes | An untyped object, kept as it was read. Any kind works | A Rust type, registered for its kind. An unknown kind is refused | Different design |
| Reading the YAML | YAML 1.1. Syntax errors are ignored and what could be read is kept; the last of two equal keys wins | YAML 1.1 as Kubernetes reads it. Syntax errors and duplicate keys are refused, and so are some valid but ambiguous values, such as an unquoted `08` | cdk8s-rs goes further |
| `kind: List`, and `generateName` without a name | A list stays one object, and both get a generated name | Refused | Different design |

**About fidelity.** cdk8s converts nothing, so an import cannot lose a field.
cdk8s-rs converts each document into a Rust type, which could lose one. It
therefore converts the object back, compares, and refuses the document if a
field is missing. This check makes up for a risk that typed imports create; it
is not an advantage over an untyped import. What the types bring is that
imported objects can then be edited like the others. A kind can also be declared
untyped, with `untyped_resource!`, and is then kept as it was read.

### Rendering Helm charts

Both run `helm template` when the app runs, and add the objects to a chart.

| Capability | cdk8s | cdk8s-rs | Result |
|---|---|---|---|
| Where the chart comes from | A directory, an archive, a repository or an OCI registry | A local directory | cdk8s goes further |
| Types for the values | `cdk8s import helm:` generates them from the chart's `values.schema.json` | None: any serializable value, which you type yourself. Helm still checks it against the schema | cdk8s goes further |
| Other options of Helm | `helmFlags` takes any | None beyond those of the API | cdk8s goes further |
| Version of Helm | Whichever binary you give | Helm 4.3.3 only, checked before the first render | Different design |
| Kubernetes version and APIs seen by the chart | Helm's defaults, unless you pass `helmFlags` | Must be given (`Cluster`) | Different design |
| CRDs in `crds/` | Left out, unless you pass `--include-crds` | Kept by default; can be left out, or be the only ones kept | Different design |
| Hooks | Become ordinary objects, test pods included, unless you pass `--no-hooks` | Refused by default. Can be left out, or kept for install and upgrade hooks only | cdk8s-rs goes further |
| Namespace | Set for Helm and for the chart separately. If they differ, templates see one and objects without a namespace get the other | One setting for both | cdk8s-rs goes further |
| How values reach Helm | In a file, in a private temporary directory deleted after the render | On its standard input: never written to disk | cdk8s-rs goes further |
| Large or endless renders | At most 10 MiB of output; no time limit | 64 MiB and 120 seconds by default, both configurable | cdk8s-rs goes further |
| A render that fails | The error is Helm's own message, in full | The error says where the failure is, without quoting Helm, whose message can contain values. The full text needs an explicit call | Different design |

## 3. What cdk8s-rs adds

These are guarantees rather than features to tick off, and cdk8s has no direct
counterpart. Where cdk8s behaves differently on the same input, the text says
so.

### Helm charts that change on every render

Some charts draw a random password, generate a certificate or print the date.
Their output changes on every synthesis, even when nothing else did.

`cdk8s-helm` renders each chart twice, in the time zones `UTC` and
`Pacific/Kiritimati`, and fails with `ErrorKind::NotDeterministic` when the
two results differ. `skip_determinism_check(reason)` turns this off for one
chart, and requires a reason.

**This detects differences; it does not prove that a chart is deterministic.**

- A time to the second, printed in a fixed time zone, passes when both renders
  fall in the same second.
- A date without a time passes when it is the same day in both time zones.
- A branch on `lookup` passes, since `helm template` never contacts a cluster.
- A fixed date shown in local time is refused although it is stable.
- Each chart costs one more run of Helm.

### One definition per object

Synthesis refuses two objects of the same group, kind, namespace and name,
anywhere in the app. cdk8s reports nothing: it writes both, or one over the
other when each object has its own file.

The check covers one app. It says nothing of objects that another app or
another tool manages, nor of a name used elsewhere, such as in a selector.

### References that stay true

A construct often gives the name of its Service to another one. In cdk8s-rs,
once an object is added:

- its API version, kind and name cannot change. A patch or a transform that
  changes them is an error. In cdk8s, a JSON patch can change them, and the
  object in the code keeps the old name;
- its namespace can still change through a patch, unless a reference was
  asked for it (`ObjectRef::namespace`). Synthesis then fails rather than let
  the two disagree.

A reference also carries the Rust type of its object, so a construct can ask for
a Service and nothing else. Names written as plain text are not checked.

### An output directory that is safe to commit

`App::synth()` keeps a list of the files it wrote, with their hashes. It

- removes its own old files, and no other;
- refuses to replace a file that was edited or that it did not write;
- refuses symbolic links, which cdk8s follows;
- puts everything back if writing fails, or says that it could not, and repairs
  an interrupted run at the next one.

Limits: on Windows, the protection against links is weaker, and the tests on
links do not run there. Two syntheses writing to one directory at the same time are not
supported. During a run, the directory can hold a mix of old and new files:
commit it only after a success.

### Numbers

Synthesis refuses NaN and the infinities, which JSON does not have; cdk8s
writes `.nan` and `.inf`. Integers up to 64 bits are written exactly;
JavaScript rounds those above 2⁵³, so 9007199254740993 becomes
9007199254740992 in cdk8s.

A NaN that was already turned into `null`, for instance by building a JSON
value from it, cannot be detected.

### Errors that do not show contents

Manifests and Helm values can hold secrets. The errors of the YAML import, of
Helm rendering and of synthesis give paths, keys, kinds, names and counts, not
the contents of the fields. Helm's own messages are only available through
methods whose names end in `_sensitive`.

This covers the messages of cdk8s-rs, not those of your own validations and
transforms. Printing a Secret with `{:?}` still shows its data, and the output
holds the Secrets of the app, as with any tool.

### Imports and Helm renders without silent losses

- `Include::all_or_nothing` adds every document or none. Helm charts always
  work this way.
- Helm can succeed and still report on its error output that it dropped an
  object. cdk8s-rs accepts only the messages it knows to be harmless, and fails
  on any other; cdk8s ignores this output when Helm succeeds. The cost is that
  a harmless message that Helm has not been seen to write also fails the build.
- `expect_version` and `expect_digest` check that a vendored chart is the
  expected one.

## 4. Differences in design

**One language, no Node.js.** cdk8s is written in TypeScript and offers Python,
Java and Go through jsii, which runs Node.js behind the program. A team can pick
its language, and share constructs between languages. cdk8s-rs is for Rust
only, and an app is an ordinary Cargo binary. The price is Rust itself, and its
compile times.

**A tree, or values added to a chart.** In cdk8s, constructs form a tree that
any part of the program can walk and change, as in the AWS CDK. In cdk8s-rs, a
construct is a value: it adds its objects to a chart, and returns what its
`Output` type says. This makes the contract of a construct explicit, and makes
it impossible to reach into one for something it did not return. Reaching
into constructs is sometimes exactly what one needs, and then the tree is more
convenient.

**Values known early.** cdk8s has `Lazy` values, computed at synthesis. In
cdk8s-rs, a value is computed before the object is added; `get_mut`, `patch`
and transforms make later changes.

**Strict or permissive.** cdk8s writes what it is given and leaves the checks to
validations, plugins and the API server. cdk8s-rs refuses what it cannot
represent or finds ambiguous: a kind that is not registered, a Helm hook without
a policy, an unquoted `on:` key. That catches mistakes early, and also means
more work before an existing manifest or chart is accepted.

**No network.** cdk8s can fetch manifests, CRDs and charts, some of them at each
synthesis. cdk8s-rs reads local files only: what it uses is downloaded beforehand
and committed. Synthesis then works offline and cannot change because a server
did; updating is a separate step, for you to organize.

**Separate crates.** In cdk8s, `Include` and `Helm` are part of the main
library. In cdk8s-rs, YAML import and the built-in kinds are optional features
of the core, and Helm is a crate of its own.

## 5. Limits and scope of cdk8s-rs

Each entry is one of:

- **Out of scope**: the project does not plan to provide it.
- **Partly covered**: the need is met in some cases, or in another way.
- **Limitation**: something is missing or behaves less well.

### Out of scope

| Topic | What it means for you | Alternative |
|---|---|---|
| High-level constructs, like cdk8s-plus | You describe Deployments, Services and so on field by field | Write constructs for your own conventions; [`examples/shop`](../examples/shop) has some |
| Languages other than Rust | The whole team writes Rust | cdk8s |
| Fetching at synthesis (repositories, OCI registries, URLs) | Charts, manifests and CRDs are downloaded beforehand | `helm pull --untar`, `curl`, and commit the result |
| Writing a Helm chart (`cdk8s synth --format helm`) | The output is plain YAML, with no chart to give to Helm users | cdk8s |

### Partly covered

| Topic | What it means for you | Alternative |
|---|---|---|
| Command line (`init`, `synth`, `cdk8s.yaml`) | No project template, no `--stdout`, no configuration file | `cargo new` and `cargo run`; `App::synthesize()` gives the YAML to print. The [tutorial](tutorial/README.md) starts from an empty project |
| Policy checks (`cdk8s synth --validate` and its plugins) | No plugins | A transform can inspect each object and return an error. For the rest, kubeconform or a server-side dry run in CI |
| CRD schemas | `pattern`, CEL rules, formats, integer enums, `oneOf`, `anyOf`, `allOf` and `not` are not checked at synthesis | A server-side dry run, on a cluster that has the CRD |
| Kubernetes versions | 1.33 to 1.37, one per program. What only exists in another version has no type | A `patch` for a field, `untyped_resource!` for a kind |
| Helm charts as archives | A `.tgz` must be unpacked first | `tar` or `helm pull --untar` |
| Typed Helm values | A wrong key is only found if the chart has a schema | Write a struct for the values you use |
| Validation in a construct | Later changes to its objects are not seen by the construct | `Resource::validate` on your own types, or a transform |

### Limitations

| Topic | What it means for you | Alternative |
|---|---|---|
| Names of CronJobs | A generated name can have up to 63 characters, but Kubernetes accepts at most 52 for a CronJob. Synthesis does not warn; the API server refuses the object. This needs a long chart name or a deep construct | Set `metadata.name`, or use shorter ids |
| Required fields of built-in kinds | `..Default::default()` hides a forgotten one | List every field in the struct where it matters; a server-side dry run finds the rest |
| Order between charts or constructs, and nested charts | You cannot say that a chart of CRDs comes before the others. This matters if you apply the files in order with kubectl | Put the objects in one chart, apply in several steps, or use the ordering of your deployment tool |
| Naming rule | It cannot be changed for a chart | Set names in your constructs, for instance from `Scope::name` |
| Compile time | Types generated from large CRDs are slow to compile: 40 seconds and 1.6 GiB for all of Kyverno's, in our measurement | Keep generated types in their own crate, so that they are only built when they change |
| Platforms | Tested on Linux, macOS and Windows, but the real Helm is only tested on Linux | Render Helm charts on Linux |
| Maturity | A prototype. Its first version on crates.io is being prepared, and the API can change | cdk8s, whose packages are published |

### Moving an existing cdk8s project

There is no converter: the code is rewritten in Rust. To see whether the result
can be the same, the output of two private projects built with cdk8s was
rebuilt with cdk8s-rs and compared object by object.

| | First project | Second project |
|---|---|---|
| Objects | 249 | 405 |
| Found with the same identity | 249 | 405 |
| Identical once the YAML is read | 242 | 399 |
| Different on purpose: Helm hook annotations removed | 6 | 6 |
| Different spelling of one quantity (`1` and `"1"`) | 1 | 0 |

File paths were reproduced exactly, with a layout written for each project. The
text of the YAML is another matter. It was compared for the second project only:
353 of the 405 files differed in style, for instance in the indentation of lists.
Expect one large diff when switching.

These are measurements of two projects with earlier versions of both tools, not
a promise for others. They do not cover encrypted secrets or a deployment to a
cluster.

## 6. Sources, and what was not verified

**cdk8s.** The published npm packages listed in
[section 1](#1-scope-and-method) were run with Node.js 22.24, without network
except for `cdk8s import k8s`. The code of these packages was read, and that of
`json2jsii` 0.5.19, which generates the imported types. Helm was the real 4.3.3
for the chart sources, options, hooks and CRDs, and a stand-in script for the
rest.

**cdk8s-rs.** Its behaviour comes from the tests of the crates, from the same
inputs given to both projects, and from its code.

**Kubernetes.** The limit on CronJob names and the rules on `oneOf`, `anyOf` and
`allOf` were checked against an API server 1.35.0.

Read in the code or the documentation, but not run:

- cdk8s: charts from a repository or an OCI registry, CRDs from a URL or
  GitHub, and Kubernetes schemas other than 1.38;
- cdk8s-rs: its behaviour on Windows and macOS.

Not verified:

- required fields, enums and errors of cdk8s in Python, Java and Go. Section 2
  describes TypeScript;
- how cdk8s behaves on Windows and macOS;
- cdk8s-plus, and the validation plugins of the cdk8s CLI;
- compile and run times of the two projects side by side.

**Keeping this document current.** When a change adds, removes or alters
something described here, update it in the same branch, after checking the code
or the behaviour. When the reference version of cdk8s changes, check its side
again.
