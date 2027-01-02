# AGENTS.md — rules for agents working on cdk8s-rs

These rules are written for agents. The technical ones (§ 3 to § 7) hold for
every change, in every crate. They complement `README.md` (usage),
`CONTRIBUTING.md` (how anyone contributes) and `docs/ARCHITECTURE.md`
(design); they do not repeat them. If a rule here conflicts with a
documented decision, stop and report the conflict; do not pick one.

## 1. Start from the repository, not from memory

- Before changing anything, read the current state: `git status`, the branch,
  `Cargo.toml` (workspace members, features), `.github/workflows/ci.yml`,
  `README.md`, `docs/ARCHITECTURE.md`, and the code and tests you will touch.
- Summaries of earlier sessions are hints, not facts. Verify every API,
  guarantee or file they mention in the code before relying on it.
- Untracked documents under `docs/` are working notes: read them when
  relevant, never stage or commit them unless explicitly asked.

## 2. Contribution discipline

- One branch per step, created from an up-to-date `main`. Never work on
  `main` itself.
- Never commit, push, merge or rebase a shared branch without an explicit
  request in the current conversation. Approval of one step does not carry
  over to the next.
- Commit messages are `<area>: <imperative summary>`, where the area is a
  crate, `docs`, `ci`…, then a body explaining what changed and why.
- Stay within the requested scope. If a fix outside it is needed, explain
  why and ask before doing it. Do not reformat, rename or edit unrelated
  files.
- A change that a particular project or the deferred GitOps layer
  (`docs/ARCHITECTURE.md` § 2) needs in `cdk8s-core`, `cdk8s-helm` or
  `cdk8s-crdgen` is its own step. It goes there only if users without Flux
  would use it, and its tests in that crate use no GitOps vocabulary.
- Each crate under `crates/` keeps its tests, fixtures and own documentation
  (README, rustdoc) in its directory, and reads no file outside it.
- `cdk8s-core`, `cdk8s-helm` and `cdk8s-crdgen` can be published: do not put
  `publish.workspace = true` back in their `Cargo.toml`. The examples must stay
  unpublishable: they inherit `publish = false` from the workspace.
- `templates/app` depends on the crates of crates.io, because its users have
  no others. Its versions change after a publication, in a step of its own,
  never with the version of the workspace (`templates/README.md`).
- Never weaken an existing guarantee, test or check silently. Any change to
  a public API, a documented guarantee, a dependency or the CI is listed
  explicitly in the final report, with its reason.
- Do not modify golden files (`UPDATE_GOLDEN=1`) unless the output change is
  intended and explained; generated code must match its generator
  (`scripts/gen-kinds.py --check`, the drift tests).

## 3. Validation

Run, after each meaningful change and before every report, the checks that
cover the code touched; before a step is presented as finished, run all of
them. They are the CI's:

```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked -p cdk8s-core --all-targets --features include -- -D warnings
cargo clippy --locked -p cdk8s-core --all-targets --features include,k8s-openapi -- -D warnings
cargo clippy --locked -p cdk8s-helm --all-targets --features k8s-openapi -- -D warnings
cargo test --locked --workspace
cargo test --locked -p cdk8s-core --features include
cargo test --locked -p cdk8s-core --features include,k8s-openapi
cargo test --locked -p cdk8s-core --features include,serde_json/arbitrary_precision
cargo test --locked -p cdk8s-core --features include,serde_json/preserve_order
cargo test --locked -p cdk8s-helm --features k8s-openapi
CDK8S_HELM=/path/to/helm-4.3.3 cargo test --locked -p cdk8s-helm -- --include-ignored
PATH=/dir/of/helm-4.3.3:$PATH cargo test --locked -p tutorial -- --include-ignored
PATH=/dir/of/helm-4.3.3:$PATH cargo test --locked -p shop -- --include-ignored
python3 scripts/gen-kinds.py --check
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc --locked -p cdk8s-core --no-deps --features include
scripts/check-boundaries.sh
cargo package --locked -p cdk8s-core
cargo package --locked -p cdk8s-helm --config 'patch.crates-io.cdk8s-core.path="crates/cdk8s-core"'
cargo package --locked -p cdk8s-crdgen --config 'patch.crates-io.cdk8s-core.path="crates/cdk8s-core"'
examples/tutorial/follow.sh
templates/test.sh
```

`cargo package` refuses uncommitted changes: before a commit, run it on a
copy. `follow.sh` and `templates/test.sh` need the network, and the latter
needs cargo-generate 0.26.1, and Python 3 on Linux and macOS. All of them run
with the Rust version of the CI's `check` job. The minimum version,
`rust-version` in `Cargo.toml`, has its own commands:

```bash
cargo +1.89.0 check --locked -p cdk8s-core
cargo +1.89.0 check --locked -p cdk8s-helm
cargo +1.89.0 check --locked -p cdk8s-crdgen
cargo +1.89.0 test --locked --workspace
cargo +1.89.0 test --locked -p cdk8s-core --features include
RUSTUP_TOOLCHAIN=1.89.0 templates/test.sh --no-lint
```

The CI also runs the first `clippy` command, the first `test` command and
`templates/test.sh` on macOS and Windows. A report says which platforms were
really run: a cross-compilation or Wine is not a run on Windows.

- The step that creates a crate adds its commands here and to the CI. They
  cover each feature set the crate supports, with `-p`, because the workspace
  runs unify features. The same step makes sure `scripts/check-boundaries.sh`
  checks the crate's rules (`docs/ARCHITECTURE.md` § 2).
- `#[ignore]` tests that need an external tool or corpus (`CDK8S_HELM`,
  `CDK8S_YAML_CORPUS`, `CDK8S_KUBECTL`) count as run only if they were run
  with it. The same holds for checks against projects outside this
  repository.
- A test that depends on timing, threads or processes is repeated (at least
  10 runs, with `--test-threads=16`) before it is called stable.
- Passing CI shows that these checks pass, nothing more. It is never
  presented as proof that a guarantee holds.

## 4. Invariants and shared rules

- A check made before an operation and the operation itself use the same
  function. Never re-implement a rule (identity, naming, id registration,
  validation, normalization) in a second place; extract it and call it from
  both.
- Before claiming that an operation is atomic or leaves no partial state,
  list every way it can fail, including during the effective step (e.g.
  registration), and test each one: after the failure, assert that the
  state is exactly the initial one.
- When changing a rule, find every caller and every test that relies on it
  (`grep` the function and its messages), and check the existing invariants
  still hold, including in other crates and in the writer.
- Every bug found, in review or otherwise, gets a regression test that fails
  without the fix.

## 5. Tests

- Test the contract, not the implementation: malformed, empty, extreme and
  hostile input; collisions; invalid paths and names; failures at every
  intermediate step; repeated and concurrent calls where relevant.
- Each test of a refusal asserts the specific reason (kind, message or
  problem), not only that something failed.
- A claim of compatibility with an external tool (Helm, Kubernetes,
  `sigs.k8s.io/yaml`, Go's `filepath.Match`…) names the exact version and is
  backed by differential tests against that tool. Report which behaviours
  were compared and which were not; never call partial coverage
  "compatible".
- Measurements of external tools are reproducible: state the version, the
  command and the input.

## 6. Untrusted data and secrets

- Manifests, values, chart files, YAML, process output (stdout, stderr,
  comments, file names it reports) and environment are untrusted.
- Never use data the user or a chart can control as proof of provenance,
  identity or success. If a tool's output is used as evidence, show why it
  cannot be forged (and check it on the binary in use), or fail closed.
- Ordinary errors, problems, `Display` and `Debug` are built from a closed
  list of facts (stages, kinds, counts, sizes, paths and identities chosen
  or validated by us, fixed sentences). Never copy, filter, mask or truncate
  a third-party message, a value or a manifest into them. Sensitive content
  is reachable only through explicitly named accessors (`*_sensitive`).
- Every new type that carries such data gets a manual `Debug`, and tests
  that place markers in values, manifests and stderr and assert they never
  appear in `Display`, `Debug`, `{:#?}` or problems, with a positive control.
- When integrity or secrecy is at stake and a case cannot be decided, fail
  with an explicit error.

## 7. Architecture

- Respect the crate boundaries and their check, `scripts/check-boundaries.sh`
  (`docs/ARCHITECTURE.md` § 2):
  - `cdk8s-core` knows nothing of Helm or GitOps, depends on no other crate
    of the workspace, and depends on k8s-openapi only through its feature;
  - `cdk8s-helm` depends on no crate of the workspace but the core;
  - `cdk8s-crdgen` links no crate of the workspace;
  - `cdk8s-gitops` links no tooling, and no network client. The script
    checks this against a list of known crate names: it is a guard, not a
    proof that the code never reaches the network;
  - `cdk8s-gitops` links `cdk8s-flux-crds` and k8s-openapi only through
    its `k8s-openapi` feature, which is off by default. Its base compiles
    without that feature;
  - `cdk8s-gitops-cli` uses `cdk8s-gitops` with `default-features = false`,
    and links no Kubernetes types, directly or through another crate.

  Never weaken a rule of the script to make a change pass.
- No Node.js, npm or jsii anywhere, and no JavaScript in the repository.
- No content of a private repository goes into this repository, its commit
  messages included: no manifests, values or secrets copied from it, no
  repository or host names, no proprietary charts. Fixtures are written for
  the test. They may reuse the names of objects from public charts, as
  `crates/cdk8s-core/tests/layout.rs` does.
- `unsafe` is forbidden (workspace lint).
- A new dependency, feature or public item needs a stated reason and is
  reported. Prefer the standard library and existing workspace dependencies.
- Process execution, the private sandbox and the sensitive-data rules of
  `cdk8s-helm` are not bypassed: values go to Helm on stdin, never to disk,
  the environment or the command line.

## 8. Final report

At the end of every significant task, report, in this order:

1. **Changes**: what was done, and the important technical decisions.
2. **Files**: modified, added, removed.
3. **Commands run**: each command actually executed and its result (counts
   of passed, failed and ignored tests; diagnostics). Say which were not run
   and why.
4. **Guarantees**, each labelled with its evidence:
   - *tested*: name the test(s);
   - *inspected*: code read, not executed;
   - *assumed*: relied on without verification;
   - *not verified*: known gap.
5. **Limits**: known limitations and open questions.
6. **API, guarantee and dependency changes**, or "none".
7. **Git state**: branch, modified, staged and untracked files, commits.

Never hide a failure, a skipped check or a test that was not run. If a
result is uncertain, say so.
