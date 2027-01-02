//! `Helm` and `HelmChart` through the public API, with a fake `helm` (a
//! shell script written by each test) and, in `#[ignore]` tests, the real
//! Helm 4.3.3 named by `CDK8S_HELM`.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{PoisonError, RwLock};
use std::time::Duration;

use cdk8s_core::{App, Chart, Kinds, Layout};
use cdk8s_helm::{Cluster, ErrorKind, Helm, HelmChart, RenderFailure, Rendered, Stage};
use serde_json::json;

cdk8s_core::untyped_resource!(pub ConfigMap, "v1", "ConfigMap", namespaced);
cdk8s_core::untyped_resource!(pub Secret, "v1", "Secret", namespaced);

const VALUES_MARKER: &str = "VALUES-MARKER";
const MANIFEST_MARKER: &str = "MANIFEST-MARKER";
const STDERR_MARKER: &str = "STDERR-MARKER";
const MARKERS: [&str; 3] = [VALUES_MARKER, MANIFEST_MARKER, STDERR_MARKER];

fn kinds() -> Kinds {
    Kinds::new().with::<ConfigMap>().with::<Secret>()
}

// A private directory per test, removed on drop.

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "cdk8s-helm-test-{}-{}",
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

// The fake `helm`.

/// Scripts are written under the write lock, and every call that may run
/// one holds the read lock: a fork from another test's thread while a
/// script is open for writing would make its `exec` fail ("Text file busy").
static SPAWN: RwLock<()> = RwLock::new(());

/// Shell that prints `docs` as Helm 4.3.3 does: each after `---` and its
/// `# Source:` line.
fn emit(docs: &[(&str, &str)]) -> String {
    let mut text = String::from("cat <<'EOF'\n");
    for (source, yaml) in docs {
        text.push_str(&format!("---\n# Source: {source}\n{yaml}"));
    }
    text + "EOF\n"
}

/// What Helm 4.3.3 renders of the canary chart.
const CANARY_DOCS: [(&str, &str); 6] = [
    (
        "cdk8s-canary/crds/canaries.yaml",
        "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: canaries.cdk8s.example.com\n",
    ),
    (
        "cdk8s-canary/charts/cdk8s-canary-sub/crds/subcanaries.yaml",
        "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: subcanaries.cdk8s.example.com\n",
    ),
    ("cdk8s-canary/templates/kept.yaml", "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cdk8s-canary-kept\n"),
    (
        "cdk8s-canary/charts/cdk8s-canary-sub/templates/kept.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cdk8s-canary-sub-kept\n",
    ),
    (
        "cdk8s-canary/templates/forged.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cdk8s-canary-forged-a\n",
    ),
    // Helm writes its own marker first: the forged one is the second comment.
    (
        "cdk8s-canary/templates/forged.yaml",
        "# Source: cdk8s-canary/crds/canaries.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cdk8s-canary-forged-b\n",
    ),
];

const CANARY_RECORDS: &str = r#"echo 'level=INFO msg="skipping unknown hooks" hookTypes=cdk8s-canary-a' >&2
echo 'level=INFO msg="skipping unknown hooks" hookTypes="pre-install, cdk8s canary b"' >&2"#;

/// What Helm 4.3.3 does with the canary chart.
fn canary_ok() -> String {
    format!("cat > /dev/null\n{}{CANARY_RECORDS}", emit(&CANARY_DOCS))
}

struct Fake {
    dir: TempDir,
    helm: PathBuf,
}

impl Fake {
    fn log(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.0.join("log").join(name)).unwrap_or_default()
    }

    fn handle(&self) -> Result<Helm, cdk8s_helm::Error> {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        Helm::new(&self.helm, "4.3.3", Cluster::new("1.33.0"))
    }
}

/// A fake `helm`: `version` prints v4.3.3; `template` runs `canary` for the
/// canary chart and `body` for any other. `{log}` is a directory for its
/// records; `$release` and `$chart` are set.
fn fake_with(body: &str, canary: &str) -> Fake {
    let dir = TempDir::new();
    let log = dir.0.join("log");
    std::fs::create_dir(&log).unwrap();
    let script = format!(
        r#"#!/bin/sh
PATH=/usr/bin:/bin
if [ "$1" = version ]; then printf v4.3.3; exit 0; fi
seen=0; release=; chart=
for a in "$@"; do
  if [ $seen = 1 ]; then if [ -z "$release" ]; then release=$a; else chart=$a; fi; fi
  if [ "$a" = "--" ]; then seen=1; fi
done
if [ "$release" = cdk8s-canary ]; then
{canary}
exit 0
fi
printf '%s\n' "$@" > {{log}}/argv
{body}
"#
    )
    .replace("{log}", log.to_str().unwrap());
    let helm = dir.0.join("helm");
    {
        let _guard = SPAWN.write().unwrap_or_else(PoisonError::into_inner);
        std::fs::write(&helm, script).unwrap();
        std::fs::set_permissions(&helm, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    Fake { dir, helm }
}

fn fake(body: &str) -> Fake {
    fake_with(body, &canary_ok())
}

/// A minimal chart directory.
fn chart_dir() -> TempDir {
    let dir = TempDir::new();
    std::fs::write(dir.0.join("Chart.yaml"), "apiVersion: v2\nname: app\nversion: 1.2.3\n").unwrap();
    std::fs::create_dir(dir.0.join("templates")).unwrap();
    std::fs::write(dir.0.join("templates/cm.yaml"), "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: x\n").unwrap();
    dir
}

/// Builds `helm_chart` as the construct `id` of a chart `app`, then
/// synthesizes. Returns what the build gave, and the problems or output.
fn build<V: serde::Serialize>(id: &str, helm_chart: HelmChart<V>) -> (Rendered, Result<String, Vec<String>>) {
    let mut chart = Chart::new("app");
    let rendered = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        chart.construct(id, helm_chart)
    };
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    let result = match app.synthesize() {
        // No object, no file.
        Ok(manifests) => Ok(manifests.into_iter().next().map(|m| m.contents).unwrap_or_default()),
        Err(cdk8s_core::Error::Invalid(problems)) => Err(problems.iter().map(ToString::to_string).collect()),
        Err(other) => panic!("{other}"),
    };
    (rendered, result)
}

/// No marker in any safe text of a build.
fn assert_safe(rendered: &Rendered, result: &Result<String, Vec<String>>) {
    let mut texts = vec![format!("{rendered:?}"), format!("{rendered:#?}")];
    if let Some(error) = rendered.error() {
        texts.extend([error.to_string(), format!("{error:?}"), format!("{error:#?}")]);
    }
    if let Some(diagnostics) = rendered.sensitive_diagnostics() {
        texts.extend([format!("{diagnostics:?}"), format!("{diagnostics:#?}")]);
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

const RENDERED: &str = r#"cat > {log}/stdin
cat <<'EOF'
---
# Source: app/templates/cm.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: settings
data:
  mode: MANIFEST-MARKER
---
apiVersion: v1
kind: Secret
metadata:
  name: credentials
  namespace: other
stringData:
  password: MANIFEST-MARKER
EOF
echo 'level=WARN msg="this chart is deprecated"' >&2"#;

// The handle.

#[test]
fn a_handle_exists_only_after_the_version_check_and_the_canary() {
    let helm = fake("exit 0").handle().unwrap();
    assert_eq!(helm.version(), "v4.3.3");
    let debug = format!("{helm:?}");
    assert!(debug.contains("v4.3.3") && debug.contains("1.33.0"), "{debug}");

    let fake = fake("exit 0");
    let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
    let error = Helm::new(&fake.helm, "4.3.2", Cluster::new("1.33.0")).unwrap_err();
    assert_eq!((error.stage(), error.kind()), (Stage::VersionCheck, ErrorKind::VersionMismatch));
    let error = Helm::new(&fake.helm, "4.3.3", Cluster::new("1.33.0").api_versions(["a/v1,b/v1"])).unwrap_err();
    assert_eq!((error.stage(), error.kind()), (Stage::Canary, ErrorKind::InvalidArgument));
    let error = Helm::new(fake.dir.0.join("missing"), "4.3.3", Cluster::new("1.33.0")).unwrap_err();
    assert_eq!((error.stage(), error.kind()), (Stage::VersionCheck, ErrorKind::ExecutableNotFound));
    // A bare name is looked up in this program's PATH, not in Helm's empty one.
    let error = Helm::new("cdk8s-helm-not-in-path", "4.3.3", Cluster::new("1.33.0")).unwrap_err();
    assert_eq!((error.stage(), error.kind()), (Stage::VersionCheck, ErrorKind::ExecutableNotFound));
    assert_eq!(error.to_string(), "version check: the Helm executable cdk8s-helm-not-in-path was not found in PATH");
}

#[test]
fn a_helm_that_fails_the_canary_gives_no_handle() {
    let kept = emit(&CANARY_DOCS);
    let records = CANARY_RECORDS;
    let mut moved = CANARY_DOCS;
    moved[1].0 = "cdk8s-canary/charts/cdk8s-canary-sub/templates/subcanaries.yaml";
    let without_markers: String = CANARY_DOCS.iter().map(|(_, yaml)| format!("---\n{yaml}")).collect();
    // A Helm that would not write its own marker before a forged one.
    let mut forged = emit(&CANARY_DOCS[..5]);
    forged = forged.replace("EOF\n", "---\n# Source: cdk8s-canary/crds/canaries.yaml\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cdk8s-canary-forged-b\nEOF\n");
    let drop_a = "echo 'level=INFO msg=\"skipping unknown hooks\" hookTypes=cdk8s-canary-a' >&2";
    let cases = [
        (
            "a duplicated record: three for two objects",
            format!("cat >/dev/null\n{kept}{records}\n{drop_a}"),
            "exactly once each",
        ),
        (
            "the attributes in another order",
            format!(
                "cat >/dev/null\n{kept}echo 'level=INFO hookTypes=cdk8s-canary-a msg=\"skipping unknown hooks\"' >&2\n\
                 echo 'level=INFO msg=\"skipping unknown hooks\" hookTypes=\"pre-install, cdk8s canary b\"' >&2"
            ),
            "a record other than the exact drop records",
        ),
        (
            // Accepted in an ordinary render, but the canary chart is not
            // deprecated: nothing else may be on stderr.
            "a record the contract accepts elsewhere",
            format!("cat >/dev/null\n{kept}{records}\necho 'level=WARN msg=\"this chart is deprecated\"' >&2"),
            "a record other than the exact drop records",
        ),
        (
            "the records on stdout",
            format!("cat >/dev/null\n{kept}{}", records.replace(" >&2", "")),
            "its output cannot be read",
        ),
        (
            "a forged marker taken as an origin",
            format!("cat >/dev/null\n{forged}{records}"),
            "does not say where each object comes from",
        ),
        (
            "an origin moved",
            format!("cat >/dev/null\n{}{records}", emit(&moved)),
            "does not say where each object comes from",
        ),
        (
            "no markers",
            format!("cat >/dev/null\ncat <<'EOF'\n{without_markers}EOF\n{records}"),
            "does not say where each object comes from",
        ),
        (
            "no subchart",
            format!("cat >/dev/null\n{}{records}", emit(&CANARY_DOCS[..3])),
            "did not render exactly the objects without a hook",
        ),
        (
            "keeps the hooks",
            format!(
                "cat >/dev/null\n{kept}printf -- '---\\napiVersion: v1\\nkind: ConfigMap\\nmetadata:\\n  name: cdk8s-canary-hook-a\\n'\n{records}"
            ),
            "it kept an object with an unknown hook event",
        ),
        ("drops everything", format!("cat >/dev/null\n{records}"), "did not render exactly the objects without a hook"),
        ("no record", format!("cat >/dev/null\n{kept}"), "its stderr has no record of the dropped objects"),
        (
            "reworded",
            format!(
                "cat >/dev/null\n{kept}echo 'level=INFO msg=\"skipped unknown hooks\" hookTypes=cdk8s-canary-a' >&2"
            ),
            "a record other than the exact drop records",
        ),
        (
            "another level",
            format!(
                "cat >/dev/null\n{kept}echo 'level=DEBUG msg=\"skipping unknown hooks\" hookTypes=cdk8s-canary-a' >&2"
            ),
            "a record other than the exact drop records",
        ),
        (
            "plain text",
            format!("cat >/dev/null\n{kept}echo 'skipping unknown hooks: cdk8s-canary-a' >&2"),
            "a line that is not a log record",
        ),
        (
            "one record",
            format!(
                "cat >/dev/null\n{kept}echo 'level=INFO msg=\"skipping unknown hooks\" hookTypes=cdk8s-canary-a' >&2"
            ),
            "exactly once each",
        ),
        (
            "wrong hooks",
            format!(
                "cat >/dev/null\n{kept}echo 'level=INFO msg=\"skipping unknown hooks\" hookTypes=a' >&2; echo 'level=INFO msg=\"skipping unknown hooks\" hookTypes=b' >&2"
            ),
            "exactly once each",
        ),
        (
            "no hookTypes",
            format!("cat >/dev/null\n{kept}echo 'level=INFO msg=\"skipping unknown hooks\"' >&2"),
            "a record other than the exact drop records",
        ),
        (
            "extra attribute",
            format!(
                "cat >/dev/null\n{kept}echo 'level=INFO msg=\"skipping unknown hooks\" hookTypes=cdk8s-canary-a object=x' >&2; echo 'level=INFO msg=\"skipping unknown hooks\" hookTypes=\"pre-install, cdk8s canary b\"' >&2"
            ),
            "a record other than the exact drop records",
        ),
        (
            "extra line",
            format!("cat >/dev/null\n{kept}{records}\necho 'level=INFO msg=\"something else\"' >&2"),
            "a record other than the exact drop records",
        ),
    ];
    for (name, canary, why) in cases {
        let error = fake_with("exit 0", &canary).handle().unwrap_err();
        assert_eq!((error.stage(), error.kind()), (Stage::Canary, ErrorKind::CanaryFailed), "{name}: {error}");
        let message = error.to_string();
        assert!(
            message.contains(why) && message.contains("cannot guarantee that no object is lost"),
            "{name}: {message}"
        );
    }
    let error = fake_with("exit 0", "cat >/dev/null; echo 'Error: boom' >&2; exit 1").handle().unwrap_err();
    assert_eq!((error.stage(), error.kind(), error.exit_code()), (Stage::Canary, ErrorKind::Failed, Some(1)));
}

// A render.

#[test]
fn a_chart_renders_into_typed_objects_with_values_on_stdin() {
    let fake = fake(RENDERED);
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let values = json!({"password": VALUES_MARKER, "replicas": 2});
    let helm_chart = HelmChart::new(&helm, &chart.0, "prod", values.clone()).kinds(kinds()).expect_version("1.2.3");
    assert!(!format!("{helm_chart:?}").contains(VALUES_MARKER));
    let (rendered, result) = build("web", helm_chart);
    assert_safe(&rendered, &result);
    let output = result.unwrap();

    assert!(rendered.error().is_none());
    assert_eq!(rendered.objects().len(), 2);
    assert_eq!(rendered.objects().get::<ConfigMap>("settings").unwrap().path(), "app/web/config-map-settings");
    assert!(rendered.objects().get_in::<Secret>("other", "credentials").is_ok());
    assert!(output.contains("  namespace: prod\n"), "{output}");
    // The controls: the markers are where they belong.
    assert!(output.contains(MANIFEST_MARKER));
    assert_eq!(serde_json::from_str::<serde_json::Value>(&fake.log("stdin")).unwrap(), values);
    // A successful render's stderr is the deprecation record at most: no
    // variable content. It is still behind the sensitive accessor.
    assert_eq!(rendered.stderr_lines(), 1);
    assert!(rendered.sensitive_diagnostics().unwrap().stderr_sensitive().contains("this chart is deprecated"));

    // The release is the construct id, the namespace the one given.
    let argv = fake.log("argv");
    assert!(argv.contains("\n--namespace=prod\n") && argv.contains("\n--\nweb\n"), "{argv}");
    assert!(argv.contains("--include-crds") && !argv.contains("--no-hooks"), "{argv}");
}

#[test]
fn the_chart_is_copied_privately_and_removed_after_the_build() {
    let fake = fake(
        r#"cat > /dev/null
echo "$chart" > {log}/chart
(cd "$chart" && {
  find . -type f -perm 600 | sed 's/^/600 /'
  find . -type d -perm 700 | sed 's/^/700 /'
  find . ! \( -type f -perm 600 \) ! \( -type d -perm 700 \) | sed 's/^/unexpected /'
} | sort) > {log}/tree
cat "$chart/templates/cm.yaml" > {log}/copy"#,
    );
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let (rendered, _) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(fake.log("tree"), "600 ./Chart.yaml\n600 ./templates/cm.yaml\n700 .\n700 ./templates\n");
    assert_eq!(fake.log("copy"), std::fs::read_to_string(chart.0.join("templates/cm.yaml")).unwrap());
    let copy = PathBuf::from(fake.log("chart").trim());
    assert!(copy.is_absolute() && !copy.starts_with(&chart.0));
    assert!(!copy.exists(), "the private copy is left behind");
}

// Failures, all safe.

#[test]
fn a_helm_failure_is_safe_and_keeps_stderr_as_a_sensitive_diagnostic() {
    let fake = fake(
        "cat > {log}/stdin; echo 'Error: template: app/templates/x.yaml: wrong password VALUES-MARKER STDERR-MARKER' >&2; exit 1",
    );
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let (rendered, result) =
        build("web", HelmChart::new(&helm, &chart.0, "prod", json!({"password": VALUES_MARKER})).kinds(kinds()));
    assert_safe(&rendered, &result);
    let error = rendered.error().unwrap();
    assert_eq!((error.stage(), error.kind(), error.exit_code()), (Stage::Render, ErrorKind::Failed, Some(1)));
    assert_eq!(
        result.unwrap_err(),
        [
            "app/web: render: `helm template` failed (exit code 1); Helm's messages are not shown, since they may contain values"
        ]
    );
    assert!(rendered.objects().is_empty());
    let lines = error.sensitive_diagnostics().unwrap().error_lines_sensitive();
    assert!(lines[0].contains(VALUES_MARKER) && lines[0].contains(STDERR_MARKER), "{lines:?}");
}

#[test]
fn a_recognised_helm_failure_is_classified_and_still_safe() {
    // A template stopped the render, quoting a value: located, never quoted.
    let fake = fake(
        "cat > /dev/null; echo 'Error: execution error at (app/templates/cm.yaml:3:7): wrong password VALUES-MARKER STDERR-MARKER' >&2; exit 1",
    );
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let (rendered, result) =
        build("web", HelmChart::new(&helm, &chart.0, "prod", json!({"password": VALUES_MARKER})).kinds(kinds()));
    assert_safe(&rendered, &result);
    assert_eq!(
        result.unwrap_err(),
        ["app/web: render: `helm template` failed (exit code 1): the template app/templates/cm.yaml:3:7 stopped \
             the render (`fail` or `required`); Helm's messages are not shown, since they may contain values"]
    );
    let error = rendered.error().unwrap();
    let Some(RenderFailure::Fail(at)) = error.render_failure() else { panic!("{error:?}") };
    assert_eq!((at.template(), at.line(), at.column()), ("app/templates/cm.yaml", Some(3), Some(7)));
    // Positive control: Helm's message was there, behind the sensitive accessor.
    assert!(error.sensitive_diagnostics().unwrap().stderr_sensitive().contains(STDERR_MARKER));
}

#[test]
fn a_schema_violation_shows_only_what_the_schema_declares() {
    let fake = fake(
        "cat > /dev/null; printf \"Error: values don't meet the specifications of the schema(s) in the following chart(s):\\napp:\\n- at '/password': 'VALUES-MARKER' does not match pattern 'x'\\n- at '/settings/STDERR-MARKER': got integer, want string\\n\\n\" >&2; exit 1",
    );
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    std::fs::write(
        chart.0.join("values.schema.json"),
        r#"{"type": "object", "properties": {"password": {"type": "string"}, "settings": {"type": "object"}}}"#,
    )
    .unwrap();
    let (rendered, result) =
        build("web", HelmChart::new(&helm, &chart.0, "prod", json!({"password": VALUES_MARKER})).kinds(kinds()));
    assert_safe(&rendered, &result);
    assert_eq!(
        result.unwrap_err(),
        ["app/web: render: `helm template` failed (exit code 1): the values do not match the schema of the chart \
             app at /password, /settings/[…]; Helm's messages are not shown, since they may contain values"]
    );
    let Some(RenderFailure::ValuesSchema(violations)) = rendered.error().unwrap().render_failure() else { panic!() };
    assert_eq!(
        (violations.chart(), violations.pointers(), violations.count()),
        ("app", &["/password".to_owned(), "/settings/[…]".to_owned()][..], 2)
    );
}

#[test]
fn a_failure_that_does_not_check_against_the_chart_is_not_classified() {
    // `missing.yaml` is not a file of the chart: the message stays as it was.
    let fake = fake(
        "cat > /dev/null; echo 'Error: execution error at (app/templates/missing.yaml:3:7): STDERR-MARKER' >&2; exit 1",
    );
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", json!({})).kinds(kinds()));
    assert_safe(&rendered, &result);
    assert_eq!(rendered.error().unwrap().render_failure(), None);
    assert_eq!(
        result.unwrap_err(),
        [
            "app/web: render: `helm template` failed (exit code 1); Helm's messages are not shown, since they may contain values"
        ]
    );
}

/// A fake that renders one ConfigMap and writes `stderr` (lines) on stderr.
fn fake_stderr(stderr: &[&str]) -> Fake {
    let echoes: Vec<String> = stderr.iter().map(|l| format!("echo '{l}' >&2")).collect();
    fake(&format!(
        "cat > /dev/null; printf -- '---\\n# Source: app/templates/a.yaml\\napiVersion: v1\\nkind: ConfigMap\\nmetadata:\\n  name: a\\n'\n{}",
        echoes.join("\n")
    ))
}

fn render_with_stderr(stderr: &[&str]) -> (Rendered, Result<String, Vec<String>>) {
    let fake = fake_stderr(stderr);
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()))
}

const DROP: &str = r#"level=INFO msg="skipping unknown hooks" hookTypes="STDERR-MARKER""#;

#[test]
fn exact_drop_records_fail_the_build_with_their_count() {
    for (lines, count) in [(vec![DROP], 1), (vec![DROP, DROP], 2)] {
        let (rendered, result) = render_with_stderr(&lines);
        assert_safe(&rendered, &result);
        let error = rendered.error().unwrap();
        assert_eq!((error.stage(), error.kind()), (Stage::Render, ErrorKind::UnknownHookEvent));
        assert!(
            error.to_string().contains(&format!("Helm dropped {count} object(s) with an unknown hook event")),
            "{error}"
        );
        assert!(rendered.objects().is_empty(), "nothing is imported from a render that lost objects");
        assert!(error.sensitive_diagnostics().unwrap().stderr_sensitive().contains(STDERR_MARKER));
    }
}

#[test]
fn any_other_stderr_format_fails_and_is_never_taken_as_a_drop() {
    let cases: [&[&str]; 9] = [
        &[r#"level=INFO msg="Skipping unknown hooks" hookTypes=STDERR-MARKER"#],
        &[r#"level=WARN msg="skipping unknown hooks" hookTypes=STDERR-MARKER"#],
        &[r#"level=INFO msg="skipping unknown hooks""#],
        &[r#"level=INFO msg="skipping unknown hooks" hookTypes=STDERR-MARKER object=x"#],
        &[r#"level=INFO msg="skipping unknown hooks hookTypes=STDERR-MARKER"#],
        &["Skipping Unknown Hooks STDERR-MARKER"],
        &["WARNING: STDERR-MARKER"],
        &[r#"level=NOTICE msg="STDERR-MARKER""#],
        &[DROP, r#"level=INFO msg="skipping unknown hooks" hooktypes=STDERR-MARKER"#],
    ];
    for lines in cases {
        let (rendered, result) = render_with_stderr(lines);
        assert_safe(&rendered, &result);
        let error = rendered.error().unwrap();
        assert_eq!((error.stage(), error.kind()), (Stage::Render, ErrorKind::UnexpectedStderr), "{lines:?}");
        let message = error.to_string();
        assert!(
            message.contains("cannot tell whether Helm dropped objects") && !message.contains("dropped 1"),
            "{message}"
        );
        assert!(rendered.objects().is_empty());
    }
}

#[test]
fn the_deprecation_record_is_accepted_and_kept_as_sensitive() {
    // The only record a successful render wrote over the study's charts.
    let (rendered, result) = render_with_stderr(&[r#"level=WARN msg="this chart is deprecated""#]);
    assert_safe(&rendered, &result);
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert!(result.is_ok());
    assert_eq!(rendered.stderr_lines(), 1);
    assert!(rendered.sensitive_diagnostics().unwrap().stderr_sensitive().contains("this chart is deprecated"));
}

#[test]
fn a_warning_that_helm_ignored_values_fails_the_build() {
    // Measured on Helm 4.3.3: values coalescing quotes the value it ignored.
    for line in [
        r#"level=INFO msg="warning: destination for app.db is a table. Ignoring non-table value (STDERR-MARKER)""#,
        r#"level=WARN msg="returned non-bool value" path=STDERR-MARKER chart=sub"#,
    ] {
        let (rendered, result) = render_with_stderr(&[r#"level=WARN msg="this chart is deprecated""#, line]);
        assert_safe(&rendered, &result);
        let error = rendered.error().unwrap();
        assert_eq!((error.stage(), error.kind()), (Stage::Render, ErrorKind::UnexpectedStderr));
        assert!(
            error.to_string().contains("line 2 of Helm's stderr is a warning that Helm ignored part of the values"),
            "{error}"
        );
        assert!(rendered.objects().is_empty());
        // The control: the warning is there, behind the sensitive accessor.
        assert!(error.sensitive_diagnostics().unwrap().stderr_sensitive().contains(STDERR_MARKER));
    }
}

/// The end-to-end path: a refused hook among ordinary objects fails the
/// synthesis, and nothing is written, though the ordinary objects were
/// added to the construct tree.
#[test]
fn a_refused_hook_fails_the_synthesis_and_nothing_is_imported_or_written() {
    let fake = fake(
        r#"cat > /dev/null
cat <<'EOF'
---
# Source: app/templates/settings.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: settings
---
# Source: app/templates/credentials.yaml
apiVersion: v1
kind: Secret
metadata:
  name: credentials
stringData:
  password: MANIFEST-MARKER
---
# Source: app/templates/migrate.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: migrate
  annotations:
    helm.sh/hook: pre-upgrade
EOF"#,
    );
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let out = TempDir::new();
    let outdir = out.0.join("dist");

    let mut app_chart = Chart::new("app");
    let rendered = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        app_chart.construct("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()))
    };
    // Nothing is imported: not even the ordinary objects.
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
    assert!(rendered.objects().is_empty());
    assert_eq!(app_chart.objects().count(), 0, "the construct tree is as it was");
    let mut app = App::new().outdir(&outdir).layout(Layout::FilePerResource);
    app.add(app_chart);
    match app.synth() {
        Err(cdk8s_core::Error::Invalid(problems)) => {
            let problems: Vec<String> = problems.iter().map(ToString::to_string).collect();
            assert_eq!(
                problems,
                [
                    "app/web: document 3 (line 17, from app/templates/migrate.yaml): ConfigMap migrate is a Helm hook (pre-upgrade); Hooks::Reject refuses every hook",
                    "app/web: import: 1 document(s) of Helm's output refused; nothing is imported. To keep the refused hooks as ordinary objects, call hooks(Hooks::KeepInstallUpgrade); to leave out every hook, call hooks(Hooks::Omit)",
                ]
            );
        }
        other => panic!("expected the hook problem, got {other:?}"),
    }
    assert!(!outdir.exists(), "a manifest was written despite the refused hook");
    assert_eq!(std::fs::read_dir(&out.0).unwrap().count(), 0);
}

#[test]
fn every_hook_is_refused_and_unknown_events_are_never_shown() {
    let fake = fake(
        r#"cat > /dev/null
cat <<'EOF'
---
# Source: app/templates/plain.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: plain
---
# Source: app/templates/known.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: known
  annotations:
    helm.sh/hook: " Post-Install ,pre-upgrade"
---
# Source: app/templates/unknown.yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: unknown
  annotations:
    helm.sh/hook: pre-install,MANIFEST-MARKER
EOF"#,
    );
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
    assert_safe(&rendered, &result);
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
    assert!(rendered.objects().is_empty());
    assert_eq!(
        result.unwrap_err(),
        [
            "app/web: document 2 (line 9, from app/templates/known.yaml): ConfigMap known is a Helm hook (post-install, pre-upgrade); Hooks::Reject refuses every hook",
            "app/web: document 3 (line 17, from app/templates/unknown.yaml): ConfigMap unknown has a helm.sh/hook annotation with an unknown event, or that is not a string; Helm should have dropped it",
            "app/web: import: 2 document(s) of Helm's output refused; nothing is imported. To keep the refused hooks as ordinary objects, call hooks(Hooks::KeepInstallUpgrade); to leave out every hook, call hooks(Hooks::Omit)",
        ]
    );
}

#[test]
fn limits_stop_helm_safely() {
    let chart = chart_dir();
    let slow = fake("cat > /dev/null; sleep 30");
    let helm = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        Helm::builder(&slow.helm, "4.3.3", Cluster::new("1.33.0")).timeout(Duration::from_millis(500)).build().unwrap()
    };
    let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
    assert_safe(&rendered, &result);
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::Timeout);

    let loud = fake("cat > /dev/null; yes STDERR-MARKER >&2");
    let helm = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        Helm::builder(&loud.helm, "4.3.3", Cluster::new("1.33.0")).max_output(1 << 20, 4096).build().unwrap()
    };
    let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
    assert_safe(&rendered, &result);
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::OutputTooLarge);
}

#[test]
fn setup_errors_never_start_helm() {
    let fake = fake("touch {log}/ran; cat > /dev/null");
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let cases: Vec<(HelmChart<serde_json::Value>, &str, ErrorKind)> = vec![
        (HelmChart::new(&helm, &chart.0, "prod", json!({})).kinds(kinds()), "Web", ErrorKind::InvalidArgument),
        (HelmChart::new(&helm, &chart.0, "Prod", json!({})).kinds(kinds()), "web", ErrorKind::InvalidArgument),
        (
            HelmChart::new(&helm, &chart.0, "prod", json!({"n": 9_007_199_254_740_993_u64, "s": VALUES_MARKER}))
                .kinds(kinds()),
            "web",
            ErrorKind::Values,
        ),
        (HelmChart::new(&helm, &chart.0, "prod", json!([VALUES_MARKER])).kinds(kinds()), "web", ErrorKind::Values),
    ];
    for (helm_chart, id, kind) in cases {
        let (rendered, result) = build(id, helm_chart);
        assert_safe(&rendered, &result);
        let error = rendered.error().unwrap();
        assert_eq!((error.stage(), error.kind()), (Stage::Setup, kind), "{error}");
    }
    assert!(fake.log("ran").is_empty() && !fake.dir.0.join("log/ran").exists());
}

#[test]
fn a_number_that_is_not_finite_never_starts_helm() {
    #[derive(serde::Serialize)]
    struct Values {
        ratio: f64,
        password: &'static str,
    }
    let chart = chart_dir();
    for (ratio, refused) in [(f64::NAN, true), (f64::INFINITY, true), (f64::NEG_INFINITY, true), (0.5, false)] {
        let fake = fake(RENDERED);
        let helm = fake.handle().unwrap();
        let values = Values { ratio, password: VALUES_MARKER };
        let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", values).kinds(kinds()));
        assert_safe(&rendered, &result);
        let started = fake.dir.0.join("log/argv").exists() || fake.dir.0.join("log/stdin").exists();
        assert_eq!(started, !refused, "{ratio}");
        if !refused {
            // The control: the same chart runs, and gets the number.
            assert!(rendered.error().is_none());
            assert!(fake.log("stdin").contains(r#""ratio":0.5"#));
            continue;
        }
        let error = rendered.error().unwrap();
        assert_eq!((error.stage(), error.kind()), (Stage::Setup, ErrorKind::Values));
        let problems = result.unwrap_err();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].starts_with("app/web: "), "{problems:?}");
        assert!(
            problems[0].ends_with(
                "values: the numbers at ratio are NaN or infinite: Helm would receive null, which removes the \
                 chart's own value"
            ),
            "{problems:?}"
        );
    }
}

#[cfg(not(feature = "k8s-openapi"))]
#[test]
fn without_kinds_and_without_k8s_openapi_the_build_fails() {
    let fake = fake("cat > /dev/null");
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()));
    let error = rendered.error().unwrap();
    assert_eq!((error.stage(), error.kind()), (Stage::Setup, ErrorKind::NoKinds));
    assert!(result.unwrap_err()[0].contains("no Kinds: call .kinds(…), or enable the k8s-openapi feature"));
}

#[cfg(feature = "k8s-openapi")]
#[test]
fn with_k8s_openapi_the_default_kinds_are_the_built_in_ones() {
    let fake = fake(
        "cat > /dev/null; printf -- '---\\n# Source: app/templates/a.yaml\\napiVersion: v1\\nkind: ConfigMap\\nmetadata:\\n  name: a\\n'",
    );
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()));
    assert!(result.is_ok(), "{result:?}");
    assert!(rendered.objects().get::<k8s_openapi::api::core::v1::ConfigMap>("a").is_ok());
}

// The chart boundary.

#[test]
fn links_and_special_files_in_the_chart_are_refused() {
    let fake = fake("touch {log}/ran; cat > /dev/null");
    let helm = fake.handle().unwrap();

    let chart = chart_dir();
    std::os::unix::fs::symlink("/etc/hostname", chart.0.join("templates/host.txt")).unwrap();
    std::os::unix::fs::symlink("/etc", chart.0.join("etc")).unwrap();
    // A process like any other: under the read lock, or its fork could hold
    // another test's script open for writing ("Text file busy").
    let status = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        std::process::Command::new("mkfifo").arg(chart.0.join("templates/pipe")).status().unwrap()
    };
    assert!(status.success());
    let (rendered, _) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
    let error = rendered.error().unwrap();
    assert_eq!((error.stage(), error.kind()), (Stage::ChartCopy, ErrorKind::ChartRefused));
    let message = error.to_string();
    for part in
        ["etc is a symbolic link", "templates/host.txt is a symbolic link", "templates/pipe is not a regular file"]
    {
        assert!(message.contains(part), "{message}");
    }

    let archive = TempDir::new();
    std::fs::write(archive.0.join("app.tgz"), b"\x1f\x8b").unwrap();
    let (rendered, _) = build("web", HelmChart::new(&helm, archive.0.join("app.tgz"), "prod", ()).kinds(kinds()));
    assert!(rendered.error().unwrap().to_string().contains("a .tgz chart is not supported yet"));
    let (rendered, _) = build("web", HelmChart::new(&helm, archive.0.join("missing"), "prod", ()).kinds(kinds()));
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::ChartRefused);
    assert!(!fake.dir.0.join("log/ran").exists(), "Helm ran on a refused chart");
}

#[test]
fn the_digest_and_the_version_identify_the_chart() {
    let fake = fake("cat > /dev/null");
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let digest = cdk8s_helm::chart_digest(&chart.0).unwrap();
    assert!(digest.starts_with("cdk8s-helm-tree-v1:") && digest.len() == "cdk8s-helm-tree-v1:".len() + 64);
    assert_eq!(cdk8s_helm::chart_digest(&chart.0).unwrap(), digest, "stable");
    let other = chart_dir();
    assert_eq!(cdk8s_helm::chart_digest(&other.0).unwrap(), digest, "independent of where the chart is");

    let ok = |h: HelmChart<()>| build("web", h).0.error().map(|e| (e.kind(), e.to_string()));
    assert_eq!(
        ok(HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()).expect_digest(&digest).expect_version("1.2.3")),
        None
    );

    std::fs::write(chart.0.join("templates/cm.yaml"), "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: y\n")
        .unwrap();
    assert_ne!(cdk8s_helm::chart_digest(&chart.0).unwrap(), digest, "one changed byte");
    let (kind, message) =
        ok(HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()).expect_digest(&digest)).unwrap();
    assert_eq!(kind, ErrorKind::ChartDigest);
    assert!(message.ends_with("the chart changed"), "{message}");

    let (kind, message) =
        ok(HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()).expect_version("1.2.4")).unwrap();
    assert_eq!(
        (kind, message.as_str()),
        (ErrorKind::ChartVersion, "chart copy: the chart is version 1.2.3, and 1.2.4 is expected")
    );
    std::fs::write(chart.0.join("Chart.yaml"), "apiVersion: v2\nname: app\n").unwrap();
    let (kind, _) = ok(HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()).expect_version("1.2.3")).unwrap();
    assert_eq!(kind, ErrorKind::ChartVersion);
}

// The determinism check: the chart is rendered again in the time zone
// Pacific/Kiritimati, and the documents the first render keeps must be the
// same.

const SETTINGS: (&str, &str) = (
    "app/templates/settings.yaml",
    "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: settings\ndata:\n  mode: fast\n",
);
const CREDENTIALS: (&str, &str) = (
    "app/templates/credentials.yaml",
    "apiVersion: v1\nkind: Secret\nmetadata:\n  name: credentials\nstringData:\n  password: fixed\n",
);
const PING: (&str, &str) = (
    "app/templates/tests/ping.yaml",
    "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: ping\n  annotations:\n    helm.sh/hook: test\ndata:\n  run: a\n",
);

const NOT_DETERMINISTIC: &str = "app/web: render: the chart does not render the same twice (TZ=UTC, then \
                                 TZ=Pacific/Kiritimati): {n} difference(s) found; nothing is imported. Set the \
                                 values that remove the randomness or the dates, exclude the objects that vary, or \
                                 call skip_determinism_check with the reason";

fn not_deterministic(n: usize) -> String {
    NOT_DETERMINISTIC.replace("{n}", &n.to_string())
}

/// A fake `helm` whose `template` logs its time zone, arguments and stdin
/// on each run, and runs `first` with TZ=UTC, `second` in any other zone.
/// Pacific/Kiritimati is logged only for a zone file that is there during the
/// run: the name alone would depend on the system's files.
fn fake_twice(first: &str, second: &str) -> Fake {
    fake(&format!(
        "case \"$TZ\" in\nUTC) echo UTC ;;\n/*/zoneinfo/Pacific/Kiritimati) [ -s \"$TZ\" ] && echo Pacific/Kiritimati \
         || echo \"no file: $TZ\" ;;\n*) echo \"not a file: $TZ\" ;;\nesac >> {{log}}/tz\nprintf '%s\\n' \"$@\" >> {{log}}/argv-all\ncat >> {{log}}/stdin-all\n\
         if [ \"$TZ\" = UTC ]; then\n{first}\nelse\n{second}\nfi"
    ))
}

/// `emit`, also appended to `{log}/second`: the control that a marker was
/// written by the fake.
fn emit_logged(docs: &[(&str, &str)]) -> String {
    emit(docs).replacen("cat <<'EOF'\n", "cat <<'EOF' | tee -a {log}/second\n", 1)
}

fn twice(first: &[(&str, &str)], second: &[(&str, &str)]) -> Fake {
    fake_twice(&emit(first), &emit_logged(second))
}

#[test]
fn a_chart_is_rendered_twice_with_the_same_arguments_and_values() {
    let fake = twice(&[SETTINGS, CREDENTIALS], &[SETTINGS, CREDENTIALS]);
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let values = json!({"replicas": 2});
    let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", values.clone()).kinds(kinds()));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert!(result.unwrap().contains("  mode: fast\n"));
    assert_eq!(rendered.objects().len(), 2);
    assert_eq!(fake.log("tz"), "UTC\nPacific/Kiritimati\n");
    let argv = fake.log("argv-all");
    let (first, second) = argv.split_at(argv.len() / 2);
    assert_eq!(first, second, "the two runs differ in their arguments");
    let one = serde_json::to_string(&values).unwrap();
    assert_eq!(fake.log("stdin-all"), format!("{one}{one}"));
    // The success keeps the first run's stderr only.
    assert_eq!(rendered.sensitive_diagnostics().unwrap().runs(), 1);
}

#[test]
fn the_same_documents_written_differently_pass_the_check() {
    // Comments, quoting, key order and flow style are not differences.
    let second = "cat <<'EOF'\n---\n# Source: elsewhere.yaml\n# a comment\nkind: ConfigMap\napiVersion: v1\n\
                  metadata: {name: settings}\ndata: {mode: 'fast'}\n---\napiVersion: \"v1\"\nkind: Secret\n\
                  metadata:\n  name: credentials\nstringData:\n  password: \"fixed\"\nEOF";
    let fake = fake_twice(&emit(&[SETTINGS, CREDENTIALS]), second);
    let helm = fake.handle().unwrap();
    let chart = chart_dir();
    let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert!(result.is_ok());
    assert_eq!(fake.log("tz"), "UTC\nPacific/Kiritimati\n");
}

#[test]
fn every_difference_is_a_problem_and_nothing_is_imported() {
    let changed =
        (SETTINGS.0, "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: settings\ndata:\n  mode: slow\n  extra: x\n");
    let renamed = (
        CREDENTIALS.0,
        "apiVersion: v1\nkind: Secret\nmetadata:\n  name: credentials-2\nstringData:\n  password: fixed\n",
    );
    let doc1 = "app/web: document 1 (line 3): ConfigMap settings";
    let doc2 = "app/web: document 2 (line 11): Secret credentials";
    let cases: Vec<(&str, String, Vec<String>)> = vec![
        (
            "a body",
            emit_logged(&[changed, CREDENTIALS]),
            vec![format!("{doc1}: 2 difference(s) in the second render"), not_deterministic(1)],
        ),
        (
            "another object",
            emit_logged(&[SETTINGS, renamed]),
            vec![format!("{doc2}: the second render has another object in its place"), not_deterministic(1)],
        ),
        (
            "another order",
            emit_logged(&[CREDENTIALS, SETTINGS]),
            vec![
                format!("{doc1}: the second render has another object in its place"),
                format!("{doc2}: the second render has another object in its place"),
                not_deterministic(2),
            ],
        ),
        (
            "one document less",
            emit_logged(&[SETTINGS]),
            vec!["app/web: the first render has 2 document(s), the second 1".to_owned(), not_deterministic(1)],
        ),
        (
            "one document more",
            emit_logged(&[SETTINGS, CREDENTIALS, PING]),
            vec!["app/web: the first render has 2 document(s), the second 3".to_owned(), not_deterministic(1)],
        ),
        (
            "a stream that cannot be read",
            "printf 'a: [\\n' | tee -a {log}/second".to_owned(),
            vec![
                "app/web: the second render cannot be read as Kubernetes reads it (1 problem(s))".to_owned(),
                not_deterministic(1),
            ],
        ),
    ];
    for (case, second, expected) in cases {
        let fake = fake_twice(&emit(&[SETTINGS, CREDENTIALS]), &second);
        let helm = fake.handle().unwrap();
        let chart = chart_dir();
        let mut app_chart = Chart::new("app");
        let rendered = {
            let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
            app_chart.construct("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()))
        };
        let error = rendered.error().unwrap();
        assert_eq!((error.stage(), error.kind()), (Stage::Render, ErrorKind::NotDeterministic), "{case}");
        assert_eq!(error.exit_code(), None, "{case}");
        assert!(rendered.objects().is_empty(), "{case}");
        assert_eq!(app_chart.objects().count(), 0, "{case}: the construct tree is as it was");
        let mut app = App::new().layout(Layout::SingleFile);
        app.add(app_chart);
        match app.synthesize() {
            Err(cdk8s_core::Error::Invalid(problems)) => {
                let problems: Vec<String> = problems.iter().map(ToString::to_string).collect();
                assert_eq!(problems, expected, "{case}");
            }
            other => panic!("{case}: expected the determinism problems, got {other:?}"),
        }
        assert_eq!(fake.log("tz"), "UTC\nPacific/Kiritimati\n", "{case}");
    }
}

#[test]
fn a_failed_second_run_is_a_failed_run_not_a_difference() {
    let chart = chart_dir();
    let first = emit(&[SETTINGS]);

    let fake = fake_twice(&first, "echo 'Error: STDERR-MARKER' >&2; exit 3");
    let helm = fake.handle().unwrap();
    let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
    assert_safe(&rendered, &result);
    let error = rendered.error().unwrap();
    assert_eq!((error.stage(), error.kind(), error.exit_code()), (Stage::Render, ErrorKind::Failed, Some(3)));
    assert_eq!(
        result.unwrap_err(),
        [
            "app/web: render: `helm template` failed (exit code 3); Helm's messages are not shown, since they may contain values"
        ]
    );
    // Its stderr, and only its, is the sensitive diagnostic of the error.
    assert_eq!(error.sensitive_diagnostics().unwrap().error_lines_sensitive(), [STDERR_MARKER]);

    // The same limits as the first run: a second run over the deadline or
    // the output cap is stopped as the first would be.
    for (second, timeout, kind) in [
        ("sleep 30", Duration::from_millis(500), ErrorKind::Timeout),
        ("yes STDERR-MARKER", Duration::from_secs(60), ErrorKind::OutputTooLarge),
    ] {
        let fake = fake_twice(&first, second);
        let helm = {
            let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
            Helm::builder(&fake.helm, "4.3.3", Cluster::new("1.33.0"))
                .timeout(timeout)
                .max_output(4096, 4096)
                .build()
                .unwrap()
        };
        let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
        assert_safe(&rendered, &result);
        let error = rendered.error().unwrap();
        assert_eq!((error.stage(), error.kind()), (Stage::Render, kind), "{second}");
        assert_eq!(fake.log("tz"), "UTC\nPacific/Kiritimati\n", "{second}");
    }
}

#[test]
fn documents_the_first_render_leaves_out_are_not_compared_but_counted() {
    let random = |password: &str| {
        (
            CREDENTIALS.0,
            format!(
                "apiVersion: v1\nkind: Secret\nmetadata:\n  name: credentials\nstringData:\n  password: {password}\n"
            ),
        )
    };
    let ping = |run: &str| (PING.0, PING.1.replace("run: a", &format!("run: {run}")));
    let (one, two) = (random("one"), random("two"));
    let (ping_a, ping_b) = (ping("a"), ping("b"));
    let first = [SETTINGS, (one.0, one.1.as_str()), (ping_a.0, ping_a.1.as_str())];
    let second = [SETTINGS, (two.0, two.1.as_str()), (ping_b.0, ping_b.1.as_str())];
    let chart = chart_dir();

    // The excluded Secret and the omitted test hook vary: not compared.
    let fake = twice(&first, &second);
    let helm = fake.handle().unwrap();
    let (rendered, result) = build(
        "web",
        HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()).exclude::<Secret>("credentials").omit_tests(),
    );
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(rendered.omitted().len(), 2);
    assert_eq!(rendered.objects().len(), 1);
    assert!(result.is_ok());

    // Kept, the same Secret fails the check.
    let (rendered, result) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()).omit_tests());
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::NotDeterministic);
    assert_eq!(
        result.unwrap_err(),
        [
            "app/web: document 2 (line 11): Secret credentials: 1 difference(s) in the second render".to_owned(),
            not_deterministic(1)
        ]
    );

    // A document left out that disappears still changes the count.
    let fake = twice(&first, &second[..2]);
    let helm = fake.handle().unwrap();
    let (rendered, result) = build(
        "web",
        HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()).exclude::<Secret>("credentials").omit_tests(),
    );
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::NotDeterministic);
    assert_eq!(
        result.unwrap_err(),
        ["app/web: the first render has 3 document(s), the second 2".to_owned(), not_deterministic(1)]
    );
}

type Configure = fn(HelmChart<()>) -> HelmChart<()>;

#[test]
fn a_render_refused_before_the_check_is_rendered_once_and_reported_as_before() {
    let hook = (
        "app/templates/migrate.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: migrate\n  annotations:\n    helm.sh/hook: pre-upgrade\n",
    );
    // Each first render is refused; the second would differ.
    let cases: Vec<(&str, String, Configure, ErrorKind)> = vec![
        ("a refused hook", emit(&[SETTINGS, hook]), |c| c, ErrorKind::RefusedObjects),
        (
            "an exclusion that matches nothing",
            emit(&[SETTINGS]),
            |c| c.exclude::<Secret>("missing"),
            ErrorKind::Exclusion,
        ),
        ("an unreadable output", "printf 'a: [\\n'".to_owned(), |c| c, ErrorKind::InvalidOutput),
        (
            "a dropped object",
            format!("{}echo 'level=INFO msg=\"skipping unknown hooks\" hookTypes=bogus' >&2", emit(&[SETTINGS])),
            |c| c,
            ErrorKind::UnknownHookEvent,
        ),
    ];
    let chart = chart_dir();
    for (case, first, configure, kind) in cases {
        let mut outcomes = Vec::new();
        for skip in [false, true] {
            let fake = fake_twice(&first, &emit(&[CREDENTIALS]));
            let helm = fake.handle().unwrap();
            let mut helm_chart = configure(HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
            if skip {
                helm_chart = helm_chart.skip_determinism_check("compared with the check on");
            }
            let (rendered, result) = build("web", helm_chart);
            let error = rendered.error().unwrap();
            assert_eq!(error.kind(), kind, "{case}");
            assert_eq!(fake.log("tz"), "UTC\n", "{case}: Helm ran again");
            outcomes.push((error.to_string(), result.unwrap_err()));
        }
        assert_eq!(outcomes[0], outcomes[1], "{case}: the check changed the refusal");
    }

    // The import comes after the check, since an object it adds is never
    // removed: a kind not registered is refused by the import when the
    // chart renders the same twice; when it does not, the check reports.
    let widget = emit(&[("app/templates/w.yaml", "apiVersion: example.com/v1\nkind: Widget\nmetadata:\n  name: w\n")]);
    for (second, kind) in
        [(widget.clone(), ErrorKind::RefusedObjects), (emit(&[CREDENTIALS]), ErrorKind::NotDeterministic)]
    {
        let fake = fake_twice(&widget, &second);
        let helm = fake.handle().unwrap();
        let (rendered, _) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
        assert_eq!(rendered.error().unwrap().kind(), kind);
        assert_eq!(fake.log("tz"), "UTC\nPacific/Kiritimati\n");
    }
}

#[test]
fn skip_determinism_check_renders_once_and_needs_a_reason() {
    let chart = chart_dir();
    let changed = (SETTINGS.0, "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: settings\ndata:\n  mode: slow\n");
    let fake = twice(&[SETTINGS], &[changed]);
    let helm = fake.handle().unwrap();
    let helm_chart = HelmChart::new(&helm, &chart.0, "prod", ())
        .kinds(kinds())
        .skip_determinism_check("a CA rotated by cert-manager");
    let debug = format!("{helm_chart:?}");
    assert!(debug.contains(r#"skip_determinism_check: Some("a CA rotated by cert-manager")"#), "{debug}");
    let (rendered, result) = build("web", helm_chart);
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert!(result.unwrap().contains("  mode: fast\n"), "the first render is the output");
    assert_eq!(fake.log("tz"), "UTC\n");
    // Without it, the build fails.
    let (rendered, _) = build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()));
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::NotDeterministic);

    // An empty reason, or only spaces, is refused before Helm runs.
    for reason in ["", " ", "\t\n"] {
        let fake = twice(&[SETTINGS], &[SETTINGS]);
        let helm = fake.handle().unwrap();
        let (rendered, result) =
            build("web", HelmChart::new(&helm, &chart.0, "prod", ()).kinds(kinds()).skip_determinism_check(reason));
        let error = rendered.error().unwrap();
        assert_eq!((error.stage(), error.kind()), (Stage::Setup, ErrorKind::InvalidArgument), "{reason:?}");
        assert_eq!(
            result.unwrap_err(),
            [
                "app/web: setup: the reason given to skip_determinism_check is empty; say why the chart may render differently"
            ]
        );
        assert_eq!(fake.log("tz"), "", "{reason:?}: Helm ran");
    }
}

/// Builds as `build` does, and also returns the `Debug` of the problems.
fn build_debug(id: &str, helm_chart: HelmChart<serde_json::Value>) -> (Rendered, Result<String, Vec<String>>, String) {
    let mut chart = Chart::new("app");
    let rendered = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        chart.construct(id, helm_chart)
    };
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    match app.synthesize() {
        Err(cdk8s_core::Error::Invalid(problems)) => {
            let debug = format!("{problems:?} {problems:#?}");
            (rendered, Err(problems.iter().map(ToString::to_string).collect()), debug)
        }
        other => panic!("expected problems, got {other:?}"),
    }
}

#[test]
fn nothing_of_the_second_render_is_ever_shown() {
    // The markers: in the values, in both renders' values (which differ),
    // and only in the second render: a generated key, a value, the name of
    // an object, a whole extra document, a broken stream, and its stderr.
    let first = (
        SETTINGS.0,
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: settings\ndata:\n  token: MANIFEST-MARKER-1\n",
    );
    let key = (
        SETTINGS.0,
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: settings\ndata:\n  token: MANIFEST-MARKER-2\n  \
         MANIFEST-MARKER-key: MANIFEST-MARKER\n",
    );
    let name = (SETTINGS.0, "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: MANIFEST-MARKER\ndata: {}\n");
    let extra =
        ("app/templates/MANIFEST-MARKER.yaml", "apiVersion: v1\nkind: Secret\nmetadata:\n  name: MANIFEST-MARKER\n");
    let stderr = "echo 'level=WARN msg=\"STDERR-MARKER\"' >&2; echo STDERR-MARKER >> {log}/second";
    let seconds = [
        ("a generated key and values", format!("{}{stderr}", emit_logged(&[key]))),
        ("the name of an object", format!("{}{stderr}", emit_logged(&[name]))),
        ("an extra document", format!("{}{stderr}", emit_logged(&[first, extra]))),
        ("a stream that cannot be read", format!("printf 'MANIFEST-MARKER: [\\n' | tee -a {{log}}/second\n{stderr}")),
    ];
    let chart = chart_dir();
    for (case, second) in seconds {
        let fake = fake_twice(&emit(&[first]), &second);
        let helm = fake.handle().unwrap();
        let values = json!({"token": VALUES_MARKER});
        let (rendered, result, problems_debug) =
            build_debug("web", HelmChart::new(&helm, &chart.0, "prod", values).kinds(kinds()));
        assert_eq!(rendered.error().unwrap().kind(), ErrorKind::NotDeterministic, "{case}");
        assert_safe(&rendered, &result);
        for marker in MARKERS {
            assert!(!problems_debug.contains(marker), "{case}: {marker} shown in {problems_debug}");
        }
        // The controls: the fake wrote each marker, and got the values.
        let written = fake.log("second");
        assert!(written.contains(MANIFEST_MARKER) && written.contains(STDERR_MARKER), "{case}: {written}");
        assert!(fake.log("stdin-all").contains(VALUES_MARKER), "{case}");
    }
}

// The real Helm.

fn real_helm() -> Helm {
    let executable = std::env::var("CDK8S_HELM").expect("CDK8S_HELM names the Helm 4.3.3 executable");
    // `helm version` and the canary are processes like any other: under the
    // read lock, so that their fork never holds a fake script open for
    // writing ("Text file busy"). The guard ends with this function.
    let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
    Helm::new(executable, "4.3.3", Cluster::new("1.33.0").api_versions(["monitoring.coreos.com/v1"])).unwrap()
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/charts").join(name)
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_passes_the_canary_and_renders_a_local_chart() {
    let helm = real_helm();
    assert_eq!(helm.version(), "v4.3.3");
    let digest = cdk8s_helm::chart_digest(fixture("minimal")).unwrap();
    let minimal = || {
        HelmChart::new(&helm, fixture("minimal"), "prod", json!({"greeting": "hi", "replicas": 3}))
            .kinds(kinds())
            .expect_version("0.1.0")
            .expect_digest(&digest)
    };
    // `newYear` formats a fixed instant in the render's time zone, with its
    // offset from UTC and not its abbreviation, to show that renders run in
    // UTC, and that the second runs at another offset: stable, but the determinism check, which
    // renders again in UTC+14, cannot tell it from a date that changes. A
    // false positive by construction, documented.
    let (rendered, result) = build("web", minimal());
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::NotDeterministic);
    assert_eq!(
        result.unwrap_err(),
        [
            "app/web: document 1 (line 3): ConfigMap prod/web-settings: 1 difference(s) in the second render",
            "app/web: render: the chart does not render the same twice (TZ=UTC, then TZ=Pacific/Kiritimati): 1 \
             difference(s) found; nothing is imported. Set the values that remove the randomness or the dates, \
             exclude the objects that vary, or call skip_determinism_check with the reason",
        ]
    );
    let (rendered, result) =
        build("web", minimal().skip_determinism_check("newYear is a fixed instant shown in the render's time zone"));
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(rendered.stderr_lines(), 0);
    let output = result.unwrap();
    for line in ["  name: web-settings\n", "  namespace: prod\n", "  greeting: hi\n", "  newYear: 00:00 +00:00\n"] {
        assert!(output.contains(line), "{line:?} missing from\n{output}");
    }
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_hooks_are_refused_and_drops_fail_the_build() {
    let helm = real_helm();
    let (rendered, result) = build("web", HelmChart::new(&helm, fixture("hooks"), "prod", ()).kinds(kinds()));
    let error = rendered.error().unwrap();
    assert_eq!((error.stage(), error.kind()), (Stage::Render, ErrorKind::UnknownHookEvent));
    assert!(error.to_string().contains("Helm dropped 1 object(s)"), "{error}");
    assert!(result.is_err());

    let (rendered, result) =
        build("web", HelmChart::new(&helm, fixture("hooks"), "prod", json!({"unknownHook": false})).kinds(kinds()));
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::RefusedObjects);
    assert!(rendered.objects().is_empty(), "no partial import");
    let problems = result.unwrap_err();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(
        problems[0]
            .contains("from hooks/templates/install.yaml): ConfigMap prod/web-install is a Helm hook (pre-install)"),
        "{problems:?}"
    );

    // On disk: the synthesis fails and writes nothing.
    let out = TempDir::new();
    let mut chart = Chart::new("app");
    chart.construct(
        "web",
        HelmChart::new(&helm, fixture("hooks"), "prod", json!({"unknownHook": false})).kinds(kinds()),
    );
    let mut app = App::new().outdir(out.0.join("dist"));
    app.add(chart);
    assert!(matches!(app.synth(), Err(cdk8s_core::Error::Invalid(_))));
    assert!(!out.0.join("dist").exists());
}

// The determinism check with the real Helm: `random` draws a password and a
// key on every render, `local-time` prints the current time in the render's
// time zone. The exact problems show that nothing drawn is shown.

const RANDOM_PROBLEMS: [&str; 2] = [
    "app/web: document 1 (line 3): Secret web-password: 1 difference(s) in the second render",
    "app/web: document 3 (line 21): ConfigMap web-tokens: 2 difference(s) in the second render",
];

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_random_values_fail_the_determinism_check() {
    let helm = real_helm();
    let (rendered, result) = build("web", HelmChart::new(&helm, fixture("random"), "prod", ()).kinds(kinds()));
    let error = rendered.error().unwrap();
    assert_eq!((error.stage(), error.kind()), (Stage::Render, ErrorKind::NotDeterministic));
    assert!(rendered.objects().is_empty(), "no partial import");
    let mut expected: Vec<String> = RANDOM_PROBLEMS.iter().map(|p| (*p).to_owned()).collect();
    expected.push(not_deterministic(2));
    assert_eq!(result.unwrap_err(), expected);
    assert_eq!(rendered.stderr_lines(), 0);
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_random_values_pass_with_the_opt_out_or_excluded() {
    let helm = real_helm();
    // Turned off: the first render is imported, the stable object included.
    let (rendered, result) = build(
        "web",
        HelmChart::new(&helm, fixture("random"), "prod", ())
            .kinds(kinds())
            .skip_determinism_check("the fixture draws its password and a key at random"),
    );
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(rendered.objects().len(), 3);
    assert!(result.unwrap().contains("  mode: fast\n"));

    // Or the objects that vary are excluded: the check still runs, on the
    // stable object.
    let (rendered, result) = build(
        "web",
        HelmChart::new(&helm, fixture("random"), "prod", ())
            .kinds(kinds())
            .exclude::<Secret>("web-password")
            .exclude::<ConfigMap>("web-tokens"),
    );
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert_eq!(rendered.objects().len(), 1);
    assert_eq!(rendered.omitted().len(), 2);
    assert!(rendered.objects().get::<ConfigMap>("web-settings").is_ok());
    assert!(result.unwrap().contains("  mode: fast\n"));

    // Excluding one of the two is not enough.
    let (rendered, result) = build(
        "web",
        HelmChart::new(&helm, fixture("random"), "prod", ()).kinds(kinds()).exclude::<Secret>("web-password"),
    );
    assert_eq!(rendered.error().unwrap().kind(), ErrorKind::NotDeterministic);
    assert_eq!(result.unwrap_err(), [RANDOM_PROBLEMS[1].to_owned(), not_deterministic(1)]);
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_the_local_time_fails_the_determinism_check() {
    let helm = real_helm();
    let (rendered, result) = build("web", HelmChart::new(&helm, fixture("local-time"), "prod", ()).kinds(kinds()));
    let error = rendered.error().unwrap();
    assert_eq!((error.stage(), error.kind()), (Stage::Render, ErrorKind::NotDeterministic));
    assert_eq!(
        result.unwrap_err(),
        [
            "app/web: document 1 (line 3): ConfigMap web-stamp: 1 difference(s) in the second render".to_owned(),
            not_deterministic(1),
        ]
    );
    let (rendered, result) = build(
        "web",
        HelmChart::new(&helm, fixture("local-time"), "prod", ())
            .kinds(kinds())
            .skip_determinism_check("the fixture prints the time of the render"),
    );
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    assert!(result.unwrap().contains("  renderedAt: "));
}

// The namespaces of the references to rendered objects: the release
// namespace is only the default of documents that set none.

cdk8s_core::untyped_resource!(pub ClusterRole, "rbac.authorization.k8s.io/v1", "ClusterRole", cluster);

const MOVED: &str = "namespace changed after a reference gave it out: set the namespace in the object before \
                     adding it, and the chart's namespace before adding objects";

/// Builds `helm_chart` as the construct `web` of a chart `app` whose own
/// namespace, `shop`, is not the release namespace.
fn build_in_shop<V: serde::Serialize>(helm_chart: HelmChart<V>) -> (Chart, Rendered) {
    let mut chart = Chart::new("app").namespace("shop");
    let rendered = {
        let _guard = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
        chart.construct("web", helm_chart)
    };
    (chart, rendered)
}

fn synthesize(chart: Chart) -> Result<String, Vec<String>> {
    let mut app = App::new().layout(Layout::SingleFile);
    app.add(chart);
    match app.synthesize() {
        Ok(manifests) => Ok(manifests.into_iter().map(|m| m.contents).collect()),
        Err(cdk8s_core::Error::Invalid(problems)) => Err(problems.iter().map(ToString::to_string).collect()),
        Err(other) => panic!("{other}"),
    }
}

/// The namespace of each object of the output, by name.
fn written_namespaces(output: &str) -> Vec<(String, Option<String>)> {
    let manifests = cdk8s_core::Manifests::parse(output).unwrap();
    manifests.iter().map(|d| (d.name().unwrap().to_owned(), d.namespace().map(str::to_owned))).collect()
}

/// For a render of `<release>-release` (in the release namespace),
/// `<release>-fixed` (in `fixed`), `<release>-default` (none) and the
/// ClusterRole `<release>-reader`, in a chart whose namespace is changed
/// after the render: each reference gives the namespace its object has in
/// the output, which only the default takes from the release.
fn assert_rendered_namespaces(chart: Chart, rendered: &Rendered, release: &str, fixed: &str) {
    assert!(rendered.error().is_none(), "{:?}", rendered.error());
    let objects = rendered.objects();
    let expected = [
        (format!("{release}-release"), Some("rel")),
        (format!("{release}-fixed"), Some(fixed)),
        (format!("{release}-default"), Some("rel")),
    ];
    for (name, namespace) in &expected {
        assert_eq!(objects.get::<ConfigMap>(name).unwrap().namespace(), *namespace, "{name}");
        let namespace = namespace.unwrap();
        assert_eq!(objects.get_in::<ConfigMap>(namespace, name).unwrap().namespace(), Some(namespace), "{name}");
    }
    let reader = format!("{release}-reader");
    assert_eq!(objects.get::<ClusterRole>(&reader).unwrap().namespace(), None);

    // The chart's namespace, changed after the render, moves no Helm object
    // and no reference: all of them were read, and synthesis accepts them.
    let output = synthesize(chart.namespace("moved")).unwrap();
    let mut written = written_namespaces(&output);
    written.sort();
    let mut expected: Vec<(String, Option<String>)> =
        expected.into_iter().map(|(name, namespace)| (name, namespace.map(str::to_owned))).collect();
    expected.push((reader, None));
    expected.sort();
    assert_eq!(written, expected);
}

#[test]
fn a_rendered_object_s_reference_gives_its_namespace_in_the_output() {
    let docs = [
        (
            "app/templates/release.yaml",
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: web-release\n  namespace: rel\n",
        ),
        (
            "app/templates/fixed.yaml",
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: web-fixed\n  namespace: other\n",
        ),
        ("app/templates/default.yaml", "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: web-default\n"),
        (
            "app/templates/cluster.yaml",
            "apiVersion: rbac.authorization.k8s.io/v1\nkind: ClusterRole\nmetadata:\n  name: web-reader\n",
        ),
    ];
    let fake = fake(&format!("cat > /dev/null\n{}", emit(&docs)));
    let helm = fake.handle().unwrap();
    let dir = chart_dir();
    let (chart, rendered) =
        build_in_shop(HelmChart::new(&helm, &dir.0, "rel", ()).kinds(kinds().with::<ClusterRole>()));
    assert_rendered_namespaces(chart, &rendered, "web", "other");
}

#[test]
fn a_read_rendered_object_cannot_be_moved() {
    let docs = [("app/templates/default.yaml", "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: web-default\n")];
    let fake = fake(&format!("cat > /dev/null\n{}", emit(&docs)));
    let helm = fake.handle().unwrap();
    let dir = chart_dir();
    let moved = |read: bool| {
        let (mut chart, rendered) = build_in_shop(HelmChart::new(&helm, &dir.0, "rel", ()).kinds(kinds()));
        let default = rendered.objects().get::<ConfigMap>("web-default").unwrap();
        if read {
            assert_eq!(rendered.objects().refs::<ConfigMap>()[0].namespace(), Some("rel"));
        }
        chart.patch(&default, |object| object.json_mut()["metadata"]["namespace"] = "x".into());
        (synthesize(chart), default.path().to_owned())
    };
    // Control: not read, the patch moves it, as before.
    let (output, _) = moved(false);
    assert_eq!(written_namespaces(&output.unwrap()), [("web-default".to_owned(), Some("x".to_owned()))]);
    // Read through another reference: synthesis fails.
    let (result, path) = moved(true);
    assert_eq!(result, Err(vec![format!("{path}: {MOVED}")]));
}

#[test]
fn an_empty_invalid_or_non_string_namespace_refuses_the_whole_render() {
    for (namespace, why) in [
        ("\"\"", " has an invalid namespace: it must not be empty: leave it out to use the chart's namespace"),
        ("Prod", " has an invalid namespace: it must be a DNS label (RFC 1123): [a-z0-9-], 63 at most"),
        ("42", ": metadata.namespace is not a string"),
        ("null", ": metadata.namespace is not a string"),
    ] {
        let bad = format!("apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: web-bad\n  namespace: {namespace}\n");
        let docs = [
            ("app/templates/default.yaml", "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: web-default\n"),
            ("app/templates/bad.yaml", bad.as_str()),
        ];
        let fake = fake(&format!("cat > /dev/null\n{}", emit(&docs)));
        let helm = fake.handle().unwrap();
        let dir = chart_dir();
        let (chart, rendered) = build_in_shop(HelmChart::new(&helm, &dir.0, "rel", ()).kinds(kinds()));
        let error = rendered.error().unwrap_or_else(|| panic!("namespace {namespace}: no error"));
        assert_eq!((error.stage(), error.kind()), (Stage::Import, ErrorKind::RefusedObjects), "{namespace}");
        assert!(rendered.objects().is_empty(), "namespace {namespace}: no partial import, no reference");
        assert_eq!(
            synthesize(chart),
            Err(vec![
                format!("app/web: document 2 (line 9): ConfigMap web-bad{why}"),
                "app/web: import: Helm's output cannot be imported as a whole; nothing is imported".to_owned(),
            ]),
            "namespace {namespace}"
        );
    }
}

#[test]
#[ignore = "needs CDK8S_HELM"]
fn real_helm_rendered_references_give_their_namespace_in_the_output() {
    let helm = real_helm();
    let (chart, rendered) =
        build_in_shop(HelmChart::new(&helm, fixture("namespaces"), "rel", ()).kinds(kinds().with::<ClusterRole>()));
    assert_rendered_namespaces(chart, &rendered, "web", "kube-system");
}
