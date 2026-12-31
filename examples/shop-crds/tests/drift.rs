//! Fails when the committed generated code no longer matches the vendored
//! CRDs or the generator, like `cdk8s-crdgen crds/*.yaml --out-dir src/crds --check`.
//! Regenerate from the workspace root with:
//! `cargo run -p cdk8s-crdgen -- examples/shop-crds/crds/*.yaml --out-dir examples/shop-crds/src/crds`

use std::fs;
use std::path::Path;

use cdk8s_crdgen::{BatchOptions, Input, generate_batch, output};

#[test]
fn generated_types_are_up_to_date() {
    // `cargo test` runs in the package directory: relative paths, as the command uses.
    let mut files: Vec<_> = fs::read_dir("crds")
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "yaml"))
        .collect();
    files.sort();
    let sources: Vec<(String, String)> = files
        .iter()
        .map(|p| (p.file_name().unwrap().to_str().unwrap().to_owned(), fs::read_to_string(p).unwrap()))
        .collect();
    let inputs: Vec<Input<'_>> = sources.iter().map(|(name, yaml)| Input::new(name, yaml)).collect();
    let batch = generate_batch(&inputs, &BatchOptions::new()).unwrap();
    let plan = output::plan(&batch, Path::new("src/crds")).unwrap();
    let differences: Vec<String> = plan.differences().iter().map(ToString::to_string).collect();
    assert!(plan.is_up_to_date(), "src/crds is stale, regenerate it (see this file's header): {differences:?}");
}
