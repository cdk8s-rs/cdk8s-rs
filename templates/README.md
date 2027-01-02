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
| `app/cargo-generate.toml`, `app/names.rhai` | The questions, and the names: which ones are refused, and the one of the chart. They are not copied |
| `app/Cargo.toml.liquid` | Copied as `Cargo.toml`. Under this name, Cargo would read it in the projects that depend on this repository with Git, and complain about the name of the package |
| The rest of `app/` | Copied, with `{{project-name}}`, `{{chart_name}}` and `{{namespace}}` replaced |
| `expected/my-app.yaml` | What the project `my-app` writes |
| `test.sh` | The tests |

`app/` follows the default style of rustfmt, not the one of this repository: it is formatted in the user's project.

## Testing

```bash
templates/test.sh
```

It generates projects from your working tree into a temporary directory, and checks them in three parts:

- `published`: with the crates of crates.io, as the user gets them;
- `repository`: with the crates of this repository, to find what would break the template before a release;
- `kubernetes`: with each version of Kubernetes that `app/Cargo.toml.liquid` announces.

`templates/test.sh published` runs only one. The first two also follow several people who share the project with Git:
clones, branches and merges, with the commands that the README of the project gives.

The CI runs these two on Linux, macOS and Windows, and with the oldest Rust supported. It runs `kubernetes` on Linux
only. All of them run every week too: the projects have no `Cargo.lock`, so a new version of a dependency can break them
without a change here.

To look at the result:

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

The files that a project receives are under the [0BSD license](app/LICENSE). The others (`cargo-generate.toml`,
`names.rhai`, `test.sh`, this page) are under the license of the repository.
