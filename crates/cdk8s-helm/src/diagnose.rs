//! A failed `helm template`, classified from Helm's stderr without quoting
//! it.
//!
//! Helm's stderr is untrusted: templates and values choose much of it, and
//! it quotes values. Only its `Error: ` line, whose start Helm composes, is
//! matched against the forms Helm 4.3.3 writes, and only facts that can be
//! checked are kept from it:
//!
//! - a template, only when it names a file of the chart cdk8s-helm copied,
//!   under the chart's own name (`app/templates/x.yaml`);
//! - a line and a column, as numbers;
//! - a JSON pointer into the values, made of the property names the chart's
//!   `values.schema.json` declares along it, any other component (a key the
//!   values chose, an array index) written `[…]`: every character shown
//!   comes from the chart's files or is fixed, never from the values.
//!
//! Anything else, or anything ambiguous (two `Error: ` lines, an unexpected
//! line in a list, a path or pointer that does not check), gives no
//! classification. A classification is an indication of what Helm reported,
//! never a proof of it: a chart can make its stderr say what it wants, so it
//! never decides anything.

use std::fmt;

use cdk8s_core::Manifests;
use serde_json::Value;

use crate::tree::Tree;

/// At most this many places of a schema violation are kept.
const MAX_POINTERS: usize = 5;
/// The longest template path kept, in bytes.
const MAX_TEMPLATE: usize = 200;
/// The longest chart name kept, in bytes (a DNS label).
const MAX_CHART_NAME: usize = 63;
/// The longest property name shown in a pointer, in bytes.
const MAX_PROPERTY: usize = 64;
/// A pointer with more components is not read.
const MAX_COMPONENTS: usize = 16;
/// A pointer longer than this is not read, in bytes.
const MAX_RAW_POINTER: usize = 512;
/// A shown pointer is cut, with `/…`, past this length, in bytes.
const MAX_POINTER: usize = 200;
/// Shown in place of a pointer component that is not a declared property.
const HIDDEN: &str = "[…]";

const SCHEMA_ERROR: &str = "values don't meet the specifications of the schema(s) in the following chart(s):";

/// What `helm template` reported when it failed, as cdk8s-helm could
/// classify it without quoting Helm's text: see
/// [`Error::render_failure`](crate::Error::render_failure).
///
/// It is an indication, never a proof: it is read from Helm's stderr, which
/// the chart's templates partly choose. Its `Display` and `Debug` show only
/// facts checked against the chart (template paths, numbers, the property
/// names of its `values.schema.json`), and are bounded in size.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RenderFailure {
    /// The values do not satisfy the chart's `values.schema.json`.
    ValuesSchema(SchemaViolations),
    /// A template stopped the render with `fail` or `required`. Their
    /// message is not kept: it may quote values.
    Fail(TemplateLocation),
    /// A template failed while it ran: a nil pointer, a missing template, a
    /// function that returned an error…
    Execution(TemplateLocation),
    /// A template does not parse.
    Parse(TemplateLocation),
    /// A template rendered text that is not valid YAML.
    InvalidYaml(TemplateLocation),
}

impl fmt::Display for RenderFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderFailure::ValuesSchema(violations) => write!(f, "{violations}"),
            RenderFailure::Fail(at) => write!(f, "the template {at} stopped the render (`fail` or `required`)"),
            RenderFailure::Execution(at) => write!(f, "the template {at} failed while it ran"),
            RenderFailure::Parse(at) => write!(f, "the template {at} does not parse"),
            RenderFailure::InvalidYaml(at) => write!(f, "the template {at} rendered YAML that does not parse"),
        }
    }
}

/// Where in a template, as Helm reported it and cdk8s-helm checked it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateLocation {
    template: String,
    line: Option<u32>,
    column: Option<u32>,
}

impl TemplateLocation {
    /// The template, as Helm names it: `<chart>/templates/x.yaml`, or
    /// `<chart>/charts/<subchart>/templates/x.yaml`. Always a file of the
    /// chart cdk8s-helm copied, at most 200 bytes of `[A-Za-z0-9._/-]`.
    pub fn template(&self) -> &str {
        &self.template
    }

    /// The line, from 1, when Helm gave it.
    pub fn line(&self) -> Option<u32> {
        self.line
    }

    /// The column, from 1, when Helm gave it.
    pub fn column(&self) -> Option<u32> {
        self.column
    }
}

/// `<template>[:<line>[:<column>]]`.
impl fmt::Display for TemplateLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.template)?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
        }
        if let Some(column) = self.column {
            write!(f, ":{column}")?;
        }
        Ok(())
    }
}

/// The places where the values break the chart's `values.schema.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaViolations {
    chart: String,
    pointers: Vec<String>,
    count: usize,
}

impl SchemaViolations {
    /// The name of the chart whose schema refused the values.
    pub fn chart(&self) -> &str {
        &self.chart
    }

    /// Up to 5 distinct places, as JSON pointers into the values (`""` for
    /// the values as a whole, `/config/maxMemory`…). A component is shown
    /// only if the schema declares it as a property; any other, an array
    /// index included, is `[…]`. A pointer longer than 200 bytes ends with
    /// `/…`. Every character of a pointer comes from the schema or is one of
    /// `/`, `[…]` and `…`.
    pub fn pointers(&self) -> &[String] {
        &self.pointers
    }

    /// How many violations Helm reported, listed or not.
    pub fn count(&self) -> usize {
        self.count
    }
}

impl fmt::Display for SchemaViolations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the values do not match the schema of the chart {} at ", self.chart)?;
        for (i, pointer) in self.pointers.iter().enumerate() {
            let place = if pointer.is_empty() { "the root" } else { pointer };
            write!(f, "{}{place}", if i == 0 { "" } else { ", " })?;
        }
        match self.count - self.pointers.len() {
            0 => Ok(()),
            more => write!(f, " and {more} more"),
        }
    }
}

/// What a classification may rely on: the chart as cdk8s-helm copied it.
pub(crate) struct ChartFacts<'a> {
    /// `name` of `Chart.yaml`, when it is a plain, short name.
    name: Option<String>,
    /// The files of the chart, relative to its root.
    files: Vec<&'a str>,
    /// `values.schema.json`, when it is JSON.
    schema: Option<Value>,
}

impl<'a> ChartFacts<'a> {
    pub(crate) fn of(tree: &'a Tree) -> Self {
        let name = tree
            .file("Chart.yaml")
            .and_then(|bytes| Manifests::parse(&String::from_utf8_lossy(bytes)).ok())
            .and_then(|manifests| {
                let name = manifests.iter().next()?.body_sensitive().get("name")?.as_str()?.to_owned();
                is_plain(&name, MAX_CHART_NAME, false).then_some(name)
            });
        let files = tree.entries().filter(|(_, bytes)| bytes.is_some()).map(|(path, _)| path).collect();
        let schema = tree.file("values.schema.json").and_then(|bytes| serde_json::from_slice(bytes).ok());
        Self { name, files, schema }
    }
}

/// Classifies Helm's stderr of a failed `helm template`, or `None`.
pub(crate) fn classify(stderr: &str, chart: &ChartFacts<'_>) -> Option<RenderFailure> {
    let lines: Vec<&str> = stderr.lines().collect();
    let mut errors = lines.iter().enumerate().filter(|(_, line)| line.starts_with("Error: "));
    let (at, first) = errors.next()?;
    if errors.next().is_some() {
        return None;
    }
    let first = &first["Error: ".len()..];
    let rest = &lines[at + 1..];
    if first == SCHEMA_ERROR {
        return schema_violations(rest, chart).map(RenderFailure::ValuesSchema);
    }
    if let Some(after) = first.strip_prefix("execution error at (") {
        return location(after.split_once("): ")?.0, true, chart).map(RenderFailure::Fail);
    }
    if let Some(after) = first.strip_prefix("parse error at (") {
        return location(after.split_once("): ")?.0, false, chart).map(RenderFailure::Parse);
    }
    if let Some(after) = first.strip_prefix("YAML parse error on ") {
        let template = template(after.split_once(": ")?.0, chart)?;
        return Some(RenderFailure::InvalidYaml(TemplateLocation { template, line: None, column: None }));
    }
    // `<template>:<line>:<column>`, then `  executing "<template>" at <…>`.
    let at = location(first, true, chart)?;
    let executing = rest.first()?.strip_prefix("  executing \"")?;
    (executing.strip_prefix(at.template.as_str())?.starts_with("\" at <")).then_some(RenderFailure::Execution(at))
}

/// `<template>:<line>` or `<template>:<line>:<column>`, checked.
fn location(text: &str, with_column: bool, chart: &ChartFacts<'_>) -> Option<TemplateLocation> {
    let (rest, column) = if with_column {
        let (rest, column) = text.rsplit_once(':')?;
        (rest, Some(number(column)?))
    } else {
        (text, None)
    };
    let (path, line) = rest.rsplit_once(':')?;
    Some(TemplateLocation { template: template(path, chart)?, line: Some(number(line)?), column })
}

/// A line or column: 1 to 9 decimal digits.
fn number(text: &str) -> Option<u32> {
    if is_index(text) { text.parse().ok() } else { None }
}

/// `path` when it is `<chart name>/<a file of the chart>`.
fn template(path: &str, chart: &ChartFacts<'_>) -> Option<String> {
    if !is_plain(path, MAX_TEMPLATE, true) {
        return None;
    }
    let (name, file) = path.split_once('/')?;
    (chart.name.as_deref() == Some(name) && chart.files.contains(&file)).then(|| path.to_owned())
}

/// Non-empty, at most `max` bytes of `[A-Za-z0-9._-]`, and `/` between
/// components when `slashes`: never an empty, `.` or `..` component.
fn is_plain(text: &str, max: usize, slashes: bool) -> bool {
    !text.is_empty()
        && text.len() <= max
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b) || (slashes && b == b'/'))
        && text.split('/').all(|c| !matches!(c, "" | "." | ".."))
}

/// The list after the schema error: `<chart>:`, then `- at '<pointer>': …`
/// lines, then nothing but empty lines.
fn schema_violations(rest: &[&str], chart: &ChartFacts<'_>) -> Option<SchemaViolations> {
    let name = chart.name.as_deref()?;
    let schema = chart.schema.as_ref()?;
    let (header, lines) = rest.split_first()?;
    if header.strip_suffix(':')? != name {
        return None;
    }
    let (mut pointers, mut count, mut ended) = (Vec::new(), 0usize, false);
    for line in lines {
        if line.trim().is_empty() {
            ended = true;
            continue;
        }
        if ended {
            return None;
        }
        let shown = pointer(line.strip_prefix("- at '")?.split_once("': ")?.0, schema)?;
        count += 1;
        if pointers.len() < MAX_POINTERS && !pointers.contains(&shown) {
            pointers.push(shown);
        }
    }
    (count > 0).then(|| SchemaViolations { chart: name.to_owned(), pointers, count })
}

/// A JSON pointer into the values, shown through the schema.
fn pointer(raw: &str, schema: &Value) -> Option<String> {
    if raw.is_empty() {
        return Some(String::new());
    }
    if raw.len() > MAX_RAW_POINTER || raw.contains('\'') {
        return None;
    }
    let components: Vec<&str> = raw.strip_prefix('/')?.split('/').collect();
    if components.len() > MAX_COMPONENTS {
        return None;
    }
    let mut node = Some(schema);
    let mut shown = String::new();
    for component in components {
        let name = unescape(component)?;
        let (part, next) = match node {
            Some(n) if is_plain(&name, MAX_PROPERTY, false) && property(n, &name).is_some() => {
                (name.clone(), property(n, &name))
            }
            // An index is hidden too: a value holding a line break can forge a
            // line of the list, and only the schema's names cannot come from it.
            Some(n) if is_index(&name) && n.get("items").is_some_and(Value::is_object) => {
                (HIDDEN.to_owned(), n.get("items"))
            }
            Some(n) => (HIDDEN.to_owned(), n.get("additionalProperties").filter(|v| v.is_object())),
            None => (HIDDEN.to_owned(), None),
        };
        if shown.len() + 1 + part.len() > MAX_POINTER {
            shown.push_str("/…");
            break;
        }
        shown.push('/');
        shown.push_str(&part);
        node = next;
    }
    Some(shown)
}

fn property<'s>(node: &'s Value, name: &str) -> Option<&'s Value> {
    node.get("properties")?.as_object()?.get(name)
}

fn is_index(text: &str) -> bool {
    !text.is_empty() && text.len() <= 9 && text.bytes().all(|b| b.is_ascii_digit())
}

/// A JSON pointer component: `~1` is `/`, `~0` is `~`; any other `~` makes
/// it malformed.
fn unescape(component: &str) -> Option<String> {
    let mut out = String::with_capacity(component.len());
    let mut chars = component.chars();
    while let Some(c) = chars.next() {
        if c == '~' {
            out.push(match chars.next()? {
                '0' => '~',
                '1' => '/',
                _ => return None,
            });
        } else {
            out.push(c);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests;
