//! Locks the exact synthesized bytes. After an intentional change, refresh
//! the expected files with
//! `UPDATE_GOLDEN=1 cargo test -p shop --test golden -- --include-ignored`
//! (Helm 4.3.3 on `PATH`) and review the diff.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use cdk8s_core::{Layout, Manifest};
use cdk8s_helm::{Cluster, Helm};

fn golden_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(name)
}

fn read_tree(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(path.strip_prefix(root).unwrap().to_owned(), fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    if root.exists() {
        walk(root, root, &mut out);
    }
    out
}

fn assert_golden(name: &str, manifests: Vec<Manifest>) {
    let dir = golden_dir(name);
    let actual: BTreeMap<PathBuf, String> = manifests.into_iter().map(|m| (m.path, m.contents)).collect();

    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        let _ = fs::remove_dir_all(&dir);
        for (path, contents) in &actual {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        return;
    }

    let expected = read_tree(&dir);
    assert_eq!(
        expected.keys().collect::<Vec<_>>(),
        actual.keys().collect::<Vec<_>>(),
        "file set differs from {}",
        dir.display()
    );
    for (path, contents) in &actual {
        assert!(expected[path] == *contents, "{} differs from golden file:\n{contents}", path.display());
    }
}

fn helm() -> Helm {
    Helm::new("helm", "4.3.3", Cluster::new("1.37.0")).expect("Helm 4.3.3 on PATH")
}

#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn the_output_by_namespace_matches_golden_files() {
    assert_golden("by-namespace", shop::app(&helm()).synthesize().unwrap());
}

#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn the_single_file_output_matches_golden_files() {
    assert_golden("single-file", shop::app(&helm()).layout(Layout::SingleFile).synthesize().unwrap());
}

#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn synthesis_is_deterministic() {
    // Two apps, two renders of the chart by Helm: the same bytes.
    let helm = helm();
    assert_eq!(shop::app(&helm).synthesize().unwrap(), shop::app(&helm).synthesize().unwrap());
}
