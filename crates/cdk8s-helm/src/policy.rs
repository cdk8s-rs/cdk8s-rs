//! What becomes of each rendered document: kept, omitted on purpose, or
//! refused. The hook and CRD policies, and the invariants of the output.

use cdk8s_core::Document;
use serde_json::Value;

pub use crate::origin::Origin;

/// What to do with Helm hooks: objects with a `helm.sh/hook` annotation.
///
/// A kept hook is an ordinary object from then on. Nothing reproduces
/// Helm's hook lifecycle: no ordering by weight, no waiting, no deletion
/// policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hooks {
    /// Every hook is refused, and the build fails. The default.
    #[default]
    Reject,
    /// Helm leaves every hook out (`--no-hooks`).
    Omit,
    /// Hooks whose events are all `pre-install`, `post-install`,
    /// `pre-upgrade` or `post-upgrade` are kept as ordinary objects, without
    /// their `helm.sh/hook`, `helm.sh/hook-weight` and
    /// `helm.sh/hook-delete-policy` annotations. Any other event (delete,
    /// rollback, test) is refused: applied as an ordinary object, it would
    /// run at once.
    KeepInstallUpgrade,
}

/// What to do with the chart's `crds/` directories (of the chart and of its
/// subcharts). Only the origin counts: a `CustomResourceDefinition` written
/// in `templates/` is an ordinary rendered object under every policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Crds {
    /// The objects of `crds/` are kept (`--include-crds`), as
    /// `helm install` installs them. The default.
    #[default]
    Include,
    /// They are left out (`--skip-crds`).
    Omit,
    /// Only they are kept: every object from `templates/` is left out.
    /// `Only` and `Omit` split `Include` exactly.
    Only,
}

/// Why a document was left out on purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OmitReason {
    /// A hook whose events are all `test` or `test-success`
    /// ([`HelmChart::omit_tests`](crate::HelmChart::omit_tests)).
    TestHook,
    /// An object from `templates/`, with [`Crds::Only`].
    NotFromCrds,
    /// An object named by [`HelmChart::exclude`](crate::HelmChart::exclude)
    /// or [`HelmChart::exclude_in`](crate::HelmChart::exclude_in).
    Excluded,
}

/// A document left out on purpose, never refused: its identity, as read
/// from the document, where it comes from, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Omitted {
    /// The document's `kind`, `None` when it has none.
    pub kind: Option<String>,
    /// The document's `metadata.namespace` as written, `None` when it sets
    /// none (the release namespace then applies to a namespaced kind).
    pub namespace: Option<String>,
    /// The document's `metadata.name`, `None` when it has none.
    pub name: Option<String>,
    /// Why it was left out.
    pub reason: OmitReason,
    /// `crds/` or `templates/`.
    pub origin: Origin,
    /// The chart file Helm rendered it from, as Helm names it:
    /// `<chart>/templates/tests/test-connection.yaml`.
    pub source: String,
    /// Its number in Helm's output, from 1.
    pub document: usize,
    /// The line of Helm's output where it starts, from 1.
    pub line: usize,
}

impl Omitted {
    pub(crate) fn new(document: &Document, reason: OmitReason, origin: Origin, source: &str, number: usize) -> Self {
        Self {
            kind: document.kind().map(str::to_owned),
            namespace: document.namespace().map(str::to_owned),
            name: document.name().map(str::to_owned),
            reason,
            origin,
            source: source.to_owned(),
            document: number,
            line: document.line(),
        }
    }
}

/// The annotation that makes an object a Helm hook.
pub(crate) const HOOK: &str = "helm.sh/hook";
/// Removed from the hooks `KeepInstallUpgrade` keeps.
pub(crate) const HOOK_ANNOTATIONS: [&str; 3] = [HOOK, "helm.sh/hook-weight", "helm.sh/hook-delete-policy"];

/// Helm's hook events (`pkg/release/v1/hook.go`), and the legacy
/// `test-success`. Only these words are ever shown in a message: an unknown
/// event may come from the values.
const KNOWN: [&str; 10] = [
    "pre-install",
    "post-install",
    "pre-delete",
    "post-delete",
    "pre-upgrade",
    "post-upgrade",
    "pre-rollback",
    "post-rollback",
    "test",
    "test-success",
];
const INSTALL_UPGRADE: [&str; 4] = ["pre-install", "post-install", "pre-upgrade", "post-upgrade"];
const TESTS: [&str; 2] = ["test", "test-success"];

/// The end of the problem that sums up refused hooks: the calls that settle
/// all of them, in alternatives separated by `; `. Fixed sentences: nothing of
/// the chart is in them.
const OMIT_TESTS: &str = "To leave out the tests of the chart, call omit_tests()";
const KEEP_HOOKS: &str = "To keep the refused hooks as ordinary objects, call hooks(Hooks::KeepInstallUpgrade); \
                          to leave out every hook, call hooks(Hooks::Omit)";
const OMIT_TESTS_KEEP_HOOKS: &str = "To leave out the tests of the chart and keep the other refused hooks as ordinary \
                                     objects, call both omit_tests() and hooks(Hooks::KeepInstallUpgrade); \
                                     to leave out every hook, call hooks(Hooks::Omit)";
const OMIT_HOOKS: &str = "To leave out every hook, call hooks(Hooks::Omit)";

/// The decision for one document.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Kept; `strip_hook` removes [`HOOK_ANNOTATIONS`].
    Keep {
        strip_hook: bool,
    },
    Omit(OmitReason),
    /// Refused, with a fixed phrase over closed-vocabulary words.
    Refuse(String),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Policy {
    pub(crate) hooks: Hooks,
    pub(crate) crds: Crds,
    pub(crate) omit_tests: bool,
}

impl Policy {
    /// `excluded`: the document is named by an exclusion. It is left out
    /// before any policy decides, so that an exclusion prevails over
    /// [`Hooks::Reject`], but never over an anomaly of the render.
    pub(crate) fn decide(&self, origin: Origin, document: &Document, excluded: bool) -> Decision {
        match origin {
            Origin::Crds => self.crd(document, excluded),
            Origin::Templates => {
                // An anomaly of the render is refused before any policy can
                // leave the document out: neither `Crds::Only` nor an
                // exclusion hides it.
                if let Some(refusal) = self.hook_anomaly(document) {
                    return refusal;
                }
                if excluded {
                    return Decision::Omit(OmitReason::Excluded);
                }
                if self.crds == Crds::Only {
                    return Decision::Omit(OmitReason::NotFromCrds);
                }
                self.template(document)
            }
        }
    }

    /// What to call so that no hook of `refused`, documents from `templates/`,
    /// is refused any more. Each call is there because a refusal needs it: the
    /// decision is asked again with it. `None` when there is nothing to
    /// settle; an anomaly of the render is not a choice, and is ignored.
    ///
    /// [`Hooks::Omit`] settles any refusal, since Helm then writes no hook. It
    /// is not advised for tests alone: it would leave out the other hooks too.
    pub(crate) fn advice(&self, refused: &[&Document]) -> Option<&'static str> {
        let hooks: Vec<&Document> = refused.iter().copied().filter(|d| self.hook_anomaly(d).is_none()).collect();
        let settles = |policy: Self| !hooks.iter().any(|d| matches!(policy.template(d), Decision::Refuse(_)));
        let keep = Self { hooks: Hooks::KeepInstallUpgrade, ..*self };
        if settles(*self) {
            None
        } else if settles(Self { omit_tests: true, ..*self }) {
            Some(OMIT_TESTS)
        } else if settles(keep) {
            Some(KEEP_HOOKS)
        } else if settles(Self { omit_tests: true, ..keep }) {
            Some(OMIT_TESTS_KEEP_HOOKS)
        } else {
            Some(OMIT_HOOKS)
        }
    }

    /// What Helm should never have written: a hook under `--no-hooks`, or a
    /// `helm.sh/hook` with an unknown event or a value that is not a string.
    fn hook_anomaly(&self, document: &Document) -> Option<Decision> {
        if !has_hook(document) {
            return None;
        }
        if self.hooks == Hooks::Omit {
            return Some(Decision::Refuse("is a Helm hook, though hooks are omitted (--no-hooks)".into()));
        }
        if events(document).is_none() {
            return Some(Decision::Refuse(
                "has a helm.sh/hook annotation with an unknown event, or that is not a string; \
                 Helm should have dropped it"
                    .into(),
            ));
        }
        None
    }

    /// An object of a `crds/` directory: Helm writes it as is, whatever it
    /// is, and ignores its `helm.sh/hook`. Only a CRD without one is kept,
    /// or left out when excluded; anything else is an anomaly.
    fn crd(&self, document: &Document, excluded: bool) -> Decision {
        if self.crds == Crds::Omit {
            return Decision::Refuse("comes from a crds/ directory, though CRDs are omitted (--skip-crds)".into());
        }
        let is_crd = document.api_version() == Some("apiextensions.k8s.io/v1")
            && document.kind() == Some("CustomResourceDefinition");
        if !is_crd {
            return Decision::Refuse(
                "is in a crds/ directory but is not an apiextensions.k8s.io/v1 CustomResourceDefinition; \
                 Helm writes such files as they are"
                    .into(),
            );
        }
        if has_hook(document) {
            return Decision::Refuse(
                "is in a crds/ directory with a helm.sh/hook annotation, which Helm ignores there: ambiguous".into(),
            );
        }
        if excluded {
            return Decision::Omit(OmitReason::Excluded);
        }
        Decision::Keep { strip_hook: false }
    }

    /// A document from `templates/`, after [`hook_anomaly`](Self::hook_anomaly).
    fn template(&self, document: &Document) -> Decision {
        let Some(events) = events(document) else {
            // No hook (an anomaly was refused before).
            return Decision::Keep { strip_hook: false };
        };
        if self.omit_tests && events.iter().all(|e| TESTS.contains(e)) {
            return Decision::Omit(OmitReason::TestHook);
        }
        let listed = events.join(", ");
        match self.hooks {
            Hooks::Reject => Decision::Refuse(format!("is a Helm hook ({listed}); Hooks::Reject refuses every hook")),
            Hooks::KeepInstallUpgrade => {
                let refused: Vec<&str> = events.iter().copied().filter(|e| !INSTALL_UPGRADE.contains(e)).collect();
                if refused.is_empty() {
                    Decision::Keep { strip_hook: true }
                } else {
                    Decision::Refuse(format!(
                        "is a Helm hook ({listed}); Hooks::KeepInstallUpgrade keeps only pre-install, post-install, \
                         pre-upgrade and post-upgrade hooks, not {}",
                        refused.join(", ")
                    ))
                }
            }
            Hooks::Omit => unreachable!("refused by hook_anomaly"),
        }
    }
}

/// `event` (already trimmed and lowercased) as a word of the known
/// vocabulary.
pub(crate) fn known_event(event: &str) -> Option<&'static str> {
    KNOWN.iter().copied().find(|k| *k == event)
}

/// Whether `metadata.annotations` has `helm.sh/hook`, whatever its value.
pub(crate) fn has_hook(document: &Document) -> bool {
    document.body_sensitive().get("metadata").and_then(|m| m.get("annotations")).and_then(|a| a.get(HOOK)).is_some()
}

/// The events of `helm.sh/hook` as Helm reads them (split on commas,
/// trimmed, lowercased), as words of the known vocabulary, in order and
/// without repeats; `None` if the value is not a string, is empty, or has
/// an unknown event.
///
/// Lowercasing is ASCII, where Helm's is Unicode (`strings.ToLower`). The
/// only difference for these words is a non-ASCII letter that Helm lowers
/// to ASCII, such as the Kelvin sign `K` in `pre-rollbacK`. Such an event
/// is unknown here, and the object is refused: fail closed.
pub(crate) fn events(document: &Document) -> Option<Vec<&'static str>> {
    let value = document.body_sensitive().get("metadata")?.get("annotations")?.get(HOOK)?;
    let Value::String(value) = value else { return None };
    let mut events: Vec<&'static str> = Vec::new();
    for part in value.split(',') {
        let part = part.trim().to_ascii_lowercase();
        let known = known_event(&part)?;
        if !events.contains(&known) {
            events.push(known);
        }
    }
    (!events.is_empty()).then_some(events)
}

#[cfg(test)]
mod tests {
    use cdk8s_core::Manifests;

    use super::*;

    fn document(hook: Option<&str>) -> Manifests {
        let annotations = hook
            .map(|h| format!("  annotations:\n    helm.sh/hook: {h:?}\n    helm.sh/hook-weight: \"1\"\n"))
            .unwrap_or_default();
        Manifests::parse(&format!("apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n{annotations}")).unwrap()
    }

    fn decide(policy: Policy, origin: Origin, hook: Option<&str>) -> Decision {
        policy.decide(origin, document(hook).iter().next().unwrap(), false)
    }

    const fn policy(hooks: Hooks, crds: Crds, omit_tests: bool) -> Policy {
        Policy { hooks, crds, omit_tests }
    }

    const KEEP: Decision = Decision::Keep { strip_hook: false };
    const KEEP_STRIPPED: Decision = Decision::Keep { strip_hook: true };

    fn refused(decision: &Decision) -> bool {
        matches!(decision, Decision::Refuse(_))
    }

    #[test]
    fn events_are_read_as_helm_reads_them() {
        let events = |hook: &str| events(document(Some(hook)).iter().next().unwrap());
        assert_eq!(events("pre-install"), Some(vec!["pre-install"]));
        assert_eq!(events(" Post-Install ,PRE-UPGRADE"), Some(vec!["post-install", "pre-upgrade"]));
        assert_eq!(events("pre-install,pre-install"), Some(vec!["pre-install"]));
        for unknown in ["", "bogus", "pre-install,", "pre-install,bogus", "pre install"] {
            assert_eq!(events(unknown), None, "{unknown:?}");
        }
        let number = Manifests::parse("kind: ConfigMap\nmetadata:\n  annotations:\n    helm.sh/hook: 1\n").unwrap();
        assert_eq!(super::events(number.iter().next().unwrap()), None);
    }

    #[test]
    fn reject_refuses_every_hook_and_keeps_the_rest() {
        let reject = policy(Hooks::Reject, Crds::Include, false);
        assert_eq!(decide(reject, Origin::Templates, None), KEEP);
        for hook in ["pre-install", "post-upgrade", "pre-delete", "test"] {
            assert!(refused(&decide(reject, Origin::Templates, Some(hook))), "{hook}");
        }
        assert_eq!(
            decide(reject, Origin::Templates, Some(" Post-Install ,pre-upgrade")),
            Decision::Refuse("is a Helm hook (post-install, pre-upgrade); Hooks::Reject refuses every hook".into())
        );
    }

    #[test]
    fn keep_install_upgrade_keeps_only_those_events() {
        let keep = policy(Hooks::KeepInstallUpgrade, Crds::Include, false);
        for hook in ["pre-install", "post-install", "pre-upgrade", "post-upgrade", "pre-install,post-upgrade"] {
            assert_eq!(decide(keep, Origin::Templates, Some(hook)), KEEP_STRIPPED, "{hook}");
        }
        for hook in ["pre-delete", "post-delete", "pre-rollback", "post-rollback", "test", "test-success"] {
            assert!(refused(&decide(keep, Origin::Templates, Some(hook))), "{hook}");
        }
        assert_eq!(
            decide(keep, Origin::Templates, Some("pre-install,pre-delete,test")),
            Decision::Refuse(
                "is a Helm hook (pre-install, pre-delete, test); Hooks::KeepInstallUpgrade keeps only pre-install, \
                 post-install, pre-upgrade and post-upgrade hooks, not pre-delete, test"
                    .into()
            )
        );
    }

    #[test]
    fn omit_tests_omits_only_objects_whose_events_are_all_tests() {
        for hooks in [Hooks::Reject, Hooks::KeepInstallUpgrade] {
            let with = policy(hooks, Crds::Include, true);
            for hook in ["test", "test-success", "test,test-success"] {
                assert!(matches!(decide(with, Origin::Templates, Some(hook)), Decision::Omit(OmitReason::TestHook)));
            }
            // Mixed: never omitted, never kept silently.
            assert!(refused(&decide(with, Origin::Templates, Some("pre-install,test"))));
            // Without the option, a test hook is refused.
            assert!(refused(&decide(policy(hooks, Crds::Include, false), Origin::Templates, Some("test"))));
        }
    }

    /// The advice for the refusals of `policy` among objects with `hooks`.
    fn advice(policy: Policy, hooks: &[&str]) -> Option<&'static str> {
        let manifests: Vec<Manifests> = hooks.iter().map(|hook| document(Some(hook))).collect();
        policy.advice(&refusals(policy, &manifests.iter().flat_map(Manifests::iter).collect::<Vec<_>>()))
    }

    /// The documents that `policy` refuses.
    fn refusals<'a>(policy: Policy, documents: &[&'a Document]) -> Vec<&'a Document> {
        documents.iter().copied().filter(|d| refused(&policy.decide(Origin::Templates, d, false))).collect()
    }

    #[test]
    fn the_advice_is_for_the_hooks_refused() {
        let reject = policy(Hooks::Reject, Crds::Include, false);
        let keep = policy(Hooks::KeepInstallUpgrade, Crds::Include, false);
        let without_tests = |policy| Policy { omit_tests: true, ..policy };
        for test in ["test", "test-success", "test,test-success"] {
            assert_eq!(advice(reject, &[test]), Some(OMIT_TESTS), "{test}");
            assert_eq!(advice(keep, &[test]), Some(OMIT_TESTS), "{test}");
            assert_eq!(advice(keep, &[test, "pre-install"]), Some(OMIT_TESTS), "{test}");
            assert_eq!(advice(reject, &[test, "post-upgrade"]), Some(OMIT_TESTS_KEEP_HOOKS), "{test}");
            assert_eq!(advice(without_tests(reject), &[test, "post-upgrade"]), Some(KEEP_HOOKS), "{test}");
            assert_eq!(advice(reject, &[test, "pre-delete"]), Some(OMIT_HOOKS), "{test}");
            assert_eq!(advice(keep, &[test, "pre-delete"]), Some(OMIT_HOOKS), "{test}");
        }
        for kept in ["pre-install", "post-install", "pre-upgrade", "post-upgrade", "pre-install,post-upgrade"] {
            assert_eq!(advice(reject, &[kept]), Some(KEEP_HOOKS), "{kept}");
            assert_eq!(advice(reject, &[kept, "post-rollback"]), Some(OMIT_HOOKS), "{kept}");
            assert_eq!(advice(keep, &[kept]), None, "{kept}: not refused");
        }
        let others =
            ["pre-delete", "post-delete", "pre-rollback", "post-rollback", "pre-install,test", "test,pre-delete"];
        for policy in [reject, keep, without_tests(reject), without_tests(keep)] {
            for other in others {
                assert_eq!(advice(policy, &[other]), Some(OMIT_HOOKS), "{policy:?} {other}");
            }
            assert_eq!(advice(policy, &[]), None);
            // An anomaly of the render is not a choice, and hides no advice.
            assert_eq!(advice(policy, &["bogus", ""]), None);
            assert_eq!(advice(policy, &["bogus", "pre-delete"]), Some(OMIT_HOOKS));
        }
        assert_eq!(advice(policy(Hooks::Omit, Crds::Include, false), &["pre-install"]), None);
    }

    /// The policies a sentence advises, one per alternative: what its calls
    /// make of `policy`.
    fn advised(policy: Policy, sentence: &str) -> Vec<Vec<Policy>> {
        let calls = |alternative: &str| {
            let mut calls: Vec<fn(Policy) -> Policy> = Vec::new();
            if alternative.contains("omit_tests()") {
                calls.push(|p| Policy { omit_tests: true, ..p });
            }
            if alternative.contains("hooks(Hooks::KeepInstallUpgrade)") {
                calls.push(|p| Policy { hooks: Hooks::KeepInstallUpgrade, ..p });
            }
            if alternative.contains("hooks(Hooks::Omit)") {
                calls.push(|p| Policy { hooks: Hooks::Omit, ..p });
            }
            assert!(!calls.is_empty(), "{alternative}");
            calls
        };
        // All the calls, then all but one: each of them is needed.
        sentence
            .split("; ")
            .map(|alternative| {
                let calls = calls(alternative);
                let with = |skipped: Option<usize>| {
                    let kept = calls.iter().enumerate().filter(|(i, _)| Some(*i) != skipped);
                    kept.fold(policy, |p, (_, call)| call(p))
                };
                std::iter::once(None).chain((0..calls.len()).map(Some)).map(with).collect()
            })
            .collect()
    }

    /// Each alternative settles every refusal, and needs each of its calls.
    #[test]
    fn following_any_advice_settles_every_refused_hook() {
        // Under --no-hooks, Helm writes no hook at all.
        let settles = |p: Policy, found: &[&Document]| p.hooks == Hooks::Omit || refusals(p, found).is_empty();
        let pool: Vec<Manifests> = KNOWN
            .iter()
            .copied()
            .chain(["test,test-success", "pre-install,test", "pre-install,pre-delete"])
            .map(|hook| document(Some(hook)))
            .collect();
        let pool: Vec<&Document> = pool.iter().flat_map(Manifests::iter).collect();
        let mut seen = std::collections::BTreeSet::new();
        for hooks in [Hooks::Reject, Hooks::KeepInstallUpgrade] {
            for omit_tests in [false, true] {
                let policy = policy(hooks, Crds::Include, omit_tests);
                // Every one, two or three of them, in one order.
                for (i, a) in pool.iter().enumerate() {
                    for (j, b) in pool.iter().enumerate().skip(i) {
                        for c in &pool[j..] {
                            let found = [*a, *b, *c];
                            let refused = refusals(policy, &found);
                            let sentence = policy.advice(&refused);
                            assert_eq!(sentence.is_some(), !refused.is_empty(), "{policy:?} {found:?}");
                            let Some(sentence) = sentence else { continue };
                            seen.insert(sentence);
                            for alternative in advised(policy, sentence) {
                                assert!(settles(alternative[0], &found), "{policy:?} {found:?}: {sentence}");
                                for fewer in &alternative[1..] {
                                    assert!(!settles(*fewer, &found), "{policy:?} {found:?}: {sentence}");
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(seen.len(), 4, "{seen:?}");
    }

    #[test]
    fn invariants_refuse_what_helm_should_not_have_written() {
        // An unknown event, or a value that is not a string, reached the output.
        let keep = policy(Hooks::KeepInstallUpgrade, Crds::Include, true);
        assert!(refused(&decide(keep, Origin::Templates, Some("bogus"))));
        assert!(refused(&decide(keep, Origin::Templates, Some(""))));
        // A hook under --no-hooks.
        assert!(refused(&decide(policy(Hooks::Omit, Crds::Include, false), Origin::Templates, Some("pre-install"))));
        assert_eq!(decide(policy(Hooks::Omit, Crds::Include, false), Origin::Templates, None), KEEP);
        // A crds/ object under --skip-crds.
        assert!(refused(&decide(policy(Hooks::Reject, Crds::Omit, false), Origin::Crds, None)));
    }

    fn crd(extra: &str) -> Manifests {
        Manifests::parse(&format!(
            "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: as.example.com\n{extra}"
        ))
        .unwrap()
    }

    #[test]
    fn crds_only_never_hides_an_anomaly_of_the_render() {
        // Left out by Crds::Only only once the hook is known to be valid.
        let only = policy(Hooks::Reject, Crds::Only, false);
        assert_eq!(decide(only, Origin::Templates, Some("pre-delete")), Decision::Omit(OmitReason::NotFromCrds));
        assert!(refused(&decide(only, Origin::Templates, Some("bogus"))));
        assert!(refused(&decide(policy(Hooks::Omit, Crds::Only, false), Origin::Templates, Some("pre-install"))));
    }

    #[test]
    fn crds_are_classified_by_origin_only() {
        let include = policy(Hooks::Reject, Crds::Include, false);
        let only = policy(Hooks::Reject, Crds::Only, false);
        let first = |m: &Manifests, p: Policy, o: Origin| p.decide(o, m.iter().next().unwrap(), false);
        let plain = crd("");
        assert_eq!(first(&plain, include, Origin::Crds), KEEP);
        assert_eq!(first(&plain, only, Origin::Crds), KEEP);
        // The same CRD from templates/ is an ordinary object: kept with
        // Include, left out with Only.
        assert_eq!(first(&plain, include, Origin::Templates), KEEP);
        assert!(matches!(first(&plain, only, Origin::Templates), Decision::Omit(OmitReason::NotFromCrds)));
        // In crds/: only CRDs, without a hook annotation.
        assert!(refused(&decide(include, Origin::Crds, None)));
        assert!(refused(&first(&crd("  annotations:\n    helm.sh/hook: pre-install\n"), include, Origin::Crds)));
        let v1beta1 = Manifests::parse(
            "apiVersion: apiextensions.k8s.io/v1beta1\nkind: CustomResourceDefinition\nmetadata:\n  name: a\n",
        )
        .unwrap();
        assert!(refused(&first(&v1beta1, include, Origin::Crds)));
    }

    fn excluded(policy: Policy, origin: Origin, document: &Manifests) -> Decision {
        policy.decide(origin, document.iter().next().unwrap(), true)
    }

    const EXCLUDED: Decision = Decision::Omit(OmitReason::Excluded);

    #[test]
    fn an_exclusion_prevails_over_every_policy() {
        for hooks in [Hooks::Reject, Hooks::KeepInstallUpgrade] {
            for crds in [Crds::Include, Crds::Only] {
                for omit_tests in [false, true] {
                    let policy = policy(hooks, crds, omit_tests);
                    // An ordinary object, and hooks the policy would keep,
                    // refuse or omit.
                    for hook in [None, Some("pre-install"), Some("pre-delete"), Some("test"), Some("pre-install,test")]
                    {
                        assert_eq!(
                            excluded(policy, Origin::Templates, &document(hook)),
                            EXCLUDED,
                            "{policy:?} {hook:?}"
                        );
                    }
                    assert_eq!(excluded(policy, Origin::Crds, &crd("")), EXCLUDED, "{policy:?}");
                }
            }
        }
        assert_eq!(excluded(policy(Hooks::Omit, Crds::Include, false), Origin::Templates, &document(None)), EXCLUDED);
    }

    #[test]
    fn an_exclusion_never_hides_an_anomaly_of_the_render() {
        for (policy, origin, manifests) in [
            // A hook under --no-hooks.
            (policy(Hooks::Omit, Crds::Include, false), Origin::Templates, document(Some("pre-install"))),
            // An unknown event, an empty one.
            (policy(Hooks::Reject, Crds::Include, false), Origin::Templates, document(Some("bogus"))),
            (policy(Hooks::KeepInstallUpgrade, Crds::Only, true), Origin::Templates, document(Some(""))),
            // crds/: under --skip-crds, not a CRD, a CRD with a hook.
            (policy(Hooks::Reject, Crds::Omit, false), Origin::Crds, crd("")),
            (policy(Hooks::Reject, Crds::Include, false), Origin::Crds, document(None)),
            (
                policy(Hooks::Reject, Crds::Include, false),
                Origin::Crds,
                crd("  annotations:\n    helm.sh/hook: pre-install\n"),
            ),
        ] {
            assert!(refused(&excluded(policy, origin, &manifests)), "{policy:?} {origin:?} {manifests:?}");
        }
        // A hook value that is not a string.
        let number =
            Manifests::parse("kind: ConfigMap\nmetadata:\n  name: a\n  annotations:\n    helm.sh/hook: 1\n").unwrap();
        assert!(refused(&excluded(
            policy(Hooks::KeepInstallUpgrade, Crds::Include, false),
            Origin::Templates,
            &number
        )));
    }
}
