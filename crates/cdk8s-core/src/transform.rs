//! App-wide transforms ([`App::transform`](crate::App::transform)): edits
//! of the final JSON of every object, which never change its identity.

use std::collections::BTreeSet;
use std::fmt::{self, Write as _};

use serde_json::{Map, Value};

use crate::object::{ApiObject, Drift, drift};
use crate::resource::Problem;

type Edit = Box<dyn Fn(&mut ApiObject) -> Result<(), String>>;

pub(crate) struct Transform {
    name: String,
    edit: Edit,
}

impl Transform {
    pub(crate) fn new(name: String, edit: Edit) -> Self {
        Self { name, edit }
    }
}

/// The name only: never the closure, nor what it captured.
impl fmt::Debug for Transform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.name.fmt(f)
    }
}

/// Where problems with the transforms themselves are reported.
pub(crate) const PROBLEM_PATH: &str = "transforms";

/// What makes the transforms of an app unusable: an empty name, a name
/// given twice. Reported at synthesis; no transform runs then.
pub(crate) fn configuration_problems(transforms: &[Transform]) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut names = BTreeSet::new();
    for transform in transforms {
        if transform.name.is_empty() {
            problems.push(Problem::new(PROBLEM_PATH, "a transform has an empty name"));
        } else if !names.insert(transform.name.as_str()) {
            problems.push(Problem::new(PROBLEM_PATH, format!("transform {:?} is registered twice", transform.name)));
        }
    }
    problems
}

/// The fields that make up the identity of an object, as they were before
/// the transforms: exact values, absence included.
struct Fixed {
    api_version: Option<Value>,
    kind: Option<Value>,
    name: Option<Value>,
    namespace: Option<Value>,
}

impl Fixed {
    fn of(body: &Map<String, Value>) -> Self {
        let metadata = body.get("metadata");
        Self {
            api_version: body.get("apiVersion").cloned(),
            kind: body.get("kind").cloned(),
            name: metadata.and_then(|m| m.get("name")).cloned(),
            namespace: metadata.and_then(|m| m.get("namespace")).cloned(),
        }
    }
}

const IMMUTABLE: &str = "the identity of an object (apiVersion, kind, metadata.name, metadata.namespace) cannot change";

/// Whether `body` still has the identity `fixed` records. Each difference
/// is a problem that names the transform and the field, never a value.
fn identity_kept(
    fixed: &Fixed,
    body: &Map<String, Value>,
    transform: &str,
    path: &str,
    problems: &mut Vec<Problem>,
) -> bool {
    let Some(Value::Object(metadata)) = body.get("metadata") else {
        problems.push(Problem::new(path, format!("transform {transform:?}: metadata must remain a JSON object")));
        return false;
    };
    let fields = [
        ("apiVersion", &fixed.api_version, body.get("apiVersion")),
        ("kind", &fixed.kind, body.get("kind")),
        ("metadata.name", &fixed.name, metadata.get("name")),
        ("metadata.namespace", &fixed.namespace, metadata.get("namespace")),
    ];
    let mut kept = true;
    for (field, before, after) in fields {
        let verb = match drift(before.as_ref(), after) {
            None => continue,
            Some(Drift::Removed) => "removed",
            Some(Drift::Added(_)) => "added",
            Some(Drift::Changed(_)) => "changed",
        };
        problems.push(Problem::new(path, format!("transform {transform:?} {verb} {field}; {IMMUTABLE}")));
        kept = false;
    }
    kept
}

/// Runs `transforms` on `object`, in order. A transform that fails, or that
/// changes the identity, is reported, and the following ones do not run on
/// this object. Returns whether the identity, and `metadata` as an object,
/// are intact.
pub(crate) fn apply(transforms: &[Transform], object: &mut ApiObject, problems: &mut Vec<Problem>) -> bool {
    let fixed = Fixed::of(&object.body);
    for transform in transforms {
        let result = (transform.edit)(object);
        if let Err(message) = &result {
            let message = escaped(message);
            problems.push(Problem::new(&object.path, format!("transform {:?}: {message}", transform.name)));
        }
        if !identity_kept(&fixed, &object.body, &transform.name, &object.path, problems) {
            return false;
        }
        if result.is_err() {
            return true;
        }
    }
    true
}

/// `message` on one line: control characters (`\n`, `\r`, `\t`, `\u{1b}`…)
/// and the Unicode line and paragraph separators are written as Rust
/// escapes, so that a message cannot start a line of its own in a list of
/// problems, and a backslash as `\\`, so that `\n` always stands for an
/// escaped line break. Everything else, quotes and non-ASCII letters
/// included, is kept as it is.
fn escaped(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    for c in message.chars() {
        if c.is_control() || matches!(c, '\\' | '\u{2028}' | '\u{2029}') {
            let _ = write!(out, "{}", c.escape_debug());
        } else {
            out.push(c);
        }
    }
    out
}
