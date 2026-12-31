//! Runs the real binary, as `cargo run` would, in a scratch directory.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use cdk8s_helm::{Cluster, Helm};

fn run_in(dir: &PathBuf) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_shop")).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn cargo_run_writes_dist_deterministically() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("shop-cli");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let stdout = run_in(&dir);
    assert!(stdout.contains("dist/shop/deployment-storefront.yaml\n"), "{stdout}");
    assert!(stdout.contains("dist/cluster/namespace-shop.yaml\n"), "{stdout}");

    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.37.0")).expect("Helm 4.3.3 on PATH");
    let expected = shop::app(&helm).synthesize().unwrap();
    let read_all =
        || expected.iter().map(|m| fs::read_to_string(dir.join("dist").join(&m.path)).unwrap()).collect::<Vec<_>>();
    let first = read_all();
    assert_eq!(first, expected.iter().map(|m| m.contents.clone()).collect::<Vec<_>>());

    // A second process (different hash seeds, allocation patterns…) must produce identical bytes.
    run_in(&dir);
    assert_eq!(read_all(), first);
}
