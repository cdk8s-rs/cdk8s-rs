//! Static checks of the chart, before Helm runs. They catch, early and with
//! a file and a line, what would fail the build after the render anyway;
//! they are not the authority: every check of the rendered output still
//! runs.
//!
//! They look only at the files Helm loads ([`helmignore`](crate::helmignore)),
//! in the chart and in its subcharts that are directories (`charts/<name>/`,
//! not starting with `_` or `.`). A `.tgz` subchart is not opened: only the
//! checks of the output cover it.
//!
//! - **`Chart.yaml`.** The top chart must not be a library chart (Helm
//!   refuses to render one), and each dependency it declares must be in
//!   `charts/` (Helm checks them all, whatever their condition).
//! - **Literal hook events.** In `templates/` and `values.yaml`, a
//!   `helm.sh/hook` written as a literal must name only known events: Helm
//!   would drop the object. A value with `{{` is computed and left to the
//!   checks of the output, as are block and flow values, anchors and
//!   aliases. A literal in a branch that is never rendered is reported too:
//!   the chart is wrong anyway.
//! - **`crds/`** (unless CRDs are omitted). Helm writes these files as they
//!   are, whatever they hold. Each must be valid YAML, without `{{` (not
//!   templated), made of apiextensions.k8s.io/v1 CustomResourceDefinitions
//!   without a `helm.sh/hook` annotation.
//!
//! Messages give chart paths, lines and the chart's own text (a literal
//! event): the chart's files are vendored code, not values.
//!
//! **Conservative by design.**
//! - A directory subchart is scanned even when its dependency is disabled
//!   by a condition. The values decide that at render time, and a literal
//!   unknown event in it is a broken chart anyway, so the check fails
//!   closed.
//! - Events are lowercased as ASCII, where Helm lowercases Unicode. A value
//!   that Helm would read as a known event only through a non-ASCII letter
//!   (the Kelvin sign `K` in `pre-rollbacK`) is reported here as unknown:
//!   it is refused wrongly, never accepted wrongly.

use std::collections::BTreeSet;

use cdk8s_core::Manifests;

use crate::helmignore::Rules;
use crate::policy::{Crds, HOOK, has_hook, known_event};
use crate::tree::Tree;

/// The problems found, each with its path and line.
pub(crate) fn check(tree: &Tree, crds: Crds) -> Vec<String> {
    let mut problems = Vec::new();
    let rules = match Rules::parse(tree.file(".helmignore").map(|b| String::from_utf8_lossy(b).into_owned()).as_deref())
    {
        Ok(rules) => rules,
        Err(why) => return vec![why],
    };
    // The files Helm loads.
    let files: Vec<(&str, &[u8])> = tree
        .entries()
        .filter_map(|(path, bytes)| bytes.filter(|_| !rules.hides(path, false)).map(|b| (path, b)))
        .collect();
    let charts = charts(&files);
    check_top_chart(&files, &charts, &mut problems);
    for prefix in &charts {
        for (path, bytes) in &files {
            let Some(inner) = path.strip_prefix(prefix.as_str()) else { continue };
            if in_subchart(inner) {
                continue;
            }
            let text = String::from_utf8_lossy(bytes);
            if inner.starts_with("templates/") || inner == "values.yaml" {
                scan_hooks(path, &text, &mut problems);
            }
            if crds != Crds::Omit && inner.starts_with("crds/") && is_manifest(inner) {
                check_crd_file(path, &text, &mut problems);
            }
        }
    }
    problems
}

/// Whether a path relative to a chart lies in one of its subcharts.
fn in_subchart(inner: &str) -> bool {
    inner.starts_with("charts/")
}

/// The prefixes of the chart (`""`) and of its directory subcharts
/// (`charts/a/`, `charts/a/charts/b/`…), each with a `Chart.yaml`.
fn charts(files: &[(&str, &[u8])]) -> Vec<String> {
    let mut prefixes = vec![String::new()];
    let mut i = 0;
    while i < prefixes.len() {
        let base = format!("{}charts/", prefixes[i]);
        let names: BTreeSet<&str> = files
            .iter()
            .filter_map(|(p, _)| p.strip_prefix(base.as_str()))
            .filter_map(|rest| rest.split_once('/').map(|(name, _)| name))
            .filter(|name| !name.starts_with(['_', '.']))
            .collect();
        for name in names {
            let prefix = format!("{base}{name}/");
            if files.iter().any(|(p, _)| *p == format!("{prefix}Chart.yaml")) {
                prefixes.push(prefix);
            }
        }
        i += 1;
    }
    prefixes
}

fn is_manifest(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".yaml") || lower.ends_with(".yml") || lower.ends_with(".json")
}

fn yaml_value(files: &[(&str, &[u8])], path: &str) -> Option<serde_json::Value> {
    let bytes = files.iter().find(|(p, _)| *p == path)?.1;
    let manifests = Manifests::parse(&String::from_utf8_lossy(bytes)).ok()?;
    manifests.iter().next().map(|d| d.body_sensitive().clone())
}

fn check_top_chart(files: &[(&str, &[u8])], charts: &[String], problems: &mut Vec<String>) {
    let Some(chart) = yaml_value(files, "Chart.yaml") else { return };
    if chart.get("type").and_then(serde_json::Value::as_str) == Some("library") {
        problems.push("Chart.yaml: a library chart cannot be rendered".to_owned());
    }
    let Some(dependencies) = chart.get("dependencies").and_then(serde_json::Value::as_array) else { return };
    let present: BTreeSet<String> = charts
        .iter()
        .filter(|p| p.matches("charts/").count() == 1)
        .filter_map(|p| yaml_value(files, &format!("{p}Chart.yaml")))
        .filter_map(|c| c.get("name").and_then(serde_json::Value::as_str).map(str::to_owned))
        .collect();
    // A `.tgz` subchart is not opened: its name is unknown here.
    let archives =
        files.iter().any(|(p, _)| p.starts_with("charts/") && p.ends_with(".tgz") && p.matches('/').count() == 1);
    for dependency in dependencies {
        let Some(name) = dependency.get("name").and_then(serde_json::Value::as_str) else { continue };
        if !present.contains(name) && !archives {
            problems.push(format!(
                "Chart.yaml: the dependency {name:?} is not in charts/; vendor it (charts are local only)"
            ));
        }
    }
}

/// Every literal `helm.sh/hook: <events>` with an unknown event.
fn scan_hooks(path: &str, text: &str, problems: &mut Vec<String>) {
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') || trimmed.starts_with("{{/*") || trimmed.starts_with("{{- /*") {
            continue;
        }
        let mut rest = line;
        while let Some(at) = rest.find(HOOK) {
            let before = &rest[..at];
            let after = &rest[at + HOOK.len()..];
            rest = after;
            // `helm.sh/hook`, quoted or not, then `:`; not `helm.sh/hook-weight`.
            let after = after.strip_prefix(['"', '\'']).unwrap_or(after);
            let Some(value) = after.trim_start().strip_prefix(':') else { continue };
            let in_flow = before.contains('{') && !before.contains("{{");
            let Some(value) = literal(value, in_flow) else { continue };
            for event in value.split(',') {
                let event = event.trim().to_ascii_lowercase();
                if known_event(&event).is_none() {
                    problems.push(format!(
                        "{path}:{}: helm.sh/hook has the unknown event {event:?}; Helm would drop the object",
                        index + 1
                    ));
                }
            }
        }
    }
}

/// The literal value after `key:`, unquoted; `None` when it is computed,
/// in another line, or not a plain scalar.
fn literal(value: &str, in_flow: bool) -> Option<String> {
    let mut value = value.trim();
    if value.is_empty() || value.contains("{{") || value.starts_with(['&', '*', '|', '>', '[', '{', '!']) {
        return None;
    }
    if let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let inner = &value[1..];
        let end = inner.find(quote)?;
        return Some(inner[..end].to_owned());
    }
    if in_flow {
        value = value.split([',', '}']).next().unwrap_or_default();
    }
    if let Some(comment) = value.find(" #") {
        value = &value[..comment];
    }
    Some(value.trim().to_owned())
}

fn check_crd_file(path: &str, text: &str, problems: &mut Vec<String>) {
    if text.contains("{{") {
        problems.push(format!("{path}: crds/ files are not templated by Helm, but this one holds {{{{"));
        return;
    }
    let manifests = match Manifests::parse(text) {
        Ok(manifests) => manifests,
        Err(found) => {
            problems.extend(found.into_iter().map(|p| format!("{path}: {p}")));
            return;
        }
    };
    for document in manifests.iter() {
        let line = document.line();
        let is_crd = document.api_version() == Some("apiextensions.k8s.io/v1")
            && document.kind() == Some("CustomResourceDefinition");
        if !is_crd {
            problems.push(format!(
                "{path}:{line}: a crds/ file must hold only apiextensions.k8s.io/v1 CustomResourceDefinitions"
            ));
        } else if has_hook(document) {
            problems.push(format!("{path}:{line}: a CRD in crds/ with a helm.sh/hook annotation, which Helm ignores"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals() {
        assert_eq!(literal(" pre-install", false).as_deref(), Some("pre-install"));
        assert_eq!(literal(" \"post-install, pre-upgrade\"", false).as_deref(), Some("post-install, pre-upgrade"));
        assert_eq!(literal(" 'bogus' # x", false).as_deref(), Some("bogus"));
        assert_eq!(literal(" bogus # a comment", false).as_deref(), Some("bogus"));
        assert_eq!(literal(" pre-install, helm.sh/hook-weight: \"1\"}", true).as_deref(), Some("pre-install"));
        assert_eq!(literal(" \"\"", false).as_deref(), Some(""));
        for computed in ["", " {{ .Values.hook }}", " \"{{ .Values.hook }}\"", " *alias", " |", " [a]"] {
            assert_eq!(literal(computed, false), None, "{computed:?}");
        }
    }

    fn scan(text: &str) -> Vec<String> {
        let mut problems = Vec::new();
        scan_hooks("templates/a.yaml", text, &mut problems);
        problems
    }

    #[test]
    fn hook_scan() {
        assert!(scan("metadata:\n  annotations:\n    helm.sh/hook: pre-install,post-upgrade\n").is_empty());
        assert!(scan("    \"helm.sh/hook\": \" Post-Install \"\n").is_empty());
        assert!(scan("    helm.sh/hook-weight: \"bogus\"\n").is_empty());
        assert!(scan("    helm.sh/hook: {{ .Values.hook | default \"x\" }}\n").is_empty());
        assert!(scan("    # helm.sh/hook: bogus\n").is_empty());
        assert!(scan("{{/* helm.sh/hook: bogus */}}\n").is_empty());
        assert_eq!(
            scan("a: 1\n    helm.sh/hook: pre-install,bogus\n"),
            ["templates/a.yaml:2: helm.sh/hook has the unknown event \"bogus\"; Helm would drop the object"]
        );
        assert_eq!(scan("  annotations: {helm.sh/hook: crd-install}\n").len(), 1);
        assert_eq!(scan("    helm.sh/hook: \"\"\n").len(), 1);
    }
}
