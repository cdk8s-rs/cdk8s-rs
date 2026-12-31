//! Helm charts in cdk8s-rs: a vendored chart is rendered by the Helm 4
//! binary and imported as typed objects of a chart.
//!
//! ```no_run
//! use cdk8s_core::{App, Chart, Kinds};
//! use cdk8s_helm::{Cluster, Helm, HelmChart};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Checks the version and runs the canary: fails here, not later.
//! let helm = Helm::new("/usr/local/bin/helm", "4.3.3", Cluster::new("1.33.0"))?;
//!
//! let mut chart = Chart::new("monitoring");
//! # let kinds = Kinds::new();
//! chart.construct("metrics", HelmChart::new(&helm, "vendor/metrics-server", "kube-system", ()).kinds(kinds));
//!
//! let mut app = App::new();
//! app.add(chart);
//! app.synth()?;
//! # Ok(()) }
//! ```
//!
//! # Sensitive data
//!
//! Values, rendered manifests and Helm's stderr may hold secrets. Helm's
//! stderr can quote values, on failure and on success. So:
//! - every `Display` and `Debug` of this crate, and every problem it
//!   reports, is assembled from a closed list of facts (stages, error kinds,
//!   exit codes, versions, paths, object identities, counts), never from
//!   Helm's output, a manifest or the values;
//! - Helm's stderr is reachable only through [`SensitiveDiagnostics`],
//!   whose accessors end in `_sensitive`;
//! - values go to Helm on stdin, never to disk, the environment or the
//!   command line.
//!
//! Out of reach, by nature:
//! - the `Debug` of the imported objects belongs to their types: a
//!   k8s-openapi `Secret` prints its data;
//! - the written manifests are the product: a Secret a chart renders is in
//!   the output directory, as with `helm template > file`;
//! - buffers are not zeroized after use.
//!
//! # Diagnostics
//!
//! When `helm template` fails, the message says how it exited and, when it
//! can, what Helm reported, without quoting Helm: cdk8s-helm recognises the
//! forms Helm 4.3.3 writes for values refused by the chart's
//! `values.schema.json`, a template that called `fail` or `required`, failed
//! while it ran, does not parse, or rendered invalid YAML, and keeps only
//! facts it checked against the chart:
//!
//! ```text
//! render: `helm template` failed (exit code 1): the values do not match the
//! schema of the chart cache at /config/maxMemory; Helm's messages are not
//! shown, since they may contain values
//! ```
//!
//! [`Error::render_failure`] gives the same facts as data
//! ([`RenderFailure`]). Helm's own messages stay behind
//! [`SensitiveDiagnostics`].
//!
//! # Hooks and CRDs
//!
//! - [`Hooks`]: `Reject` (the default) refuses every hook, `Omit` has Helm
//!   leave them out, and `KeepInstallUpgrade` keeps install and upgrade
//!   hooks as ordinary objects, without their hook annotations. Nothing
//!   reproduces Helm's hook lifecycle.
//!   [`omit_tests`](HelmChart::omit_tests) leaves out pure test hooks.
//! - [`Crds`]: `Include` (the default), `Omit` or `Only` the objects of the
//!   chart's `crds/` directories. Only the origin counts: a CRD in
//!   `templates/` is an ordinary object.
//!
//! # Exclusions
//!
//! [`HelmChart::exclude`] and [`HelmChart::exclude_in`] leave out one
//! rendered object each, named by its exact identity (group, kind,
//! namespace, name). Each must match exactly one document of Helm's output.
//! An exclusion prevails over the hook and CRD policies, never over an
//! anomaly of the render. The excluded document is never imported, and is
//! listed in [`Rendered::omitted`].
//!
//! A build adds every object or none: any refused document, any document
//! that cannot be imported, any exclusion that matches no document or
//! several, fails it, and the chart is left as it was.
//!
//! # Determinism
//!
//! The same code and the same chart must give the same manifests. A chart
//! that draws a password or a key (`randAlphaNum`, `genCA`…), or prints the
//! current date, would change them on every synthesis, silently. So, by
//! default, each build renders the chart twice, on the same private copy,
//! with the same arguments, values and limits: first with `TZ=UTC`, the
//! render whose output is used, then in the time zone Pacific/Kiritimati
//! (UTC+14), so that a date formatted in the local time zone differs even
//! within the same second. For that render, `TZ` is the path of a file
//! cdk8s-helm writes in Helm's private directory, a fixed UTC+14: it does not
//! depend on the time zone files of the system, without which Helm would
//! silently use UTC.
//!
//! The second render runs only for a first render that would be imported.
//! When the first is refused (its stderr, its output, an exclusion, a
//! policy), Helm runs once, and the error is the one it would be without the
//! check. The import comes after the check, since an object it adds is never
//! removed: a chart that varies is reported as such even if the import would
//! refuse one of its objects.
//!
//! Outputs equal byte for byte pass at once. Otherwise the second is read as
//! Kubernetes reads it, and the build fails with
//! [`ErrorKind::NotDeterministic`], importing nothing, when:
//! - the second render cannot be read;
//! - the number of documents differs;
//! - at the place of a document the first render keeps, the second has
//!   another object, or the same objects come in another order;
//! - such a document has other contents.
//!
//! Comments, quoting, flow style and key order are not differences.
//! Documents the first render leaves out ([`HelmChart::exclude`],
//! [`HelmChart::omit_tests`], [`Crds::Only`]) are counted, never compared:
//! excluding an object that varies, and that you replace, is enough.
//!
//! The problems give counts: of problems in the second render, of
//! documents, and, for a document of the first render, its place, its line,
//! its identity, and how many places differ. Nothing of the second render,
//! which is never imported, is shown: no key, path, name, value, or hash of
//! a value. A failure of the second Helm run (an exit code, the timeout, the
//! output cap) is the error of any failed run ([`ErrorKind::Failed`],
//! [`ErrorKind::Timeout`]…), never a difference.
//!
//! **This detects a render that varies; it does not prove that a render
//! never will.** Two equal renders show that the chart did not vary between
//! them, nothing more. Not detected:
//! - a time to the second (`now | unixEpoch`, or a date with seconds in a
//!   fixed zone, as `dateInZone`): only when the two renders fall in
//!   different seconds, which the longer a render takes, the likelier;
//! - a date to the day or the year, except across a boundary;
//! - a branch on `lookup`, which `helm template` always leaves empty;
//! - a random draw that comes out the same twice.
//!
//! Two limits depend on the machine:
//! - **on Windows**, Helm takes the local time zone from the system and
//!   ignores `TZ`: both renders are in the machine's zone, not in UTC then
//!   UTC+14. The check still compares two renders, but a date in local time
//!   is only found when it changes between them, and the output can depend
//!   on the machine's zone;
//! - **a zone a template names**, as `dateInZone` with `Europe/Paris`, is
//!   still looked up in the system's time zone files. Without them, Helm
//!   silently uses UTC, in both renders: the check finds nothing, and the
//!   output differs from that of a machine that has them.
//!
//! The other way round, a **fixed** instant formatted in the render's time
//! zone (`date "15:04 MST"` of a constant date) is stable, since renders use
//! UTC, but differs in UTC+14: a false positive.
//!
//! Prefer the values that remove the randomness: a password, a certificate
//! or a date given to the chart. Otherwise
//! [`HelmChart::skip_determinism_check`] turns the check off for one chart,
//! with a reason. The reason is required, for review: an empty one, or only
//! spaces, fails the build before Helm runs ([`ErrorKind::InvalidArgument`]).
//! `Debug` shows it; the output never does.
//!
//! The check costs one more `helm template` per chart.
//!
//! The repository's `docs/ARCHITECTURE.md` describes the design. This
//! version renders local chart directories; `.tgz` charts come next.

#![warn(missing_docs)]

mod chart;
mod determinism;
mod diagnose;
mod drops;
mod error;
mod exclude;
mod glob;
mod handle;
mod helmignore;
mod origin;
mod policy;
mod precheck;
mod process;
mod tree;

pub use chart::{HelmChart, Rendered};
pub use diagnose::{RenderFailure, SchemaViolations, TemplateLocation};
pub use error::{Error, ErrorKind, SensitiveDiagnostics, Stage};
pub use handle::{Cluster, Helm, HelmBuilder};
pub use policy::{Crds, Hooks, OmitReason, Omitted, Origin};

/// The digest of a chart directory, `cdk8s-helm-tree-v1:<sha256>`, for
/// [`HelmChart::expect_digest`]. It covers every file's path and bytes;
/// modes and dates are left out.
///
/// # Errors
///
/// The chart cannot be read, or holds a link or a special file.
pub fn chart_digest(chart: impl AsRef<std::path::Path>) -> Result<String, Error> {
    Ok(tree::Tree::read(chart.as_ref())?.digest())
}
