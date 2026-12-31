//! The vendored CRDs are exactly the files recorded in `crds/SOURCES`:
//! every `.yaml` is listed, and its SHA-256 matches.

use std::collections::BTreeMap;
use std::fs;

use sha2::{Digest, Sha256};

#[test]
fn vendored_crds_match_their_recorded_checksums() {
    let recorded: BTreeMap<String, String> = fs::read_to_string("crds/SOURCES")
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let mut fields = l.split_whitespace();
            (fields.next().unwrap().to_owned(), fields.next().unwrap().to_owned())
        })
        .collect();
    let mut vendored = BTreeMap::new();
    for entry in fs::read_dir("crds").unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "yaml") {
            let digest: String = Sha256::digest(fs::read(&path).unwrap()).iter().map(|b| format!("{b:02x}")).collect();
            vendored.insert(path.file_name().unwrap().to_str().unwrap().to_owned(), digest);
        }
    }
    assert_eq!(vendored, recorded);
}
