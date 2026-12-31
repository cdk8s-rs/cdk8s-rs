# shop — example cdk8s-rs app

An online shop: a storefront and a catalog, a cache, a TLS certificate and a
route of the shared Gateway, all in one namespace.

```bash
cargo run      # writes dist/ (needs Helm 4.3.3 on PATH, or HELM=/path/to/helm)
cargo test     # everything that needs no Helm
PATH=/dir/of/helm-4.3.3:$PATH cargo test -- --include-ignored   # all of it
```

Synthesis needs no cluster and no network: Helm renders the local chart
from `charts/cache`. Running it twice produces the same bytes.

## What it shows

| What | Where | Checked by |
|---|---|---|
| A reusable, typed construct, used twice | `src/web_service.rs` (`WebService`: Deployment, Service, NetworkPolicy) | its unit tests; `tests/policies.rs` |
| Types generated from CRDs, as a batch | `../shop-crds`: cert-manager's `Certificate` and Gateway API's `HTTPRoute`, one module each, in their own crate | `../shop-crds/tests/drift.rs` (the generated code matches the generator), `../shop-crds/tests/sources.rs` (the vendored CRDs match their checksums) |
| A local Helm chart, imported as typed objects | `charts/cache` (helpers, values schema, checksum of its ConfigMap, a `helm test` pod), wrapped in the `Cache` construct of `src/cache.rs`: test pod left out, the chart's NetworkPolicy excluded and replaced, a typed edit of the rendered Deployment | `tests/app.rs` (`the_cache_chart_is_rendered_typed_and_adapted`) |
| YAML written elsewhere, imported with `Include` | `manifests/storefront-ops.yaml` (an autoscaler and a disruption budget), imported in `src/lib.rs`, then edited with types | `tests/app.rs` (`the_operations_yaml_is_imported_and_edited_with_types`) |
| An app-wide transform | `src/pinning.rs`: every image pinned by `images.lock`, whoever created the object; an image missing from the lock fails | its unit tests; `tests/app.rs` (`every_image_is_pinned_by_the_lock_whoever_created_the_object`); `tests/errors.rs` |
| A custom layout | `src/layout.rs` (`ByNamespace`): `<namespace>/<kind>-<name>.yaml`, `cluster/` for objects without a namespace: in this app, cluster-scoped ones only, as `tests/app.rs` checks after rendering | its unit tests; `tests/app.rs` (`objects_are_laid_out_by_namespace`); the golden files |
| Mistakes caught by the compiler | `src/compile_errors.rs`: a required field left out, a value outside a CRD's enum, a reference to the wrong kind | its doctests (`compile_fail` with the error code), with a positive control |
| Mistakes caught by the synthesis | a value outside a CRD's range, an image missing from the lock, two objects with one identity, values outside the chart's schema | `tests/errors.rs`, each with its exact message |
| The rendered app, inspected before it is written | `App::render`: each object's final JSON, chart and file, what `synthesize` writes as YAML; the directory convention of `ByNamespace` checked with `ApiObject::namespaced`, which the layout cannot see | `tests/app.rs` (`every_object_is_in_the_directory_of_its_namespace_or_in_cluster_if_cluster_scoped`, `render_gives_what_the_synthesis_writes`); `tests/errors.rs` (rendering fails with the problems of the synthesis) |
| Determinism, locked output | `tests/golden/by-namespace/`, `tests/golden/single-file/` | `tests/golden.rs`, `tests/cli.rs` (the real binary, twice) |

The tests marked `#[ignore = "needs Helm 4.3.3 on PATH"]` run with
`--include-ignored`; the CI runs them.

## Inputs

Every input is local or public, and pinned:

- `../shop-crds/crds/`: cert-manager v1.22.0's `Certificate` and Gateway API
  v1.6.3's `HTTPRoute`, both Apache-2.0. `crds/SOURCES` gives the source and
  the SHA-256 of each file.
- `charts/cache`: a chart written for this example (Valkey 8.1.3).
- `images.lock`: the digest of each image. **The digests are made up** for
  the example; a real project records the real ones.
- `manifests/storefront-ops.yaml`: written for this example.

## Updating the CRDs

1. Replace or add a file in `examples/shop-crds/crds/`, and record its
   source and checksum in `crds/SOURCES`.
2. Regenerate the Rust types from the workspace root:

   ```bash
   cargo run -p cdk8s-crdgen -- examples/shop-crds/crds/*.yaml --out-dir examples/shop-crds/src/crds
   ```

3. `cargo build` points at every use of a field that was renamed or removed.
4. Review the diff of the generated code, and of `tests/golden/` if the output
   changed (`UPDATE_GOLDEN=1 cargo test -p shop --test golden -- --include-ignored`).

`examples/shop-crds/tests/drift.rs` fails if step 2 is forgotten, and
`tests/sources.rs` if step 1 is.

## Limits

- The cache's chart is a directory: cdk8s-helm does not read packaged
  (`.tgz`) charts yet.
- Helm is required, at exactly version 4.3.3, for `cargo run` and for the
  tests that synthesize the whole app.
- When Helm refuses the chart's values, the problem says where (the property
  of the chart's schema), not what: Helm's messages may quote values, so
  cdk8s-helm keeps them behind `SensitiveDiagnostics`.
