//! Keeps `docs/tutorial/README.md` true against the current repository.
//!
//! Every fenced block in the tutorial is preceded by a marker comment that
//! says how to check it:
//!
//! - `<!-- check: source <step> -->`: the block is `steps/<step>.rs`, exactly.
//! - `<!-- check: snippet <step> -->`: the block appears verbatim in `steps/<step>.rs`.
//! - `<!-- check: stdout <step> -->`: the block is what `<step>` prints.
//! - `<!-- check: file <step> <path> -->`: the block appears verbatim in the
//!   file `<step>` writes at `<path>`.
//! - `<!-- check: input <path> -->`: the block is the file `<path>` of
//!   this crate, exactly (a CRD, a chart file the tutorial copies).
//! - `<!-- check: compile_fail -->`: the block appears verbatim in a
//!   `compile_fail` doctest of `src/lib.rs`, which `cargo test` runs.
//! - `<!-- check: skip -->`: not checked (shell commands, illustrations).
//!
//! Each step runs in its own directory, with a copy of `charts/` and an
//! empty `dist/`.
//!
//! The steps that run Helm (their source uses `cdk8s_helm::`) need Helm
//! 4.3.3 on `PATH`: their outputs are checked by an `#[ignore]` test, which
//! the CI runs with the real Helm. Their sources are always checked.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const README: &str = include_str!("../../../docs/tutorial/README.md");
const MANIFEST_DIR: &str = env!("CARGO_MANIFEST_DIR");

struct Block {
    line: usize,
    marker: Vec<String>,
    content: String,
}

/// Fenced blocks, each with the words of the marker on the closest
/// non-empty line above it.
fn blocks(markdown: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut lines = markdown.lines().enumerate();
    let mut previous = "";
    while let Some((index, line)) = lines.next() {
        if !line.starts_with("```") {
            if !line.trim().is_empty() {
                previous = line;
            }
            continue;
        }
        let marker = previous
            .strip_prefix("<!-- check:")
            .and_then(|rest| rest.strip_suffix("-->"))
            .map(|words| words.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default();
        let mut content = String::new();
        for (_, line) in lines.by_ref() {
            if line.starts_with("```") {
                break;
            }
            content.push_str(line);
            content.push('\n');
        }
        blocks.push(Block { line: index + 1, marker, content });
        previous = "";
    }
    blocks
}

struct Run {
    dir: PathBuf,
    stdout: String,
}

fn run(step: &str) -> Run {
    // All step binaries are built next to each other.
    let bin = Path::new(env!("CARGO_BIN_EXE_step03")).with_file_name(format!("{step}{}", env::consts::EXE_SUFFIX));
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("tutorial").join(step);
    let _ = fs::remove_dir_all(&dir);
    copy_dir(&Path::new(MANIFEST_DIR).join("charts"), &dir.join("charts"));
    let output = Command::new(&bin).current_dir(&dir).output().unwrap_or_else(|e| panic!("{}: {e}", bin.display()));
    assert!(output.status.success(), "{step} failed: {}", String::from_utf8_lossy(&output.stderr));
    Run { dir, stdout: String::from_utf8(output.stdout).unwrap() }
}

/// Runs each step at most once; several blocks may check the same run.
fn run_once<'a>(runs: &'a mut BTreeMap<String, Run>, step: &str) -> &'a Run {
    runs.entry(step.to_owned()).or_insert_with(|| run(step))
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn read(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn uses_helm(step: &str) -> bool {
    read(Path::new(MANIFEST_DIR).join("steps").join(format!("{step}.rs"))).contains("cdk8s_helm::")
}

#[test]
fn tutorial_matches_its_programs() {
    check(false);
}

#[test]
#[ignore = "needs Helm 4.3.3 on PATH"]
fn tutorial_matches_its_helm_programs() {
    check(true);
}

/// Checks every block, or with `helm` only the outputs of the steps that
/// run Helm, and runs every program of that group.
fn check(helm: bool) {
    let steps = Path::new(MANIFEST_DIR).join("steps");
    let mut runs: BTreeMap<String, Run> = BTreeMap::new();
    let mut referenced = Vec::new();
    let mut failures = Vec::new();

    for block in blocks(README) {
        let words: Vec<&str> = block.marker.iter().map(String::as_str).collect();
        let at = format!("README.md:{}", block.line);
        if let ["source" | "snippet" | "stdout" | "file", step, ..] = words.as_slice() {
            referenced.push(step.to_string());
        }
        let runs_helm = matches!(words.as_slice(), ["stdout" | "file", step, ..] if uses_helm(step));
        if runs_helm != helm {
            continue;
        }
        match words.as_slice() {
            ["skip"] => {}
            ["compile_fail"] => {
                // Doc comment lines without their `//! ` prefix.
                let docs: String = read(Path::new(MANIFEST_DIR).join("src/lib.rs"))
                    .lines()
                    .filter_map(|line| line.strip_prefix("//!"))
                    .map(|line| format!("{}\n", line.strip_prefix(' ').unwrap_or(line)))
                    .collect();
                if !docs.contains(&block.content) {
                    failures.push(format!("{at}: not found in the doctests of src/lib.rs"));
                }
            }
            ["input", path] => {
                if block.content != read(Path::new(MANIFEST_DIR).join(path)) {
                    failures.push(format!("{at}: differs from {path}"));
                }
            }
            ["source", step] => {
                if block.content != read(steps.join(format!("{step}.rs"))) {
                    failures.push(format!("{at}: differs from steps/{step}.rs"));
                }
            }
            ["snippet", step] => {
                if !read(steps.join(format!("{step}.rs"))).contains(&block.content) {
                    failures.push(format!("{at}: not found in steps/{step}.rs"));
                }
            }
            ["stdout", step] => {
                let stdout = &run_once(&mut runs, step).stdout;
                if block.content.trim_end() != stdout.trim_end() {
                    failures.push(format!("{at}: {step} printed\n{stdout}"));
                }
            }
            ["file", step, path] => {
                let written = read(run_once(&mut runs, step).dir.join(path));
                if !written.contains(&block.content) {
                    failures.push(format!("{at}: not found in {path} written by {step}:\n{written}"));
                }
            }
            _ => failures.push(format!("{at}: missing or unknown <!-- check: … --> marker {words:?}")),
        }
    }

    // Every program is used by the tutorial, and runs.
    for entry in fs::read_dir(&steps).unwrap() {
        let file = entry.unwrap().file_name().into_string().unwrap();
        if let Some(step) = file.strip_suffix(".rs").filter(|s| s.starts_with("step")) {
            if !referenced.iter().any(|s| s == step) {
                failures.push(format!("steps/{file} is not used by the tutorial"));
            }
            if uses_helm(step) == helm {
                run_once(&mut runs, step);
            }
        }
    }

    assert!(failures.is_empty(), "docs/tutorial/README.md is out of date:\n\n{}", failures.join("\n\n"));
}

#[test]
fn generated_team_types_are_up_to_date() {
    let crd = include_str!("../crds/team.yaml");
    let committed = include_str!("../steps/team.rs");
    let generated = cdk8s_crdgen::generate("team.yaml", crd, &Default::default()).unwrap();
    assert!(
        generated == committed,
        "steps/team.rs is stale; regenerate it with:\n\
         cargo run -p cdk8s-crdgen -- examples/tutorial/crds/team.yaml -o examples/tutorial/steps/team.rs"
    );
}

#[test]
fn tutorial_installs_the_workspace_k8s_openapi() {
    let workspace = read(Path::new(MANIFEST_DIR).join("../../Cargo.toml"));
    let version = workspace
        .lines()
        .find_map(|line| line.strip_prefix("k8s-openapi = \""))
        .and_then(|rest| rest.split('"').next())
        .expect("k8s-openapi in [workspace.dependencies]");
    assert!(
        README.contains(&format!("cargo add k8s-openapi@{version} ")),
        "the tutorial must install k8s-openapi {version}"
    );
}
