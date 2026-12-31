//! Security tests of the output writer, through `App::synth()`.
//!
//! Each test runs in its own sandbox holding the output directory `dist/` and
//! a sibling `outside/` that must never change. The rules under test are in
//! `docs/ARCHITECTURE.md`, section "Output writer". Fault injection (errors
//! and crashes at every step) is tested in `src/output.rs`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use cdk8s_core::{App, Chart, Error, Layout, Resource};
use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Default, Serialize)]
struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    labels: BTreeMap<String, String>,
}

#[derive(Default, Serialize)]
struct ConfigMap {
    metadata: Meta,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    data: BTreeMap<String, String>,
}

impl Resource for ConfigMap {
    const API_VERSION: &'static str = "v1";
    const KIND: &'static str = "ConfigMap";
    const NAMESPACED: bool = true;

    fn name(&self) -> Option<&str> {
        self.metadata.name.as_deref()
    }
    fn set_name(&mut self, name: String) {
        self.metadata.name = Some(name);
    }
}

fn config_map(name: Option<&str>, value: &str) -> ConfigMap {
    ConfigMap {
        metadata: Meta { name: name.map(Into::into), ..Default::default() },
        data: [("key".into(), value.into())].into(),
    }
}

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("writer").join(name);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("dist")).unwrap();
        fs::create_dir_all(root.join("outside")).unwrap();
        fs::write(root.join("outside/victim.yaml"), "precious\n").unwrap();
        Self { root }
    }

    fn dist(&self) -> PathBuf {
        self.root.join("dist")
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap()
    }

    /// `shop` chart with one ConfigMap per `(id, value)`.
    fn app(&self, objects: &[(&str, &str)]) -> App {
        let mut chart = Chart::new("shop");
        for (id, value) in objects {
            chart.add(id, config_map(None, value));
        }
        let mut app = App::new().outdir(self.dist());
        app.add(chart);
        app
    }

    /// Everything under the sandbox, symbolic links included, not followed.
    fn snapshot(&self) -> BTreeMap<PathBuf, String> {
        let mut out = BTreeMap::new();
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path.strip_prefix(&self.root).unwrap().to_path_buf();
                let meta = fs::symlink_metadata(&path).unwrap();
                let node = if meta.file_type().is_symlink() {
                    format!("link to {}", fs::read_link(&path).unwrap().display())
                } else if meta.is_dir() {
                    stack.push(path);
                    "dir".to_owned()
                } else {
                    fs::read_to_string(&path).unwrap()
                };
                out.insert(rel, node);
            }
        }
        out
    }

    /// Runs `synth()`, expects it to fail, and checks that nothing changed.
    fn refused(&self, app: &App) -> String {
        let before = self.snapshot();
        let error = app.synth().expect_err("synth must refuse");
        assert_eq!(self.snapshot(), before, "a refused synth changed the sandbox: {error}");
        assert!(matches!(error, Error::Output(_) | Error::Invalid(_)), "{error:?}");
        error.to_string().replace(std::path::MAIN_SEPARATOR, "/")
    }
}

fn index_of(sandbox: &Sandbox) -> Vec<(String, String)> {
    let index = sandbox.read("dist/.generated-files");
    let mut lines = index.lines();
    assert!(lines.next().unwrap().starts_with("# cdk8s-rs generated files, format 1."), "{index}");
    lines.map(|line| line.split_once("  ").map(|(h, p)| (h.to_owned(), p.to_owned())).unwrap()).collect()
}

// ---------------------------------------------------------------------------
// F2: path traversal.

#[test]
fn object_names_cannot_escape_their_chart_directory() {
    let sandbox = Sandbox::new("traversal");
    let mut chart = Chart::new("shop");
    chart.add("a", config_map(Some("../../outside/victim"), "x"));
    chart.add("b", config_map(Some("/etc/passwd"), "x"));
    chart.add("c", config_map(Some(".."), "x"));
    chart.add("d", config_map(Some("..\\..\\windows"), "x"));
    let mut app = App::new().outdir(sandbox.dist());
    app.add(chart);

    let manifests = app.synth().unwrap();
    let paths: Vec<_> = manifests.iter().map(|m| m.path.to_str().unwrap().to_owned()).collect();
    assert_eq!(
        paths,
        [
            "shop/config-map-%2Fetc%2Fpasswd.yaml",
            "shop/config-map-..%2F..%2Foutside%2Fvictim.yaml",
            "shop/config-map-..%5C..%5Cwindows.yaml",
            "shop/config-map-...yaml",
        ]
    );
    for path in &paths {
        assert!(sandbox.dist().join(path).is_file(), "{path}");
    }
    let snapshot = sandbox.snapshot();
    // `dist`, its index, `dist/shop` and the files; `outside` is untouched.
    let written: Vec<_> = snapshot.keys().filter(|p| p.starts_with("dist")).collect();
    assert_eq!(written.len(), 3 + paths.len(), "{written:?}");
    assert_eq!(sandbox.read("outside/victim.yaml"), "precious\n");
}

#[test]
fn names_differing_only_in_case_get_distinct_files_on_any_file_system() {
    let sandbox = Sandbox::new("case");
    let mut chart = Chart::new("shop");
    chart.add("a", config_map(Some("Admin"), "upper"));
    chart.add("b", config_map(Some("admin"), "lower"));
    let mut app = App::new().outdir(sandbox.dist());
    app.add(chart);

    let paths: Vec<_> = app.synth().unwrap().into_iter().map(|m| m.path.to_str().unwrap().to_lowercase()).collect();
    assert_eq!(paths, ["shop/config-map-%41dmin.yaml", "shop/config-map-admin.yaml"]);
}

#[test]
fn a_tampered_index_cannot_reach_outside() {
    let sandbox = Sandbox::new("tampered-index");
    sandbox.app(&[("a", "1")]).synth().unwrap();
    let hash = "1b4f0e9851971998e732078544c96b36c3d01cedf7caa332359d6f1d83567014";
    for entry in ["../outside/victim.yaml", "/etc/passwd", "shop/../../outside/victim.yaml"] {
        let mut index = sandbox.read("dist/.generated-files");
        index.push_str(&format!("{hash}  {entry}\n"));
        sandbox.write("dist/.generated-files", &index);

        let error = sandbox.refused(&sandbox.app(&[]));
        assert!(error.contains(".generated-files: line 3 is malformed"), "{error}");
        sandbox.write("dist/.generated-files", &index.replace(&format!("{hash}  {entry}\n"), ""));
    }
    assert_eq!(sandbox.read("outside/victim.yaml"), "precious\n");
}

// ---------------------------------------------------------------------------
// F3: symbolic links.

#[cfg(unix)]
mod symlinks {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_linked_chart_directory_is_refused() {
        let sandbox = Sandbox::new("link-chart-dir");
        symlink("../outside", sandbox.path("dist/shop")).unwrap();
        let error = sandbox.refused(&sandbox.app(&[("a", "1"), ("b", "2")]));
        assert_eq!(
            error,
            format!(
                "refusing to write the output directory, 1 problem(s):\n  - {}: is a symbolic link; synth never \
                 follows links",
                sandbox.path("dist/shop").display()
            )
        );
    }

    #[test]
    fn a_linked_file_is_neither_written_through_nor_deleted() {
        let sandbox = Sandbox::new("link-file");
        sandbox.app(&[("a", "1")]).synth().unwrap();

        // Replace a generated file by a link: writing it again must not write through it.
        let generated = sandbox.path("dist/shop/config-map-shop-a.yaml");
        fs::remove_file(&generated).unwrap();
        symlink("../../outside/victim.yaml", &generated).unwrap();
        let error = sandbox.refused(&sandbox.app(&[("a", "2")]));
        assert!(error.contains("config-map-shop-a.yaml: is a symbolic link"), "{error}");

        // Same when the file is stale: deleting it must not delete through it, nor the link.
        let error = sandbox.refused(&sandbox.app(&[]));
        assert!(error.contains("config-map-shop-a.yaml: is a symbolic link"), "{error}");
    }

    #[test]
    fn stale_files_below_a_linked_directory_are_not_deleted() {
        // The review's reproduction: a committed link plus an index entry
        // naming a file of the link target.
        let sandbox = Sandbox::new("link-stale");
        sandbox.app(&[("victim", "1")]).synth().unwrap();
        fs::rename(sandbox.path("dist/shop"), sandbox.path("outside/shop")).unwrap();
        symlink("../outside/shop", sandbox.path("dist/shop")).unwrap();

        let error = sandbox.refused(&sandbox.app(&[]).layout(Layout::FilePerChart));
        assert!(error.contains("dist/shop: is a symbolic link"), "{error}");
        assert!(sandbox.path("outside/shop/config-map-shop-victim.yaml").is_file());
    }

    #[test]
    fn a_linked_output_directory_is_refused() {
        let sandbox = Sandbox::new("link-outdir");
        fs::remove_dir(sandbox.dist()).unwrap();
        symlink("outside", sandbox.dist()).unwrap();
        let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
        assert!(error.contains("dist: is a symbolic link"), "{error}");
    }

    #[test]
    fn a_link_in_a_parent_of_the_output_directory_is_refused() {
        // `out` could be committed to the repository like `dist`.
        let sandbox = Sandbox::new("link-parent");
        symlink("outside", sandbox.path("out")).unwrap();
        let mut app = sandbox.app(&[("a", "1")]);
        app = app.outdir(sandbox.path("out/dist"));
        let error = sandbox.refused(&app);
        assert!(error.contains("out: is a symbolic link; synth never follows links"), "{error}");
        assert!(!sandbox.path("outside/dist").exists());
    }

    #[test]
    fn a_linked_index_is_refused() {
        let sandbox = Sandbox::new("link-index");
        symlink("../outside/victim.yaml", sandbox.path("dist/.generated-files")).unwrap();
        let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
        assert!(error.contains(".generated-files: is a symbolic link"), "{error}");
    }

    #[test]
    fn a_linked_index_temporary_file_is_refused() {
        let sandbox = Sandbox::new("link-index-tmp");
        symlink("../outside/victim.yaml", sandbox.path("dist/.generated-files.cdk8s-tmp")).unwrap();
        let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
        assert!(error.contains(".generated-files.cdk8s-tmp: is a symbolic link"), "{error}");
    }

    #[test]
    fn a_linked_temporary_file_is_refused() {
        let sandbox = Sandbox::new("link-tmp");
        sandbox.write("dist/shop/keep", "");
        symlink("../../outside/victim.yaml", sandbox.path("dist/shop/.config-map-shop-a.yaml.cdk8s-tmp")).unwrap();
        let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
        assert!(error.contains(".config-map-shop-a.yaml.cdk8s-tmp: is a symbolic link"), "{error}");
    }

    #[test]
    fn permissions_are_kept_when_a_file_is_replaced() {
        use std::os::unix::fs::PermissionsExt;

        let sandbox = Sandbox::new("permissions");
        sandbox.app(&[("a", "1")]).synth().unwrap();
        let path = sandbox.path("dist/shop/config-map-shop-a.yaml");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        sandbox.app(&[("a", "2")]).synth().unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
    }
}

// ---------------------------------------------------------------------------
// F5: files the writer does not own.

#[test]
fn a_hand_edited_file_is_not_overwritten() {
    let sandbox = Sandbox::new("edited");
    sandbox.app(&[("a", "1"), ("b", "1")]).synth().unwrap();
    let edited = "data:\n  key: edited by hand\n";
    sandbox.write("dist/shop/config-map-shop-a.yaml", edited);

    // Whether or not the app changed, the edit is reported, and nothing else is written.
    for app in [sandbox.app(&[("a", "1"), ("b", "1")]), sandbox.app(&[("a", "2"), ("b", "2")])] {
        let error = sandbox.refused(&app);
        assert!(error.contains("config-map-shop-a.yaml: was modified since synth wrote it"), "{error}");
    }
    assert_eq!(sandbox.read("dist/shop/config-map-shop-a.yaml"), edited);

    // Deleting it is how the user hands it back.
    fs::remove_file(sandbox.path("dist/shop/config-map-shop-a.yaml")).unwrap();
    sandbox.app(&[("a", "2"), ("b", "2")]).synth().unwrap();
    assert!(sandbox.read("dist/shop/config-map-shop-a.yaml").contains("key: \"2\""));
}

#[test]
fn a_hand_edited_stale_file_is_not_deleted() {
    let sandbox = Sandbox::new("edited-stale");
    sandbox.app(&[("a", "1"), ("b", "1")]).synth().unwrap();
    sandbox.write("dist/shop/config-map-shop-b.yaml", "edited\n");

    let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
    assert!(error.contains("config-map-shop-b.yaml: is no longer generated but was modified"), "{error}");
    assert_eq!(sandbox.read("dist/shop/config-map-shop-b.yaml"), "edited\n");
}

#[test]
fn an_unknown_file_in_the_way_is_not_overwritten() {
    let sandbox = Sandbox::new("unknown");
    sandbox.write("dist/shop/config-map-shop-a.yaml", "mine\n");
    let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
    assert!(error.contains("config-map-shop-a.yaml: exists and was not written by synth"), "{error}");

    // A file already holding the generated content is adopted, and then owned.
    let generated = sandbox.app(&[("a", "1")]).synthesize().unwrap().remove(0).contents;
    sandbox.write("dist/shop/config-map-shop-a.yaml", &generated);
    sandbox.app(&[("a", "1")]).synth().unwrap();
    assert_eq!(index_of(&sandbox).iter().map(|(_, p)| p.as_str()).collect::<Vec<_>>(), ["shop/config-map-shop-a.yaml"]);
    sandbox.app(&[]).synth().unwrap();
    assert!(!sandbox.path("dist/shop").exists());
}

#[test]
fn unknown_files_survive_every_change() {
    let sandbox = Sandbox::new("bystanders");
    let user_files = ["dist/README.md", "dist/shop/notes.yaml", "dist/kustomization.yaml", "dist/.hidden"];
    for file in user_files {
        sandbox.write(file, "mine\n");
    }
    sandbox.app(&[("a", "1"), ("b", "1")]).synth().unwrap();
    sandbox.app(&[("a", "2")]).synth().unwrap();
    sandbox.app(&[("a", "2")]).layout(Layout::FilePerChart).synth().unwrap();
    sandbox.app(&[("a", "2")]).layout(Layout::SingleFile).synth().unwrap();
    sandbox.app(&[]).synth().unwrap();

    for file in user_files {
        assert_eq!(sandbox.read(file), "mine\n", "{file}");
    }
    // `shop/` still holds the user's file, so it stays.
    let left: Vec<_> = sandbox.snapshot().into_keys().filter(|p| p.starts_with("dist")).collect();
    let expected = [
        "dist",
        "dist/.generated-files",
        "dist/.hidden",
        "dist/README.md",
        "dist/kustomization.yaml",
        "dist/shop",
        "dist/shop/notes.yaml",
    ];
    assert_eq!(left, expected.map(PathBuf::from));
}

#[test]
fn a_deleted_generated_file_is_written_again_and_a_missing_stale_one_is_forgotten() {
    let sandbox = Sandbox::new("deleted");
    sandbox.app(&[("a", "1"), ("b", "1")]).synth().unwrap();
    fs::remove_file(sandbox.path("dist/shop/config-map-shop-a.yaml")).unwrap();
    fs::remove_file(sandbox.path("dist/shop/config-map-shop-b.yaml")).unwrap();

    sandbox.app(&[("a", "1")]).synth().unwrap();
    assert!(sandbox.path("dist/shop/config-map-shop-a.yaml").is_file());
    assert_eq!(index_of(&sandbox).len(), 1);
}

#[test]
fn an_unknown_file_at_a_temporary_path_is_refused() {
    let sandbox = Sandbox::new("unknown-tmp");
    sandbox.write("dist/shop/.config-map-shop-a.yaml.cdk8s-tmp", "mine\n");
    let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
    assert!(error.contains("is in the way of a temporary file, and synth did not create it"), "{error}");

    // Also for a stale file: putting it back after an error goes through that path.
    let sandbox = Sandbox::new("unknown-tmp-stale");
    sandbox.app(&[("a", "1"), ("b", "1")]).synth().unwrap();
    sandbox.write("dist/shop/.config-map-shop-b.yaml.cdk8s-tmp", "mine\n");
    let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
    assert!(error.contains(".config-map-shop-b.yaml.cdk8s-tmp: is in the way of a temporary file"), "{error}");
}

#[test]
fn a_directory_in_the_way_is_refused() {
    let sandbox = Sandbox::new("dir-in-the-way");
    fs::create_dir_all(sandbox.path("dist/shop/config-map-shop-a.yaml")).unwrap();
    let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
    assert!(error.contains("config-map-shop-a.yaml: is not a regular file"), "{error}");

    let sandbox = Sandbox::new("file-in-the-way");
    sandbox.write("dist/shop", "a file where the chart directory goes\n");
    let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
    assert!(error.contains("dist/shop: is not a directory"), "{error}");
}

// ---------------------------------------------------------------------------
// The index is not authenticated: it protects against accidents, not forgery.

fn sha256_hex(contents: &str) -> String {
    Sha256::digest(contents.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn forged_entries_outside_the_generated_namespace_are_refused() {
    // Each entry is well-formed and its hash matches the file: only the path
    // rules stop the writer from claiming, then deleting, the file.
    for (name, file) in [
        ("forged-git", "dist/.git/config"),
        ("forged-source", "dist/src/main.rs"),
        ("forged-deep", "dist/a/b/c.yaml"),
        ("forged-space", "dist/shop/x y.yaml"),
        // On Windows, `:` names a stream of the file `x`, not a file.
        #[cfg(not(windows))]
        ("forged-colon", "dist/shop/x:y.yaml"),
        ("forged-hidden", "dist/shop/.secret.yaml"),
        ("forged-txt", "dist/shop/notes.txt"),
    ] {
        let sandbox = Sandbox::new(name);
        sandbox.app(&[("a", "1")]).synth().unwrap();
        sandbox.write(file, "precious\n");
        let rel = file.strip_prefix("dist/").unwrap();
        let mut index = sandbox.read("dist/.generated-files");
        index.push_str(&format!("{}  {rel}\n", sha256_hex("precious\n")));
        sandbox.write("dist/.generated-files", &index);

        let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
        assert!(error.contains("names a file synth cannot generate"), "{file}: {error}");
        assert_eq!(sandbox.read(file), "precious\n");
    }
}

#[test]
fn a_forged_entry_inside_the_generated_namespace_is_trusted() {
    // The documented limit: `kustomization.yaml` is a name `Layout::FilePerChart`
    // could produce, so a forged entry with the right hash makes it look
    // generated, and stale. Reviewing changes to `.generated-files` is the defence.
    let sandbox = Sandbox::new("forged-inside");
    sandbox.app(&[("a", "1")]).synth().unwrap();
    sandbox.write("dist/kustomization.yaml", "mine\n");
    let mut index = sandbox.read("dist/.generated-files");
    index.push_str(&format!("{}  kustomization.yaml\n", sha256_hex("mine\n")));
    sandbox.write("dist/.generated-files", &index);

    sandbox.app(&[("a", "1")]).synth().unwrap();
    assert!(!sandbox.path("dist/kustomization.yaml").exists());

    // Since custom layouts, names with uppercase letters and `_` are in the
    // generated namespace too (`docs/ARCHITECTURE.md`, "Trust model of the index").
    let sandbox = Sandbox::new("forged-inside-upper");
    sandbox.app(&[("a", "1")]).synth().unwrap();
    sandbox.write("dist/Extra/Chart_x.yaml", "mine\n");
    let mut index = sandbox.read("dist/.generated-files");
    index.push_str(&format!("{}  Extra/Chart_x.yaml\n", sha256_hex("mine\n")));
    sandbox.write("dist/.generated-files", &index);

    sandbox.app(&[("a", "1")]).synth().unwrap();
    assert!(!sandbox.path("dist/Extra/Chart_x.yaml").exists());
}

// ---------------------------------------------------------------------------
// The index.

#[test]
fn the_index_records_a_checksum_per_file() {
    let sandbox = Sandbox::new("index");
    let manifests = sandbox.app(&[("a", "1"), ("b", "1")]).synth().unwrap();
    let index = index_of(&sandbox);
    assert_eq!(index.len(), 2);
    for ((hash, path), manifest) in index.iter().zip(&manifests) {
        assert_eq!(Path::new(path), manifest.path);
        assert_eq!(hash.len(), 64);
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()), "{hash}");
    }
    // What `sha256sum dist/shop/config-map-shop-a.yaml` prints.
    let digest = Sha256::digest(manifests[0].contents.as_bytes());
    assert_eq!(index[0].0, digest.iter().map(|b| format!("{b:02x}")).collect::<String>());
}

#[test]
fn corrupt_and_legacy_indexes_are_refused() {
    let sandbox = Sandbox::new("legacy-index");
    sandbox.write("dist/shop/config-map-shop-a.yaml", "old\n");
    sandbox.write("dist/.generated-files", "shop/config-map-shop-a.yaml\n");
    let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
    assert!(error.contains(".generated-files: was written by an older version, without checksums"), "{error}");

    let sandbox = Sandbox::new("garbage-index");
    sandbox.write("dist/.generated-files", "../../outside\n\0\n");
    let error = sandbox.refused(&sandbox.app(&[("a", "1")]));
    assert!(error.contains(".generated-files: is not a cdk8s-rs index"), "{error}");
}

// ---------------------------------------------------------------------------
// Errors.

#[test]
fn a_failed_synthesis_touches_nothing() {
    let sandbox = Sandbox::new("invalid");
    sandbox.app(&[("a", "1")]).synth().unwrap();
    let mut chart = Chart::new("shop");
    let mut invalid = config_map(None, "2");
    invalid.metadata.labels.insert("bad key!".into(), "x".into());
    chart.add("a", invalid);
    let mut app = App::new().outdir(sandbox.dist());
    app.add(chart);
    let error = sandbox.refused(&app);
    assert!(error.contains("invalid label key"), "{error}");

    // Not even the output directory is created.
    let sandbox = Sandbox::new("invalid-fresh");
    fs::remove_dir(sandbox.dist()).unwrap();
    sandbox.refused(&app.outdir(sandbox.dist()));
    assert!(!sandbox.dist().exists());
}

#[test]
fn every_problem_is_reported_at_once_in_a_stable_order() {
    let sandbox = Sandbox::new("many-problems");
    sandbox.app(&[("a", "1"), ("b", "1"), ("c", "1")]).synth().unwrap();
    sandbox.write("dist/shop/config-map-shop-c.yaml", "edited\n");
    sandbox.write("dist/shop/config-map-shop-a.yaml", "edited\n");
    sandbox.write("dist/shop/config-map-shop-d.yaml", "mine\n");
    let app = sandbox.app(&[("a", "2"), ("b", "2"), ("d", "2")]);

    let first = sandbox.refused(&app);
    assert_eq!(first, sandbox.refused(&app));
    let files: Vec<_> =
        first.lines().skip(1).map(|l| l.split(": ").next().unwrap().rsplit('/').next().unwrap()).collect();
    assert_eq!(files, ["config-map-shop-a.yaml", "config-map-shop-c.yaml", "config-map-shop-d.yaml"], "{first}");
}

#[test]
fn an_unchanged_output_is_not_rewritten() {
    let sandbox = Sandbox::new("unchanged");
    sandbox.app(&[("a", "1")]).synth().unwrap();
    let modified = |rel: &str| fs::metadata(sandbox.path(rel)).unwrap().modified().unwrap();
    let files = ["dist/.generated-files", "dist/shop/config-map-shop-a.yaml"];
    let before: Vec<_> = files.iter().map(|f| modified(f)).collect();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let snapshot = sandbox.snapshot();
    sandbox.app(&[("a", "1")]).synth().unwrap();
    assert_eq!(files.iter().map(|f| modified(f)).collect::<Vec<_>>(), before);
    assert_eq!(sandbox.snapshot(), snapshot);
}

/// A patch that makes two objects one identity fails the synthesis before
/// anything is written: the output of the previous run is left as it was.
#[test]
fn a_collision_made_by_a_patch_writes_nothing() {
    let sandbox = Sandbox::new("patch-collision");
    let app = |patched: bool| {
        let mut prod = Chart::new("prod").namespace("prod");
        prod.add("cfg", config_map(Some("same"), "a"));
        let mut staging = Chart::new("staging").namespace("staging");
        let object = staging.add("cfg", config_map(Some("same"), "b"));
        if patched {
            staging.patch(&object, |o| {
                o.json_mut()
                    .get_mut("metadata")
                    .and_then(|m| m.as_object_mut())
                    .unwrap()
                    .insert("namespace".into(), "prod".into());
            });
        }
        let mut app = App::new().outdir(sandbox.dist()).layout(Layout::FilePerResource);
        app.add(prod);
        app.add(staging);
        app
    };
    app(false).synth().unwrap();
    let message = sandbox.refused(&app(true));
    assert!(message.contains("staging/cfg: ConfigMap \"same\" is already defined by prod/cfg"), "{message}");
}
