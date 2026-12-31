//! Generation of a batch of CRDs, in memory: one independent module per
//! CustomResourceDefinition, an index declaring them, and optionally a
//! registry of their kinds for `cdk8s_core::Kinds`.
//!
//! Guarantees:
//!
//! - **Equivalence.** The module of a CRD has exactly the bytes [`generate`]
//!   gives for that CRD alone, as a one-document YAML, with the same source
//!   name and `include_unserved`.
//! - **Independence.** A module depends only on its CRD, its source name and
//!   the options: adding, removing or reordering other CRDs or inputs does
//!   not change it.
//! - **Order.** Any permutation of the inputs gives an equal [`Batch`].
//! - **All or nothing.** Any problem gives a [`BatchError`] listing every
//!   problem found, and no [`Batch`].
//! - Nothing is read from or written to the file system or the environment.
//!
//! [`generate`]: crate::generate

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;
use serde_saphyr::Spanned;

use crate::crd::Crd;
use crate::identity::{self, Identity};
use crate::ir::{self, IrError, Item, Origin, Reason, Shown};
use crate::layout::{self, INDEX, REGISTRY};
use crate::{GENERATED_BY, RenderError};

/// One YAML source of CRDs: the caller's text, borrowed, and the name it is
/// known by (typically a path relative to the caller's project).
///
/// The source name appears in the header of the modules made from it and
/// in diagnostics. It must be non-empty, contain no control character, and
/// be unique in a batch; [`generate_batch`] checks it.
#[derive(Clone, Copy)]
pub struct Input<'a> {
    source: &'a str,
    yaml: &'a str,
}

impl<'a> Input<'a> {
    /// `yaml`, one or more YAML documents, known by the name `source`.
    pub fn new(source: &'a str, yaml: &'a str) -> Self {
        Self { source, yaml }
    }

    /// The name the input is known by.
    pub fn source(&self) -> &'a str {
        self.source
    }
}

/// The source name and the size of the YAML, never the YAML.
impl fmt::Debug for Input<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Input")
            .field("source", &Shown(self.source).to_string())
            .field("yaml_bytes", &self.yaml.len())
            .finish()
    }
}

/// Options of [`generate_batch`]. By default: served versions only, no
/// registry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatchOptions {
    include_unserved: bool,
    registry: bool,
}

impl BatchOptions {
    /// The defaults: served versions only, no registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Also generate versions marked `served: false`, as
    /// [`Options::include_unserved`](crate::Options::include_unserved).
    /// They are never registered.
    #[must_use]
    pub fn include_unserved(self, yes: bool) -> Self {
        Self { include_unserved: yes, ..self }
    }

    /// Also generate `kinds.rs`, whose `register` function adds the root
    /// type of every served version to a `cdk8s_core::Kinds`.
    #[must_use]
    pub fn registry(self, yes: bool) -> Self {
        Self { registry: yes, ..self }
    }
}

/// The files of a batch, owned. Write them in one directory, and declare
/// it as a module (`mod crds;` for `crds/mod.rs`).
#[derive(Clone, PartialEq, Eq)]
pub struct Batch {
    modules: Vec<GeneratedModule>,
    index: GeneratedFile,
    registry: Option<GeneratedFile>,
}

impl Batch {
    /// One module per CRD, sorted by CRD name, bytewise.
    pub fn modules(&self) -> &[GeneratedModule] {
        &self.modules
    }

    /// `mod.rs`, declaring every module (and `kinds` with the registry).
    pub fn index(&self) -> &GeneratedFile {
        &self.index
    }

    /// `kinds.rs`, with [`BatchOptions::registry`].
    pub fn registry(&self) -> Option<&GeneratedFile> {
        self.registry.as_ref()
    }

    /// Every file, sorted by path, bytewise. Paths are unique.
    pub fn files(&self) -> impl Iterator<Item = &GeneratedFile> {
        let mut files: Vec<&GeneratedFile> = self.modules.iter().map(|m| &m.file).collect();
        files.push(&self.index);
        files.extend(&self.registry);
        files.sort_by(|a, b| a.path.cmp(&b.path));
        files.into_iter()
    }
}

/// Paths and sizes, never the contents.
impl fmt::Debug for Batch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Batch")
            .field("modules", &self.modules)
            .field("index", &self.index)
            .field("registry", &self.registry)
            .finish()
    }
}

/// The module of one CRD.
#[derive(Clone, PartialEq, Eq)]
pub struct GeneratedModule {
    crd_name: String,
    module_name: String,
    source: String,
    file: GeneratedFile,
}

impl GeneratedModule {
    /// `metadata.name`, checked.
    pub fn crd_name(&self) -> &str {
        &self.crd_name
    }

    /// The name the index declares the module with: `metadata.name` with
    /// `.` written `_` and `-` written `__`.
    pub fn module_name(&self) -> &str {
        &self.module_name
    }

    /// The source name of the input the CRD comes from.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// `<metadata.name>/mod.rs`, or `_<metadata.name>/mod.rs` when the
    /// plural is a Windows device name (`con`, `nul`, `com1`…).
    pub fn file(&self) -> &GeneratedFile {
        &self.file
    }
}

impl fmt::Debug for GeneratedModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeneratedModule")
            .field("crd_name", &self.crd_name)
            .field("module_name", &self.module_name)
            .field("source", &Shown(&self.source).to_string())
            .field("file", &self.file)
            .finish()
    }
}

/// A file of the batch.
#[derive(Clone, PartialEq, Eq)]
pub struct GeneratedFile {
    path: String,
    contents: String,
}

impl GeneratedFile {
    /// Relative to the batch's directory, with `/` separators.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The Rust source, to be written unchanged.
    pub fn contents(&self) -> &str {
        &self.contents
    }
}

impl fmt::Debug for GeneratedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeneratedFile").field("path", &self.path).field("bytes", &self.contents.len()).finish()
    }
}

/// Every problem of a refused batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchError {
    diagnostics: Vec<Diagnostic>,
}

impl BatchError {
    /// Never empty. Sorted by input, document and location, then in the
    /// order the checks run.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }
}

impl fmt::Display for BatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.diagnostics.len();
        write!(f, "{n} problem{} in the CRD batch:", if n == 1 { "" } else { "s" })?;
        for diagnostic in &self.diagnostics {
            write!(f, "\n  {diagnostic}")?;
        }
        Ok(())
    }
}

impl std::error::Error for BatchError {}

/// One problem, and where it is. Built from facts the batch chose or
/// checked: positions, source names, checked CRD names and version names,
/// categories. Never a value, a description or a parser message from the
/// input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    input: Option<usize>,
    source: Option<String>,
    document: Option<usize>,
    location: Option<Location>,
    crd_name: Option<String>,
    kind: DiagnosticKind,
}

impl Diagnostic {
    /// The position of the input in `inputs`, from 1; `None` for a problem
    /// of the batch as a whole.
    pub fn input(&self) -> Option<usize> {
        self.input
    }

    /// The input's source name, once checked: `None` when it is the
    /// problem.
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    /// The position of the document among the documents of its source,
    /// from 1.
    pub fn document(&self) -> Option<usize> {
        self.document
    }

    /// Where the parser found a YAML problem, or where the document of the
    /// problem starts.
    pub fn location(&self) -> Option<Location> {
        self.location
    }

    /// `metadata.name`, once checked.
    pub fn crd_name(&self) -> Option<&str> {
        self.crd_name.as_deref()
    }

    /// What is wrong.
    pub fn kind(&self) -> &DiagnosticKind {
        &self.kind
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.source, self.input) {
            (Some(source), _) => write!(f, "{source}")?,
            (None, Some(input)) => write!(f, "input {input}")?,
            (None, None) => f.write_str("batch")?,
        }
        if let Some(document) = self.document {
            write!(f, ": document {document}")?;
        }
        if let Some(location) = self.location {
            write!(f, " (line {}, column {})", location.line, location.column)?;
        }
        if let Some(crd) = &self.crd_name {
            write!(f, ", CRD {crd}")?;
        }
        write!(f, ": {}", self.kind)
    }
}

/// A position in a source, from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Location {
    line: usize,
    column: usize,
}

impl Location {
    /// The line, from 1.
    pub fn line(&self) -> usize {
        self.line
    }

    /// The column, from 1.
    pub fn column(&self) -> usize {
        self.column
    }

    fn of(location: serde_saphyr::Location) -> Option<Self> {
        let (line, column) = (location.line() as usize, location.column() as usize);
        (line > 0 && column > 0).then_some(Self { line, column })
    }
}

/// What is wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DiagnosticKind {
    /// No input was given.
    NoInput,
    /// The source name is empty or contains a control character.
    InvalidSourceName,
    /// An earlier input has the same source name.
    DuplicateSource {
        /// The position of the earlier input, from 1.
        first_input: usize,
    },
    /// The parser refused the source.
    Yaml(YamlProblem),
    /// The source has no document.
    NoCustomResourceDefinition,
    /// The document's `kind` is not `CustomResourceDefinition`.
    NotACustomResourceDefinition,
    /// The document's `apiVersion` is not `apiextensions.k8s.io/v1`.
    UnsupportedApiVersion,
    /// A field the generator reads is missing or has the wrong type.
    InvalidStructure,
    /// The CRD's identity breaks a Kubernetes rule.
    InvalidIdentity {
        /// The field of the identity.
        field: identity::Field,
        /// The rule it breaks.
        rule: identity::Rule,
    },
    /// A generated version has no `openAPIV3Schema`.
    MissingSchema {
        /// The name of the version.
        version: String,
    },
    /// A Rust name derived from the CRD is not a usable identifier.
    Identifier {
        /// The name of the version.
        version: String,
        /// What the name would have named.
        role: IdentifierRole,
        /// Where in the schema, when the name comes from it.
        at: Option<JsonPath>,
        /// Why it is not a usable identifier.
        reason: Reason,
    },
    /// Two versions of the CRD give the same Rust module name.
    VersionModuleCollision {
        /// The earlier version.
        first: String,
        /// The later version.
        second: String,
        /// The module name they both give.
        module: String,
    },
    /// An earlier document defines a CRD with the same `metadata.name`.
    DuplicateCrd {
        /// The position of the earlier input, from 1.
        first_input: usize,
        /// The position of the earlier document in its input, from 1.
        first_document: usize,
        /// Where the earlier document starts.
        first_location: Option<Location>,
    },
    /// An earlier CRD has the same group and kind: Kubernetes refuses the
    /// second one (`KindConflict`).
    KindConflict {
        /// The group both CRDs define.
        group: String,
        /// The kind both CRDs define.
        kind: String,
        /// The `metadata.name` of the earlier CRD.
        first_crd: String,
    },
    /// An earlier CRD has the same module name. Cannot happen: module names
    /// are injective on checked, distinct names.
    ModuleNameCollision {
        /// The `metadata.name` of the earlier CRD.
        first_crd: String,
    },
    /// An earlier CRD, or a file of the batch, has the same path, ignoring
    /// case. Cannot happen, for the same reason.
    PathCollision {
        /// The earlier path.
        first: String,
    },
    /// An invariant of the generator broke: a bug.
    Internal(&'static str),
}

impl fmt::Display for DiagnosticKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DiagnosticKind::NoInput => f.write_str("no input was given"),
            DiagnosticKind::InvalidSourceName => {
                f.write_str("the source name is empty or contains a control character")
            }
            DiagnosticKind::DuplicateSource { first_input } => {
                write!(f, "the source name is also the name of input {first_input}")
            }
            DiagnosticKind::Yaml(YamlProblem::Budget) => f.write_str("the YAML exceeds a limit of the parser"),
            DiagnosticKind::Yaml(YamlProblem::Invalid) => f.write_str("the YAML cannot be parsed"),
            DiagnosticKind::NoCustomResourceDefinition => f.write_str("the source has no document"),
            DiagnosticKind::NotACustomResourceDefinition => {
                f.write_str("the document is not a CustomResourceDefinition")
            }
            DiagnosticKind::UnsupportedApiVersion => {
                f.write_str("the CustomResourceDefinition is not apiextensions.k8s.io/v1")
            }
            DiagnosticKind::InvalidStructure => {
                f.write_str("a field of the CustomResourceDefinition is missing or has the wrong type")
            }
            DiagnosticKind::InvalidIdentity { field, rule } => write!(f, "{field} {rule}"),
            DiagnosticKind::MissingSchema { version } => {
                write!(f, "version {} has no openAPIV3Schema", Shown(version))
            }
            DiagnosticKind::Identifier { version, role, at, reason } => {
                write!(f, "version {}: ", Shown(version))?;
                match (role, at) {
                    (IdentifierRole::ModuleName, _) => write!(f, "the version cannot be a Rust module name"),
                    (IdentifierRole::ResourceType, _) => write!(f, "the kind cannot be a Rust type name"),
                    (IdentifierRole::SchemaType, Some(at)) => {
                        write!(f, "the schema at {at} cannot get a Rust type name")
                    }
                    (IdentifierRole::Field, Some(at)) => write!(f, "the property {at} cannot get a Rust field name"),
                    (IdentifierRole::Variant, Some(at)) => {
                        write!(f, "a value of the enum at {at} cannot get a Rust variant name")
                    }
                    (_, None) => write!(f, "a name cannot be a Rust identifier"),
                }?;
                write!(f, ": {reason}")
            }
            DiagnosticKind::VersionModuleCollision { first, second, module } => {
                write!(f, "versions {} and {} both give the Rust module name `{module}`", Shown(first), Shown(second))
            }
            DiagnosticKind::DuplicateCrd { first_input, first_document, first_location } => {
                write!(f, "the CRD is also defined by input {first_input}, document {first_document}")?;
                if let Some(location) = first_location {
                    write!(f, " (line {}, column {})", location.line, location.column)?;
                }
                Ok(())
            }
            DiagnosticKind::KindConflict { group, kind, first_crd } => {
                write!(f, "kind {} of group {group} is also the kind of CRD {first_crd}", Shown(kind))
            }
            DiagnosticKind::ModuleNameCollision { first_crd } => {
                write!(f, "internal error: the module name is also the module name of CRD {first_crd}")
            }
            DiagnosticKind::PathCollision { first } => {
                write!(f, "internal error: the path is also the path of {first}")
            }
            DiagnosticKind::Internal(what) => write!(f, "internal error: {what}"),
        }
    }
}

/// Why the parser refused a source. Its message is not kept: it quotes the
/// source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum YamlProblem {
    /// A limit of the parser (depth, nodes, events, aliases, size…).
    Budget,
    /// Any other refusal: syntax, invalid UTF-8, a non-finite number…
    Invalid,
}

/// What a refused Rust name would have named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentifierRole {
    /// The module of a version.
    ModuleName,
    /// The resource type, from `spec.names.kind`.
    ResourceType,
    /// The struct or enum of a schema.
    SchemaType,
    /// The field of a property.
    Field,
    /// The variant of a string enum value.
    Variant,
}

/// A JSON path in a CRD's schema (`spec.a.b`), made of property names of
/// the CRD. `Display` and `Debug` quote and escape it, or show only its
/// size when it is longer than 64 bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct JsonPath(String);

impl fmt::Display for JsonPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Shown(&self.0).fmt(f)
    }
}

impl fmt::Debug for JsonPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JsonPath({})", Shown(&self.0))
    }
}

/// Generates one module per CustomResourceDefinition of `inputs`, in
/// memory. Either every CRD succeeds, or nothing is returned and every
/// problem is reported. Never reads or writes a file, never panics on
/// input.
pub fn generate_batch(inputs: &[Input<'_>], options: &BatchOptions) -> Result<Batch, BatchError> {
    let mut problems = Problems::default();
    if inputs.is_empty() {
        problems.push(Place::default(), DiagnosticKind::NoInput);
    }

    // Source names: shown only once checked.
    let mut sources: Vec<Option<&str>> = Vec::new();
    let mut first_input: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, input) in inputs.iter().enumerate() {
        let place = Place { input: Some(i + 1), ..Place::default() };
        if !is_valid_source(input.source) {
            problems.push(place, DiagnosticKind::InvalidSourceName);
            sources.push(None);
            continue;
        }
        sources.push(Some(input.source));
        if let Some(&first) = first_input.get(input.source) {
            problems.push(
                Place { source: Some(input.source), ..place },
                DiagnosticKind::DuplicateSource { first_input: first },
            );
        } else {
            first_input.insert(input.source, i + 1);
        }
    }

    // Each source is parsed on its own, with its own parser budget.
    let mut documents = Vec::new();
    for (i, input) in inputs.iter().enumerate() {
        let place = Place { input: Some(i + 1), source: sources[i], ..Place::default() };
        parse(input.yaml, place, &mut documents, &mut problems);
    }

    // Identities, then duplicates and kind conflicts in input order.
    let mut checked: Vec<(&Document, Identity<'_>)> = Vec::new();
    for document in &documents {
        match identity::validate_identity(&document.crd) {
            Ok(identity) => checked.push((document, identity)),
            Err(found) => {
                for problem in found {
                    problems.push(
                        document.place,
                        DiagnosticKind::InvalidIdentity { field: problem.field, rule: problem.rule },
                    );
                }
            }
        }
    }
    let mut names: BTreeMap<&str, &Document> = BTreeMap::new();
    let mut kinds: BTreeMap<(&str, &str), &str> = BTreeMap::new();
    let mut unique = Vec::new();
    for (document, identity) in checked {
        let place = Place { crd_name: Some(identity.name()), ..document.place };
        if let Some(first) = names.get(identity.name()) {
            problems.push(
                place,
                DiagnosticKind::DuplicateCrd {
                    first_input: first.place.input.unwrap_or_default(),
                    first_document: first.place.document.unwrap_or_default(),
                    first_location: first.place.location,
                },
            );
            continue;
        }
        names.insert(identity.name(), document);
        match kinds.get(&(identity.group(), identity.kind())) {
            Some(first) => problems.push(
                place,
                DiagnosticKind::KindConflict {
                    group: identity.group().to_owned(),
                    kind: identity.kind().to_owned(),
                    first_crd: (*first).to_owned(),
                },
            ),
            None => {
                kinds.insert((identity.group(), identity.kind()), identity.name());
            }
        }
        unique.push((document, identity, place));
    }

    // Each CRD alone, as `generate()` would.
    let mut modules = Vec::new();
    let mut registered = Vec::new();
    for (document, identity, place) in &unique {
        let source = document.place.source.unwrap_or_default();
        match crate::render(source, std::slice::from_ref(&document.crd), options.include_unserved) {
            Ok((code, ir_modules)) => {
                registered.extend(roots(identity, &document.crd, &ir_modules));
                modules.push(GeneratedModule {
                    crd_name: identity.name().to_owned(),
                    module_name: identity.module_name(),
                    source: source.to_owned(),
                    file: GeneratedFile { path: layout::module_path(identity), contents: code },
                });
            }
            Err(error) => problems.push(*place, generation_problem(error)),
        }
    }
    for (index, kind) in collisions(&modules) {
        let module = &modules[index];
        let place = unique.iter().find(|(_, identity, _)| identity.name() == module.crd_name).map(|u| u.2);
        problems.push(place.unwrap_or_default(), kind);
    }

    if !problems.0.is_empty() {
        return Err(problems.into_error());
    }

    modules.sort_by(|a, b| a.crd_name.cmp(&b.crd_name));
    let declarations: Vec<String> = unique
        .iter()
        .map(|(_, identity, _)| (identity.name(), layout::module_declaration(identity)))
        .collect::<BTreeMap<_, _>>()
        .into_values()
        .collect();
    let registry =
        options.registry.then(|| GeneratedFile { path: REGISTRY.to_owned(), contents: registry(registered) });
    let index = GeneratedFile { path: INDEX.to_owned(), contents: index(&declarations, options.registry) };
    Ok(Batch { modules, index, registry })
}

/// Where a problem is, as far as known.
#[derive(Clone, Copy, Default)]
struct Place<'a> {
    input: Option<usize>,
    source: Option<&'a str>,
    document: Option<usize>,
    location: Option<Location>,
    crd_name: Option<&'a str>,
}

#[derive(Default)]
struct Problems(Vec<Diagnostic>);

impl Problems {
    fn push(&mut self, place: Place<'_>, kind: DiagnosticKind) {
        self.0.push(Diagnostic {
            input: place.input,
            source: place.source.map(str::to_owned),
            document: place.document,
            location: place.location,
            crd_name: place.crd_name.map(str::to_owned),
            kind,
        });
    }

    fn into_error(mut self) -> BatchError {
        // Stable: problems of one place keep the order of the checks.
        self.0.sort_by_key(|d| (d.input, d.document, d.location));
        BatchError { diagnostics: self.0 }
    }
}

/// A CRD document of a source.
struct Document<'a> {
    place: Place<'a>,
    crd: Crd,
}

/// Non-empty, and no character that could end the `//` comment of a
/// module header or hide text: control characters, U+2028, U+2029.
fn is_valid_source(source: &str) -> bool {
    !source.is_empty() && !source.chars().any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
}

fn parse<'a>(yaml: &str, place: Place<'a>, documents: &mut Vec<Document<'a>>, problems: &mut Problems) {
    let parsed: Vec<Spanned<Value>> = match serde_saphyr::from_multiple(yaml) {
        Ok(parsed) => parsed,
        Err(error) => {
            let problem = if error.budget_breach().is_some() { YamlProblem::Budget } else { YamlProblem::Invalid };
            let location = error.location().and_then(Location::of);
            problems.push(Place { location, ..place }, DiagnosticKind::Yaml(problem));
            return;
        }
    };
    // Documents are counted as the parser returns them; null ones (`~`) are
    // skipped, as `generate()` does.
    if parsed.iter().all(|document| document.value.is_null()) {
        problems.push(place, DiagnosticKind::NoCustomResourceDefinition);
    }
    for (i, document) in parsed.into_iter().enumerate() {
        if document.value.is_null() {
            continue;
        }
        let place = Place { document: Some(i + 1), location: Location::of(document.referenced), ..place };
        let field = |name: &str| document.value.get(name).and_then(Value::as_str);
        if field("kind") != Some("CustomResourceDefinition") {
            problems.push(place, DiagnosticKind::NotACustomResourceDefinition);
            continue;
        }
        if field("apiVersion") != Some("apiextensions.k8s.io/v1") {
            problems.push(place, DiagnosticKind::UnsupportedApiVersion);
            continue;
        }
        // serde's message is not kept: it quotes values.
        match serde_json::from_value::<Crd>(document.value) {
            Ok(mut crd) => {
                crd.document = i;
                documents.push(Document { place, crd });
            }
            Err(_) => problems.push(place, DiagnosticKind::InvalidStructure),
        }
    }
}

fn generation_problem(error: RenderError) -> DiagnosticKind {
    match error {
        RenderError::Schema(IrError::MissingSchema { version, .. }) => DiagnosticKind::MissingSchema { version },
        RenderError::Schema(IrError::Identifier { version, origin, reason, .. }) => {
            let (role, at) = match origin {
                Origin::Version => (IdentifierRole::ModuleName, None),
                Origin::Kind(_) => (IdentifierRole::ResourceType, None),
                Origin::Type(path) => (IdentifierRole::SchemaType, Some(JsonPath(path))),
                Origin::Field(path) => (IdentifierRole::Field, Some(JsonPath(path))),
                Origin::Variant(path) => (IdentifierRole::Variant, Some(JsonPath(path))),
            };
            DiagnosticKind::Identifier { version, role, at, reason }
        }
        RenderError::Schema(IrError::ModuleCollision { first, second, module, .. }) => {
            DiagnosticKind::VersionModuleCollision { first, second, module }
        }
        RenderError::Codegen(_) => DiagnosticKind::Internal("the generated code does not parse"),
    }
}

/// Module names and paths that are not unique (paths ignoring case, and
/// counting the index and the registry), as (position in `modules`,
/// problem). Empty for checked, distinct CRD names.
fn collisions(modules: &[GeneratedModule]) -> Vec<(usize, DiagnosticKind)> {
    let mut found = Vec::new();
    let mut module_names: BTreeMap<&str, &str> = BTreeMap::new();
    let mut paths: BTreeMap<String, String> =
        [INDEX, REGISTRY].iter().map(|f| (f.to_ascii_lowercase(), format!("the file {f}"))).collect();
    for (i, module) in modules.iter().enumerate() {
        if let Some(first) = module_names.insert(&module.module_name, &module.crd_name) {
            found.push((i, DiagnosticKind::ModuleNameCollision { first_crd: first.to_owned() }));
        }
        let path = module.file.path.to_ascii_lowercase();
        if let Some(first) = paths.insert(path, format!("CRD {}", module.crd_name)) {
            found.push((i, DiagnosticKind::PathCollision { first }));
        }
    }
    found
}

/// A root type to register: (group, kind, version), and its Rust path from
/// the registry.
type Registration = ((String, String, String), String);

/// The root types of `crd`'s served versions. Unserved versions are never
/// registered, even when they are generated.
fn roots(identity: &Identity<'_>, crd: &Crd, modules: &[ir::Module]) -> Vec<Registration> {
    let mut found = Vec::new();
    for module in modules {
        for item in &module.items {
            let Item::Root(root) = item else { continue };
            let version = root.api_version.rsplit('/').next().unwrap_or_default();
            if crd.spec.versions.iter().any(|v| v.name == version && v.served) {
                found.push((
                    (identity.group().to_owned(), root.kind.clone(), version.to_owned()),
                    format!("super::{}::{}::{}", identity.module_name(), module.name, root.name),
                ));
            }
        }
    }
    found
}

fn index(declarations: &[String], registry: bool) -> String {
    let mut index = format!(
        "{GENERATED_BY}{}. DO NOT EDIT.\n\
         // One module per CustomResourceDefinition, named after metadata.name: '.' is written '_', '-' '__'.\n\
         // Its file is <metadata.name>/mod.rs, or _<metadata.name>/mod.rs when the plural is a Windows device name.\n",
        env!("CARGO_PKG_VERSION")
    );
    for declaration in declarations {
        index.push('\n');
        index.push_str(declaration);
    }
    if registry {
        index.push_str("\n#[rustfmt::skip]\npub mod kinds;\n");
    }
    index
}

fn registry(mut registered: Vec<Registration>) -> String {
    registered.sort();
    let mut code = format!(
        "{GENERATED_BY}{}. DO NOT EDIT.\n\
         //! The custom resources of this batch, for `cdk8s_core::Kinds`.\n\
         \n\
         /// Registers the root type of every served version of every CustomResourceDefinition of this\n\
         /// batch, sorted by group, kind and version. Combine it with the built-in kinds:\n\
         /// `register(Kinds::kubernetes())`, or use `register(Kinds::new())` without them.\n\
         #[allow(deprecated)]\n\
         #[must_use]\n\
         pub fn register(kinds: cdk8s_core::Kinds) -> cdk8s_core::Kinds {{\n    kinds",
        env!("CARGO_PKG_VERSION")
    );
    for (_, path) in &registered {
        code.push_str(&format!("\n        .with::<{path}>()"));
    }
    code.push_str("\n}\n");
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(crd_name: &str, module_name: &str, path: &str) -> GeneratedModule {
        GeneratedModule {
            crd_name: crd_name.to_owned(),
            module_name: module_name.to_owned(),
            source: "s.yaml".to_owned(),
            file: GeneratedFile { path: path.to_owned(), contents: String::new() },
        }
    }

    #[test]
    fn collisions_are_found() {
        // Distinct names, as checked CRDs always give: nothing.
        assert_eq!(
            collisions(&[module("a.b.c", "a_b_c", "a.b.c/mod.rs"), module("a.b.d", "a_b_d", "a.b.d/mod.rs")]),
            []
        );
        // Forged entries, which checked CRDs cannot give.
        assert_eq!(
            collisions(&[
                module("a.b.c", "a_b_c", "a.b.c/mod.rs"),
                module("x.y.z", "a_b_c", "A.B.C/mod.rs"),
                module("m.n.o", "m_n_o", "MOD.RS"),
                module("k.l.m", "k_l_m", "kinds.rs"),
            ]),
            [
                (1, DiagnosticKind::ModuleNameCollision { first_crd: "a.b.c".to_owned() }),
                (1, DiagnosticKind::PathCollision { first: "CRD a.b.c".to_owned() }),
                (2, DiagnosticKind::PathCollision { first: "the file mod.rs".to_owned() }),
                (3, DiagnosticKind::PathCollision { first: "the file kinds.rs".to_owned() }),
            ]
        );
    }

    #[test]
    fn source_names() {
        for valid in ["a.yaml", "crds/a b.yaml", "é", "../x"] {
            assert!(is_valid_source(valid), "{valid:?}");
        }
        for invalid in ["", "a\nb", "a\rb", "\0", "a\u{85}", "a\u{2028}", "a\u{2029}", "\u{7f}", "\t"] {
            assert!(!is_valid_source(invalid), "{invalid:?}");
        }
    }
}
