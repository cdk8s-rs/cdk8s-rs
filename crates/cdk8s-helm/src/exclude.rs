//! Explicit exclusions: rendered objects left out by their exact identity,
//! with [`HelmChart::exclude`](crate::HelmChart::exclude) and
//! [`HelmChart::exclude_in`](crate::HelmChart::exclude_in).
//!
//! An exclusion names one object by its identity (group, kind, namespace,
//! name), as the import computes it ([`Document::identity`]): a namespaced
//! document without a namespace is in the release namespace, the version is
//! not compared. It must match exactly one document of Helm's output; none
//! or several fail the build. The result depends on the set of exclusions,
//! not on the order they were given in.
//!
//! Messages name an exclusion by the identity the code gave, escaped, and
//! the documents it matched by number and line: never their contents.

use std::fmt;

use cdk8s_core::{Identity, Manifests, Resource};

use crate::chart::unvalidated;

/// One `exclude` or `exclude_in` call, as given.
#[derive(Clone)]
pub(crate) struct Exclusion {
    api_version: &'static str,
    kind: &'static str,
    namespaced: bool,
    /// Given with `exclude_in`. Otherwise a namespaced kind is in the
    /// release namespace.
    namespace: Option<String>,
    name: String,
}

impl Exclusion {
    pub(crate) fn of<R: Resource>(namespace: Option<&str>, name: &str) -> Self {
        Self {
            api_version: R::API_VERSION,
            kind: R::KIND,
            namespaced: R::NAMESPACED,
            namespace: namespace.map(str::to_owned),
            name: name.to_owned(),
        }
    }

    /// The namespace of the object it names.
    fn namespace<'a>(&'a self, release: &'a str) -> Option<&'a str> {
        match (&self.namespace, self.namespaced) {
            (Some(namespace), _) => Some(namespace),
            (None, true) => Some(release),
            (None, false) => None,
        }
    }

    /// `Kind[.group] [namespace/]name`, each part escaped.
    fn shown(&self, namespace: Option<&str>) -> String {
        let group = self.api_version.rsplit_once('/').map_or("", |(group, _)| group);
        let kind = if group.is_empty() {
            unvalidated(self.kind).into_owned()
        } else {
            format!("{}.{}", unvalidated(self.kind), unvalidated(group))
        };
        match namespace {
            Some(namespace) => format!("{kind} {}/{}", unvalidated(namespace), unvalidated(&self.name)),
            None => format!("{kind} {}", unvalidated(&self.name)),
        }
    }
}

impl fmt::Debug for Exclusion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.shown(self.namespace.as_deref()))
    }
}

/// An exclusion checked, with the identity it names.
#[derive(Debug)]
pub(crate) struct Resolved {
    identity: Identity,
    namespaced: bool,
    shown: String,
}

/// Checks the exclusions before Helm runs: `exclude_in` with a
/// cluster-scoped kind, an empty name or namespace, an object excluded
/// twice. Returns them sorted by identity, or every problem, in that order.
pub(crate) fn resolve(exclusions: &[Exclusion], release: &str) -> Result<Vec<Resolved>, Vec<String>> {
    let mut resolved: Vec<(Resolved, &Exclusion)> = exclusions
        .iter()
        .map(|exclusion| {
            let namespace = exclusion.namespace(release);
            let identity = Identity::new(exclusion.api_version, exclusion.kind, namespace, &exclusion.name);
            (Resolved { identity, namespaced: exclusion.namespaced, shown: exclusion.shown(namespace) }, exclusion)
        })
        .collect();
    // Ties (the same identity) are reported once per extra call, whatever
    // their order.
    resolved.sort_by(|(a, _), (b, _)| (&a.identity, a.namespaced).cmp(&(&b.identity, b.namespaced)));
    let mut problems = Vec::new();
    for (index, (item, exclusion)) in resolved.iter().enumerate() {
        let shown = &item.shown;
        if exclusion.namespace.is_some() && !exclusion.namespaced {
            problems.push(format!(
                "exclusion of {shown}: {} is cluster-scoped; use exclude, without a namespace",
                unvalidated(exclusion.kind)
            ));
        }
        if exclusion.namespace.as_deref() == Some("") {
            problems.push(format!("exclusion of {shown}: the namespace is empty"));
        }
        if exclusion.name.is_empty() {
            problems.push(format!("exclusion of {shown}: the name is empty"));
        }
        if index > 0 && resolved[index - 1].0.identity == item.identity {
            problems.push(format!("{shown} is excluded twice"));
        }
    }
    if problems.is_empty() { Ok(resolved.into_iter().map(|(item, _)| item).collect()) } else { Err(problems) }
}

/// Which documents of `manifests` the exclusions leave out, and a problem
/// for each exclusion that matches no document or several.
pub(crate) fn apply(exclusions: &[Resolved], manifests: &Manifests, release: &str) -> (Vec<bool>, Vec<String>) {
    let mut excluded = vec![false; manifests.len()];
    let mut problems = Vec::new();
    for exclusion in exclusions {
        let matched: Vec<(usize, usize)> = manifests
            .iter()
            .enumerate()
            .filter(|(_, document)| {
                document.identity(exclusion.namespaced, Some(release)).as_ref() == Some(&exclusion.identity)
            })
            .map(|(index, document)| (index, document.line()))
            .collect();
        for (index, _) in &matched {
            excluded[*index] = true;
        }
        let shown = &exclusion.shown;
        match matched.as_slice() {
            [] => problems.push(format!("exclusion of {shown} matches no document of Helm's output")),
            [_] => {}
            several => problems.push(format!(
                "exclusion of {shown} matches {} documents of Helm's output: {}",
                several.len(),
                several
                    .iter()
                    .map(|(index, line)| format!("document {} (line {line})", index + 1))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
    (excluded, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    cdk8s_core::untyped_resource!(Secret, "v1", "Secret", namespaced);
    cdk8s_core::untyped_resource!(Widget, "example.com/v1", "Widget", namespaced);
    cdk8s_core::untyped_resource!(ClusterRole, "rbac.authorization.k8s.io/v1", "ClusterRole", cluster);

    const RELEASE: &str = "prod";

    fn run(exclusions: &[Exclusion], yaml: &str) -> Result<(Vec<bool>, Vec<String>), Vec<String>> {
        let manifests = Manifests::parse(yaml).unwrap();
        let resolved = resolve(exclusions, RELEASE)?;
        Ok(apply(&resolved, &manifests, RELEASE))
    }

    fn excluded(exclusions: &[Exclusion], yaml: &str) -> Vec<bool> {
        let (excluded, problems) = run(exclusions, yaml).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        excluded
    }

    const SECRETS: &str = "\
apiVersion: v1
kind: Secret
metadata: {name: cert}
---
apiVersion: v1
kind: Secret
metadata: {name: cert, namespace: other}
---
apiVersion: v1
kind: ConfigMap
metadata: {name: cert}
";

    #[test]
    fn the_identity_is_matched_with_the_release_namespace_by_default() {
        assert_eq!(excluded(&[Exclusion::of::<Secret>(None, "cert")], SECRETS), [true, false, false]);
        assert_eq!(excluded(&[Exclusion::of::<Secret>(Some(RELEASE), "cert")], SECRETS), [true, false, false]);
        assert_eq!(excluded(&[Exclusion::of::<Secret>(Some("other"), "cert")], SECRETS), [false, true, false]);
        // A document that names the release namespace itself.
        let explicit = "apiVersion: v1\nkind: Secret\nmetadata: {name: cert, namespace: prod}\n";
        assert_eq!(excluded(&[Exclusion::of::<Secret>(None, "cert")], explicit), [true]);
    }

    #[test]
    fn the_group_is_compared_and_the_version_is_not() {
        let widgets = "\
apiVersion: example.com/v1beta1
kind: Widget
metadata: {name: w}
---
apiVersion: other.example.com/v1
kind: Widget
metadata: {name: w}
";
        assert_eq!(excluded(&[Exclusion::of::<Widget>(None, "w")], widgets), [true, false]);
    }

    #[test]
    fn nothing_but_the_exact_identity_matches() {
        for yaml in [
            "apiVersion: v1\nkind: secret\nmetadata: {name: cert}\n",
            "apiVersion: v1\nkind: Secret\nmetadata: {name: Cert}\n",
            "apiVersion: v1\nkind: Secret\nmetadata: {name: cert-2}\n",
            "apiVersion: v1\nkind: Secret\nmetadata: {name: cert, namespace: other}\n",
            "apiVersion: apps/v1\nkind: Secret\nmetadata: {name: cert}\n",
            "apiVersion: v1\nkind: Secret\nmetadata: {generateName: cert}\n",
            "apiVersion: v1\nkind: Secret\nmetadata: {name: cert, namespace: 1}\n",
            "kind: Secret\nmetadata: {name: cert}\n",
        ] {
            let (left_out, problems) = run(&[Exclusion::of::<Secret>(None, "cert")], yaml).unwrap();
            assert_eq!(left_out, [false], "{yaml}");
            assert_eq!(problems, ["exclusion of Secret prod/cert matches no document of Helm's output"], "{yaml}");
        }
    }

    #[test]
    fn a_cluster_scoped_exclusion_never_matches_a_document_with_a_namespace() {
        let roles = "\
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata: {name: r, namespace: oops}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata: {name: s}
";
        let (left_out, problems) = run(&[Exclusion::of::<ClusterRole>(None, "r")], roles).unwrap();
        assert_eq!(left_out, [false, false]);
        assert_eq!(
            problems,
            ["exclusion of ClusterRole.rbac.authorization.k8s.io r matches no document of Helm's output"]
        );
        assert_eq!(excluded(&[Exclusion::of::<ClusterRole>(None, "s")], roles), [false, true]);
    }

    #[test]
    fn several_matches_are_a_problem_that_names_the_documents() {
        let twice = format!("{SECRETS}---\napiVersion: v1\nkind: Secret\nmetadata: {{name: cert, namespace: prod}}\n");
        let (_, problems) = run(&[Exclusion::of::<Secret>(None, "cert")], &twice).unwrap();
        assert_eq!(
            problems,
            ["exclusion of Secret prod/cert matches 2 documents of Helm's output: document 1 (line 1), \
                 document 4 (line 13)"]
        );
    }

    #[test]
    fn exclusions_are_checked_before_helm_runs() {
        let problems = |exclusions: &[Exclusion]| resolve(exclusions, RELEASE).unwrap_err();
        assert_eq!(
            problems(&[Exclusion::of::<ClusterRole>(Some("prod"), "r")]),
            ["exclusion of ClusterRole.rbac.authorization.k8s.io prod/r: ClusterRole is cluster-scoped; use exclude, \
              without a namespace"]
        );
        assert_eq!(
            problems(&[Exclusion::of::<Secret>(None, "")]),
            [r#"exclusion of Secret prod/"": the name is empty"#]
        );
        assert_eq!(
            problems(&[Exclusion::of::<Secret>(Some(""), "a")]),
            [r#"exclusion of Secret ""/a: the namespace is empty"#]
        );
        // Twice, whether written the same way or not.
        assert_eq!(
            problems(&[Exclusion::of::<Secret>(None, "a"), Exclusion::of::<Secret>(None, "a")]),
            ["Secret prod/a is excluded twice"]
        );
        assert_eq!(
            problems(&[Exclusion::of::<Secret>(Some("prod"), "a"), Exclusion::of::<Secret>(None, "a")]),
            ["Secret prod/a is excluded twice"]
        );
        assert_eq!(
            problems(&[
                Exclusion::of::<Secret>(None, "a"),
                Exclusion::of::<Secret>(None, "a"),
                Exclusion::of::<Secret>(None, "a")
            ]),
            ["Secret prod/a is excluded twice", "Secret prod/a is excluded twice"]
        );
    }

    #[test]
    fn identities_given_by_the_code_cannot_forge_a_message_line() {
        let (_, problems) = run(&[Exclusion::of::<Secret>(Some("a\nb"), "c\"\nd")], SECRETS).unwrap();
        assert_eq!(problems, [r#"exclusion of Secret "a\nb"/"c\"\nd" matches no document of Helm's output"#]);
        assert!(problems.iter().all(|p| !p.contains('\n')));
    }

    /// Every order of the same exclusions gives the same decisions and the
    /// same problems, in the same order.
    #[test]
    fn the_order_of_the_calls_does_not_matter() {
        let yaml = format!("{SECRETS}---\napiVersion: example.com/v1\nkind: Widget\nmetadata: {{name: w}}\n");
        let exclusions = [
            Exclusion::of::<Secret>(Some("other"), "cert"),
            Exclusion::of::<Widget>(None, "w"),
            Exclusion::of::<Secret>(None, "missing"),
            Exclusion::of::<ClusterRole>(None, "missing"),
        ];
        let mut results = Vec::new();
        for order in permutations(exclusions.len()) {
            let given: Vec<Exclusion> = order.iter().map(|&i| exclusions[i].clone()).collect();
            results.push(run(&given, &yaml).unwrap());
        }
        assert_eq!(results.len(), 24);
        assert!(results.iter().all(|r| *r == results[0]), "{results:#?}");
        assert_eq!(results[0].0, [false, true, false, true]);
        assert_eq!(results[0].1.len(), 2);
        // The same for the problems found before Helm runs.
        let invalid = [
            Exclusion::of::<Secret>(None, "a"),
            Exclusion::of::<ClusterRole>(Some("x"), "r"),
            Exclusion::of::<Secret>(Some("prod"), "a"),
            Exclusion::of::<Secret>(None, ""),
        ];
        let mut setups = Vec::new();
        for order in permutations(invalid.len()) {
            let given: Vec<Exclusion> = order.iter().map(|&i| invalid[i].clone()).collect();
            setups.push(resolve(&given, RELEASE).unwrap_err());
        }
        assert!(setups.iter().all(|s| *s == setups[0]), "{setups:#?}");
        assert_eq!(setups[0].len(), 3);
    }

    fn permutations(n: usize) -> Vec<Vec<usize>> {
        if n == 0 {
            return vec![Vec::new()];
        }
        let mut all = Vec::new();
        for rest in permutations(n - 1) {
            for at in 0..=rest.len() {
                let mut order = rest.clone();
                order.insert(at, n - 1);
                all.push(order);
            }
        }
        all
    }
}
