# The project template

`app/` is what [cargo-generate](https://cargo-generate.github.io/cargo-generate/) copies into a new project:

```bash
cargo generate cdk8s-rs/cdk8s-rs templates/app
```

This page is for those who maintain it. The [README of the repository](../README.md#getting-started) is for its users.

## The files

| File | Role |
|---|---|
| `../cargo-generate.toml` | Selects `app/` when the command does not |
| `app/cargo-generate.toml` | What is copied, and the scripts below. It is not copied |
| `app/name.rhai` | Asks for the name of the project and checks it, before cargo-generate creates the directory. It is not copied |
| `app/keep_name.rhai` | Keeps this name if something replaces it later, and says so. cargo-generate 0.23 already ignores the other name, without a message. It is not copied |
| `app/LICENSE` | The license of the files that are copied. It is not copied |
| `app/Cargo.toml.liquid` | Copied as `Cargo.toml`. Under this name, Cargo would read it in the projects that depend on this repository with Git, and complain about the name of the package |
| The rest of `app/` | Copied. Only `{{project-name}}` is replaced, by the name or its kebab case |
| `expected/my-app.yaml` | What the project `my-app` writes |
| `test.sh` | The tests. `terminal.py` answers the question for them |

`app/` follows the default style of rustfmt, not the one of this repository: it is formatted in the user's project.

## Testing

```bash
templates/test.sh
```

It generates projects from your working tree into a temporary directory, and checks them in four parts:

- `render`: the question, the names and the files, without compiling;
- `published`: with the crates of crates.io, as the user gets them;
- `repository`: with the crates of this repository, to find what would break the template before a release;
- `kubernetes`: with each version of Kubernetes that `app/Cargo.toml.liquid` announces.

`templates/test.sh render` runs only one. `published` and `repository` also follow several people who share the project with Git:
clones, branches and merges, with the commands that the README of the project gives.

The CI runs the first three on Linux, macOS and Windows, `published` and `repository` with the oldest Rust supported, and
`render` with the oldest cargo-generate supported. It runs `kubernetes` on Linux only.

A fifth part runs only when you ask for it, on Linux or macOS:

- `readme`: what the [README](../README.md#with-the-template-recommended) tells a new user to do, with the template that
  is on GitHub, not yours, and the cargo-generate that you have. Run it from an up-to-date `main`: it compares the result
  with the expected manifests of your files.

On Windows, set `TMPDIR` to a short directory, such as `C:/t`, for the longest names.

### Every week

The projects have no `Cargo.lock`, and the README installs the latest cargo-generate: both can break without a change
here. Two workflows share the work:

| Workflow | When | What |
|---|---|---|
| `template.yml` | Pull requests and `main` | Its six jobs, with the versions written in the file |
| `weekly.yml` | Mondays, or by hand | `readme` and `render`, with the latest cargo-generate and Rust. The six jobs again, with the latest Rust except in `msrv` |

When `weekly` fails, GitHub writes to the person who last changed its schedule, or who enabled it again. To run it by
hand: *Actions*, *weekly*, *Run workflow*. Do not make it a required check: a pull request cannot fix what it finds.
`template.yml` has no schedule, so that the pause described below never stops the checks of the pull requests.

Started from another branch, the job `readme` still checks `main`, as it is on GitHub. Only the six jobs check the branch.

**After 60 days without activity in the repository**, GitHub disables `weekly`, and no longer runs it. To start it again:
*Actions*, *weekly*, *Enable workflow*, then *Run workflow* to catch up. Look at it when you come back to the project
after a break.

### By hand, on Windows

Python has no terminal for Windows, so `test.sh` does not answer the question there. When `app/name.rhai` changes, do it
once in PowerShell and once in Git Bash, from an empty directory, with the branch to test:

```bash
cargo generate --git https://github.com/cdk8s-rs/cdk8s-rs --branch <branch> templates/app
```

1. Answer `2048`, then `con`: the question comes back with the reason. Press Ctrl-C: the directory is still empty.
2. Run the command again and answer `my-app`: the project is there, without another question.
3. In `my-app`, run `cargo run`, commit, and run it again: `git status` shows nothing.

### To look at the result

```bash
cargo generate --path . templates/app --name my-app --destination /tmp
```

## After a release

The template depends on published crates. So update it **after** the publication, never before:

1. In `app/Cargo.toml.liquid`, set the version of `cdk8s-core`, and if they changed, the version of `k8s-openapi`, the
   list `# Kubernetes versions:`, and `rust-version`.
2. Adapt the code if the new version needs it, and run `templates/test.sh`.

For a patch release, nothing needs to change. Between a new minor version in the workspace and its publication, `test.sh`
skips the `repository` part, and says so: Cargo would use the published crates in its place.

A patch release can change the style of the YAML, but not its values. If the repository then writes another text than the
published crates, put it in `expected/repository.yaml` until the release, and explain it in the pull request.

## License

The files that a project receives are under the [0BSD license](app/LICENSE), which its README links to. The others
(`cargo-generate.toml`, the scripts, the tests, this page) are under the license of the repository.
