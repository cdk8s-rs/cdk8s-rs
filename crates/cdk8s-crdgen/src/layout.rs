//! Where the module of a CRD goes in a batch: its path relative to the
//! batch's index, and the declaration the index makes for it. Derived only
//! from a checked [`Identity`], never from unchecked input.
//!
//! The path is `<dir>/mod.rs`, one directory per CRD, where `<dir>` is
//! `metadata.name`, prefixed with `_` when the plural is a Windows device
//! name (`_con.example.com/mod.rs`). The rule holds for every name
//! Kubernetes accepts:
//!
//! - The longest component is 254 bytes (`_` and a 253-byte name), within
//!   the 255 bytes of ext4, XFS, Btrfs and APFS, and the 255 UTF-16 units of
//!   NTFS. A flat `<name>.rs` would need 256.
//! - Windows treats a device name followed by an extension as the device
//!   ("NUL.txt and NUL.tar.gz are both equivalent to NUL", Microsoft, *Naming
//!   Files, Paths, and Namespaces*), and Git for Windows refuses to check out
//!   such a path component. An extension therefore does not help:
//!   `con.example.com` is a device name. Only the part before the first dot
//!   counts, and that is the plural.
//! - Names are lowercase `[a-z0-9.-]`, never end in `.`, and contain no `_`
//!   or `/`. So paths never differ only by case, and removing the `_` and
//!   `/mod.rs` gives the name back: distinct names get distinct paths.
//! - A name has at least two dots, so no CRD directory is the index
//!   (`mod.rs`) or another file of the batch's directory (`kinds.rs`).
//! - The path depends on the CRD's own name only, never on the other CRDs
//!   or their order.
//!
//! Not covered: path length. A path relative to the index is at most 261
//! bytes. Git for Windows needs `core.longpaths` beyond its 260-character
//! limit. Names over 143 bytes cannot fit eCryptfs (143 bytes per
//! component) under any readable name.
//!
//! The module name ([`Identity::module_name`]) is independent of the path:
//! the index declares it with `#[path]`.
//!
//! [`crd_name`] is the exact inverse of [`module_dir`]: it recognises the
//! directory of a CRD on disk, so that a file left by a CRD no longer in the
//! batch can be told from any other file.

use serde_json::json;

use crate::crd::{Crd, CrdNames, CrdSpec};
use crate::identity::{Identity, validate_identity};

/// The index, in the batch's directory.
pub const INDEX: &str = "mod.rs";
/// The registry, in the batch's directory.
pub const REGISTRY: &str = "kinds.rs";
/// The module of a CRD, in its directory.
pub const MODULE_FILE: &str = "mod.rs";

/// The Windows device names, in lowercase: the union of Microsoft's list
/// (CON, PRN, AUX, NUL, COM1-9, LPT1-9) and Git for Windows' (which adds
/// LPT0, CONIN$ and CONOUT$), plus COM0 for symmetry. CONIN$ and CONOUT$
/// cannot be plurals (`$`), and the superscript forms of COM and LPT that
/// Microsoft also lists cannot either (not ASCII).
fn is_device_name(plural: &str) -> bool {
    match plural.as_bytes() {
        [b'c', b'o', b'm', digit] | [b'l', b'p', b't', digit] => digit.is_ascii_digit(),
        _ => matches!(plural, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"),
    }
}

/// The CRD's directory, relative to the index.
pub fn module_dir(identity: &Identity) -> String {
    if is_device_name(identity.plural()) { format!("_{}", identity.name()) } else { identity.name().to_owned() }
}

/// The CRD's module file, relative to the index, with `/` separators.
pub fn module_path(identity: &Identity) -> String {
    format!("{}/{MODULE_FILE}", module_dir(identity))
}

/// The `metadata.name` of the CRD whose directory is `dir`, if there is
/// one: `Some(name)` exactly when [`module_dir`] gives `dir` for an identity
/// Kubernetes accepts, and `name` is then that identity's name.
///
/// The identity is checked by [`validate_identity`] itself, not by a copy of
/// its rules: a name has no `_` and its plural no `.`, so `dir` determines
/// the name, the plural and the group, and the kind, which the path does not
/// depend on, is set to a valid one.
pub fn crd_name(dir: &str) -> Option<&str> {
    let name = dir.strip_prefix('_').unwrap_or(dir);
    let (plural, group) = name.split_once('.')?;
    let crd = Crd {
        api_version: "apiextensions.k8s.io/v1".to_owned(),
        kind: "CustomResourceDefinition".to_owned(),
        metadata: json!({ "name": name }),
        spec: CrdSpec {
            group: group.to_owned(),
            names: CrdNames { kind: "Thing".to_owned(), plural: json!(plural) },
            scope: "Namespaced".to_owned(),
            versions: Vec::new(),
        },
        document: 0,
    };
    let identity = validate_identity(&crd).ok()?;
    (module_dir(&identity) == dir).then_some(name)
}

/// The index's declaration of the CRD's module. The path needs no escaping
/// in the string: it has no `"` and no `\`.
pub fn module_declaration(identity: &Identity) -> String {
    format!(
        "#[allow(non_snake_case)]\n#[rustfmt::skip]\n#[path = \"{}\"]\npub mod {};\n",
        module_path(identity),
        identity.module_name()
    )
}

#[cfg(test)]
mod windows_names;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::{env, fs};

    use super::windows_names::{Problem, path_problem};
    use super::*;

    /// The CRD named `name`, with the plural and group it requires, and no
    /// versions. Built directly: parsing each CRD would make the sweep over
    /// every short plural slow.
    fn crd(name: &str) -> Crd {
        let (plural, group) = name.split_once('.').unwrap();
        Crd {
            api_version: "apiextensions.k8s.io/v1".to_owned(),
            kind: "CustomResourceDefinition".to_owned(),
            metadata: json!({ "name": name }),
            spec: CrdSpec {
                group: group.to_owned(),
                names: CrdNames { kind: "Thing".to_owned(), plural: json!(plural) },
                scope: "Namespaced".to_owned(),
                versions: Vec::new(),
            },
            document: 0,
        }
    }

    /// The path of a CRD Kubernetes accepts.
    fn path(name: &str) -> String {
        module_path(&validate_identity(&crd(name)).unwrap_or_else(|p| panic!("{name}: {p:?}")))
    }

    /// The inverse of [`module_path`].
    fn decode(path: &str) -> Option<&str> {
        crd_name(path.strip_suffix("/mod.rs")?)
    }

    /// A valid name of `len` bytes, with plural `plural` and long labels,
    /// mostly hyphens.
    fn long_name(plural: &str, len: usize) -> String {
        let mut name = format!("{plural}.");
        while len - name.len() > 130 {
            name.push_str(&format!("a{}a.", "-".repeat(61)));
        }
        name.push_str(&"b".repeat(len - name.len() - 3));
        name.push_str(".io");
        assert_eq!(name.len(), len);
        name
    }

    const DEVICES: [&str; 24] = [
        "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
        "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];

    /// Prefixed to be safe, though not in Microsoft's list.
    const NOT_DOCUMENTED: [&str; 2] = ["com0", "lpt0"];

    #[test]
    fn paths() {
        for (name, expected) in [
            ("certificates.cert-manager.io", "certificates.cert-manager.io/mod.rs"),
            ("kustomizations.kustomize.toolkit.fluxcd.io", "kustomizations.kustomize.toolkit.fluxcd.io/mod.rs"),
            ("a--b.x.io", "a--b.x.io/mod.rs"),
            ("con.example.com", "_con.example.com/mod.rs"),
            ("lpt1.example.com", "_lpt1.example.com/mod.rs"),
        ] {
            assert_eq!(path(name), expected);
        }
        let con = crd("con.example.com");
        let identity = validate_identity(&con).unwrap();
        assert_eq!(module_dir(&identity), "_con.example.com");
        // The module name does not change with the path.
        assert_eq!(identity.module_name(), "con_example_com");
        assert_eq!(
            module_declaration(&identity),
            "#[allow(non_snake_case)]\n#[rustfmt::skip]\n#[path = \"_con.example.com/mod.rs\"]\npub mod con_example_com;\n"
        );
    }

    #[test]
    fn maximum_length_names_fit_a_path_component() {
        for (plural, longest) in [("a", 253), ("con", 254), ("lpt1", 254), ("nulls", 253)] {
            let name = long_name(plural, 253);
            let path = path(&name);
            assert_eq!(path.split('/').map(str::len).max(), Some(longest), "{plural}");
            assert_eq!(decode(&path), Some(name.as_str()));
            assert_eq!(path_problem(&path), None);
        }
    }

    #[test]
    fn device_name_plurals_get_a_prefix() {
        for device in DEVICES {
            let name = format!("{device}.example.com");
            // Positive control: Windows refuses the name as a directory, and
            // as a file with an extension.
            if !NOT_DOCUMENTED.contains(&device) {
                assert_eq!(path_problem(&format!("{name}/mod.rs")), Some(Problem::DeviceName), "{name}");
                assert_eq!(path_problem(&format!("{name}.rs")), Some(Problem::DeviceName), "{name}.rs");
            }
            assert_eq!(path(&name), format!("_{name}/mod.rs"));
            assert_eq!(path_problem(&path(&name)), None, "{name}");
        }
        // Near misses, and device names after the first label: no prefix.
        for name in [
            "conx.example.com",
            "nulls.example.com",
            "com10.example.com",
            "lpt10.example.com",
            "com.example.com",
            "co.example.com",
            "com1a.example.com",
            "auxiliaries.example.com",
            "prns.example.com",
            "a.con.io",
            "a.nul.com1",
            "things.lpt1.example.com",
        ] {
            assert_eq!(path(name), format!("{name}/mod.rs"));
            assert_eq!(path_problem(&path(name)), None, "{name}");
        }
    }

    #[test]
    fn device_names_match_the_windows_rules_on_every_short_plural() {
        // Every DNS-1035 label of up to 4 characters, which covers every
        // device name: the prefix is added exactly when Windows refuses the
        // name (and for `NOT_DOCUMENTED`), and the result is accepted.
        let alphabet: Vec<char> = ('a'..='z').chain('0'..='9').chain(['-']).collect();
        let mut plurals: Vec<String> = ('a'..='z').map(String::from).collect();
        let mut last = plurals.clone();
        for _ in 1..4 {
            last = last.iter().flat_map(|p| alphabet.iter().map(move |c| format!("{p}{c}"))).collect();
            plurals.extend(last.iter().cloned());
        }
        let mut prefixed = Vec::new();
        let mut count = 0;
        for plural in plurals.iter().filter(|p| !p.ends_with('-')) {
            let name = format!("{plural}.example.com");
            let refused = path_problem(&format!("{name}/mod.rs"));
            let path = path(&name);
            assert_eq!(path_problem(&path), None, "{name}");
            if path.starts_with('_') {
                let documented = !NOT_DOCUMENTED.contains(&plural.as_str());
                assert_eq!(refused, documented.then_some(Problem::DeviceName), "{name}");
                prefixed.push(plural.as_str());
            } else {
                assert_eq!(refused, None, "{name}");
            }
            count += 1;
        }
        assert_eq!(count, 26 + 26 * 36 + 26 * 37 * 36 + 26 * 37 * 37 * 36);
        prefixed.sort_unstable();
        let mut devices = DEVICES.to_vec();
        devices.sort_unstable();
        assert_eq!(prefixed, devices);
    }

    /// Valid names: device names, hyphens, digits, a final label `rs`,
    /// long names.
    fn corpus() -> Vec<String> {
        let plurals =
            ["a", "con", "nul", "aux", "prn", "com1", "com0", "lpt0", "lpt9", "conx", "nulls", "com10", "a-b"];
        let labels = ["io", "a", "1", "con", "nul", "a-b", "a--b", "rs", "com1", "x1-2"];
        let mut names = Vec::new();
        for p in plurals {
            for a in labels {
                for b in labels {
                    names.push(format!("{p}.{a}.{b}"));
                }
            }
            names.push(long_name(p, 253));
            names.push(long_name(p, 200));
        }
        names
    }

    #[test]
    fn paths_are_injective_and_distinct_ignoring_case() {
        let names = corpus();
        assert_eq!(names.len(), 13 * 102);
        let mut seen = BTreeMap::new();
        for name in &names {
            let path = path(name);
            assert_eq!(decode(&path), Some(name.as_str()));
            assert!(path.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_' | b'/')), "{path}");
            assert!(!path.split('/').any(|s| s.ends_with(['.', ' '])), "{path}");
            if let Some(other) = seen.insert(path.to_ascii_uppercase(), name) {
                panic!("{name} and {other} share {path}");
            }
        }
        // A CRD directory is never a file of the index's directory.
        for name in &names {
            let dir = module_dir(&validate_identity(&crd(name)).unwrap());
            assert!(!["mod.rs", "kinds.rs"].iter().any(|f| dir.eq_ignore_ascii_case(f)), "{name}");
            assert!(dir.matches('.').count() >= 2);
        }
    }

    #[test]
    fn paths_do_not_depend_on_other_crds_or_their_order() {
        let names = corpus();
        let alone: Vec<String> = names.iter().map(|n| path(n)).collect();
        let crds: Vec<Crd> = names.iter().rev().map(|n| crd(n)).collect();
        let reversed: Vec<String> = crds.iter().map(|c| module_path(&validate_identity(c).unwrap())).rev().collect();
        assert_eq!(alone, reversed);
    }

    #[test]
    fn crd_name_is_the_exact_inverse_of_module_dir() {
        for name in corpus() {
            let crd = crd(&name);
            let identity = validate_identity(&crd).unwrap();
            assert_eq!(crd_name(&module_dir(&identity)), Some(name.as_str()));
        }
        // Every directory made of a short plural (valid or not, with case,
        // `_`, digits and device names) and a group, with and without the
        // prefix: recognised exactly when the layout gives it.
        let alphabet = ['a', 'c', 'o', 'n', 'u', 'l', 'p', 'm', '1', '-', '_', 'A'];
        let mut plurals: Vec<String> = alphabet.iter().map(|c| c.to_string()).collect();
        let mut last = plurals.clone();
        for _ in 1..4 {
            last = last.iter().flat_map(|p| alphabet.iter().map(move |c| format!("{p}{c}"))).collect();
            plurals.extend(last.iter().cloned());
        }
        let names: Vec<String> = plurals
            .iter()
            .flat_map(|plural| {
                ["example.com", "example", "a.b-c.d", "a..b", "a.b."].map(|group| format!("{plural}.{group}"))
            })
            .collect();
        // The directory of each valid name. Stripping `_` from a swept name
        // gives a swept name, so every name a directory could stand for is in.
        let dirs: BTreeMap<String, &str> = names
            .iter()
            .filter_map(|name| {
                let crd = crd(name);
                let dir = validate_identity(&crd).ok().map(|identity| module_dir(&identity))?;
                Some((dir, name.as_str()))
            })
            .collect();
        for name in &names {
            for dir in [name.clone(), format!("_{name}")] {
                assert_eq!(crd_name(&dir), dirs.get(&dir).copied(), "{dir}");
            }
        }
        assert_eq!(plurals.len(), 12 + 144 + 1728 + 20736);
        // Positive control: the sweep recognises directories, prefixed or not.
        assert!(dirs.len() > 2 * 1000 && dirs.keys().any(|d| d.starts_with('_')), "{}", dirs.len());
        assert_eq!(crd_name("_con.example.com"), Some("con.example.com"));
        assert_eq!(crd_name("con1.example.com"), Some("con1.example.com"));

        for dir in [
            "",
            "_",
            "mod.rs",
            "kinds.rs",
            "widgets",
            "widgets.example",
            "con.example.com",
            "_widgets.example.com",
            "__con.example.com",
            "_conx.example.com",
            "_a.example.com",
            "Widgets.example.com",
            "widgets.Example.com",
            ".example.com",
            "1widgets.example.com",
            "-a.example.com",
            "a_b.example.com",
            "a.b_c.com",
            "widgets.example.com/",
            "widgets.example.com/mod.rs",
            "widgets.example.com.",
            "widgets..example.com",
            "widgets.example.com ",
            "\u{0}a.b.c",
        ] {
            assert_eq!(crd_name(dir), None, "{dir:?}");
        }
        // Lengths: 253 bytes is a name; 254 is not, and with the prefix it
        // is a name only when the plural is a device.
        assert_eq!(crd_name(&long_name("a", 253)), Some(long_name("a", 253).as_str()));
        assert_eq!(crd_name(&format!("_{}", long_name("nul", 253))), Some(long_name("nul", 253).as_str()));
        assert_eq!(crd_name(&format!("_{}", long_name("a", 253))), None);
        assert_eq!(crd_name(&long_name("a", 254)), None);
    }

    static TREES: AtomicUsize = AtomicUsize::new(0);

    /// Compiles `files` (paths relative to the crate root `lib.rs`) as a
    /// library with rustc, edition 2024, warnings denied. Returns rustc's
    /// diagnostics on failure.
    fn compile(files: &[(String, String)]) -> Result<(), String> {
        let root = env::temp_dir().join(format!(
            "cdk8s-crdgen-layout-{}-{}",
            std::process::id(),
            TREES.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        for (path, contents) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let output = Command::new(rustc)
            .args(["--edition", "2024", "-D", "warnings", "--crate-type", "lib", "--crate-name", "crds"])
            .args(["--emit", "metadata", "--out-dir"])
            .arg(root.join("out"))
            .arg(root.join("lib.rs"))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        fs::remove_dir_all(&root).unwrap();
        if output.status.success() && stderr.is_empty() { Ok(()) } else { Err(stderr) }
    }

    #[test]
    fn module_declarations_compile_with_warnings_denied() {
        let names = [
            "certificates.cert-manager.io".to_owned(),
            "kustomizations.kustomize.toolkit.fluxcd.io".to_owned(),
            "con.example.com".to_owned(),
            "lpt1.example.com".to_owned(),
            "a--b.x.io".to_owned(),
            "things.example.rs".to_owned(),
            long_name("a", 253),
            long_name("nul", 253),
        ];
        let crds: Vec<Crd> = names.iter().map(|n| crd(n)).collect();
        let identities: Vec<Identity> = crds.iter().map(|c| validate_identity(c).unwrap()).collect();
        let index: String = identities.iter().map(module_declaration).collect();
        // Uses of each module, which must not warn either.
        let uses = |prefix: &str| -> String {
            identities
                .iter()
                .enumerate()
                .map(|(i, id)| format!("pub use {prefix}{}::v1::Thing as Thing{i};\n", id.module_name()))
                .collect()
        };
        let module = "pub mod v1 {\n    pub struct Thing;\n}\n";

        // (index file, its directory, crate root): the index as `crds/mod.rs`,
        // as `crds.rs` (a non-`mod.rs` file: `#[path]` is still relative to
        // its directory), and as the crate root itself.
        for (index_path, dir, lib) in [
            ("crds/mod.rs", "crds/", format!("pub mod crds;\n{}", uses("crds::"))),
            ("crds.rs", "", format!("pub mod crds;\n{}", uses("crds::"))),
            ("lib.rs", "", format!("{index}{}", uses("crate::"))),
        ] {
            let mut files = vec![("lib.rs".to_owned(), lib)];
            if index_path != "lib.rs" {
                files.push((index_path.to_owned(), index.clone()));
            }
            for identity in &identities {
                files.push((format!("{dir}{}", module_path(identity)), module.to_owned()));
            }
            compile(&files).unwrap_or_else(|stderr| panic!("index {index_path}: {stderr}"));
        }

        // Negative control: the same tree fails when a declaration loses its
        // `#[allow(non_snake_case)]`, so a failure would be seen.
        let mut files = vec![("lib.rs".to_owned(), format!("pub mod crds;\n{}", uses("crds::")))];
        files.push(("crds/mod.rs".to_owned(), index.replace("#[allow(non_snake_case)]\n", "")));
        for identity in &identities {
            files.push((format!("crds/{}", module_path(identity)), module.to_owned()));
        }
        let stderr = compile(&files).unwrap_err();
        assert!(stderr.contains("non_snake_case") && stderr.contains("certificates_cert__manager_io"), "{stderr}");
    }
}
