//! The identity of a CRD (`metadata.name`, `spec.group`, `spec.names.plural`,
//! `spec.names.kind` and the version names), checked against the rules of
//! the Kubernetes v1.36.0 API server, and the module name derived from
//! `metadata.name`. Only [`validate_identity`] builds an [`Identity`], so
//! only a checked identity gives a module name or, through
//! [`crate::layout`], a file path.
//!
//! The rules, from `staging/src/k8s.io/` at kubernetes v1.36.0:
//!
//! - `apiextensions-apiserver/pkg/apis/apiextensions/validation/validation.go`:
//!   `metadata.name` is required, a DNS-1123 subdomain, and equal to
//!   `spec.names.plural + "." + spec.group` (lines 76-81); `spec.group` is
//!   required, a DNS-1123 subdomain, with at least one dot (356-362); each
//!   version name is a DNS-1035 label (413), and no two are equal (408);
//!   `spec.names.plural` and `spec.names.kind` are required (458, 464); the
//!   plural is a DNS-1035 label (787), and so is the kind once lowercased
//!   with Go's `strings.ToLower` (793).
//! - `apimachinery/pkg/util/validation/validation.go`: a DNS-1123 subdomain
//!   is at most 253 bytes of `[a-z0-9]([-a-z0-9]*[a-z0-9])?` labels joined
//!   by `.` (no limit per label); a DNS-1035 label is at most 63 bytes of
//!   `[a-z]([-a-z0-9]*[a-z0-9])?` (lines 155-241).
//!
//! `tests/fixtures/k8s-names.tsv` holds the verdicts of these functions
//! from k8s.io/apimachinery v0.36.0 on a corpus, and the tests compare
//! with them.
//!
//! Not reproduced, because generation does not use them: `generateName`,
//! `singular`, `listKind`, `shortNames`, `categories`, the number of storage
//! versions, and an empty `spec.versions`. Kubernetes reports duplicate
//! versions once for the list; here, each repeated version is reported.
//! Conflicts between CRDs (the API server's naming controller) are left to
//! the batch. No rule is added: every identity Kubernetes accepts is
//! accepted, whatever the file system the batch is written to.

use std::collections::BTreeSet;
use std::fmt;

use serde_json::Value;

use crate::crd::Crd;

/// A field of a CRD's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Field {
    /// `metadata.name`.
    MetadataName,
    /// `spec.group`.
    Group,
    /// `spec.names.plural`.
    Plural,
    /// `spec.names.kind`.
    Kind,
    /// `spec.versions[i].name`, `i` counted from 0.
    Version(usize),
}

impl fmt::Display for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Field::MetadataName => f.write_str("metadata.name"),
            Field::Group => f.write_str("spec.group"),
            Field::Plural => f.write_str("spec.names.plural"),
            Field::Kind => f.write_str("spec.names.kind"),
            Field::Version(i) => write!(f, "spec.versions[{i}].name"),
        }
    }
}

/// The rule a field breaks (Kubernetes v1.36.0, see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rule {
    /// Absent, null or empty.
    Missing,
    /// Not a string. Only `metadata.name` and `spec.names.plural`: the model
    /// already requires the other fields to be strings.
    NotAString,
    /// Not a DNS-1123 subdomain: at most 253 bytes of lowercase
    /// alphanumeric labels, which may contain `-`, joined by `.`.
    Dns1123Subdomain,
    /// Not a DNS-1035 label: at most 63 bytes, lowercase alphanumeric or
    /// `-`, starting with a letter. For `spec.names.kind`, the rule applies
    /// to its lowercase form, as Kubernetes checks it.
    Dns1035Label,
    /// `spec.group` has no dot.
    GroupWithoutDot,
    /// `metadata.name` is not `spec.names.plural + "." + spec.group`.
    NameNotPluralDotGroup,
    /// A version name used by an earlier version.
    DuplicateVersion,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Rule::Missing => "is missing or empty",
            Rule::NotAString => "is not a string",
            Rule::Dns1123Subdomain => {
                "is not a DNS-1123 subdomain (at most 253 bytes of lowercase alphanumeric labels, which may contain '-', joined by '.')"
            }
            Rule::Dns1035Label => {
                "is not a DNS-1035 label (at most 63 bytes, lowercase alphanumeric or '-', starting with a letter)"
            }
            Rule::GroupWithoutDot => "has no dot",
            Rule::NameNotPluralDotGroup => "is not spec.names.plural + \".\" + spec.group",
            Rule::DuplicateVersion => "is the name of an earlier version",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Problem {
    pub field: Field,
    pub rule: Rule,
}

/// A CRD identity that passed every check. Its fields are private: only
/// [`validate_identity`] builds one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity<'a> {
    name: &'a str,
    group: &'a str,
    plural: &'a str,
    kind: &'a str,
}

impl<'a> Identity<'a> {
    /// `metadata.name`: `[a-z0-9.-]`, at most 253 bytes, `<plural>.<group>`.
    pub fn name(&self) -> &'a str {
        self.name
    }

    pub fn group(&self) -> &'a str {
        self.group
    }

    /// `spec.names.plural`: a DNS-1035 label, lowercase.
    pub fn plural(&self) -> &'a str {
        self.plural
    }

    pub fn kind(&self) -> &'a str {
        self.kind
    }

    /// The CRD's module name: `.` becomes `_` and `-` becomes `__`
    /// (`certificates.cert-manager.io` → `certificates_cert__manager_io`).
    ///
    /// Injective: a checked name has no `_`, and its dots are never next to
    /// another dot or a hyphen, so a single `_` always stands for a dot and
    /// a run of `2k` for `k` hyphens. The result is a Rust identifier that is
    /// not a keyword: it starts with the plural's first letter, has only
    /// `[a-z0-9_]`, and contains `_` (a checked name has at least two dots).
    pub fn module_name(&self) -> String {
        let mut module = String::with_capacity(self.name.len() * 2);
        for c in self.name.chars() {
            match c {
                '.' => module.push('_'),
                '-' => module.push_str("__"),
                c => module.push(c),
            }
        }
        module
    }
}

/// Checks a CRD's identity, reporting every problem, in the order of
/// [`Field`].
pub fn validate_identity(crd: &Crd) -> Result<Identity<'_>, Vec<Problem>> {
    let mut problems = Vec::new();
    let mut problem = |field, rule| problems.push(Problem { field, rule });
    let spec = &crd.spec;
    let group = spec.group.as_str();
    let plural = string(&spec.names.plural);

    let name = string(crd.metadata.get("name").unwrap_or(&Value::Null));
    match name {
        Err(rule) => problem(Field::MetadataName, rule),
        Ok(name) => {
            if !is_dns1123_subdomain(name) {
                problem(Field::MetadataName, Rule::Dns1123Subdomain);
            }
            // Kubernetes compares even when the plural is empty.
            let plural = match plural {
                Ok(plural) => Some(plural),
                Err(Rule::Missing) => Some(""),
                Err(_) => None,
            };
            if plural.is_some_and(|plural| name != format!("{plural}.{group}")) {
                problem(Field::MetadataName, Rule::NameNotPluralDotGroup);
            }
        }
    }

    if group.is_empty() {
        problem(Field::Group, Rule::Missing);
    } else if !is_dns1123_subdomain(group) {
        problem(Field::Group, Rule::Dns1123Subdomain);
    } else if !group.contains('.') {
        problem(Field::Group, Rule::GroupWithoutDot);
    }

    match plural {
        Err(rule) => problem(Field::Plural, rule),
        Ok(plural) if !is_dns1035_label(plural) => problem(Field::Plural, Rule::Dns1035Label),
        Ok(_) => {}
    }

    let kind = spec.names.kind.as_str();
    if kind.is_empty() {
        problem(Field::Kind, Rule::Missing);
    } else if !is_valid_kind(kind) {
        problem(Field::Kind, Rule::Dns1035Label);
    }

    let mut versions = BTreeSet::new();
    for (i, version) in spec.versions.iter().enumerate() {
        if !is_dns1035_label(&version.name) {
            problem(Field::Version(i), Rule::Dns1035Label);
        }
        if !versions.insert(version.name.as_str()) {
            problem(Field::Version(i), Rule::DuplicateVersion);
        }
    }

    match (problems.is_empty(), name, plural) {
        (true, Ok(name), Ok(plural)) => Ok(Identity { name, group, plural, kind }),
        _ => Err(problems),
    }
}

/// A required string: absent, null and `""` are missing.
fn string(value: &Value) -> Result<&str, Rule> {
    match value {
        Value::Null => Err(Rule::Missing),
        Value::String(s) if s.is_empty() => Err(Rule::Missing),
        Value::String(s) => Ok(s),
        _ => Err(Rule::NotAString),
    }
}

/// `[a-z0-9]([-a-z0-9]*[a-z0-9])?`, of any length.
fn is_dns1123_label(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

/// `IsDNS1123Subdomain`: at most 253 bytes, DNS-1123 labels joined by `.`.
pub fn is_dns1123_subdomain(s: &str) -> bool {
    s.len() <= 253 && s.split('.').all(is_dns1123_label)
}

/// `IsDNS1035Label`: at most 63 bytes, `[a-z]([-a-z0-9]*[a-z0-9])?`.
pub fn is_dns1035_label(s: &str) -> bool {
    s.len() <= 63 && s.starts_with(|c: char| c.is_ascii_lowercase()) && is_dns1123_label(s)
}

/// `IsDNS1035Label(strings.ToLower(kind))`. Go lowercases each character
/// with `unicode.ToLower`; outside ASCII, only `İ` (U+0130) and the Kelvin
/// sign (U+212A) become characters of a DNS-1035 label, `i` and `k`
/// (checked over every character by the fixture's generator). So Kubernetes
/// accepts the kind `İtem`, which [`crate::ir::identifier`] refuses.
fn is_valid_kind(kind: &str) -> bool {
    let lower: Option<String> = kind
        .chars()
        .map(|c| match c {
            '\u{130}' => Some('i'),
            '\u{212A}' => Some('k'),
            c if c.is_ascii() => Some(c.to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    lower.is_some_and(|lower| is_dns1035_label(&lower))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const REFERENCE: &str = include_str!("../tests/fixtures/k8s-names.tsv");

    #[test]
    fn name_rules_match_kubernetes() {
        let mut lines = REFERENCE.lines();
        assert_eq!(lines.next(), Some("# Generated by g4-study/k8sdiff (k8s.io/apimachinery v0.36.0); do not edit."));
        // The characters `is_valid_kind` maps outside ASCII, and no others.
        assert_eq!(lines.next(), Some("# Non-ASCII runes whose unicode.ToLower is in [-0-9a-z]: U+0130->i U+212A->k"));
        let mut count = 0;
        for line in lines {
            let columns: Vec<&str> = line.split('\t').collect();
            let [name, label, subdomain, kind] = columns[..] else { panic!("bad line {line:?}") };
            let name: String = serde_json::from_str(name).unwrap();
            assert_eq!(is_dns1035_label(&name).to_string(), label, "IsDNS1035Label({name:?})");
            assert_eq!(is_dns1123_subdomain(&name).to_string(), subdomain, "IsDNS1123Subdomain({name:?})");
            assert_eq!(is_valid_kind(&name).to_string(), kind, "kind {name:?}");
            count += 1;
        }
        assert_eq!(count, 441);
    }

    fn crd(name: Value, group: &str, plural: Value, kind: &str, versions: &[&str]) -> Crd {
        let versions: Vec<Value> = versions.iter().map(|v| json!({ "name": v, "served": true })).collect();
        let mut doc = json!({
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": { "name": name },
            "spec": { "group": group, "names": { "kind": kind, "plural": plural }, "scope": "Namespaced", "versions": versions },
        });
        if name.is_null() {
            doc.as_object_mut().unwrap().remove("metadata");
        }
        if plural.is_null() {
            doc["spec"]["names"].as_object_mut().unwrap().remove("plural");
        }
        serde_json::from_value(doc).unwrap()
    }

    /// The problems of a CRD named `plural.group`.
    fn problems(group: &str, plural: &str, kind: &str, versions: &[&str]) -> Vec<(Field, Rule)> {
        let crd = crd(json!(format!("{plural}.{group}")), group, json!(plural), kind, versions);
        match validate_identity(&crd) {
            Ok(_) => Vec::new(),
            Err(problems) => problems.into_iter().map(|p| (p.field, p.rule)).collect(),
        }
    }

    use Field::*;
    use Rule::*;

    #[test]
    fn valid_identities() {
        let crd = crd(
            json!("certificates.cert-manager.io"),
            "cert-manager.io",
            json!("certificates"),
            "Certificate",
            &["v1", "v1alpha2"],
        );
        let identity = validate_identity(&crd).unwrap();
        assert_eq!(
            identity,
            Identity {
                name: "certificates.cert-manager.io",
                group: "cert-manager.io",
                plural: "certificates",
                kind: "Certificate",
            }
        );
        assert_eq!(identity.module_name(), "certificates_cert__manager_io");

        for (group, plural, kind, versions) in [
            ("a--b.io", "a--b", "A-B", &["v1"][..]),
            // A group label may start with a digit; a 64-byte label is fine in a group.
            ("3scale.net", "apis", "API", &["v1"]),
            (&format!("{}.io", "a".repeat(64)), "x", "X", &["v1"]),
            ("example.com", &"a".repeat(63), &"K".repeat(63), &["v1", "v1-beta", "v1--beta"]),
            // Kubernetes lowercases kinds with Go's `strings.ToLower`.
            ("example.com", "items", "\u{130}tem", &["v1"]),
            ("example.com", "kinds", "\u{212A}ind", &["v1"]),
            // Valid kinds and versions that are not valid Rust names: `generate` refuses them.
            ("example.com", "selves", "Self", &["self", "type", "crate"]),
        ] {
            assert_eq!(problems(group, plural, kind, versions), [], "{plural}.{group}");
        }
    }

    #[test]
    fn invalid_identities() {
        let long = |n| "a".repeat(n);
        for (group, plural, kind, versions, expected) in [
            ("example.com", &long(64)[..], "Thing", &["v1"][..], vec![(Plural, Dns1035Label)]),
            ("example.com", "3things", "Thing", &["v1"], vec![(Plural, Dns1035Label)]),
            ("example.com", "a_b", "Thing", &["v1"], vec![(MetadataName, Dns1123Subdomain), (Plural, Dns1035Label)]),
            ("example.com", "Things", "Thing", &["v1"], vec![(MetadataName, Dns1123Subdomain), (Plural, Dns1035Label)]),
            ("example.com", "-a", "Thing", &["v1"], vec![(MetadataName, Dns1123Subdomain), (Plural, Dns1035Label)]),
            ("example.com", "a-", "Thing", &["v1"], vec![(MetadataName, Dns1123Subdomain), (Plural, Dns1035Label)]),
            ("example", "things", "Thing", &["v1"], vec![(Group, GroupWithoutDot)]),
            (
                "example..com",
                "things",
                "Thing",
                &["v1"],
                vec![(MetadataName, Dns1123Subdomain), (Group, Dns1123Subdomain)],
            ),
            (
                "Example.com",
                "things",
                "Thing",
                &["v1"],
                vec![(MetadataName, Dns1123Subdomain), (Group, Dns1123Subdomain)],
            ),
            (
                "ex/ample.com",
                "things",
                "Thing",
                &["v1"],
                vec![(MetadataName, Dns1123Subdomain), (Group, Dns1123Subdomain)],
            ),
            (
                "example.com\0",
                "things",
                "Thing",
                &["v1"],
                vec![(MetadataName, Dns1123Subdomain), (Group, Dns1123Subdomain)],
            ),
            ("example.com", "things", "", &["v1"], vec![(Kind, Missing)]),
            ("example.com", "things", "3Thing", &["v1"], vec![(Kind, Dns1035Label)]),
            ("example.com", "things", "My_Kind", &["v1"], vec![(Kind, Dns1035Label)]),
            ("example.com", "things", "Thîng", &["v1"], vec![(Kind, Dns1035Label)]),
            ("example.com", "things", &"K".repeat(64), &["v1"], vec![(Kind, Dns1035Label)]),
            (
                "example.com",
                "things",
                "Thing",
                &["v1", "V2", "v1.0", "", "v1/../x", "v1"],
                vec![
                    (Version(1), Dns1035Label),
                    (Version(2), Dns1035Label),
                    (Version(3), Dns1035Label),
                    (Version(4), Dns1035Label),
                    (Version(5), DuplicateVersion),
                ],
            ),
        ] {
            assert_eq!(problems(group, plural, kind, versions), expected, "{plural}.{group} {kind:?} {versions:?}");
        }
    }

    #[test]
    fn name_lengths() {
        // 63-byte labels: `x.<group(n)>` is n bytes long.
        let group = |n: usize| {
            let label = "a".repeat(63);
            let full = format!("{label}.{label}.{label}.{label}");
            format!("{}b", &full[..n - 3])
        };
        assert_eq!(format!("x.{}", group(253)).len(), 253);
        // Every length up to Kubernetes' 253 bytes is accepted, with no
        // limit for file systems.
        assert_eq!(problems(&group(252), "x", "X", &["v1"]), []);
        assert_eq!(problems(&group(253), "x", "X", &["v1"]), []);
        let crd = crd(json!(format!("x.{}", group(253))), &group(253), json!("x"), "X", &["v1"]);
        assert_eq!(validate_identity(&crd).unwrap().name().len(), 253);
        // A 254-byte name is not a subdomain, but its 252-byte group is.
        assert_eq!(problems(&group(254), "x", "X", &["v1"]), [(MetadataName, Dns1123Subdomain)]);
    }

    #[test]
    fn name_must_be_plural_dot_group() {
        let check =
            |name: Value, plural: Value| match validate_identity(&crd(name, "example.com", plural, "Thing", &["v1"])) {
                Ok(_) => Vec::new(),
                Err(problems) => problems.into_iter().map(|p| (p.field, p.rule)).collect(),
            };
        assert_eq!(check(json!("widgets.example.com"), json!("things")), [(MetadataName, NameNotPluralDotGroup)]);
        assert_eq!(check(json!("things.example.co"), json!("things")), [(MetadataName, NameNotPluralDotGroup)]);
        assert_eq!(
            check(json!("things.example.com.example.com"), json!("things")),
            [(MetadataName, NameNotPluralDotGroup)]
        );
        assert_eq!(
            check(json!("../../evil"), json!("things")),
            [(MetadataName, Dns1123Subdomain), (MetadataName, NameNotPluralDotGroup)]
        );
        // Missing or mistyped fields.
        assert_eq!(check(Value::Null, json!("things")), [(MetadataName, Missing)]);
        assert_eq!(check(json!(""), json!("things")), [(MetadataName, Missing)]);
        assert_eq!(check(json!(5), json!("things")), [(MetadataName, NotAString)]);
        assert_eq!(
            check(json!("things.example.com"), Value::Null),
            [(MetadataName, NameNotPluralDotGroup), (Plural, Missing)]
        );
        assert_eq!(check(json!("things.example.com"), json!(["things"])), [(Plural, NotAString)]);
        assert_eq!(check(json!("things.example.com"), json!("things")), []);
    }

    #[test]
    fn identity_is_not_needed_by_the_model() {
        // `generate()` reads none of these fields: any value deserializes.
        let crd: Crd = serde_json::from_value(json!({
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": 5,
            "spec": { "group": "", "names": { "kind": "", "plural": { "a": 1 } }, "scope": "Namespaced", "versions": [] },
        }))
        .unwrap();
        assert_eq!(
            validate_identity(&crd).unwrap_err().iter().map(|p| (p.field, p.rule)).collect::<Vec<_>>(),
            [(MetadataName, Missing), (Group, Missing), (Plural, NotAString), (Kind, Missing)]
        );
    }

    /// The inverse of [`Identity::module_name`] on checked names.
    fn decode(module: &str) -> Option<String> {
        let mut name = String::new();
        let mut chars = module.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '_' {
                name.push(c);
                continue;
            }
            let mut run = 1;
            while chars.next_if_eq(&'_').is_some() {
                run += 1;
            }
            match run {
                1 => name.push('.'),
                n if n % 2 == 0 => name.push_str(&"-".repeat(n / 2)),
                _ => return None,
            }
        }
        Some(name)
    }

    #[test]
    fn module_names() {
        for (name, module) in [
            ("certificates.cert-manager.io", "certificates_cert__manager_io"),
            ("kustomizations.kustomize.toolkit.fluxcd.io", "kustomizations_kustomize_toolkit_fluxcd_io"),
            ("ciliumnetworkpolicies.cilium.io", "ciliumnetworkpolicies_cilium_io"),
            ("challenges.acme.cert-manager.io", "challenges_acme_cert__manager_io"),
            ("a--b.x.io", "a____b_x_io"),
            ("a.b-c.io", "a_b__c_io"),
            ("a-b.c.io", "a__b_c_io"),
            ("x.3scale.net", "x_3scale_net"),
        ] {
            let (plural, group) = name.split_once('.').unwrap();
            let crd = crd(json!(name), group, json!(plural), "Thing", &["v1"]);
            let identity = validate_identity(&crd).unwrap();
            assert_eq!(identity.module_name(), module);
            assert_eq!(decode(module).as_deref(), Some(name));
        }
    }

    #[test]
    fn module_names_are_injective_valid_identifiers() {
        let plurals = ["a", "ab", "a-b", "a--b", "a---b", "a1", "a-1", "x-y-z", "z9--9z"];
        let labels = ["io", "a", "1", "a-b", "a--b", "k8s", "x1-2", "9", "b--1"];
        let mut groups: Vec<String> = Vec::new();
        for a in labels {
            for b in labels {
                groups.push(format!("{a}.{b}"));
                for c in ["io", "a-b", "1"] {
                    groups.push(format!("{a}.{b}.{c}"));
                }
            }
        }
        let mut modules = BTreeSet::new();
        let mut count = 0;
        for plural in plurals {
            for group in &groups {
                let name = format!("{plural}.{group}");
                let crd = crd(json!(name), group, json!(plural), "Thing", &["v1"]);
                let identity = validate_identity(&crd).unwrap();
                let module = identity.module_name();
                assert_eq!(decode(&module).as_deref(), Some(name.as_str()));
                assert_eq!(crate::ir::identifier(&module, false).as_deref(), Ok(module.as_str()));
                assert!(module.contains('_') && module.starts_with(|c: char| c.is_ascii_lowercase()), "{module}");
                assert!(modules.insert(module), "{name}");
                count += 1;
            }
        }
        assert_eq!(count, plurals.len() * labels.len() * labels.len() * 4);

        // A name of the longest length, mostly hyphens: still an identifier.
        let label = |hyphens| format!("a{}a", "-".repeat(hyphens));
        let (plural, group) = (label(61), format!("{}.{}.io", label(91), label(90)));
        let name = format!("{plural}.{group}");
        assert_eq!(name.len(), 253);
        let crd = crd(json!(name), &group, json!(plural), "Thing", &["v1"]);
        let module = validate_identity(&crd).unwrap().module_name();
        assert_eq!(module.len(), 253 + 242);
        assert_eq!(crate::ir::identifier(&module, false).as_deref(), Ok(module.as_str()));
        assert_eq!(decode(&module), Some(name));
    }
}
