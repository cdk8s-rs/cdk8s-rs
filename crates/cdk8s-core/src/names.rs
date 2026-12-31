//! Name generation and Kubernetes name syntax checks.

/// Maximum length of an RFC 1123 DNS label.
const DNS_LABEL_MAX: usize = 63;
/// Maximum length of an RFC 1123 DNS subdomain.
const DNS_SUBDOMAIN_MAX: usize = 253;

/// Turns construct path segments into a valid DNS label
/// (`["shop", "web", "deployment"]` → `shop-web-deployment`).
///
/// The segments are joined with `-`, ASCII letters are lowercased, every
/// other character becomes `-`, runs of `-` are merged and `-` at both ends
/// is trimmed. A result that is empty or longer than 63 characters is cut
/// and suffixed with a stable 8-hex-digit hash (FNV-1a, 32 bits) of the
/// joined text before cleaning.
///
/// Distinct paths do not always stay distinct: joining loses the boundaries
/// between segments (`["a-b", "c"]` and `["a", "b-c"]`), and cleaning loses
/// case and other characters (`Web` and `web`, `a_b` and `a.b`). The hash
/// separates the latter past 63 characters, not the former.
pub(crate) fn dns_label<S: AsRef<str>>(segments: &[S]) -> String {
    let joined = segments.iter().map(AsRef::as_ref).collect::<Vec<_>>().join("-");

    let mut name = String::with_capacity(joined.len());
    for c in joined.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_matches('-');

    if name.len() <= DNS_LABEL_MAX && !name.is_empty() {
        return name.to_owned();
    }
    let hash = format!("{:08x}", fnv1a(joined.as_bytes()) as u32);
    let keep = DNS_LABEL_MAX - hash.len() - 1;
    let prefix = name[..name.len().min(keep)].trim_end_matches('-');
    if prefix.is_empty() { hash } else { format!("{prefix}-{hash}") }
}

/// FNV-1a: tiny and, unlike `std`'s `DefaultHasher`, guaranteed stable
/// across Rust releases, which deterministic output depends on.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// Longest file name the writer creates: 255 bytes, the usual limit, minus
/// the `.` and `.cdk8s-tmp` its temporary files add.
pub(crate) const FILE_NAME_MAX: usize = 244;

/// Makes `s` safe as a single path component: `[a-z0-9.-]` is kept, every
/// other byte becomes `%XX`, and so does a leading `.`.
///
/// The result is never `.`, `..` or a hidden file (so it cannot collide with
/// the writer's own files), and never contains a separator. The encoding is
/// reversible, so distinct inputs stay distinct, and lowercase apart from hex
/// digits, so inputs that differ only in case stay distinct on a
/// case-insensitive file system.
pub(crate) fn path_safe(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, b) in s.bytes().enumerate() {
        if b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || (b == b'.' && i > 0) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `<stem><ext>` with `stem` made [`path_safe`]. Names longer than
/// [`FILE_NAME_MAX`] are truncated and suffixed with a stable hash of the
/// full stem. The truncation never cuts a `%XX` escape, so the result is
/// always a valid path component.
pub(crate) fn file_name(stem: &str, ext: &str) -> String {
    let safe = path_safe(stem);
    if safe.len() + ext.len() <= FILE_NAME_MAX {
        return format!("{safe}{ext}");
    }
    let hash = format!("{:016x}", fnv1a(stem.as_bytes()));
    // `safe` is ASCII, so any byte index is a char boundary.
    let mut keep = FILE_NAME_MAX - ext.len() - hash.len() - 1;
    if let Some(escape) = safe[..keep].rfind('%').filter(|&at| at + 3 > keep) {
        keep = escape;
    }
    format!("{}-{hash}{ext}", &safe[..keep])
}

/// The file name [`Layout::FilePerResource`](crate::Layout::FilePerResource)
/// gives an object: `<kind>-<name>.yaml`, the kind in [`kebab_case`], made a
/// [`file_name`]. The built-in layout and
/// [`LayoutEntry::resource_file_name`](crate::LayoutEntry::resource_file_name)
/// both call this function.
pub(crate) fn resource_file_name(kind: &str, name: &str) -> String {
    file_name(&format!("{}-{name}", kebab_case(kind)), ".yaml")
}

/// `NetworkPolicy` → `network-policy`, `CSIDriver` → `csi-driver`.
pub(crate) fn kebab_case(kind: &str) -> String {
    let chars: Vec<char> = kind.chars().collect();
    let mut out = String::with_capacity(kind.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next_is_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            if prev.is_ascii_lowercase() || prev.is_ascii_digit() || (prev.is_ascii_uppercase() && next_is_lower) {
                out.push('-');
            }
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// Why `name` cannot be an object's `metadata.name` at synthesis, if it
/// cannot: empty, or over 253 characters. Synthesis and the import both
/// apply it.
pub(crate) fn name_length_problem(name: &str) -> Option<&'static str> {
    (name.is_empty() || name.len() > 253).then_some("must be 1 to 253 characters")
}

/// Why an imported `name` is refused, if it is: the synthesis rule (1 to
/// 253 characters), then our import rule, no `/` or `%`, and not `.` or
/// `..`. The import must refuse such a name before adding anything, since
/// the object's id is made of it. Synthesis does not apply the second part
/// to hand-written objects: the writer encodes such names safely instead
/// (`tests/writer.rs`).
///
/// This is not Kubernetes' validation of names: the rules of each kind
/// (a DNS subdomain for most) are not checked here, and remain the API
/// server's.
#[cfg(feature = "include")]
pub(crate) fn imported_name_problem(name: &str) -> Option<&'static str> {
    name_length_problem(name).or_else(|| {
        if name.contains(['/', '%']) || name == "." || name == ".." {
            Some("must not contain '/' or '%', nor be '.' or '..'")
        } else if name.chars().any(char::is_control) {
            Some("must not contain control characters")
        } else {
            None
        }
    })
}

/// An identity field read from a document and not validated yet (a kind,
/// an apiVersion): as is when it holds only the characters identities use,
/// ASCII letters, digits and `-._/:`; otherwise quoted and escaped
/// (`{:?}`), so that it cannot forge a line or a sentence of a message.
#[cfg(feature = "include")]
pub(crate) fn unvalidated(text: &str) -> std::borrow::Cow<'_, str> {
    let plain = !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-._/:".contains(c));
    if plain { std::borrow::Cow::Borrowed(text) } else { std::borrow::Cow::Owned(format!("{text:?}")) }
}

/// Why `namespace` cannot be the namespace of an object, if it cannot:
/// Kubernetes' rule (`ValidateNamespaceName`), a DNS label, so no dot. The
/// one rule for a chart's namespace, an object's own and an import's.
///
/// `""` has its own message: Kubernetes reads it as no namespace, so an
/// object that sets it would leave its chart's namespace without an error.
pub(crate) fn namespace_problem(namespace: &str) -> Option<&'static str> {
    if namespace.is_empty() {
        Some("must not be empty: leave it out to use the chart's namespace")
    } else {
        (!is_dns_label(namespace)).then_some("must be a DNS label (RFC 1123): [a-z0-9-], 63 at most")
    }
}

/// RFC 1123 label: lowercase alphanumerics and `-`, starting and ending
/// with an alphanumeric, at most 63 characters.
pub(crate) fn is_dns_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= DNS_LABEL_MAX
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

fn is_dns_subdomain(s: &str) -> bool {
    !s.is_empty() && s.len() <= DNS_SUBDOMAIN_MAX && s.split('.').all(is_dns_label)
}

/// `[A-Za-z0-9]([-_.A-Za-z0-9]*[A-Za-z0-9])?`, at most 63 characters.
fn is_qualified_name_part(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= DNS_LABEL_MAX
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes.iter().all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Label and annotation keys: `[prefix/]name` where `prefix` is a DNS
/// subdomain.
pub(crate) fn is_qualified_name(key: &str) -> bool {
    match key.split_once('/') {
        Some((prefix, name)) => is_dns_subdomain(prefix) && is_qualified_name_part(name),
        None => is_qualified_name_part(key),
    }
}

/// Label values: empty, or a qualified name part.
pub(crate) fn is_label_value(value: &str) -> bool {
    value.is_empty() || is_qualified_name_part(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_label_joins_and_sanitizes() {
        assert_eq!(dns_label(&["shop", "web", "deployment"]), "shop-web-deployment");
        assert_eq!(dns_label(&["My_Chart", "Web Server!"]), "my-chart-web-server");
        assert_eq!(dns_label(&["--a--", "--b"]), "a-b");
    }

    #[test]
    fn dns_label_truncates_with_stable_hash() {
        let long = "x".repeat(100);
        let a = dns_label(&[long.as_str(), "a"]);
        let b = dns_label(&[long.as_str(), "b"]);
        assert_eq!(a.len(), 63);
        assert!(is_dns_label(&a));
        assert_ne!(a, b, "distinct paths must stay distinct after truncation");
        assert_eq!(a, dns_label(&[long.as_str(), "a"]), "hash must be deterministic");
        // Pin the hash: changing it renames every truncated resource.
        assert_eq!(&a[55..], "a7e0a72b");
    }

    #[test]
    fn dns_label_of_garbage_is_still_valid() {
        let name = dns_label(&["!!!"]);
        assert!(is_dns_label(&name), "{name}");
    }

    #[test]
    fn kebab_case_handles_acronyms() {
        assert_eq!(kebab_case("Deployment"), "deployment");
        assert_eq!(kebab_case("NetworkPolicy"), "network-policy");
        assert_eq!(kebab_case("CSIDriver"), "csi-driver");
        assert_eq!(kebab_case("HorizontalPodAutoscaler"), "horizontal-pod-autoscaler");
        assert_eq!(kebab_case("APIService"), "api-service");
        assert_eq!(kebab_case("IPAddress"), "ip-address");
    }

    #[test]
    fn path_safe_confines_names_to_one_component() {
        assert_eq!(path_safe("web-1.v2"), "web-1.v2");
        assert_eq!(path_safe("../../etc/passwd"), "%2E.%2F..%2Fetc%2Fpasswd");
        assert_eq!(path_safe("/abs"), "%2Fabs");
        assert_eq!(path_safe(".."), "%2E.");
        assert_eq!(path_safe("."), "%2E");
        assert_eq!(path_safe(".generated-files"), "%2Egenerated-files");
        assert_eq!(path_safe("a\\b"), "a%5Cb");
        assert_eq!(path_safe("100%"), "100%25");
        assert_eq!(path_safe("système"), "syst%C3%A8me");
        assert_eq!(path_safe(""), "");
    }

    #[test]
    fn path_safe_keeps_case_only_differences_apart() {
        let (upper, lower) = (path_safe("system:Admin"), path_safe("system:admin"));
        assert_eq!(upper, "system%3A%41dmin");
        assert_eq!(lower, "system%3Aadmin");
        assert_ne!(upper.to_lowercase(), lower.to_lowercase());
    }

    #[test]
    fn a_truncated_file_name_never_cuts_an_escape() {
        // Before the fix, a cut 1 or 2 bytes into a `%XX` left `%4` or `%`
        // before the hash: a name the writer refuses.
        for pad in 200..230 {
            let stem = format!("thing-{}{}", "a".repeat(pad), "B".repeat(40));
            let name = file_name(&stem, ".yaml");
            assert!(name.len() <= FILE_NAME_MAX, "{pad}: {} bytes", name.len());
            assert_eq!(crate::output::component_problem(&name), None, "{pad}: {name}");
            assert!(name.ends_with(&format!("-{:016x}.yaml", fnv1a(stem.as_bytes()))), "{pad}: {name}");
        }
    }

    #[test]
    fn the_fix_renames_only_files_the_writer_refused() {
        // The rule before the fix, which cut at a fixed length.
        let before = |stem: &str| {
            let safe = path_safe(stem);
            if safe.len() + 5 <= FILE_NAME_MAX {
                return format!("{safe}.yaml");
            }
            let keep = FILE_NAME_MAX - 5 - 16 - 1;
            format!("{}-{:016x}.yaml", &safe[..keep], fnv1a(stem.as_bytes()))
        };
        let (mut same, mut renamed) = (0, 0);
        for pad in 0..260 {
            for tail in ["", "B", "BB", "Bé", "_x", "a.b", "-é-", "ÀÀÀÀ"] {
                let stem = format!("config-map-{}{tail}{}", "a".repeat(pad), "Z".repeat(pad % 7));
                let (old, new) = (before(&stem), file_name(&stem, ".yaml"));
                if old == new {
                    same += 1;
                } else {
                    assert!(crate::output::component_problem(&old).is_some(), "{old} was writable");
                    assert_eq!(crate::output::component_problem(&new), None, "{new}");
                    renamed += 1;
                }
            }
        }
        assert!(same > 0 && renamed > 0, "{same} same, {renamed} renamed");
    }

    #[test]
    fn resource_file_names_are_the_built_in_rule() {
        assert_eq!(resource_file_name("HTTPRoute", "storefront"), "http-route-storefront.yaml");
        assert_eq!(resource_file_name("ClusterRole", "system:admin"), "cluster-role-system%3Aadmin.yaml");
        assert_eq!(resource_file_name("ConfigMap", "Web"), "config-map-%57eb.yaml");
    }

    #[test]
    fn file_names_are_bounded_and_distinct() {
        assert_eq!(file_name("config-map-web", ".yaml"), "config-map-web.yaml");
        let long = |c: &str| file_name(&format!("config-map-{}{c}", "x".repeat(253)), ".yaml");
        let (a, b) = (long("a"), long("b"));
        assert_eq!(a.len(), FILE_NAME_MAX);
        assert!(a.ends_with(".yaml"));
        assert_ne!(a, b);
        assert_eq!(a, long("a"), "the hash must be deterministic");
        // Pin the hash: changing it renames files.
        assert_eq!(&a[223..], "dcc264b43852a28c.yaml");
    }

    #[test]
    fn label_syntax() {
        assert!(is_qualified_name("app"));
        assert!(is_qualified_name("app.kubernetes.io/name"));
        assert!(!is_qualified_name("app.kubernetes.io/"));
        assert!(!is_qualified_name("-app"));
        assert!(!is_qualified_name("Bad_Prefix/name"));
        assert!(is_label_value(""));
        assert!(is_label_value("v1.2.3"));
        assert!(!is_label_value("has space"));
        assert!(!is_label_value(&"a".repeat(64)));
    }
}
