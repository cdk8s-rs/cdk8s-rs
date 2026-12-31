//! Where each rendered document comes from: a chart's `crds/` directory or
//! its `templates/`.
//!
//! Helm 4.3.3 writes every manifest after a `---` line and a
//! `# Source: <chart>/<path>` line, where `<path>` is `crds/…` or
//! `templates/…`, and a subchart's is `charts/<subchart>/…`, at any depth:
//!
//! ```text
//! ---
//! # Source: app/charts/sub/crds/widgets.yaml
//! ```
//!
//! A document's origin is the last such marker before it; a marker counts
//! only at the start of a line, right after a `---` line. A document with no
//! marker, or a marker of another shape, has an unknown origin: an error,
//! never a guess.
//!
//! **Why a template cannot forge it [measured, Helm 4.3.3].** A template,
//! with text from the values, can write `# Source: app/crds/x.yaml`. But
//! Helm splits each template's output at every `---` line
//! (`SplitManifests`) and writes each piece after `---` and *its own*
//! marker, the template's real file name, an internal key. A forged line
//! therefore never comes right after `---`: it is the second comment of the
//! piece, and this rule ignores it. Measured with an injected `---`, CRLF
//! line ends, spaces after `---`, and an injection at the very start of a
//! template: each forged document is attributed to its template. `crds/`
//! files are written as they are, but they are the chart's own code. The
//! canary checks all of this on the binary in use, subcharts and a forged
//! marker included.

use cdk8s_core::Manifests;

/// Where a rendered document comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Origin {
    /// A `crds/` directory, of the chart or of a subchart: written as is,
    /// not templated.
    Crds,
    /// A `templates/` directory: rendered.
    Templates,
}

const MARKER: &str = "# Source: ";

/// The origin and source path of each document of `manifests`, read from
/// `stdout`; or the number (from 1) of the first document whose origin is
/// unknown.
pub(crate) fn origins(stdout: &str, manifests: &Manifests) -> Result<Vec<(Origin, String)>, usize> {
    let mut markers: Vec<(usize, &str)> = Vec::new();
    let mut previous = "";
    for (index, line) in stdout.lines().enumerate() {
        if previous == "---"
            && let Some(path) = line.strip_prefix(MARKER)
        {
            markers.push((index + 1, path));
        }
        previous = line;
    }
    manifests
        .iter()
        .enumerate()
        .map(|(index, document)| {
            let path = markers.iter().rev().find(|(line, _)| *line < document.line()).map(|(_, path)| *path);
            match path.and_then(classify) {
                Some(origin) => Ok((origin, path.unwrap_or_default().to_owned())),
                None => Err(index + 1),
            }
        })
        .collect()
}

/// `<chart>(/charts/<subchart>)*/(crds|templates)/<file…>`.
fn classify(path: &str) -> Option<Origin> {
    let segments: Vec<&str> = path.split('/').collect();
    if segments.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return None;
    }
    let mut i = 1;
    while segments.get(i) == Some(&"charts") && segments.len() > i + 2 {
        i += 2;
    }
    let origin = match segments.get(i) {
        Some(&"crds") => Origin::Crds,
        Some(&"templates") => Origin::Templates,
        _ => return None,
    };
    (segments.len() > i + 1).then_some(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(stdout: &str) -> Result<Vec<(Origin, String)>, usize> {
        origins(stdout, &Manifests::parse(stdout).unwrap())
    }

    #[test]
    fn helm_4_3_3_markers_give_the_origin() {
        // As Helm 4.3.3 writes it (`l3b2/README.md` of the research).
        let stdout = "---\n# Source: probe/crds/as.yaml\napiVersion: v1\nkind: A\n---\nkind: B\n\
                      ---\n# Source: probe/charts/sub/crds/subs.yaml\nkind: C\n\
                      ---\n# Source: probe/templates/plain.yaml\nkind: D\n\
                      ---\n# Source: probe/charts/sub/charts/deep/templates/x/y.yaml\nkind: E\n";
        assert_eq!(
            of(stdout).unwrap(),
            [
                (Origin::Crds, "probe/crds/as.yaml".to_owned()),
                // A second document of the same crds/ file.
                (Origin::Crds, "probe/crds/as.yaml".to_owned()),
                (Origin::Crds, "probe/charts/sub/crds/subs.yaml".to_owned()),
                (Origin::Templates, "probe/templates/plain.yaml".to_owned()),
                (Origin::Templates, "probe/charts/sub/charts/deep/templates/x/y.yaml".to_owned()),
            ]
        );
    }

    #[test]
    fn an_unknown_origin_is_an_error() {
        // No marker at all.
        assert_eq!(of("kind: A\n"), Err(1));
        // A marker not after `---`, or indented: not a marker.
        assert_eq!(of("# Source: probe/templates/a.yaml\nkind: A\n"), Err(1));
        assert_eq!(of("---\n  # Source: probe/templates/a.yaml\nkind: A\n"), Err(1));
        // Other shapes.
        for path in [
            "probe/files/a.yaml",
            "probe/templates",
            "probe/charts/sub/a.yaml",
            "probe/charts/crds/a.yaml",
            "probe//templates/a.yaml",
            "probe/../crds/a.yaml",
            "templates/a.yaml",
            "",
        ] {
            assert_eq!(of(&format!("---\n# Source: {path}\nkind: A\n")), Err(1), "{path}");
        }
        // The second document has no marker of its own, and the first is unknown.
        assert_eq!(of("---\n# Source: probe/other/a.yaml\nkind: A\n---\nkind: B\n"), Err(1));
    }
}
