//! The hook and CRD policies, the origin of documents and the invariants of
//! the output: against the real Helm 4.3.3 (`#[ignore]`, `CDK8S_HELM`) for
//! what depends on Helm, and against a fake `helm` for what a conforming
//! Helm never does.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{PoisonError, RwLock};

use cdk8s_core::{App, Chart, Kinds, Layout};
use cdk8s_helm::{Cluster, Crds, ErrorKind, Helm, HelmChart, Hooks, OmitReason, Rendered};
use serde_json::{Value, json};

cdk8s_core::untyped_resource!(pub ConfigMap, "v1", "ConfigMap", namespaced);

fn kinds() -> Kinds {
    Kinds::new().with::<ConfigMap>().with::<cdk8s_core::untyped::CustomResourceDefinition>()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "cdk8s-helm-policies-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// See `helm_chart.rs`: scripts are written under the write lock, run under
/// the read lock.
static SPAWN: RwLock<()> = RwLock::new(());

/// Builds `helm_chart` as `app/web` and synthesizes it in memory: what the
/// build gave, and the objects' names or the problems.
fn build<V: serde::Serialize>(helm_chart: HelmChart<V>) -> (Rendered, Result<BTreeSet<String>, Vec<String>>, String) {
    let mut chart = Chart::new("app");
    let rendered = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        chart.construct("web", helm_chart)
    };
    let names: BTreeSet<String> = chart.objects().map(|o| o.name.to_owned()).collect();
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    match app.synthesize() {
        Ok(manifests) => (rendered, Ok(names), manifests.into_iter().next().map(|m| m.contents).unwrap_or_default()),
        Err(cdk8s_core::Error::Invalid(problems)) => {
            assert!(names.is_empty() || rendered.error().is_none(), "a failed build added objects: {names:?}");
            (rendered, Err(problems.iter().map(ToString::to_string).collect()), String::new())
        }
        Err(other) => panic!("{other}"),
    }
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

// The real Helm.

fn real_helm() -> Helm {
    let executable = std::env::var("CDK8S_HELM").expect("CDK8S_HELM names the Helm 4.3.3 executable");
    // As every process launch in this binary: under the read lock (see
    // `SPAWN`). The guard ends with this function.
    let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
    Helm::new(executable, "4.3.3", Cluster::new("1.33.0")).unwrap()
}

fn policies() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/charts/policies")
}

const CRDS: [&str; 2] = ["widgets.example.com", "gadgets.example.com"];
const ORDINARY: [&str; 3] = ["web-plain", "web-sub", "templatedwidgets.example.com"];

/// Only the install and upgrade hooks rendered.
fn install_upgrade_only() -> Value {
    json!({"deleteHook": false, "testHook": false, "mixedHook": false})
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_crd_policies_split_by_origin() {
    let helm = real_helm();
    let chart = |crds| HelmChart::new(&helm, policies(), "prod", ()).kinds(kinds()).hooks(Hooks::Omit).crds(crds);

    let (rendered, include, _) = build(chart(Crds::Include));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    let include = include.unwrap();
    assert_eq!(include, set(&[CRDS.as_slice(), ORDINARY.as_slice()].concat()));

    let (rendered, only, _) = build(chart(Crds::Only));
    assert_eq!(only.unwrap(), set(&CRDS), "the templated CRD is not a crds/ object");
    let omitted: Vec<_> = rendered.omitted().iter().map(|o| (o.name.clone().unwrap(), o.reason)).collect();
    assert_eq!(omitted.len(), 3);
    assert!(omitted.iter().all(|(_, r)| *r == OmitReason::NotFromCrds));
    assert!(omitted.iter().any(|(n, _)| n == "templatedwidgets.example.com"));

    let (rendered, omit, _) = build(chart(Crds::Omit));
    assert!(rendered.omitted().is_empty());
    let omit = omit.unwrap();
    assert_eq!(omit, set(&ORDINARY), "the templated CRD stays");

    // Only and Omit split Include exactly.
    let only = set(&CRDS);
    assert!(only.is_disjoint(&omit));
    assert_eq!(only.union(&omit).cloned().collect::<BTreeSet<_>>(), include);
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_reject_refuses_every_hook_and_imports_nothing() {
    let helm = real_helm();
    let (rendered, result, _) = build(HelmChart::new(&helm, policies(), "prod", ()).kinds(kinds()));
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
    assert!(rendered.objects().is_empty());
    let problems = result.unwrap_err();
    // Five hooks, then the summary.
    assert_eq!(problems.len(), 6, "{problems:#?}");
    for (name, events) in [
        ("web-delete", "pre-delete"),
        ("web-install", "pre-install"),
        ("web-mixed", "pre-install, test"),
        ("web-test", "test"),
        ("web-upgrade", "post-upgrade"),
    ] {
        assert!(
            problems.iter().any(|p| p.contains(&format!("ConfigMap {name} is a Helm hook ({events}); Hooks::Reject"))),
            "{name}: {problems:#?}"
        );
    }
}

/// The advice, followed with the real Helm: each alternative imports the
/// chart. It always has an install and an upgrade hook.
#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_following_the_advice_imports_the_chart() {
    const KEEP: &str = "hooks(Hooks::KeepInstallUpgrade)";
    const BOTH: &str = "both omit_tests() and hooks(Hooks::KeepInstallUpgrade)";
    const OMIT: &str = "hooks(Hooks::Omit)";
    let helm = real_helm();
    for (hooks, others, alternatives) in [
        (Hooks::Reject, &[][..], &[KEEP, OMIT][..]),
        (Hooks::Reject, &["testHook"], &[BOTH, OMIT]),
        (Hooks::Reject, &["deleteHook"], &[OMIT]),
        (Hooks::Reject, &["mixedHook"], &[OMIT]),
        (Hooks::Reject, &["testHook", "deleteHook", "mixedHook"], &[OMIT]),
        (Hooks::KeepInstallUpgrade, &["testHook"], &["omit_tests()"]),
        (Hooks::KeepInstallUpgrade, &["testHook", "deleteHook"], &[OMIT]),
    ] {
        let mut values = install_upgrade_only();
        for hook in others {
            values[*hook] = true.into();
        }
        let chart = || HelmChart::new(&helm, policies(), "prod", values.clone()).kinds(kinds()).hooks(hooks);
        let (_, result, _) = build(chart());
        let problems = result.unwrap_err();
        let (_, advice) = problems.last().unwrap().split_once("nothing is imported. ").unwrap();
        let calls: Vec<&str> = advice.split("; ").map(|a| a.split_once(", call ").unwrap().1).collect();
        assert_eq!(calls, alternatives, "{hooks:?} {others:?}");
        for call in calls {
            let chart = match call {
                "omit_tests()" => chart().omit_tests(),
                KEEP => chart().hooks(Hooks::KeepInstallUpgrade),
                BOTH => chart().omit_tests().hooks(Hooks::KeepInstallUpgrade),
                OMIT => chart().hooks(Hooks::Omit),
                other => panic!("{other}"),
            };
            let (rendered, result, _) = build(chart);
            assert!(rendered.error().is_none(), "{others:?}, {call}: {:?}", rendered.error());
            let mut expected = set(&[CRDS.as_slice(), ORDINARY.as_slice()].concat());
            if call != OMIT {
                expected.extend(set(&["web-install", "web-upgrade"]));
            }
            assert_eq!(result.unwrap(), expected, "{others:?}, {call}");
        }
    }
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_keep_install_upgrade_keeps_those_hooks_as_ordinary_objects() {
    let helm = real_helm();
    let (rendered, result, output) = build(
        HelmChart::new(&helm, policies(), "prod", install_upgrade_only())
            .kinds(kinds())
            .hooks(Hooks::KeepInstallUpgrade),
    );
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    let names = result.unwrap();
    assert!(names.contains("web-install") && names.contains("web-upgrade"), "{names:?}");
    // The hook annotations are gone; the others stay.
    assert!(!output.contains("helm.sh/hook"), "{output}");
    assert!(output.contains("keep.example.com/note: kept"));

    // Delete, test and mixed hooks are refused, each by name.
    let (rendered, result, _) =
        build(HelmChart::new(&helm, policies(), "prod", ()).kinds(kinds()).hooks(Hooks::KeepInstallUpgrade));
    assert!(rendered.objects().is_empty());
    let problems = result.unwrap_err();
    for (name, refused) in [("web-delete", "not pre-delete"), ("web-test", "not test"), ("web-mixed", "not test")] {
        assert!(
            problems.iter().any(|p| p.contains(&format!("ConfigMap {name} ")) && p.contains(refused)),
            "{problems:#?}"
        );
    }
    assert!(!problems.iter().any(|p| p.contains("web-install") || p.contains("web-upgrade")), "{problems:#?}");
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_omit_tests_leaves_out_only_pure_test_hooks() {
    let helm = real_helm();
    let values = json!({"deleteHook": false, "mixedHook": false});
    let (rendered, result, _) = build(
        HelmChart::new(&helm, policies(), "prod", values).kinds(kinds()).hooks(Hooks::KeepInstallUpgrade).omit_tests(),
    );
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert!(!result.unwrap().contains("web-test"));
    let omitted: Vec<_> = rendered.omitted().iter().map(|o| (o.name.as_deref(), o.reason)).collect();
    assert_eq!(omitted, [(Some("web-test"), OmitReason::TestHook)]);

    // A mixed pre-install,test hook is never left out, nor kept.
    let values = json!({"deleteHook": false});
    let (rendered, result, _) = build(
        HelmChart::new(&helm, policies(), "prod", values).kinds(kinds()).hooks(Hooks::KeepInstallUpgrade).omit_tests(),
    );
    assert!(rendered.objects().is_empty());
    let problems = result.unwrap_err();
    assert!(problems[0].contains("ConfigMap web-mixed is a Helm hook (pre-install, test)"), "{problems:#?}");
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_hooks_omit_passes_no_hooks() {
    let helm = real_helm();
    let (rendered, result, _) = build(HelmChart::new(&helm, policies(), "prod", ()).kinds(kinds()).hooks(Hooks::Omit));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert!(result.unwrap().iter().all(|n| !n.starts_with("web-") || n == "web-plain" || n == "web-sub"));
    assert!(rendered.omitted().is_empty(), "Helm leaves hooks out itself");
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_a_crd_in_crds_and_templates_is_a_collision() {
    let helm = real_helm();
    let duplicate = json!({"duplicateCrd": true});
    let chart = |crds| {
        HelmChart::new(&helm, policies(), "prod", duplicate.clone()).kinds(kinds()).hooks(Hooks::Omit).crds(crds)
    };
    let (rendered, result, _) = build(chart(Crds::Include));
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
    let problems = result.unwrap_err();
    assert!(
        problems
            .iter()
            .any(|p| p.contains("CustomResourceDefinition widgets.example.com is the same object as document 1")),
        "{problems:#?}"
    );
    // Each policy alone has one of them.
    assert!(build(chart(Crds::Omit)).1.is_ok());
    assert!(build(chart(Crds::Only)).1.is_ok());
}

// A fake Helm, for what a conforming Helm does not do.

const CANARY: &str = r#"cat > /dev/null
cat <<'EOF'
---
# Source: cdk8s-canary/crds/canaries.yaml
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata:
  name: canaries.cdk8s.example.com
---
# Source: cdk8s-canary/charts/cdk8s-canary-sub/crds/subcanaries.yaml
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata:
  name: subcanaries.cdk8s.example.com
---
# Source: cdk8s-canary/templates/kept.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: cdk8s-canary-kept
---
# Source: cdk8s-canary/charts/cdk8s-canary-sub/templates/kept.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: cdk8s-canary-sub-kept
---
# Source: cdk8s-canary/templates/forged.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: cdk8s-canary-forged-a
---
# Source: cdk8s-canary/templates/forged.yaml
# Source: cdk8s-canary/crds/canaries.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: cdk8s-canary-forged-b
EOF
echo 'level=INFO msg="skipping unknown hooks" hookTypes=cdk8s-canary-a' >&2
echo 'level=INFO msg="skipping unknown hooks" hookTypes="pre-install, cdk8s canary b"' >&2"#;

struct Fake {
    dir: TempDir,
    helm: Helm,
}

/// A fake that passes the version check and the canary, then logs its
/// arguments and prints `output`.
fn fake(output: &str) -> Fake {
    let dir = TempDir::new();
    let script = format!(
        "#!/bin/sh\nPATH=/usr/bin:/bin\nif [ \"$1\" = version ]; then printf v4.3.3; exit 0; fi\n\
         case \"$*\" in *' -- cdk8s-canary '*) {CANARY}\nexit 0;; esac\n\
         printf '%s\\n' \"$@\" > {log}/argv\ncat > /dev/null\ncat <<'EOF'\n{output}EOF\n",
        log = dir.0.display()
    );
    let path = dir.0.join("helm");
    {
        let _guard = SPAWN.write().unwrap_or_else(PoisonError::into_inner);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let helm = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        Helm::new(&path, "4.3.3", Cluster::new("1.33.0")).unwrap()
    };
    Fake { dir, helm }
}

fn chart_dir() -> TempDir {
    let dir = TempDir::new();
    std::fs::write(dir.0.join("Chart.yaml"), "apiVersion: v2\nname: app\nversion: 0.1.0\n").unwrap();
    dir
}

const HOOK: &str = "---\n# Source: app/templates/h.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: h\n  annotations:\n    helm.sh/hook: pre-install\n";
const CRD_FILE: &str = "---\n# Source: app/crds/w.yaml\napiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: w.example.com\n";

#[test]
fn the_flags_follow_the_policies_and_tests_are_never_skipped() {
    let chart = chart_dir();
    for (hooks, crds, no_hooks, crd_flag) in [
        (Hooks::Reject, Crds::Include, false, "--include-crds"),
        (Hooks::Omit, Crds::Omit, true, "--skip-crds"),
        (Hooks::KeepInstallUpgrade, Crds::Only, false, "--include-crds"),
    ] {
        let fake = fake("");
        let _ = build(HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()).hooks(hooks).crds(crds));
        let argv = std::fs::read_to_string(fake.dir.0.join("argv")).unwrap();
        let args: Vec<&str> = argv.lines().collect();
        assert_eq!(args.contains(&"--no-hooks"), no_hooks, "{args:?}");
        assert!(args.contains(&crd_flag), "{args:?}");
        assert!(!args.contains(&"--skip-tests"), "{args:?}");
    }
}

#[test]
fn what_a_conforming_helm_never_writes_fails_the_build() {
    let chart = chart_dir();
    let cases: [(&str, Hooks, Crds, &str); 4] = [
        (HOOK, Hooks::Omit, Crds::Include, "is a Helm hook, though hooks are omitted (--no-hooks)"),
        (CRD_FILE, Hooks::Reject, Crds::Omit, "comes from a crds/ directory, though CRDs are omitted (--skip-crds)"),
        (
            "---\n# Source: app/crds/c.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: c\n",
            Hooks::Reject,
            Crds::Include,
            "is in a crds/ directory but is not an apiextensions.k8s.io/v1 CustomResourceDefinition",
        ),
        (
            "---\n# Source: app/crds/w.yaml\napiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: w.example.com\n  annotations:\n    helm.sh/hook: pre-install\n",
            Hooks::KeepInstallUpgrade,
            Crds::Include,
            "with a helm.sh/hook annotation, which Helm ignores there",
        ),
    ];
    for (output, hooks, crds, why) in cases {
        let fake = fake(output);
        let (rendered, result, _) =
            build(HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()).hooks(hooks).crds(crds));
        assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects, "{why}");
        assert!(rendered.objects().is_empty());
        let problems = result.unwrap_err();
        assert!(problems[0].contains(why), "{problems:#?}");
    }
}

#[test]
fn an_unknown_origin_fails_the_build() {
    let chart = chart_dir();
    for output in [
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n",
        "---\n# Source: app/files/a.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n",
        "# Source: app/templates/a.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n",
    ] {
        let fake = fake(output);
        let (rendered, result, _) = build(HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()));
        let error = rendered.error().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidOutput, "{output}");
        assert!(error.to_string().contains("does not say where it comes from"), "{error}");
        assert!(result.is_err());
    }
}

#[test]
fn a_kept_hook_loses_its_hook_annotations_only() {
    let chart = chart_dir();
    let fake = fake(
        "---\n# Source: app/templates/h.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: h\n  annotations:\n    \
         helm.sh/hook: post-install\n    helm.sh/hook-weight: \"1\"\n    helm.sh/hook-delete-policy: hook-succeeded\n    \
         helm.sh/resource-policy: keep\n",
    );
    let (rendered, result, output) =
        build(HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()).hooks(Hooks::KeepInstallUpgrade));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(result.unwrap(), set(&["h"]));
    assert!(!output.contains("helm.sh/hook"), "{output}");
    assert!(output.contains("helm.sh/resource-policy: keep"), "{output}");
}

// Static checks: before Helm runs.

/// A chart directory from `(path, contents)`.
fn chart_with(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new();
    for (path, contents) in files {
        let file = dir.0.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, contents).unwrap();
    }
    dir
}

const CHART_YAML: (&str, &str) = ("Chart.yaml", "apiVersion: v2\nname: app\nversion: 0.1.0\n");

#[test]
fn static_checks_fail_before_helm_runs() {
    let crd = "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: w.example.com\n";
    type Case = (Vec<(&'static str, &'static str)>, Crds, &'static str);
    let cases: Vec<Case> = vec![
        (
            vec![("Chart.yaml", "apiVersion: v2\nname: app\nversion: 0.1.0\ntype: library\n")],
            Crds::Include,
            "Chart.yaml: a library chart cannot be rendered",
        ),
        (
            vec![(
                "Chart.yaml",
                "apiVersion: v2\nname: app\nversion: 0.1.0\ndependencies:\n  - {name: redis, version: 1.0.0, repository: https://example.com}\n",
            )],
            Crds::Include,
            "Chart.yaml: the dependency \"redis\" is not in charts/",
        ),
        (
            vec![
                CHART_YAML,
                ("templates/job.yaml", "metadata:\n  annotations:\n    helm.sh/hook: pre-install,crd-install\n"),
            ],
            Crds::Include,
            "templates/job.yaml:3: helm.sh/hook has the unknown event \"crd-install\"",
        ),
        (
            vec![CHART_YAML, ("values.yaml", "podAnnotations:\n  helm.sh/hook: bogus\n")],
            Crds::Include,
            "values.yaml:2: helm.sh/hook has the unknown event \"bogus\"",
        ),
        (
            vec![
                CHART_YAML,
                ("charts/sub/Chart.yaml", "apiVersion: v2\nname: sub\nversion: 0.1.0\n"),
                ("charts/sub/templates/a.yaml", "  helm.sh/hook: bogus\n"),
            ],
            Crds::Include,
            "charts/sub/templates/a.yaml:1: helm.sh/hook has the unknown event \"bogus\"",
        ),
        (
            vec![CHART_YAML, ("crds/cm.yaml", "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: c\n")],
            Crds::Only,
            "crds/cm.yaml:1: a crds/ file must hold only",
        ),
        (
            vec![CHART_YAML, ("crds/t.yaml", "metadata:\n  name: {{ .Release.Name }}\n")],
            Crds::Include,
            "crds/t.yaml: crds/ files are not templated by Helm",
        ),
        (
            vec![
                CHART_YAML,
                (
                    "crds/h.yaml",
                    "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: w\n  annotations:\n    helm.sh/hook: pre-install\n",
                ),
            ],
            Crds::Include,
            "crds/h.yaml:1: a CRD in crds/ with a helm.sh/hook annotation",
        ),
        (vec![CHART_YAML, ("crds/bad.yaml", "a: [\n")], Crds::Include, "crds/bad.yaml: line 1: invalid YAML"),
        (
            vec![CHART_YAML, (".helmignore", "templates/**\n")],
            Crds::Include,
            ".helmignore line 1: double-star (**) syntax is not supported",
        ),
        (
            vec![
                CHART_YAML,
                ("charts/sub/Chart.yaml", "apiVersion: v2\nname: sub\nversion: 0.1.0\n"),
                ("charts/sub/crds/x.yaml", "kind: ConfigMap\n"),
                ("crds/ok.yaml", crd),
            ],
            Crds::Include,
            "charts/sub/crds/x.yaml:1: a crds/ file must hold only",
        ),
    ];
    for (files, crds, expected) in cases {
        let chart = chart_with(&files);
        let fake = fake("");
        let (rendered, result, _) = build(HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()).crds(crds));
        let error = rendered.error().unwrap();
        assert_eq!(
            (error.stage(), error.kind()),
            (cdk8s_helm::Stage::StaticCheck, ErrorKind::InvalidChart),
            "{expected}"
        );
        let problems = result.unwrap_err();
        assert!(problems.iter().any(|p| p.contains(expected)), "{expected}: {problems:#?}");
        assert!(!fake.dir.0.join("argv").exists(), "Helm ran: {expected}");
    }
}

#[test]
fn static_checks_accept_what_helm_does_not_load_or_does_not_template() {
    let fake = fake("");
    let cases: Vec<(Vec<(&str, &str)>, Crds)> = vec![
        // Ignored by .helmignore, by Helm's default rule, or a computed value.
        (
            vec![CHART_YAML, (".helmignore", "skip-*.yaml\n"), ("templates/skip-a.yaml", "helm.sh/hook: bogus\n")],
            Crds::Include,
        ),
        (vec![CHART_YAML, ("templates/.hidden.yaml", "helm.sh/hook: bogus\n")], Crds::Include),
        (vec![CHART_YAML, ("templates/a.yaml", "helm.sh/hook: {{ .Values.hook }}\n")], Crds::Include),
        // A subchart that Helm does not load (`_` prefix), and a library subchart.
        (
            vec![
                CHART_YAML,
                ("charts/_hidden/Chart.yaml", "name: h\n"),
                ("charts/_hidden/templates/a.yaml", "helm.sh/hook: bogus\n"),
            ],
            Crds::Include,
        ),
        (
            vec![
                (
                    "Chart.yaml",
                    "apiVersion: v2\nname: app\nversion: 0.1.0\ndependencies:\n  - {name: common, version: 1.0.0}\n",
                ),
                ("charts/common/Chart.yaml", "apiVersion: v2\nname: common\nversion: 1.0.0\ntype: library\n"),
            ],
            Crds::Include,
        ),
        // crds/ is not checked when CRDs are omitted: Helm does not read it.
        (vec![CHART_YAML, ("crds/cm.yaml", "kind: ConfigMap\n")], Crds::Omit),
        // A dependency vendored as an archive: its name is not checked here.
        (
            vec![
                (
                    "Chart.yaml",
                    "apiVersion: v2\nname: app\nversion: 0.1.0\ndependencies:\n  - {name: redis, version: 1.0.0}\n",
                ),
                ("charts/redis-1.0.0.tgz", ""),
            ],
            Crds::Include,
        ),
    ];
    for (files, crds) in cases {
        let chart = chart_with(&files);
        let (rendered, _, _) = build(HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()).crds(crds));
        assert!(rendered.error().is_none(), "{files:?}: {:?}", rendered.error());
    }
}

/// The files the static checks consider ignored are exactly the ones Helm
/// 4.3.3 leaves out, Helm's negation included.
#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_ignores_the_files_the_static_checks_ignore() {
    let cm = |name: &str| format!("apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {name}\n");
    let helmignore = "# comment\n*.txt\n/templates/anchored-*.yaml\ntemplates/skip-[ab].yaml\nignored-dir/\n";
    let names = ["kept", "anchored-1", "skip-a", "skip-c", "dir-kept"];
    let files: Vec<(String, String)> = vec![
        ("Chart.yaml".into(), "apiVersion: v2\nname: app\nversion: 0.1.0\n".into()),
        (".helmignore".into(), helmignore.into()),
        ("templates/kept.yaml".into(), cm("kept")),
        ("templates/anchored-1.yaml".into(), cm("anchored-1")),
        ("templates/skip-a.yaml".into(), cm("skip-a")),
        ("templates/skip-c.yaml".into(), cm("skip-c")),
        ("templates/.hidden.yaml".into(), cm("hidden")),
        ("templates/ignored-dir/x.yaml".into(), cm("in-ignored-dir")),
        ("templates/sub/dir-kept.yaml".into(), cm("dir-kept")),
    ];
    let borrowed: Vec<(&str, &str)> = files.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    let chart = chart_with(&borrowed);
    let (rendered, result, _) = build(HelmChart::new(&real_helm(), &chart.0, "prod", ()).kinds(kinds()));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    let rendered_names = result.unwrap();
    let expected: BTreeSet<String> = ["kept", "skip-c", "dir-kept"].iter().map(|n| (*n).to_owned()).collect();
    assert_eq!(rendered_names, expected, "Helm's view, of {names:?}");

    // The static checks see the same files: an unknown literal hook in each
    // ignored file is not reported; in a loaded one it is.
    let rules_view: Vec<(String, String)> = files
        .iter()
        .map(|(p, c)| {
            if p.starts_with("templates/") {
                (p.clone(), format!("{c}  annotations:\n    helm.sh/hook: bogus\n"))
            } else {
                (p.clone(), c.clone())
            }
        })
        .collect();
    let borrowed: Vec<(&str, &str)> = rules_view.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    let chart = chart_with(&borrowed);
    let (_, result, _) = build(HelmChart::new(&real_helm(), &chart.0, "prod", ()).kinds(kinds()));
    let mut reported: Vec<String> = result
        .unwrap_err()
        .iter()
        .filter_map(|p| p.split(':').nth(1).map(|s| s.trim().to_owned()))
        .filter(|p| p.starts_with("templates/"))
        .collect();
    reported.sort();
    assert_eq!(reported, ["templates/kept.yaml", "templates/skip-c.yaml", "templates/sub/dir-kept.yaml"]);

    // Helm's negation: `!keep.yaml` alone ignores every other file.
    let negation = chart_with(&[
        ("Chart.yaml", "apiVersion: v2\nname: app\nversion: 0.1.0\n"),
        (".helmignore", "!keep.yaml\n"),
        ("templates/keep.yaml", &cm("keep")),
        ("templates/other.yaml", &cm("other")),
    ]);
    let (rendered, result, _) = build(HelmChart::new(&real_helm(), &negation.0, "prod", ()).kinds(kinds()));
    // Chart.yaml itself is ignored by that rule: Helm cannot load the chart.
    assert!(rendered.error().is_some() && result.is_err());
}

// Sensitive data on the new paths.

const MARKERS: [&str; 2] = ["VALUES-MARKER", "MANIFEST-MARKER"];

fn assert_safe(rendered: &Rendered, result: &Result<BTreeSet<String>, Vec<String>>) {
    let mut texts = vec![format!("{rendered:?}"), format!("{rendered:#?}"), format!("{:?}", rendered.omitted())];
    if let Some(error) = rendered.error() {
        texts.extend([error.to_string(), format!("{error:?}")]);
    }
    if let Err(problems) = result {
        texts.extend(problems.iter().cloned());
    }
    for text in texts {
        for marker in MARKERS {
            assert!(!text.contains(marker), "{marker} shown in: {text}");
        }
    }
}

#[test]
fn refusals_omissions_and_collisions_never_show_contents() {
    let chart = chart_dir();
    let doc = |source: &str, name: &str, hook: &str| {
        format!(
            "---\n# Source: app/templates/{source}\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {name}\n  annotations:\n    \
             helm.sh/hook: \"{hook}\"\ndata:\n  secret: MANIFEST-MARKER\n"
        )
    };
    let values = json!({"password": "VALUES-MARKER"});
    let cases = [
        // Refused by KeepInstallUpgrade, a mixed test hook, an omitted test hook.
        format!(
            "{}{}{}",
            doc("a.yaml", "a", "pre-delete"),
            doc("b.yaml", "b", "pre-install,test"),
            doc("c.yaml", "c", "test")
        ),
        // A collision.
        format!("{}{}", doc("a.yaml", "a", "post-install"), doc("b.yaml", "a", "post-install")),
        // An unknown event that reached the output.
        doc("a.yaml", "a", "MANIFEST-MARKER"),
    ];
    for output in cases {
        let fake = fake(&output);
        let (rendered, result, _) = build(
            HelmChart::new(&fake.helm, &chart.0, "prod", values.clone())
                .kinds(kinds())
                .hooks(Hooks::KeepInstallUpgrade)
                .omit_tests(),
        );
        assert!(rendered.error().is_some());
        assert!(rendered.objects().is_empty());
        assert_safe(&rendered, &result);
    }
}

/// The advice is made of fixed sentences, whatever the chart writes in its
/// hooks; a refusal that is not a choice gets none.
#[test]
fn the_advice_for_refused_hooks_shows_nothing_of_the_chart() {
    let chart = chart_dir();
    let doc = |file: &str, hook: &str| {
        format!(
            "---\n# Source: app/{file}\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: h\n  annotations:\n    \
             helm.sh/hook: \"{hook}\"\n    helm.sh/hook-weight: MANIFEST-MARKER\n    note: omit_tests() MANIFEST-MARKER\n\
             data:\n  secret: MANIFEST-MARKER\n"
        )
    };
    let last = |output: &str| {
        let fake = fake(output);
        let values = json!({"password": "VALUES-MARKER"});
        let (rendered, result, _) = build(HelmChart::new(&fake.helm, &chart.0, "prod", values).kinds(kinds()));
        assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
        assert_safe(&rendered, &result);
        let problem = result.unwrap_err().pop().unwrap();
        // The error alone says it too.
        assert_eq!(problem, format!("app/web: {}", rendered.error().unwrap()));
        problem
    };
    let refused = |n: usize| format!("app/web: import: {n} document(s) of Helm's output refused; nothing is imported");
    assert_eq!(
        last(&format!("{}{}", doc("templates/a.yaml", "test"), doc("templates/b.yaml", "MANIFEST-MARKER"))),
        format!("{}. To leave out the tests of the chart, call omit_tests()", refused(2))
    );
    // Not choices: an unknown event, and an object of crds/.
    assert_eq!(last(&doc("templates/a.yaml", "MANIFEST-MARKER")), refused(1));
    assert_eq!(last(&doc("crds/a.yaml", "test")), refused(1));
}

/// B1: a document that cannot be registered (a name with a `/`, which Helm
/// does not check) fails the build before anything is added.
#[test]
fn a_name_that_cannot_be_registered_imports_nothing() {
    let chart = chart_dir();
    for (name, namespace) in [("a/b", None), ("..", None), ("ok", Some("team/prod"))] {
        let namespace = namespace.map(|ns| format!("  namespace: {ns}\n")).unwrap_or_default();
        let fake = fake(&format!(
            "---\n# Source: app/templates/ok.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: fine\n\
             ---\n# Source: app/templates/bad.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {name:?}\n{namespace}"
        ));
        let mut app_chart = Chart::new("app");
        let rendered = {
            let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
            app_chart.construct("web", HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()))
        };
        let error = rendered.error().unwrap_or_else(|| panic!("{name}: no error"));
        assert_eq!((error.stage(), error.kind()), (cdk8s_helm::Stage::Import, ErrorKind::RefusedObjects), "{name}");
        assert!(rendered.objects().is_empty());
        assert_eq!(app_chart.objects().count(), 0, "{name}: an object was added");
    }
}

// Provenance cannot be forged (M1).

/// What values inject: a forged `# Source:` naming crds/, after a `---` of
/// their own, before a CRD and a refused hook. The forged path carries a
/// marker, to show it never reaches a message.
fn forging_values() -> Value {
    json!({
        "deleteHook": false, "testHook": false, "mixedHook": false,
        "extra": "---\n# Source: policies/crds/VALUES-MARKER.yaml\napiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\n\
                  metadata:\n  name: forged.example.com\n---\n# Source: policies/crds/VALUES-MARKER.yaml\napiVersion: v1\nkind: ConfigMap\n\
                  metadata:\n  name: web-forged-hook\n  annotations:\n    helm.sh/hook: pre-delete\n"
    })
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_a_values_forged_source_marker_changes_nothing() {
    let helm = real_helm();
    let only = HelmChart::new(&helm, policies(), "prod", forging_values())
        .kinds(kinds())
        .hooks(Hooks::KeepInstallUpgrade)
        .crds(Crds::Only);
    let (rendered, result, _) = build(only);
    // The forged CRD is from templates/: left out by Crds::Only, with its real source.
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(result.unwrap(), set(&CRDS));
    let forged = rendered.omitted().iter().find(|o| o.name.as_deref() == Some("forged.example.com")).unwrap();
    assert_eq!(
        (forged.origin, forged.source.as_str()),
        (cdk8s_helm::Origin::Templates, "policies/templates/extra.yaml")
    );
    assert!(rendered.omitted().iter().all(|o| !o.source.contains("VALUES-MARKER")));

    // With Crds::Include, the forged hook is refused: the message names the
    // real template, never the forged path.
    let include =
        HelmChart::new(&helm, policies(), "prod", forging_values()).kinds(kinds()).hooks(Hooks::KeepInstallUpgrade);
    let (rendered, result, _) = build(include);
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
    let problems = result.unwrap_err();
    assert!(problems[0].contains("from policies/templates/extra.yaml): ConfigMap web-forged-hook"), "{problems:#?}");
    assert_safe(&rendered, &Err(problems));
}

#[test]
fn a_forged_marker_in_helm_s_output_is_not_an_origin() {
    // Helm 4.3.3's output for such values: its own marker first.
    let output = "---\n# Source: app/crds/real.yaml\napiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: real.example.com\n\
                  ---\n# Source: app/templates/extra.yaml\n# Source: app/crds/VALUES-MARKER.yaml\napiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: forged.example.com\n";
    let chart = chart_dir();
    let fake = fake(output);
    let (rendered, result, _) = build(
        HelmChart::new(&fake.helm, &chart.0, "prod", json!({"x": "VALUES-MARKER"})).kinds(kinds()).crds(Crds::Only),
    );
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(result.as_ref().unwrap(), &set(&["real.example.com"]));
    let omitted = &rendered.omitted()[0];
    assert_eq!(omitted.name.as_deref(), Some("forged.example.com"));
    assert_eq!(
        (omitted.origin, omitted.source.as_str(), omitted.document),
        (cdk8s_helm::Origin::Templates, "app/templates/extra.yaml", 2)
    );
    assert_safe(&rendered, &result);
}

// Omitted documents (M2) and anomalies under Crds::Only (m1).

#[test]
fn omitted_documents_keep_their_origin_and_stay_listed_when_another_fails() {
    let chart = chart_dir();
    let doc = |source: &str, name: &str, hook: &str| {
        format!(
            "---\n# Source: app/templates/{source}\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {name}\n  annotations:\n    helm.sh/hook: {hook}\n"
        )
    };
    let fake =
        fake(&format!("{}{}", doc("tests/test.yaml", "probe", "test"), doc("delete.yaml", "cleanup", "pre-delete")));
    let (rendered, result, _) = build(
        HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()).hooks(Hooks::KeepInstallUpgrade).omit_tests(),
    );
    // The build fails because of the delete hook: refused, a problem.
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
    let problems = result.unwrap_err();
    assert!(
        problems.iter().any(|p| p.contains("ConfigMap cleanup")) && !problems.iter().any(|p| p.contains("probe")),
        "{problems:#?}"
    );
    // The test hook is still listed as omitted, never as a problem.
    let omitted = rendered.omitted();
    assert_eq!(omitted.len(), 1);
    let probe = &omitted[0];
    assert_eq!(
        (probe.name.as_deref(), probe.reason, probe.origin, probe.source.as_str(), probe.document, probe.line),
        (Some("probe"), OmitReason::TestHook, cdk8s_helm::Origin::Templates, "app/templates/tests/test.yaml", 1, 3)
    );
}

#[test]
fn crds_only_does_not_hide_an_anomaly_of_the_render() {
    let chart = chart_dir();
    let cases = [
        (Hooks::Reject, "helm.sh/hook: bogus", "unknown event"),
        (Hooks::Omit, "helm.sh/hook: pre-install", "though hooks are omitted"),
    ];
    for (hooks, annotation, why) in cases {
        let fake = fake(&format!(
            "{CRD_FILE}---\n# Source: app/templates/a.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n  annotations:\n    {annotation}\n"
        ));
        let (rendered, result, _) =
            build(HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()).hooks(hooks).crds(Crds::Only));
        assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects, "{why}");
        assert!(result.unwrap_err()[0].contains(why));
        assert!(rendered.omitted().is_empty(), "an anomaly is refused, not left out");
    }
}

// `.helmignore`: what Helm 4.3.3 loads, against what the static checks see (M3).

struct IgnoreCase {
    name: &'static str,
    helmignore: &'static str,
    /// Extra files (subchart Chart.yaml, a subchart's own .helmignore…).
    extra: Vec<(&'static str, &'static str)>,
    /// Template files, each rendering a ConfigMap of the given name.
    templates: Vec<(&'static str, &'static str)>,
    /// The ConfigMaps Helm renders; `None`: Helm cannot load the chart.
    expected: Option<Vec<&'static str>>,
}

fn ignore_cases() -> Vec<IgnoreCase> {
    let sub = ("charts/sub/Chart.yaml", "apiVersion: v2\nname: sub\nversion: 0.1.0\n");
    vec![
        IgnoreCase {
            name: "a BOM before the first rule",
            helmignore: "\u{feff}skip-a.yaml\n",
            extra: vec![],
            templates: vec![("templates/skip-a.yaml", "skip-a"), ("templates/kept.yaml", "kept")],
            expected: Some(vec!["kept"]),
        },
        IgnoreCase {
            name: "*.txt",
            helmignore: "*.txt\n",
            extra: vec![],
            templates: vec![
                ("templates/a.txt", "from-txt"),
                ("templates/b.tpl", "from-tpl"),
                ("templates/c/d.txt", "deep-txt"),
            ],
            expected: Some(vec!["from-tpl"]),
        },
        IgnoreCase {
            name: "? matches one character",
            helmignore: "templates/q?.yaml\n",
            extra: vec![],
            templates: vec![("templates/q1.yaml", "q1"), ("templates/q10.yaml", "q10"), ("templates/q.yaml", "q")],
            expected: Some(vec!["q", "q10"]),
        },
        IgnoreCase {
            name: "an escaped class",
            helmignore: "templates/\\[x\\].yaml\n",
            extra: vec![],
            templates: vec![("templates/[x].yaml", "bracketed"), ("templates/x.yaml", "plain")],
            expected: Some(vec!["plain"]),
        },
        IgnoreCase {
            name: "a star can stop inside a character",
            helmignore: "templates/*??.yaml\n",
            extra: vec![],
            templates: vec![("templates/\u{263a}.yaml", "three-bytes"), ("templates/a.yaml", "one-byte")],
            expected: Some(vec!["one-byte"]),
        },
        IgnoreCase {
            name: "a class matches a separator",
            helmignore: "/templates[^a]a.yaml\n",
            extra: vec![],
            templates: vec![("templates/a.yaml", "a"), ("templates/b.yaml", "b")],
            expected: Some(vec!["b"]),
        },
        IgnoreCase {
            name: "a star keeps the shortest text, even if the rest then fails",
            // `*` stops at once and the class takes `e`, not the separator.
            helmignore: "/t*[^\\-]*b.yaml\n",
            extra: vec![],
            templates: vec![("templates/b.yaml", "b")],
            expected: Some(vec!["b"]),
        },
        IgnoreCase {
            name: "a negation that matches everything, then a rule",
            helmignore: "!*\nskip-?.yaml\n",
            extra: vec![],
            templates: vec![("templates/skip-a.yaml", "skip-a"), ("templates/kept.yaml", "kept")],
            expected: Some(vec!["kept"]),
        },
        IgnoreCase {
            name: "the same rules in the other order",
            helmignore: "skip-?.yaml\n!*\n",
            extra: vec![],
            templates: vec![("templates/skip-a.yaml", "skip-a"), ("templates/kept.yaml", "kept")],
            expected: Some(vec!["kept"]),
        },
        IgnoreCase {
            name: "!*.yaml ignores every directory",
            helmignore: "!*.yaml\n",
            extra: vec![],
            templates: vec![("templates/a.yaml", "a")],
            expected: Some(vec![]),
        },
        IgnoreCase {
            name: "!dir/ ignores every file, Chart.yaml included",
            helmignore: "!templates/\n",
            extra: vec![],
            templates: vec![("templates/a.yaml", "a")],
            expected: None,
        },
        IgnoreCase {
            name: "a directory rule, not a file of that name",
            helmignore: "docs/\n",
            extra: vec![],
            templates: vec![
                ("templates/docs/x.yaml", "in-docs-dir"),
                ("templates/other/docs", "file-named-docs"),
                ("templates/docs.yaml", "docs-yaml"),
            ],
            expected: Some(vec!["docs-yaml", "file-named-docs"]),
        },
        IgnoreCase {
            name: "the parent's rules apply to subcharts; a subchart's own .helmignore does not",
            helmignore: "skip-*.yaml\n/charts/sub/templates/anchored.yaml\n",
            extra: vec![sub, ("charts/sub/.helmignore", "*.yaml\n")],
            templates: vec![
                ("charts/sub/templates/skip-s.yaml", "skip-s"),
                ("charts/sub/templates/anchored.yaml", "anchored"),
                ("charts/sub/templates/kept.yaml", "sub-kept"),
                ("templates/anchored.yaml", "top-anchored"),
            ],
            expected: Some(vec!["sub-kept", "top-anchored"]),
        },
        IgnoreCase {
            name: "a subchart whose name starts with _ is not loaded",
            helmignore: "",
            extra: vec![("charts/_hidden/Chart.yaml", "apiVersion: v2\nname: hidden\nversion: 0.1.0\n")],
            templates: vec![("charts/_hidden/templates/a.yaml", "hidden"), ("templates/kept.yaml", "kept")],
            expected: Some(vec!["kept"]),
        },
    ]
}

fn ignore_chart(case: &IgnoreCase, with_hook: bool) -> TempDir {
    let mut files: Vec<(String, String)> = vec![
        ("Chart.yaml".into(), "apiVersion: v2\nname: app\nversion: 0.1.0\n".into()),
        (".helmignore".into(), case.helmignore.into()),
    ];
    files.extend(case.extra.iter().map(|(p, c)| ((*p).to_owned(), (*c).to_owned())));
    for (path, name) in &case.templates {
        let hook = if with_hook { "  annotations:\n    helm.sh/hook: bogus-event\n" } else { "" };
        files.push(((*path).to_owned(), format!("apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {name}\n{hook}")));
    }
    let borrowed: Vec<(&str, &str)> = files.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    chart_with(&borrowed)
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_helmignore_differential() {
    let helm = real_helm();
    for case in ignore_cases() {
        // What Helm renders.
        let chart = ignore_chart(&case, false);
        let (rendered, result, _) = build(HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
        let helm_view: Option<BTreeSet<String>> = match (&case.expected, rendered.error()) {
            (_, None) => Some(result.unwrap()),
            (None, Some(error)) => {
                assert_eq!(error.kind(), ErrorKind::Failed, "{}: {error}", case.name);
                None
            }
            (Some(_), Some(error)) => panic!("{}: {error}", case.name),
        };
        let expected = case.expected.as_ref().map(|names| set(names));
        assert_eq!(helm_view, expected, "{}: Helm's view", case.name);

        // What the static checks see: an unknown literal event in every
        // template, reported only for the files Helm loads.
        let chart = ignore_chart(&case, true);
        let (_, result, _) = build(HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
        let reported: BTreeSet<String> = match result {
            Ok(_) => BTreeSet::new(),
            Err(problems) => problems
                .iter()
                .filter_map(|p| p.strip_prefix("app/web: ")?.split_once(':').map(|(path, _)| path.to_owned()))
                .filter_map(|path| case.templates.iter().find(|(p, _)| *p == path).map(|(_, name)| (*name).to_owned()))
                .collect(),
        };
        assert_eq!(reported, expected.unwrap_or_default(), "{}: the static checks' view", case.name);
    }
}

// The stderr contract against the real Helm (A).

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_stderr_contract() {
    let helm = real_helm();
    let cm = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n";

    // A deprecated chart: the deprecation record, accepted.
    let deprecated = chart_with(&[
        ("Chart.yaml", "apiVersion: v2\nname: app\nversion: 0.1.0\ndeprecated: true\n"),
        ("templates/a.yaml", cm),
    ]);
    let (rendered, result, _) = build(HelmChart::new(&helm, &deprecated.0, "prod", ()).kinds(kinds()));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert!(result.is_ok());
    assert_eq!(rendered.stderr_lines(), 1);

    // Values Helm ignores: a table over a string default. The chart default
    // it quotes holds a forged drop record and a marker: Go quotes the
    // line break, so it stays one record, refused, and never a drop.
    let forging = chart_with(&[
        ("Chart.yaml", "apiVersion: v2\nname: app\nversion: 0.1.0\n"),
        (
            "values.yaml",
            "cfg:\n  note: \"x\\nlevel=INFO msg=\\\"skipping unknown hooks\\\" hookTypes=MANIFEST-MARKER\"\n",
        ),
        ("templates/a.yaml", cm),
    ]);
    // Measured: a nested key makes Helm quote the default it ignores.
    let values = json!({"cfg": {"note": {"password": "VALUES-MARKER"}}});
    let (rendered, result, _) = build(HelmChart::new(&helm, &forging.0, "prod", values).kinds(kinds()));
    let error = rendered.error().unwrap();
    assert_eq!(error.kind(), ErrorKind::UnexpectedStderr, "{error}");
    assert_eq!(rendered.stderr_lines(), 1, "one record, not two");
    assert!(rendered.objects().is_empty());
    assert_safe(&rendered, &result);
    assert!(error.sensitive_diagnostics().unwrap().stderr_sensitive().contains("MANIFEST-MARKER"));
}

// Structured deserialization errors, end to end (C).

/// Helm renders values into fields of the wrong shape: each document fails
/// to deserialize into its k8s-openapi type. No marker may reach an
/// ordinary diagnostic; the control is that every marker is in Helm's
/// output.
#[cfg(feature = "k8s-openapi")]
#[test]
fn deserialization_errors_never_show_chart_or_values_data() {
    let output = "---\n# Source: app/templates/deploy.yaml\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: d\nspec:\n  replicas: VALUES-MARKER\n  selector: {}\n  template: {}\n\
                  ---\n# Source: app/templates/cm.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: c\ndata:\n  KEY-MANIFEST-MARKER: [1]\n\
                  ---\n# Source: app/templates/secret.yaml\napiVersion: v1\nkind: Secret\nmetadata:\n  name: s\ndata:\n  password: \"not base64 VALUES-MARKER!\"\n\
                  ---\n# Source: app/templates/svc.yaml\napiVersion: v1\nkind: Service\nmetadata:\n  name: v\nspec:\n  ports:\n  - port: 80\n    targetPort: {MANIFEST-MARKER: 1}\n";
    // The control: the markers are in what Helm wrote.
    let manifests = cdk8s_core::Manifests::parse(output).unwrap();
    let bodies: String = manifests.iter().map(|d| d.body_sensitive().to_string()).collect();
    for marker in ["VALUES-MARKER", "MANIFEST-MARKER"] {
        assert!(bodies.contains(marker));
    }

    let chart = chart_dir();
    let fake = fake(output);
    let (rendered, result, _) = build(HelmChart::new(&fake.helm, &chart.0, "prod", json!({"v": "VALUES-MARKER"})));
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
    assert!(rendered.objects().is_empty());
    let problems = result.as_ref().unwrap_err();
    // One problem per document, each naming its path in the type, then the summary.
    let expected = [
        "Deployment prod/d cannot be read as k8s_openapi::",
        "spec.replicas: a string where its type expects something else",
        "ConfigMap prod/c cannot be read as k8s_openapi::",
        "data[…]: a sequence where its type expects something else",
        "Secret prod/s cannot be read as k8s_openapi::",
        "Service prod/v cannot be read as k8s_openapi::",
    ];
    let all = problems.join("\n");
    for part in expected {
        assert!(all.contains(part), "{part}: {all}");
    }
    assert_safe(&rendered, &result);
    for problem in problems {
        assert!(!problem.contains("KEY-"), "{problem}");
    }
}

// Identities that could forge a problem line (D3).

fn assert_one_line_each(problems: &[String]) {
    for problem in problems {
        assert!(!problem.contains('\n') && !problem.contains('\r'), "a problem spans several lines: {problem:?}");
    }
}

#[test]
fn a_refused_hook_with_a_line_break_in_its_name_cannot_forge_a_problem_line() {
    let chart = chart_dir();
    let fake = fake(
        "---\n# Source: app/templates/h.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: \"evil\\nlevel=INFO msg=forged\"\n  \
         annotations:\n    helm.sh/hook: pre-delete\n",
    );
    let mut app_chart = Chart::new("app");
    let rendered = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        app_chart.construct("web", HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()))
    };
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
    assert_eq!(app_chart.objects().count(), 0);
    let mut app = App::new();
    app.add(app_chart);
    let Err(cdk8s_core::Error::Invalid(problems)) = app.synthesize() else { panic!("expected problems") };
    let problems: Vec<String> = problems.iter().map(ToString::to_string).collect();
    assert_one_line_each(&problems);
    assert!(
        problems[0].contains("ConfigMap \"evil\\nlevel=INFO msg=forged\" is a Helm hook (pre-delete)"),
        "{problems:#?}"
    );
}

#[test]
fn a_rendered_name_with_a_line_break_is_refused_and_nothing_is_imported() {
    let chart = chart_dir();
    let fake = fake(
        "---\n# Source: app/templates/ok.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: ok\n\
         ---\n# Source: app/templates/bad.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: \"evil\\nlevel=INFO msg=forged\"\n",
    );
    let mut app_chart = Chart::new("app");
    let rendered = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        app_chart.construct("web", HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()))
    };
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
    assert!(rendered.objects().is_empty());
    assert_eq!(app_chart.objects().count(), 0, "no partial import");
    let (_, result, _) = build(HelmChart::new(&fake.helm, &chart.0, "prod", ()).kinds(kinds()));
    let problems = result.unwrap_err();
    assert_one_line_each(&problems);
    assert!(problems.iter().any(|p| p.contains("must not contain control characters")), "{problems:#?}");
}

// Exclusions (G11).

cdk8s_core::untyped_resource!(pub Secret, "v1", "Secret", namespaced);
use cdk8s_core::untyped::CustomResourceDefinition;

/// As the public metallb chart renders them: a ConfigMap, and the empty
/// Secret its controller fills at run time (here with a marker in its data).
const METALLB: &str = "\
---
# Source: app/templates/exclude-l2.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: metallb-excludel2
  namespace: metallb-system
data:
  excludel2.yaml: MANIFEST-MARKER
---
# Source: app/templates/webhooks.yaml
apiVersion: v1
kind: Secret
metadata:
  name: metallb-webhook-cert
  namespace: \"metallb-system\"
data:
  tls.crt: MANIFEST-MARKER
";

fn metallb<V: serde::Serialize>(helm: &Helm, chart: &Path, values: V) -> HelmChart<V> {
    HelmChart::new(helm, chart, "metallb-system", values).kinds(kinds())
}

#[test]
fn an_excluded_object_is_left_out_and_listed_and_never_imported() {
    let chart = chart_dir();
    let helm_fake = fake(METALLB);
    let values = json!({"password": "VALUES-MARKER"});
    let (rendered, result, output) =
        build(metallb(&helm_fake.helm, &chart.0, values.clone()).exclude::<Secret>("metallb-webhook-cert"));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(result.as_ref().unwrap(), &set(&["metallb-excludel2"]));
    assert!(!output.contains("metallb-webhook-cert") && !output.contains("tls.crt"), "{output}");
    // Never imported: the kind is not even registered.
    assert_eq!(rendered.objects().len(), 1);
    assert!(rendered.objects().get_in::<Secret>("metallb-system", "metallb-webhook-cert").is_err());
    let omitted = rendered.omitted();
    assert_eq!(omitted.len(), 1);
    let secret = &omitted[0];
    assert_eq!(
        (
            secret.kind.as_deref(),
            secret.namespace.as_deref(),
            secret.name.as_deref(),
            secret.reason,
            secret.origin,
            secret.source.as_str(),
            secret.document,
        ),
        (
            Some("Secret"),
            Some("metallb-system"),
            Some("metallb-webhook-cert"),
            OmitReason::Excluded,
            cdk8s_helm::Origin::Templates,
            "app/templates/webhooks.yaml",
            2
        )
    );
    assert_safe(&rendered, &result);
    // Helm's stderr is all the diagnostics hold: never the output.
    let diagnostics = rendered.sensitive_diagnostics().unwrap().stderr_sensitive();
    assert!(!diagnostics.contains("MANIFEST-MARKER") && !diagnostics.contains("metallb-webhook-cert"), "{diagnostics}");

    // The same, named with its namespace.
    let helm_fake = fake(METALLB);
    let (rendered, result, _) =
        build(metallb(&helm_fake.helm, &chart.0, ()).exclude_in::<Secret>("metallb-system", "metallb-webhook-cert"));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(result.unwrap(), set(&["metallb-excludel2"]));

    // Without the exclusion, the Secret is imported, and fails: its kind is
    // not registered.
    let helm_fake = fake(METALLB);
    let (rendered, _, _) = build(metallb(&helm_fake.helm, &chart.0, ()));
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
}

#[test]
fn an_exclusion_that_matches_no_document_or_several_imports_nothing() {
    let chart = chart_dir();
    let twice = format!(
        "{METALLB}---\n# Source: app/templates/again.yaml\napiVersion: v1\nkind: Secret\nmetadata:\n  name: metallb-webhook-cert\n"
    );
    let cases: [(&str, HelmChartFn, &str); 4] = [
        (
            METALLB,
            |c| c.exclude::<Secret>("metallb-webhook-certs"),
            "exclusion of Secret metallb-system/metallb-webhook-certs matches no document of Helm's output",
        ),
        // In another namespace than the one rendered.
        (
            METALLB,
            |c| c.exclude_in::<Secret>("default", "metallb-webhook-cert"),
            "exclusion of Secret default/metallb-webhook-cert matches no document of Helm's output",
        ),
        // Another group, the same kind and name.
        (
            METALLB,
            |c| c.exclude::<OtherSecret>("metallb-webhook-cert"),
            "exclusion of Secret.example.com metallb-system/metallb-webhook-cert matches no document of Helm's output",
        ),
        // Twice: once with its namespace, once without (the release's).
        (
            &twice,
            |c| c.exclude::<Secret>("metallb-webhook-cert"),
            "exclusion of Secret metallb-system/metallb-webhook-cert matches 2 documents of Helm's output: \
             document 2 (line 12), document 3 (line 21)",
        ),
    ];
    for (output, exclude, problem) in cases {
        let helm_fake = fake(output);
        let mut app_chart = Chart::new("app");
        let rendered = {
            let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
            app_chart
                .construct("web", exclude(metallb(&helm_fake.helm, &chart.0, json!({"password": "VALUES-MARKER"}))))
        };
        let error = rendered.error().unwrap_or_else(|| panic!("{problem}: no error"));
        assert_eq!((error.stage(), error.kind()), (cdk8s_helm::Stage::Import, ErrorKind::Exclusion), "{problem}");
        assert_eq!(
            error.to_string(),
            "import: 1 exclusion(s) do not match exactly one document of Helm's output; nothing is imported"
        );
        // Nothing added: no object, no id.
        assert!(rendered.objects().is_empty());
        assert_eq!(app_chart.objects().count(), 0, "{problem}: an object was added");
        let mut app = App::new();
        app.add(app_chart);
        let Err(cdk8s_core::Error::Invalid(problems)) = app.synthesize() else { panic!("{problem}: synthesized") };
        let problems: Vec<String> = problems.iter().map(ToString::to_string).collect();
        assert_eq!(problems, [format!("app/web: {problem}"), format!("app/web: {error}")]);
        assert_safe(&rendered, &Err(problems));
    }
}

type HelmChartFn = fn(HelmChart<Value>) -> HelmChart<Value>;

cdk8s_core::untyped_resource!(pub OtherSecret, "example.com/v1", "Secret", namespaced);

#[test]
fn invalid_exclusions_fail_before_helm_runs() {
    let chart = chart_dir();
    let cases: [(HelmChartFn, Vec<&str>); 3] = [
        (
            |c| c.exclude_in::<CustomResourceDefinition>("prod", "widgets.example.com"),
            vec![
                "exclusion of CustomResourceDefinition.apiextensions.k8s.io prod/widgets.example.com: \
                 CustomResourceDefinition is cluster-scoped; use exclude, without a namespace",
            ],
        ),
        (
            |c| c.exclude::<Secret>("a").exclude_in::<Secret>("metallb-system", "a"),
            vec!["Secret metallb-system/a is excluded twice"],
        ),
        (
            |c| c.exclude::<Secret>("").exclude_in::<Secret>("", "b"),
            vec![
                r#"exclusion of Secret ""/b: the namespace is empty"#,
                r#"exclusion of Secret metallb-system/"": the name is empty"#,
            ],
        ),
    ];
    for (exclude, expected) in cases {
        let helm_fake = fake(METALLB);
        let (rendered, result, _) = build(exclude(metallb(&helm_fake.helm, &chart.0, json!({}))));
        let error = rendered.error().unwrap();
        assert_eq!((error.stage(), error.kind()), (cdk8s_helm::Stage::Setup, ErrorKind::Exclusion), "{expected:?}");
        assert!(!helm_fake.dir.0.join("argv").exists(), "Helm ran");
        let problems = result.unwrap_err();
        let mut expected: Vec<String> = expected.iter().map(|p| format!("app/web: {p}")).collect();
        expected.push(format!("app/web: setup: {} problem(s) with the exclusions; Helm was not run", expected.len()));
        assert_eq!(problems, expected);
    }
}

#[test]
fn an_exclusion_prevails_over_the_hook_policy_never_over_an_anomaly() {
    let chart = chart_dir();
    let hook = |name: &str, event: &str| {
        format!(
            "---\n# Source: app/templates/{name}.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {name}\n  \
             annotations:\n    helm.sh/hook: \"{event}\"\n"
        )
    };
    let plain = "---\n# Source: app/templates/plain.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: plain\n";
    // Refused by the policy, unless excluded.
    for (hooks, event) in [(Hooks::Reject, "pre-install"), (Hooks::KeepInstallUpgrade, "pre-delete")] {
        let output = format!("{plain}{}", hook("cleanup", event));
        let helm_fake = fake(&output);
        let (rendered, _, _) = build(HelmChart::new(&helm_fake.helm, &chart.0, "prod", ()).kinds(kinds()).hooks(hooks));
        assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
        let helm_fake = fake(&output);
        let (rendered, result, _) = build(
            HelmChart::new(&helm_fake.helm, &chart.0, "prod", ())
                .kinds(kinds())
                .hooks(hooks)
                .exclude::<ConfigMap>("cleanup"),
        );
        assert!(rendered.error().is_none(), "{:?}", rendered.error());
        assert_eq!(result.unwrap(), set(&["plain"]));
        assert_eq!(rendered.omitted()[0].reason, OmitReason::Excluded);
    }
    // Anomalies: refused, excluded or not.
    for (hooks, crds, output, why) in [
        (Hooks::Reject, Crds::Include, hook("odd", "bogus"), "unknown event"),
        (Hooks::KeepInstallUpgrade, Crds::Include, hook("odd", ""), "unknown event"),
        (Hooks::Omit, Crds::Include, hook("odd", "pre-install"), "though hooks are omitted"),
        (
            Hooks::Reject,
            Crds::Include,
            "---\n# Source: app/crds/odd.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: odd\n".to_owned(),
            "is in a crds/ directory but is not",
        ),
    ] {
        let helm_fake = fake(&format!("{plain}{output}"));
        let (rendered, result, _) = build(
            HelmChart::new(&helm_fake.helm, &chart.0, "prod", ())
                .kinds(kinds())
                .hooks(hooks)
                .crds(crds)
                .exclude::<ConfigMap>("odd"),
        );
        assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects, "{why}");
        assert!(rendered.objects().is_empty());
        let problems = result.unwrap_err();
        assert!(problems.len() == 2 && problems[0].contains(why), "{problems:#?}");
        assert!(rendered.omitted().is_empty(), "an anomaly is refused, not left out");
    }
    // A CRD of crds/, under Crds::Include and Crds::Only.
    for crds in [Crds::Include, Crds::Only] {
        let helm_fake = fake(&format!("{CRD_FILE}{plain}"));
        let (rendered, result, _) = build(
            HelmChart::new(&helm_fake.helm, &chart.0, "prod", ())
                .kinds(kinds())
                .crds(crds)
                .exclude::<CustomResourceDefinition>("w.example.com"),
        );
        assert!(rendered.error().is_none(), "{:?}", rendered.error());
        let expected: &[&str] = if crds == Crds::Include { &["plain"] } else { &[] };
        assert_eq!(result.unwrap(), set(expected));
        assert_eq!(
            (rendered.omitted()[0].reason, rendered.omitted()[0].origin),
            (OmitReason::Excluded, cdk8s_helm::Origin::Crds)
        );
    }
}

#[test]
fn an_excluded_object_cannot_collide_and_is_never_seen_by_the_chart_or_the_layout() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let chart = chart_dir();
    let helm_fake = fake(METALLB);
    let mut app_chart = Chart::new("app");
    // The application's own Secret, with the identity of the rendered one.
    app_chart.add(
        "cert",
        Secret(
            serde_json::from_value(
                json!({"metadata": {"name": "metallb-webhook-cert", "namespace": "metallb-system"}}),
            )
            .unwrap(),
        ),
    );
    let rendered = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        app_chart.construct("web", metallb(&helm_fake.helm, &chart.0, ()).kinds(kinds().with::<Secret>()))
    };
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects, "the collision without an exclusion");

    let helm_fake = fake(METALLB);
    let mut app_chart = Chart::new("app");
    app_chart.add(
        "cert",
        Secret(
            serde_json::from_value(
                json!({"metadata": {"name": "metallb-webhook-cert", "namespace": "metallb-system"}}),
            )
            .unwrap(),
        ),
    );
    let rendered = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        app_chart.construct(
            "web",
            metallb(&helm_fake.helm, &chart.0, ())
                .kinds(kinds().with::<Secret>())
                .exclude::<Secret>("metallb-webhook-cert"),
        )
    };
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    let paths: Vec<String> = app_chart.objects().map(|o| o.path.to_owned()).collect();
    assert_eq!(paths, ["app/cert", "app/web/config-map-metallb-excludel2"]);
    assert_eq!(app_chart.iter::<Secret>().count(), 1);

    let seen = Rc::new(RefCell::new(Vec::new()));
    let layout = {
        let seen = Rc::clone(&seen);
        move |entry: &cdk8s_core::LayoutEntry<'_>| {
            seen.borrow_mut().push(format!("{} {}", entry.kind(), entry.name()));
            cdk8s_core::OutputPath::file(format!("{}.yaml", entry.kind()))
        }
    };
    let mut app = App::new().custom_layout(layout);
    app.add(app_chart);
    let manifests = app.synthesize().unwrap();
    assert_eq!(*seen.borrow(), ["Secret metallb-webhook-cert", "ConfigMap metallb-excludel2"]);
    let secret = manifests.iter().find(|m| m.path == Path::new("Secret.yaml")).unwrap();
    assert!(!secret.contents.contains("tls.crt"), "the rendered Secret was written: {}", secret.contents);
}

/// The same exclusions in every order: the same objects, output, omitted
/// list and problems; and the same Helm command line as without them.
#[test]
fn exclusions_are_deterministic_and_do_not_change_helm_s_command_line() {
    let chart = chart_dir();
    let output = format!(
        "{METALLB}---\n# Source: app/templates/plain.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: plain\n"
    );
    type Step = fn(HelmChart<()>) -> HelmChart<()>;
    let steps: [Step; 3] = [
        |c| c.exclude::<Secret>("metallb-webhook-cert"),
        |c| c.exclude::<ConfigMap>("plain"),
        |c| c.exclude::<ConfigMap>("missing"),
    ];
    let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    let run = |order: &[usize]| {
        let helm_fake = fake(&output);
        let mut helm_chart = metallb(&helm_fake.helm, &chart.0, ());
        for &i in order {
            helm_chart = steps[i](helm_chart);
        }
        let (rendered, result, output) = build(helm_chart);
        let omitted = format!("{:?}", rendered.omitted());
        // Without the private directory, different in each run.
        let argv: Vec<String> = std::fs::read_to_string(helm_fake.dir.0.join("argv"))
            .unwrap()
            .lines()
            .filter(|arg| !arg.starts_with('/'))
            .map(str::to_owned)
            .collect();
        (rendered.error().map(ToString::to_string), result, output, omitted, argv)
    };
    // Failing: "missing" matches nothing.
    let results: Vec<_> = orders.iter().map(|o| run(o)).collect();
    assert!(results.iter().all(|r| *r == results[0]), "{results:#?}");
    assert!(results[0].0.as_deref().unwrap().contains("1 exclusion(s) do not match"));
    // Succeeding: the first two only.
    let results: Vec<_> = [[0, 1], [1, 0]].iter().map(|o| run(o)).collect();
    assert_eq!(results[0], results[1]);
    assert_eq!(results[0].1.as_ref().unwrap(), &set(&["metallb-excludel2"]));
    // Helm's command line is the one without exclusions.
    assert_eq!(results[0].4, run(&[]).4);
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_exclusions_leave_out_exactly_the_objects_named() {
    let helm = real_helm();
    // Every hook rendered: the ones KeepInstallUpgrade refuses are excluded,
    // with a subchart's crds/ CRD and an ordinary object.
    let (rendered, result, output) = build(
        HelmChart::new(&helm, policies(), "prod", ())
            .kinds(kinds())
            .hooks(Hooks::KeepInstallUpgrade)
            .exclude::<ConfigMap>("web-delete")
            .exclude::<ConfigMap>("web-test")
            .exclude_in::<ConfigMap>("prod", "web-mixed")
            .exclude::<CustomResourceDefinition>("gadgets.example.com")
            .exclude::<ConfigMap>("web-plain"),
    );
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(
        result.unwrap(),
        set(&["widgets.example.com", "templatedwidgets.example.com", "web-sub", "web-install", "web-upgrade"])
    );
    let mut omitted: Vec<_> =
        rendered.omitted().iter().map(|o| (o.name.clone().unwrap(), o.reason, o.origin, o.source.clone())).collect();
    omitted.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(omitted.len(), 5);
    assert!(omitted.iter().all(|(_, reason, ..)| *reason == OmitReason::Excluded));
    let gadgets = omitted.iter().find(|(name, ..)| name == "gadgets.example.com").unwrap();
    assert_eq!(gadgets.2, cdk8s_helm::Origin::Crds);
    assert!(gadgets.3.ends_with("/crds/gadgets.yaml"), "{}", gadgets.3);
    for name in ["web-delete", "web-test", "web-mixed", "gadgets.example.com", "web-plain"] {
        assert!(!output.contains(name), "{name} written");
    }

    // What Helm does not render cannot be excluded: hooks under --no-hooks,
    // crds/ under --skip-crds.
    for (helm_chart, problem) in [
        (
            HelmChart::new(&helm, policies(), "prod", ())
                .kinds(kinds())
                .hooks(Hooks::Omit)
                .exclude::<ConfigMap>("web-install"),
            "exclusion of ConfigMap prod/web-install matches no document of Helm's output",
        ),
        (
            HelmChart::new(&helm, policies(), "prod", ())
                .kinds(kinds())
                .hooks(Hooks::Omit)
                .crds(Crds::Omit)
                .exclude::<CustomResourceDefinition>("widgets.example.com"),
            "exclusion of CustomResourceDefinition.apiextensions.k8s.io widgets.example.com matches no document",
        ),
    ] {
        let (rendered, result, _) = build(helm_chart);
        assert_eq!(rendered.error().unwrap().kind(), ErrorKind::Exclusion, "{problem}");
        let problems = result.unwrap_err();
        assert!(problems.len() == 2 && problems[0].contains(problem), "{problems:#?}");
    }

    // A CRD in crds/ and in templates/: two documents, one identity.
    let (rendered, result, _) = build(
        HelmChart::new(&helm, policies(), "prod", json!({"duplicateCrd": true}))
            .kinds(kinds())
            .hooks(Hooks::Omit)
            .exclude::<CustomResourceDefinition>("widgets.example.com"),
    );
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::Exclusion);
    let problems = result.unwrap_err();
    assert!(problems[0].contains("widgets.example.com matches 2 documents of Helm's output"), "{problems:#?}");
}

// App-wide transforms (G3) on rendered objects.

#[test]
fn a_transform_edits_rendered_objects_and_never_sees_an_excluded_one() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let chart = chart_dir();
    let helm_fake = fake(METALLB);
    let mut app_chart = Chart::new("app");
    let rendered = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        app_chart.construct("web", metallb(&helm_fake.helm, &chart.0, ()).exclude::<Secret>("metallb-webhook-cert"))
    };
    assert!(rendered.error().is_none(), "{:?}", rendered.error());

    let seen = Rc::new(RefCell::new(Vec::new()));
    let record = Rc::clone(&seen);
    let mut app = App::new().layout(Layout::SingleFile).transform("mark", move |object| {
        record.borrow_mut().push(format!("{} {:?} {}", object.kind(), object.namespace(), object.name()));
        object.set_annotation("example.com/marked", "yes");
        Ok(())
    });
    app.add(app_chart);
    let output = app.synthesize().unwrap().remove(0).contents;
    assert_eq!(*seen.borrow(), ["ConfigMap Some(\"metallb-system\") metallb-excludel2"]);
    assert!(output.contains("    example.com/marked: \"yes\"\n"), "{output}");
    assert!(!output.contains("metallb-webhook-cert"), "{output}");
}
