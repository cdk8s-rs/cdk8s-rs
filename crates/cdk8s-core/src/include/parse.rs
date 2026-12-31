//! YAML streams read the way Kubernetes reads them.
//!
//! kubectl, Helm and the API server's clients turn YAML into JSON with
//! `sigs.k8s.io/yaml`, which is YAML 1.1 (`yaml.v2`): `0400` is 256, `on` is
//! `true`, even as a mapping key. Every stream is read twice:
//!
//! 1. by serde-saphyr, with YAML 1.1 octals, which gives the values used;
//! 2. by [`Composer`], built here on the same parser's events with the
//!    scalar rules of `yaml.v2` (`resolve.go`) and the key conversion of
//!    `sigs.k8s.io/yaml`, which gives what Kubernetes would read.
//!
//! Any difference between the two is a problem, never a guess: an unquoted
//! key `on`, a number `08`, an integer beyond 64 bits. So is anything
//! `sigs.k8s.io/yaml` would read differently from a plain JSON tree: a
//! duplicate key (Kubernetes keeps the last one silently), a merge key, an
//! explicit tag, a non-scalar key. The tests compare both with the output of
//! `sigs.k8s.io/yaml` v1.6.0 (`tests/fixtures/yaml-compat`).

use std::borrow::Cow;
use std::fmt::Write as _;

use serde_json::{Number, Value};
use serde_saphyr::granit_parser::{Event, Parser, ScalarStyle, Span, Tag};

use crate::paths::{display, push_key};

/// One document of a stream: its value, and the line where it starts.
#[derive(Debug)]
pub(crate) struct Document {
    pub(crate) value: Value,
    pub(crate) line: usize,
}

/// A problem found while reading a stream, with its line when known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParseProblem {
    pub(crate) line: Option<usize>,
    pub(crate) message: String,
}

impl ParseProblem {
    fn at(line: usize, message: impl Into<String>) -> Self {
        Self { line: Some(line), message: message.into() }
    }
}

impl std::fmt::Display for ParseProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(line) => write!(f, "line {line}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// Reads every non-empty document of `yaml`. Empty documents (only
/// comments, or nothing between two `---`) are skipped, as kubectl and Helm
/// do. On any problem, nothing is returned but the problems.
pub(crate) fn parse(yaml: &str) -> Result<Vec<Document>, Vec<ParseProblem>> {
    // The composer runs first: its messages say what Kubernetes would do.
    let mut composer = Composer::default();
    let composed = composer.compose(yaml);
    if !composer.problems.is_empty() {
        return Err(composer.problems);
    }
    let composed: Vec<(Node, usize)> = composed.into_iter().filter(|(n, _)| !n.is_null()).collect();

    let mut options = serde_saphyr::Options::default();
    options.legacy_octal_numbers = true;
    // Error messages must not quote the source: it may hold secrets.
    options.with_snippet = false;
    let values: Vec<Value> = serde_saphyr::from_multiple_with_options(yaml, options).map_err(|e| {
        // A fixed sentence: serde-saphyr's message quotes the scalar it refuses.
        let line = e.location().and_then(|l| usize::try_from(l.line()).ok());
        vec![ParseProblem { line, message: "invalid YAML: a value cannot be read".to_owned() }]
    })?;
    let values: Vec<Value> = values.into_iter().filter(|v| !v.is_null()).map(normalize).collect();
    if composed.len() != values.len() {
        let message = format!(
            "the stream has {} documents for Kubernetes and {} for serde-saphyr; this is a bug in cdk8s-core",
            composed.len(),
            values.len()
        );
        return Err(vec![ParseProblem { line: None, message }]);
    }

    let mut problems = Vec::new();
    for ((node, _), value) in composed.iter().zip(&values) {
        compare(node, value, &mut String::new(), &mut problems);
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(values.into_iter().zip(composed).map(|(value, (_, line))| Document { value, line }).collect())
}

/// `sigs.k8s.io/yaml` turns every YAML number into an `int64`, `uint64` or
/// `float64`, and a float with an integral value is written as an integer
/// in JSON: `replicas: 1.0` reads as 1. Below 2⁶³, so do we; `-0.0` stays a
/// float.
fn normalize(value: Value) -> Value {
    match value {
        Value::Number(n) => Value::Number(normalize_number(n)),
        Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, normalize(v))).collect()),
        other => other,
    }
}

fn normalize_number(n: Number) -> Number {
    match n.as_f64() {
        Some(f) if n.is_f64() => float(f).unwrap_or(n),
        _ => n,
    }
}

/// The JSON number for `f`, an integer when `f` is integral and below 2⁶³ in
/// magnitude. `None` for infinities and NaN, which JSON cannot hold.
fn float(f: f64) -> Option<Number> {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0; // 2⁶³
    if f.fract() == 0.0 && f.abs() < LIMIT && !(f == 0.0 && f.is_sign_negative()) {
        #[allow(clippy::cast_possible_truncation)]
        return Some(Number::from(f as i64));
    }
    Number::from_f64(f)
}

/// A mapping key: the string `sigs.k8s.io/yaml` makes of it, the text as
/// written, its line, and the value.
#[derive(Debug)]
struct Key {
    json: String,
    written: String,
    line: usize,
    value: Node,
}

/// A document as `sigs.k8s.io/yaml` reads it, with the line of each node.
#[derive(Debug)]
enum Node {
    /// The value, its line, and its text as written.
    Scalar(Value, usize, String),
    Seq(Vec<Node>),
    /// Keys converted to strings as `sigs.k8s.io/yaml` does, with the key
    /// as written and its line.
    Map(Vec<Key>),
}

impl Node {
    fn is_null(&self) -> bool {
        matches!(self, Node::Scalar(Value::Null, ..))
    }

    fn to_value(&self) -> Value {
        match self {
            Node::Scalar(v, ..) => v.clone(),
            Node::Seq(items) => Value::Array(items.iter().map(Node::to_value).collect()),
            Node::Map(entries) => Value::Object(entries.iter().map(|k| (k.json.clone(), k.value.to_value())).collect()),
        }
    }
}

/// Compares what Kubernetes reads (`node`) with what serde-saphyr read.
/// Messages give paths and kinds of values, never the values themselves:
/// they may be secrets.
fn compare(node: &Node, value: &Value, path: &mut String, problems: &mut Vec<ParseProblem>) {
    match (node, value) {
        (Node::Map(entries), Value::Object(map)) => {
            let mut missing = false;
            for key in entries {
                let len = path.len();
                match map.get(&key.json) {
                    Some(v) => {
                        push_key(path, &key.json);
                        compare(&key.value, v, path, problems);
                    }
                    None => {
                        missing = true;
                        problems.push(ParseProblem::at(key.line, format!(
                        "{}: the unquoted key {:?} is {:?} for Kubernetes (YAML 1.1); quote it to keep it as written",
                        display(path),
                        key.written,
                        key.json
                    )));
                    }
                }
                path.truncate(len);
            }
            if !missing && map.len() != entries.len() {
                let line = entries.first().map_or(0, |k| k.line);
                problems.push(ParseProblem::at(
                    line,
                    format!(
                        "{}: {} keys for Kubernetes and {} for serde-saphyr; this is a bug in cdk8s-core",
                        display(path),
                        entries.len(),
                        map.len()
                    ),
                ));
            }
        }
        (Node::Seq(items), Value::Array(values)) if items.len() == values.len() => {
            for (i, (child, v)) in items.iter().zip(values).enumerate() {
                let len = path.len();
                let _ = write!(path, "[{i}]");
                compare(child, v, path, problems);
                path.truncate(len);
            }
        }
        (Node::Scalar(expected, line, _), found) if expected != found => {
            let advice = match (expected, found) {
                (Value::Number(_), Value::String(_)) => {
                    "quote it to keep a string, or write the number in plain decimal"
                }
                (_, Value::String(_)) => "quote it to keep a string",
                _ => "quote it",
            };
            problems.push(ParseProblem::at(
                *line,
                format!(
                    "{}: Kubernetes (YAML 1.1) reads this unquoted value as {}, not {}; {advice}",
                    display(path),
                    describe(expected),
                    describe(found)
                ),
            ));
        }
        (Node::Scalar(..), _) => {}
        (node, found) => {
            let line = first_line(node).unwrap_or(0);
            problems.push(ParseProblem::at(
                line,
                format!(
                    "{}: read as {} by Kubernetes and as {} by serde-saphyr; this is a bug in cdk8s-core",
                    display(path),
                    describe(&node.to_value()),
                    describe(found)
                ),
            ));
        }
    }
}

fn first_line(node: &Node) -> Option<usize> {
    match node {
        Node::Scalar(_, line, _) => Some(*line),
        Node::Seq(items) => items.iter().find_map(first_line),
        Node::Map(entries) => entries.first().map(|k| k.line),
    }
}

/// The kind of a value, and the value itself only for booleans and null:
/// a number or a string may be a secret.
fn describe(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => format!("the boolean {b}"),
        Value::Number(_) => "a number".to_owned(),
        Value::String(_) => "a string".to_owned(),
        Value::Array(_) => "a sequence".to_owned(),
        Value::Object(_) => "a mapping".to_owned(),
    }
}

/// Builds the documents of a stream with the rules of `yaml.v2` and
/// `sigs.k8s.io/yaml`, from granit-parser's events.
#[derive(Default)]
struct Composer {
    problems: Vec<ParseProblem>,
    /// Anchored nodes, by anchor id, as values (aliases are copies).
    anchors: Vec<(usize, Value)>,
    /// Nodes created by aliases so far, against [`ALIAS_NODES_MAX`].
    alias_nodes: usize,
}

/// More nodes than this created by aliases is refused: a stream of a few
/// lines could otherwise expand to gigabytes ("billion laughs").
const ALIAS_NODES_MAX: usize = 1_000_000;

/// A collection being built.
enum Frame {
    Seq { items: Vec<Node>, anchor: usize },
    Map { entries: Vec<Key>, key: Option<(String, String, usize)>, anchor: usize, poisoned: bool },
}

impl Composer {
    /// Every document, with its first line.
    fn compose(&mut self, yaml: &str) -> Vec<(Node, usize)> {
        let mut documents = Vec::new();
        let mut stack: Vec<Frame> = Vec::new();
        let mut root: Option<Node> = None;
        // The line of the document's first node.
        let mut start: Option<usize> = None;
        for event in Parser::new_from_str(yaml) {
            let (event, span) = match event {
                Ok(event) => event,
                Err(e) => {
                    // A fixed sentence: the parser's own message is not shown.
                    let (line, column) = (e.marker().line(), e.marker().col() + 1);
                    self.problems.push(ParseProblem::at(line, format!("invalid YAML syntax at column {column}")));
                    return documents;
                }
            };
            let line = span.start.line();
            if start.is_none()
                && matches!(
                    event,
                    Event::Scalar { .. }
                        | Event::Alias { .. }
                        | Event::SequenceStart { .. }
                        | Event::MappingStart { .. }
                )
            {
                start = Some(line);
            }
            let node = match event {
                Event::DocumentStart { .. } => {
                    self.anchors.clear();
                    root = None;
                    start = None;
                    continue;
                }
                Event::DocumentEnd { .. } => {
                    let first = start.unwrap_or(line);
                    documents.push((root.take().unwrap_or(Node::Scalar(Value::Null, first, String::new())), first));
                    continue;
                }
                Event::Scalar { value, style, anchor_id, tag, .. } => {
                    let node = self.scalar(&value, style, tag.as_deref(), &span);
                    if anchor_id != 0 {
                        self.anchors.push((anchor_id, node.to_value()));
                    }
                    node
                }
                Event::Alias { anchor_id, .. } => match self.anchors.iter().rev().find(|(id, _)| *id == anchor_id) {
                    Some((_, value)) => {
                        self.alias_nodes += count(value);
                        if self.alias_nodes > ALIAS_NODES_MAX {
                            self.problems.push(ParseProblem::at(
                                line,
                                format!("aliases expand to more than {ALIAS_NODES_MAX} nodes"),
                            ));
                            return documents;
                        }
                        from_value(value, line)
                    }
                    None => {
                        self.problems.push(ParseProblem::at(line, "alias to an unknown anchor"));
                        Node::Scalar(Value::Null, line, String::new())
                    }
                },
                Event::SequenceStart { anchor_id, tag, .. } => {
                    self.collection_tag(tag.as_deref(), "seq", line);
                    stack.push(Frame::Seq { items: Vec::new(), anchor: anchor_id });
                    continue;
                }
                Event::MappingStart { anchor_id, tag, .. } => {
                    self.collection_tag(tag.as_deref(), "map", line);
                    stack.push(Frame::Map { entries: Vec::new(), key: None, anchor: anchor_id, poisoned: false });
                    continue;
                }
                Event::SequenceEnd { .. } | Event::MappingEnd { .. } => {
                    let (node, anchor) = match stack.pop() {
                        Some(Frame::Seq { items, anchor }) => (Node::Seq(items), anchor),
                        Some(Frame::Map { entries, anchor, .. }) => (Node::Map(entries), anchor),
                        None => continue,
                    };
                    if anchor != 0 {
                        self.anchors.push((anchor, node.to_value()));
                    }
                    node
                }
                _ => continue,
            };
            self.place(node, line, &mut stack, &mut root);
        }
        documents
    }

    /// Puts a finished node in its parent, as an item, a key or a value.
    fn place(&mut self, node: Node, line: usize, stack: &mut [Frame], root: &mut Option<Node>) {
        match stack.last_mut() {
            None => *root = Some(node),
            Some(Frame::Seq { items, .. }) => items.push(node),
            Some(Frame::Map { entries, key, poisoned, .. }) => match key.take() {
                Some((json, written, key_line)) => {
                    if std::mem::take(poisoned) {
                        // The key was refused; its value goes with it.
                    } else if entries.iter().any(|k| k.json == json) {
                        self.problems.push(ParseProblem::at(
                            key_line,
                            format!("duplicate key {json:?}; Kubernetes would silently keep the last value"),
                        ));
                    } else {
                        entries.push(Key { json, written, line: key_line, value: node });
                    }
                }
                None => {
                    let written = match &node {
                        Node::Scalar(_, _, text) => text.clone(),
                        _ => String::new(),
                    };
                    match self.key(&node, line) {
                        Some(json) => *key = Some((json, written, line)),
                        None => {
                            *key = Some((String::new(), written, line));
                            *poisoned = true;
                        }
                    }
                }
            },
        }
    }

    /// The JSON key `sigs.k8s.io/yaml` makes of a key node: strings as they
    /// are, booleans and numbers formatted as it formats them, anything else
    /// refused. Duplicates are found on this key, so `8080` and `"8080"`, or
    /// `on` and `true`, are the same key.
    fn key(&mut self, node: &Node, line: usize) -> Option<String> {
        let refuse = |this: &mut Self, what: &str| {
            this.problems.push(ParseProblem::at(line, format!("{what} cannot be a mapping key in Kubernetes")));
            None
        };
        match node {
            Node::Scalar(Value::String(s), ..) if s == "<<" => {
                self.problems.push(ParseProblem::at(line, "merge keys (<<) are not supported; write the keys out"));
                None
            }
            Node::Scalar(Value::String(s), ..) => Some(s.clone()),
            Node::Scalar(Value::Bool(b), ..) => Some(b.to_string()),
            // From the text: an integral float (`8080.0`) is already an
            // integer in the node, but stays a float key for Kubernetes.
            Node::Scalar(Value::Number(_), _, text) => {
                let plain: String = text.chars().filter(|&c| c != '_').collect();
                match parse_int(&plain) {
                    Some(n) if n.is_i64() => Some(n.to_string()),
                    // `sigs.k8s.io/yaml` fails on a `uint64` key.
                    Some(_) => refuse(self, "an integer beyond 2⁶³"),
                    None => parse_float(&plain).map(go_float_key),
                }
            }
            Node::Scalar(Value::Null, ..) => refuse(self, "null"),
            Node::Scalar(..) => None,
            Node::Seq(_) => refuse(self, "a sequence"),
            Node::Map(_) => refuse(self, "a mapping"),
        }
    }

    /// A scalar as `yaml.v2` resolves it. Explicit tags other than `!!str`
    /// are refused: `sigs.k8s.io/yaml` gives each its own meaning (`!!binary`
    /// is decoded, `!custom` is dropped).
    fn scalar(&mut self, text: &str, style: ScalarStyle, tag: Option<&Tag>, span: &Span) -> Node {
        let line = span.start.line();
        let value = match tag {
            Some(tag) if tag.core_suffix() == Some("str") => Value::String(text.to_owned()),
            Some(tag) => {
                self.problems.push(ParseProblem::at(
                    line,
                    format!("explicit YAML tag {} is not supported; remove it", tag_name(tag)),
                ));
                Value::Null
            }
            None if matches!(style, ScalarStyle::Plain { .. }) => resolve(text),
            None => Value::String(text.to_owned()),
        };
        Node::Scalar(value, line, text.to_owned())
    }

    /// Only `!!map` and `!!seq` mean nothing more than the collection.
    fn collection_tag(&mut self, tag: Option<&Tag>, expected: &str, line: usize) {
        if let Some(tag) = tag
            && tag.core_suffix() != Some(expected)
        {
            self.problems.push(ParseProblem::at(
                line,
                format!("explicit YAML tag {} is not supported; remove it", tag_name(tag)),
            ));
        }
    }
}

/// The tags of the YAML 1.1 type repository (`tag:yaml.org,2002:`), the
/// only ones named in a message. `!!` with any other suffix, and every
/// local or custom tag, is written by the document and may come from the
/// values: it is never shown.
const CORE_TAGS: [&str; 15] = [
    "binary",
    "bool",
    "float",
    "int",
    "map",
    "merge",
    "null",
    "omap",
    "pairs",
    "seq",
    "set",
    "str",
    "timestamp",
    "value",
    "yaml",
];

fn tag_name(tag: &Tag) -> Cow<'static, str> {
    let name = tag.suffix_in_namespace("tag:yaml.org,2002:");
    match name.and_then(|name| CORE_TAGS.iter().find(|core| **core == name.as_ref())) {
        Some(core) => Cow::Owned(format!("!!{core}")),
        None => Cow::Borrowed("(a local tag)"),
    }
}

/// The number of nodes in `value`.
fn count(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(count).sum::<usize>(),
        Value::Object(map) => 1 + map.values().map(count).sum::<usize>(),
        _ => 1,
    }
}

/// A copy of an anchored value, for an alias.
fn from_value(value: &Value, line: usize) -> Node {
    match value {
        Value::Array(items) => Node::Seq(items.iter().map(|v| from_value(v, line)).collect()),
        Value::Object(map) => Node::Map(
            map.iter()
                .map(|(k, v)| Key { json: k.clone(), written: k.clone(), line, value: from_value(v, line) })
                .collect(),
        ),
        scalar => Node::Scalar(scalar.clone(), line, String::new()),
    }
}

/// `resolve` of `yaml.v2` (`resolve.go`) for a plain scalar without a tag,
/// then the JSON `sigs.k8s.io/yaml` makes of the result.
fn resolve(text: &str) -> Value {
    match text {
        "y" | "Y" | "yes" | "Yes" | "YES" | "true" | "True" | "TRUE" | "on" | "On" | "ON" => return Value::Bool(true),
        "n" | "N" | "no" | "No" | "NO" | "false" | "False" | "FALSE" | "off" | "Off" | "OFF" => {
            return Value::Bool(false);
        }
        "" | "~" | "null" | "Null" | "NULL" => return Value::Null,
        // `+Inf`, `-Inf` and `NaN` cannot be written in JSON: an error in
        // `sigs.k8s.io/yaml`. A string here differs from serde-saphyr, which
        // refuses them too, so the stream is refused either way.
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" | "-.inf" | "-.Inf" | "-.INF" | ".nan" | ".NaN"
        | ".NAN" => return Value::String(format!("{text} (not representable in JSON)")),
        _ => {}
    }
    match text.as_bytes()[0] {
        b'.' => {
            if let Some(n) = parse_float(text).and_then(float) {
                return Value::Number(n);
            }
        }
        b'0'..=b'9' | b'+' | b'-' => {
            let plain: String = text.chars().filter(|&c| c != '_').collect();
            if let Some(n) = parse_int(&plain) {
                return Value::Number(n);
            }
            if is_yaml_float(&plain)
                && let Some(n) = parse_float(&plain).and_then(float)
            {
                return Value::Number(n);
            }
        }
        _ => {}
    }
    Value::String(text.to_owned())
}

/// `strconv.FormatFloat(f, 'g', -1, 32)`, which `sigs.k8s.io/yaml` uses for
/// a float key: the shortest `float32` digits, in exponent form below 1e-4
/// or from 1e6 (`1e+06`, `1.2345679e+08`).
fn go_float_key(f: f64) -> String {
    #[allow(clippy::cast_possible_truncation)]
    let f = f as f32;
    let sign = if f.is_sign_negative() { "-" } else { "" };
    let scientific = format!("{:e}", f.abs());
    let (mantissa, exponent) = scientific.split_once('e').expect("`{:e}` writes an exponent");
    let exponent: i32 = exponent.parse().expect("`{:e}` writes an integer exponent");
    let digits = mantissa.replace('.', "");
    if !(-4..6).contains(&exponent) {
        let mantissa = if digits.len() > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{mantissa}e{exponent_sign}{:02}", exponent.abs());
    }
    let point = usize::try_from(exponent + 1).unwrap_or(0);
    if exponent < 0 {
        let zeros = "0".repeat(exponent.unsigned_abs() as usize - 1);
        format!("{sign}0.{zeros}{digits}")
    } else if digits.len() <= point {
        format!("{sign}{digits}{}", "0".repeat(point - digits.len()))
    } else {
        format!("{sign}{}.{}", &digits[..point], &digits[point..])
    }
}

/// `strconv.ParseInt(s, 0, 64)`, then `strconv.ParseUint(s, 0, 64)`: an
/// optional sign (`ParseInt` only), then `0x`, `0o`, `0b` or a leading `0`
/// (octal) prefix, or decimal.
fn parse_int(s: &str) -> Option<Number> {
    let (negative, signed, digits) = match s.as_bytes().first()? {
        b'-' => (true, true, &s[1..]),
        b'+' => (false, true, &s[1..]),
        _ => (false, false, s),
    };
    let lower = digits.get(..2).map(str::to_ascii_lowercase);
    let (radix, digits) = match lower.as_deref() {
        Some("0x") => (16, &digits[2..]),
        Some("0o") => (8, &digits[2..]),
        Some("0b") => (2, &digits[2..]),
        _ if digits.len() > 1 && digits.starts_with('0') => (8, &digits[1..]),
        _ => (10, digits),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let magnitude = u128::from_str_radix(digits, radix).ok()?;
    if negative {
        let value = i128::try_from(magnitude).ok().map(|m| -m)?;
        return i64::try_from(value).ok().map(Number::from);
    }
    if let Ok(value) = i64::try_from(magnitude) {
        return Some(Number::from(value));
    }
    // `ParseUint` does not accept a sign.
    if signed {
        return None;
    }
    u64::try_from(magnitude).ok().map(Number::from)
}

/// `yamlStyleFloat` of `yaml.v2`:
/// `^[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?$`.
fn is_yaml_float(s: &str) -> bool {
    let s = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        Some(("", fraction)) => digits(fraction),
        Some((whole, fraction)) => digits(whole) && (fraction.is_empty() || digits(fraction)),
        None => digits(mantissa),
    };
    let exponent_ok = exponent.is_none_or(|e| digits(e.strip_prefix(['-', '+']).unwrap_or(e)));
    mantissa_ok && exponent_ok
}

/// `strconv.ParseFloat(s, 64)` for the spellings that reach it: `None` when
/// out of range (Go returns an error, and the scalar stays a string).
fn parse_float(s: &str) -> Option<f64> {
    let f: f64 = s.parse().ok()?;
    f.is_finite().then_some(f)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn values(yaml: &str) -> Vec<Value> {
        parse(yaml).unwrap_or_else(|p| panic!("{p:?}")).into_iter().map(|d| d.value).collect()
    }

    fn problems(yaml: &str) -> Vec<String> {
        parse(yaml).expect_err("expected problems").iter().map(ToString::to_string).collect()
    }

    #[test]
    fn octals_and_integral_floats_read_as_kubernetes_does() {
        assert_eq!(
            values("a: 0400\nb: 1.0\nc: 1e3\nd: 1.5\ne: -0.0\n"),
            [json!({
                "a": 256, "b": 1, "c": 1000, "d": 1.5, "e": -0.0
            })]
        );
    }

    #[test]
    fn empty_documents_are_skipped_and_lines_kept() {
        let docs = parse("# only a comment\n---\n---\na: 1\n---\n\n---\nb: 2\n").unwrap();
        assert_eq!(
            docs.iter().map(|d| (d.value.clone(), d.line)).collect::<Vec<_>>(),
            [(json!({"a": 1}), 4), (json!({"b": 2}), 8)]
        );
    }

    #[test]
    fn ambiguous_keys_are_problems() {
        assert_eq!(
            problems("on: x\n"),
            [
                "line 1: (document root): the unquoted key \"on\" is \"true\" for Kubernetes (YAML 1.1); quote it to keep it as written"
            ]
        );
        assert_eq!(problems("0400: x\n").len(), 1);
        // Same key either way: not a problem.
        assert_eq!(values("1: a\n-1: b\n'on': c\n"), [json!({"1": "a", "-1": "b", "on": "c"})]);
    }

    #[test]
    fn leading_zero_decimal_is_a_problem() {
        assert_eq!(
            problems("data:\n  pin: 08\n"),
            ["line 2: data.pin: Kubernetes (YAML 1.1) reads this unquoted value as a number, not a string; \
             quote it to keep a string, or write the number in plain decimal"]
        );
    }

    #[test]
    fn duplicate_merge_tags_and_complex_keys_are_problems() {
        assert_eq!(
            problems("a: 1\na: 2\n"),
            ["line 2: duplicate key \"a\"; Kubernetes would silently keep the last value"]
        );
        assert!(problems("b: &b {x: 1}\nm:\n  <<: *b\n")[0].contains("merge keys"));
        assert!(problems("a: !!binary aGVsbG8=\n")[0].contains("explicit YAML tag !!binary"));
        assert!(problems("a: !custom x\n")[0].contains("explicit YAML tag (a local tag) is not supported"));
        assert!(problems("? [a, b]\n: x\n")[0].contains("a sequence cannot be a mapping key"));
        assert!(problems("~: x\n")[0].contains("null cannot be a mapping key"));
        assert_eq!(values("a: !!str 0400\n"), [json!({"a": "0400"})]);
    }

    #[test]
    fn errors_do_not_quote_the_source() {
        let problems = problems("data:\n  password: \"s3cret\n");
        assert!(problems.iter().all(|p| !p.contains("s3cret")), "{problems:?}");
    }

    #[test]
    fn errors_are_fixed_sentences() {
        assert_eq!(problems("v: 1e400\n"), ["line 1: invalid YAML: a value cannot be read"]);
        assert_eq!(problems("a: [1, 2\nb: \"s3cret\"\n"), ["line 2: invalid YAML syntax at column 2"]);
    }

    #[test]
    fn alias_expansion_is_bounded() {
        let mut yaml = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
        for i in 1..8 {
            let p = i - 1;
            yaml.push_str(&format!(
                "a{i}: &a{i} [*a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}]\n"
            ));
        }
        assert!(problems(&yaml)[0].contains("aliases expand to more than"));
    }

    #[test]
    fn anchors_and_aliases_are_copied() {
        assert_eq!(values("a: &x [1, {b: 2}]\nc: *x\n"), [json!({"a": [1, {"b": 2}], "c": [1, {"b": 2}]})]);
    }

    #[test]
    fn go_integer_rules() {
        let n = |s: &str| parse_int(s).map(|n| n.to_string());
        assert_eq!(n("0400").as_deref(), Some("256"));
        assert_eq!(n("-012").as_deref(), Some("-10"));
        assert_eq!(n("0x1F").as_deref(), Some("31"));
        assert_eq!(n("-0X1F").as_deref(), Some("-31"));
        assert_eq!(n("0B101").as_deref(), Some("5"));
        assert_eq!(n("18446744073709551615").as_deref(), Some("18446744073709551615"));
        assert_eq!(n("+18446744073709551615"), None);
        assert_eq!(n("-9223372036854775809"), None);
        assert_eq!(n("08"), None);
        assert_eq!(n("0x"), None);
    }

    #[test]
    fn keys_are_compared_after_conversion() {
        for yaml in ["8080: a\n\"8080\": b\n", "0x1F90: a\n8080: b\n", "8080.0: a\n8080: b\n", "-0: a\n0: b\n"] {
            assert_eq!(
                problems(yaml),
                ["line 2: duplicate key \"8080\"; Kubernetes would silently keep the last value"
                    .replace("8080", if yaml.starts_with("-0") { "0" } else { "8080" })]
            );
        }
        assert!(problems("18446744073709551615: a\n")[0].contains("an integer beyond 2⁶³ cannot be a mapping key"));
        assert_eq!(values("1.5: a\n100000.5: b\n"), [json!({"1.5": "a", "100000.5": "b"})]);
    }

    #[test]
    fn float_keys_are_formatted_as_go_formats_float32() {
        let cases = [
            (1.5, "1.5"),
            (8080.0, "8080"),
            (0.1, "0.1"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (123_456_789.0, "1.2345679e+08"),
            (1e6, "1e+06"),
            (999_999.0, "999999"),
            (-1.5, "-1.5"),
            (-0.0, "-0"),
            (0.0, "0"),
            (1e20, "1e+20"),
            (3.4e38, "3.4e+38"),
        ];
        for (f, key) in cases {
            assert_eq!(go_float_key(f), key, "{f}");
        }
    }

    #[test]
    fn go_float_rules() {
        assert!(is_yaml_float("1."));
        assert!(is_yaml_float(".5"));
        assert!(is_yaml_float("-1.5e+3"));
        assert!(is_yaml_float("08"));
        assert!(!is_yaml_float("1e"));
        assert!(!is_yaml_float("."));
        assert!(!is_yaml_float("1.2.3"));
        assert_eq!(resolve("1e400"), json!("1e400"));
    }
}
