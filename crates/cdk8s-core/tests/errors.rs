//! The text of [`Error`]: its `Debug`, which a program prints when `main`
//! returns the error and which `unwrap` puts in its panic, is its `Display`.

use std::error::Error as _;
use std::io;
use std::path::PathBuf;

use cdk8s_core::{App, Chart, Error};

/// The error of an app with one chart per namespace given.
fn invalid(namespaces: &[&str]) -> Error {
    let mut app = App::new();
    for (i, namespace) in namespaces.iter().enumerate() {
        app.add(Chart::new(format!("chart{i}")).namespace(*namespace));
    }
    app.synthesize().unwrap_err()
}

/// Both forms of `Debug`, checked to be the `Display`.
fn shown(error: &Error) -> String {
    let display = error.to_string();
    assert_eq!(format!("{error:?}"), display);
    assert_eq!(format!("{error:#?}"), display);
    display
}

#[test]
fn one_problem_has_its_own_line() {
    let error = invalid(&["Demo"]);
    let Error::Invalid(problems) = &error else { panic!("{error}") };
    assert_eq!(problems.len(), 1);
    assert_eq!(shown(&error), format!("synthesis failed with 1 problem(s):\n  - {}", problems[0]));
    assert!(error.source().is_none());
}

#[test]
fn several_problems_have_one_line_each() {
    let error = invalid(&["Demo", "a_b", "-"]);
    let Error::Invalid(problems) = &error else { panic!("{error}") };
    assert_eq!(problems.len(), 3);
    let text = shown(&error);
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("synthesis failed with 3 problem(s):"));
    for problem in problems {
        assert_eq!(lines.next(), Some(format!("  - {problem}").as_str()));
    }
    assert_eq!(lines.next(), None);

    let Error::Invalid(problems) = error else { unreachable!() };
    let text = shown(&Error::Output(problems));
    assert!(text.starts_with("refusing to write the output directory, 3 problem(s):\n  - "), "{text}");
    assert_eq!(text.lines().count(), 4);
}

/// An operating system's error: its code, and so its text, is kept.
fn system_error() -> io::Error {
    io::Error::from_raw_os_error(2)
}

#[test]
fn a_system_error_shows_its_path_and_keeps_its_source() {
    let path = || PathBuf::from("dist");
    let io = Error::Io { path: path(), source: system_error() };
    assert_eq!(shown(&io), format!("dist: {}", system_error()));

    let rollback = vec![(PathBuf::from("dist/a.yaml"), system_error())];
    let incomplete = Error::Incomplete { path: path(), source: system_error(), rollback };
    let text = shown(&incomplete);
    assert!(
        text.starts_with(&format!("dist: {}; undoing the changes also failed (dist/a.yaml: ", system_error())),
        "{text}"
    );

    for error in [io, incomplete] {
        let source = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
        assert_eq!(source.raw_os_error(), Some(2));
    }
}

#[test]
fn an_error_of_the_emitter_shows_its_message() {
    let error = Error::Yaml("message".into());
    assert_eq!(shown(&error), "YAML serialization failed: message");
    assert!(error.source().is_none());
}
