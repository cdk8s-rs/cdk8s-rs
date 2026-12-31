//! The exact files of a generated batch, compiled as a consumer crate:
//! a 253-byte CRD name, the longest Kubernetes accepts, whose plural is a
//! Windows device name (directory `_nul.<group>`), with the registry.
//!
//! The files are written to a temporary crate, built by Cargo (edition 2024,
//! `#![deny(warnings)]`, offline, with the versions of the workspace's
//! `Cargo.lock`), and removed. Built dependencies are cached under
//! `CARGO_TARGET_TMPDIR`, so only the first run compiles them.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use cdk8s_crdgen::{BatchOptions, Input, generate_batch};

const CON: &str = include_str!("fixtures/batch-inputs/console.yaml");
const WIDGETS: &str = include_str!("fixtures/widgets.yaml");

/// A 253-byte `metadata.name` with plural `nul` and 63-byte labels, and its group.
fn longest_name() -> (String, String) {
    // Hyphens give `__` in the module name, which needs the index's
    // `#[allow(non_snake_case)]`.
    let label = format!("{}-{}", "a".repeat(31), "a".repeat(31));
    let group = format!("{label}.{label}.{label}.{}", "b".repeat(57));
    let name = format!("nul.{group}");
    assert_eq!(name.len(), 253);
    (name, group)
}

/// Removes the directory when the test ends, also on failure.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_generated_batch_with_the_longest_name_compiles_with_warnings_denied() {
    let (name, group) = longest_name();
    let long = CON
        .replace("con.example.com", &name)
        .replace("group: example.com", &format!("group: {group}"))
        .replace("kind: Console, plural: con", "kind: Nul, plural: nul");
    let inputs = [Input::new("long.yaml", &long), Input::new("console.yaml", CON), Input::new("widgets.yaml", WIDGETS)];
    let batch = generate_batch(&inputs, &BatchOptions::new().registry(true)).unwrap_or_else(|e| panic!("{e}"));
    let long_module = batch.modules().iter().find(|m| m.crd_name() == name).unwrap();
    assert_eq!(long_module.file().path(), format!("_{name}/mod.rs"));
    assert_eq!(long_module.file().path().split('/').next().unwrap().len(), 254);

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest_dir.parent().unwrap().parent().unwrap();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let root = TempDir(tmp.join(format!("batch-compile-{}", std::process::id())));
    let _ = fs::remove_dir_all(&root.0);

    // The exact files of the batch, under `src/crds/`.
    for file in batch.files() {
        let path = root.0.join("src/crds").join(file.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, file.contents()).unwrap();
    }
    let core = workspace.join("crates/cdk8s-core");
    fs::write(
        root.0.join("Cargo.toml"),
        format!(
            "[package]\nname = \"batch-consumer\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n\
             [dependencies]\n\
             cdk8s-core = {{ path = {core:?}, features = [\"include\"] }}\n\
             k8s-openapi = {{ version = \"0.29\", features = [\"latest\"] }}\n\
             serde = {{ version = \"1\", features = [\"derive\"] }}\n\
             serde_json = \"1\"\n\n[workspace]\n"
        ),
    )
    .unwrap();
    fs::copy(workspace.join("Cargo.lock"), root.0.join("Cargo.lock")).unwrap();
    // Every module and the registry are used, so nothing is dead code.
    let long_type = format!("crds::{}::v1::Nul", long_module.module_name());
    fs::write(
        root.0.join("src/lib.rs"),
        format!(
            "#![deny(warnings)]\n\n\
             pub mod crds;\n\n\
             pub fn kinds() -> cdk8s_core::Kinds {{\n    crds::kinds::register(cdk8s_core::Kinds::new())\n}}\n\n\
             pub fn longest() -> {long_type} {{\n    {long_type}::default()\n}}\n\n\
             pub fn console() -> crds::con_example_com::v1::Console {{\n    Default::default()\n}}\n"
        ),
    )
    .unwrap();

    let target = tmp.join("batch-compile-target");
    let (ok, stderr) = build(&root.0, &target);
    assert!(ok && !stderr.contains("warning"), "{stderr}");

    // Negative control: without `#[allow(non_snake_case)]`, the module
    // names with `__` are refused, so warnings are indeed denied.
    let index = root.0.join("src/crds/mod.rs");
    let without = fs::read_to_string(&index).unwrap().replace("#[allow(non_snake_case)]\n", "");
    fs::write(&index, without).unwrap();
    let (ok, stderr) = build(&root.0, &target);
    assert!(!ok && stderr.contains("non_snake_case"), "{stderr}");

    let path = root.0.clone();
    drop(root);
    assert!(!path.exists());
}

/// `cargo build` of the crate at `root`: (success, stderr).
fn build(root: &Path, target: &Path) -> (bool, String) {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(root)
        .args(["build", "--offline", "--quiet", "--target-dir"])
        .arg(target)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()
        .unwrap();
    (output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned())
}
