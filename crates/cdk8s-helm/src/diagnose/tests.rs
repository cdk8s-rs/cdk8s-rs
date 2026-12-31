//! The classification of Helm's stderr, on the forms Helm 4.3.3 writes (as
//! it wrote them on a chart written for these tests), and on stderr a chart
//! or values could forge. `tests/diagnostics.rs` runs the real Helm.

use serde_json::json;

use super::*;

/// Put where a value, a key or a template's message would be.
const MARKER: &str = "SECRET-MARKER-7f3a";

fn facts() -> ChartFacts<'static> {
    ChartFacts {
        name: Some("cache".into()),
        files: vec![
            "Chart.yaml",
            "values.yaml",
            "values.schema.json",
            "templates/deployment.yaml",
            "templates/fail.yaml",
            "charts/sub/templates/x.yaml",
        ],
        schema: Some(json!({
            "type": "object",
            "properties": {
                "replicaCount": { "type": "integer" },
                "config": { "type": "object", "properties": { "maxMemory": { "type": "string" } } },
                "podSecurityContext": { "type": "object" },
                "labels": {
                    "type": "object",
                    "additionalProperties": { "type": "object", "properties": { "owner": { "type": "string" } } }
                },
                "hosts": { "type": "array", "items": { "type": "object", "properties": { "name": {} } } },
                "a~b/c": { "type": "string" },
                "deep": { "$ref": "#/definitions/x" }
            }
        })),
    }
}

fn classify_text(stderr: &str) -> Option<RenderFailure> {
    classify(stderr, &facts())
}

fn schema_error(lines: &[&str]) -> String {
    format!("Error: {SCHEMA_ERROR}\ncache:\n{}\n\n", lines.join("\n"))
}

/// The pointers of a schema classification, or a panic.
fn pointers(stderr: &str) -> Vec<String> {
    match classify_text(stderr) {
        Some(RenderFailure::ValuesSchema(v)) => v.pointers().to_vec(),
        other => panic!("not a schema classification: {other:?}"),
    }
}

/// No marker in what is shown, by `Display`, `Debug` or an accessor, and
/// bounded.
fn assert_safe(failure: &RenderFailure) {
    let mut texts = vec![failure.to_string(), format!("{failure:?}"), format!("{failure:#?}")];
    match failure {
        RenderFailure::ValuesSchema(v) => {
            texts.push(v.chart().to_owned());
            texts.extend(v.pointers().iter().cloned());
            texts.push(v.count().to_string());
        }
        RenderFailure::Fail(at)
        | RenderFailure::Execution(at)
        | RenderFailure::Parse(at)
        | RenderFailure::InvalidYaml(at) => {
            texts.extend([at.template().to_owned(), format!("{:?}", at.line()), format!("{:?}", at.column())]);
        }
    }
    for text in texts {
        assert!(!text.contains(MARKER), "{text}");
        assert!(text.len() <= 2048, "{} bytes", text.len());
    }
}

// The forms of Helm 4.3.3.

#[test]
fn a_value_refused_by_the_schema_names_its_place_not_the_value() {
    let stderr =
        schema_error(&[&format!("- at '/config/maxMemory': '{MARKER}' does not match pattern '^[0-9]+(kb|mb|gb)$'")]);
    let failure = classify_text(&stderr).unwrap();
    assert_safe(&failure);
    assert_eq!(failure.to_string(), "the values do not match the schema of the chart cache at /config/maxMemory");
    let RenderFailure::ValuesSchema(violations) = failure else { unreachable!() };
    assert_eq!((violations.chart(), violations.count()), ("cache", 1));
    // Positive control: the marker was there to be leaked.
    assert!(stderr.contains(MARKER));
}

#[test]
fn an_unknown_key_at_the_root_is_the_root_not_the_key() {
    let stderr = schema_error(&[&format!("- at '': additional properties '{MARKER}' not allowed")]);
    let failure = classify_text(&stderr).unwrap();
    assert_safe(&failure);
    assert_eq!(failure.to_string(), "the values do not match the schema of the chart cache at the root");
}

#[test]
fn every_component_the_schema_does_not_declare_is_hidden() {
    let place = |pointer: &str| pointers(&schema_error(&[&format!("- at '{pointer}': got string, want integer")]));
    assert_eq!(place("/replicaCount"), ["/replicaCount"]);
    // An object without declared properties: its key came from the values.
    assert_eq!(place(&format!("/podSecurityContext/{MARKER}")), ["/podSecurityContext/[…]"]);
    // A key the values chose, then the schema of its additional properties.
    assert_eq!(place(&format!("/labels/{MARKER}/owner")), ["/labels/[…]/owner"]);
    assert_eq!(place(&format!("/{MARKER}/config")), ["/[…]/[…]"]);
    // An index into an array of the schema is hidden; the items' properties are not.
    assert_eq!(place("/hosts/0/name"), ["/hosts/[…]/name"]);
    assert_eq!(place("/replicaCount/0"), ["/replicaCount/[…]"]);
    // `~1` and `~0` are decoded; a declared name with other characters is hidden.
    assert_eq!(place("/a~0b~1c"), ["/[…]"]);
    // `$ref` is not followed: what is below is hidden.
    assert_eq!(place("/deep/x"), ["/deep/[…]"]);
}

#[test]
fn many_violations_are_bounded_and_counted() {
    let places =
        ["/replicaCount", "/config", "/config/maxMemory", "/podSecurityContext", "/labels", "/hosts", "/hosts/0"];
    let lines: Vec<String> =
        (0..1000).map(|i| format!("- at '{}': got string, want object", places[i % places.len()])).collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let failure = classify_text(&schema_error(&lines)).unwrap();
    assert_safe(&failure);
    let RenderFailure::ValuesSchema(ref violations) = failure else { unreachable!() };
    assert_eq!(
        violations.pointers(),
        ["/replicaCount", "/config", "/config/maxMemory", "/podSecurityContext", "/labels"]
    );
    assert_eq!(violations.count(), 1000);
    assert!(failure.to_string().ends_with("/labels and 995 more"), "{failure}");
}

#[test]
fn a_long_pointer_is_cut() {
    // 16 declared properties of 30 bytes each, nested: under the 512 bytes
    // read, over the 200 shown.
    let names: Vec<String> = (0..16).map(|i| format!("{i:02}{}", "p".repeat(28))).collect();
    let mut schema = json!({ "type": "string" });
    for name in names.iter().rev() {
        schema = json!({ "type": "object", "properties": { name.clone(): schema } });
    }
    let facts = ChartFacts { schema: Some(schema), ..facts() };
    let stderr = schema_error(&[&format!("- at '/{}': got string, want integer", names.join("/"))]);
    let Some(RenderFailure::ValuesSchema(violations)) = classify(&stderr, &facts) else { panic!() };
    let shown = &violations.pointers()[0];
    assert!(shown.ends_with("/…"), "{shown}");
    assert!(shown.len() <= MAX_POINTER + "/…".len(), "{} bytes", shown.len());
}

#[test]
fn a_template_that_failed_on_purpose_is_located_without_its_message() {
    let stderr = format!(
        "Error: execution error at (cache/templates/fail.yaml:12:3): the password {MARKER} is required\n\n\
         Use --debug flag to render out invalid YAML\n"
    );
    let failure = classify_text(&stderr).unwrap();
    assert_safe(&failure);
    assert_eq!(
        failure.to_string(),
        "the template cache/templates/fail.yaml:12:3 stopped the render (`fail` or `required`)"
    );
    let RenderFailure::Fail(at) = failure else { unreachable!() };
    assert_eq!((at.template(), at.line(), at.column()), ("cache/templates/fail.yaml", Some(12), Some(3)));
}

#[test]
fn a_template_that_failed_while_it_ran() {
    let stderr = format!(
        "Error: cache/templates/deployment.yaml:1:10\n  executing \"cache/templates/deployment.yaml\" at \
         <.Values.{MARKER}.deeper>:\n    nil pointer evaluating interface {{}}.deeper\n\n\
         Use --debug flag to render out invalid YAML\n"
    );
    let failure = classify_text(&stderr).unwrap();
    assert_safe(&failure);
    assert_eq!(failure.to_string(), "the template cache/templates/deployment.yaml:1:10 failed while it ran");
    // The second line must name the same template.
    let other =
        stderr.replacen("executing \"cache/templates/deployment.yaml\"", "executing \"cache/templates/fail.yaml\"", 1);
    assert_eq!(classify_text(&other), None);
    assert_eq!(classify_text("Error: cache/templates/deployment.yaml:1:10\n"), None);
}

#[test]
fn a_template_that_does_not_parse_and_one_that_renders_invalid_yaml() {
    let parse = format!("Error: parse error at (cache/templates/fail.yaml:7): function \"{MARKER}\" not defined\n");
    let failure = classify_text(&parse).unwrap();
    assert_safe(&failure);
    assert_eq!(failure.to_string(), "the template cache/templates/fail.yaml:7 does not parse");

    let yaml = format!(
        "Error: YAML parse error on cache/charts/sub/templates/x.yaml: error converting YAML to JSON: yaml: \
         line 4: {MARKER}\n"
    );
    let failure = classify_text(&yaml).unwrap();
    assert_safe(&failure);
    assert_eq!(failure.to_string(), "the template cache/charts/sub/templates/x.yaml rendered YAML that does not parse");
}

// What the chart or the values could forge, and what does not check.

#[test]
fn a_template_path_must_be_a_file_of_the_chart_under_its_name() {
    let at = |path: &str| classify_text(&format!("Error: execution error at ({path}:1:1): message\n"));
    assert!(at("cache/templates/fail.yaml").is_some());
    for path in [
        "cache/templates/missing.yaml",
        "other/templates/fail.yaml",
        "cache/../cache/templates/fail.yaml",
        "cache/./templates/fail.yaml",
        "cache//templates/fail.yaml",
        "/cache/templates/fail.yaml",
        "cache/templates/fail.yaml/",
        "cache",
        "cache/Chart.yaml ",
        "cache/templates/f ail.yaml",
        "cache/templates/fail(1).yaml",
        "cache/templates/fäil.yaml",
        &format!("cache/{}", "x/".repeat(120)),
    ] {
        assert_eq!(at(path), None, "{path}");
    }
    // A chart whose name could not be read, or is not a plain name.
    assert_eq!(
        classify(
            "Error: execution error at (cache/templates/fail.yaml:1:1): m\n",
            &ChartFacts { name: None, ..facts() }
        ),
        None
    );
}

#[test]
fn lines_and_columns_are_plain_numbers() {
    for location in
        ["fail.yaml:x:1", "fail.yaml:1:-1", "fail.yaml:1e3:1", "fail.yaml:1234567890:1", "fail.yaml::1", "fail.yaml:1"]
    {
        let stderr = format!("Error: execution error at (cache/templates/{location}): m\n");
        assert_eq!(classify_text(&stderr), None, "{location}");
    }
}

#[test]
fn malformed_pointers_give_no_classification() {
    for pointer in [
        "config/maxMemory",
        "/config/it's",
        "/config/~2",
        "/config/~",
        &"/a".repeat(MAX_COMPONENTS + 1),
        &format!("/{}", "a".repeat(MAX_RAW_POINTER)),
    ] {
        let stderr = schema_error(&[&format!("- at '{pointer}': got string, want integer")]);
        assert_eq!(classify_text(&stderr), None, "{pointer}");
    }
    assert_eq!(classify_text(&schema_error(&["- at '/config' no separator"])), None);
    assert_eq!(classify_text(&schema_error(&["- at /config: unquoted"])), None);
}

#[test]
fn injected_lines_give_no_classification_or_only_checked_facts() {
    // A value holding a line break: the next line is not in the list's form.
    let broken = schema_error(&[&format!("- at '/config/maxMemory': 'a\n{MARKER}' does not match pattern 'x'")]);
    assert_eq!(classify_text(&broken), None);
    // A value forging a second `Error: ` line.
    let forged = schema_error(&[&format!(
        "- at '/replicaCount': 'a\nError: execution error at (cache/templates/fail.yaml:1:1): {MARKER}'"
    )]);
    assert_eq!(classify_text(&forged), None);
    // A template's message forging a schema error after its own.
    let fail = format!(
        "Error: execution error at (cache/templates/fail.yaml:1:1): x\nError: {SCHEMA_ERROR}\ncache:\n- at '/{MARKER}': y\n"
    );
    assert_eq!(classify_text(&fail), None);
    // A value forging a well-formed line: it can only name what the schema
    // declares; its keys and digits stay hidden.
    let forged = schema_error(&[&format!("- at '/replicaCount': 'a\n- at '/{MARKER}/config': x' got string")]);
    if let Some(failure) = classify_text(&forged) {
        assert_safe(&failure);
    }
    let forged = schema_error(&["- at '/replicaCount': 'pin\n- at '/hosts/123456789': x' got string"]);
    let shown = pointers(&forged);
    assert_eq!(shown, ["/replicaCount", "/hosts/[…]"]);
    assert!(shown.iter().all(|p| !p.contains("123456789")), "{shown:?}");
    // Anything after the list, once it ended.
    let after = format!("{}{MARKER}\n", schema_error(&["- at '/replicaCount': got string, want integer"]));
    assert_eq!(classify_text(&after), None);
}

#[test]
fn a_schema_error_of_another_chart_or_without_a_schema_gives_none() {
    let stderr = format!("Error: {SCHEMA_ERROR}\nsub:\n- at '/replicaCount': got string, want integer\n");
    assert_eq!(classify_text(&stderr), None);
    let ours = schema_error(&["- at '/replicaCount': got string, want integer"]);
    assert_eq!(classify(&ours, &ChartFacts { schema: None, ..facts() }), None);
    assert_eq!(classify_text(&format!("Error: {SCHEMA_ERROR}\ncache:\n\n")), None);
}

#[test]
fn unknown_forms_give_none() {
    for stderr in [
        "",
        "\n\n",
        "level=WARN msg=\"something\"\n",
        "Error: something else happened\n",
        "Error: template: cache/templates/fail.yaml:1:1: an older form\n",
        "error: execution error at (cache/templates/fail.yaml:1:1): lowercase\n",
        "Error: execution error at cache/templates/fail.yaml:1:1: no parentheses\n",
        "Error: parse error at (cache/templates/fail.yaml:1:1): a column\n",
        "Error: YAML parse error on cache/templates/fail.yaml\n",
        "Error: validation: chart.metadata.version \"x\" is invalid\n",
    ] {
        assert_eq!(classify_text(stderr), None, "{stderr:?}");
    }
}
