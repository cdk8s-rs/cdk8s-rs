# Contributing to cdk8s-rs

Bug reports, questions and pull requests are welcome. The project is a prototype with one maintainer: a small, focused
change is the easiest to review.

To report a vulnerability, follow [SECURITY.md](SECURITY.md) instead of opening an issue.

## Reporting a bug

Open an issue with the smallest program or YAML that shows the problem, what you expected, what you got, and your
versions of cdk8s-rs (the commit), Rust and, if it matters, Helm. Remove secrets and internal names first.

## Proposing a change

For a fix, a test or a documentation change, open a pull request directly. For a new feature, a new dependency or a
change to the public API, open an issue first, so that we agree on the direction. The
[scope](docs/ARCHITECTURE.md#7-prototype-scope-and-non-goals) says what the project does not aim to do.

1. Fork the repository, and create a branch from `main`.
2. Make one change per pull request, with its tests. A bug fix has a test that fails without the fix.
3. Update the documentation if the behavior changes.
4. Run the checks below.
5. In the pull request, say what changes and why, and name the checks you could not run.

## Setting up

You need Git and a recent stable Rust, with `rustfmt` and `clippy`. The CI uses Rust 1.101.0. The crates also support
Rust 1.89.

Some tests need Helm 4.3.3, exactly. They are ignored by default, and the CI runs them on every pull request.

## Checks

The usual ones:

```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

With Helm:

```bash
CDK8S_HELM=/path/to/helm cargo test --locked -p cdk8s-helm -- --include-ignored
```

The CI also checks each feature set, the documentation, the crate boundaries, the oldest supported Rust, macOS and
Windows. The full list of commands is in [AGENTS.md](AGENTS.md#3-validation).

Some files are generated, or hold the expected output of a test. Do not edit them by hand: the first lines of the test
that fails say how to write them again. Do it only when the change of output is intended, and explain it in the pull
request. Never do it for `crates/cdk8s-core/tests/fixtures/frozen-generated`, which checks compatibility.

## Rules to know

- `unsafe` code is forbidden, and there is no Node.js or JavaScript in the repository.
- Error messages never quote a value, a manifest or the output of a tool.
- Test data is written for the tests, or comes from a public project whose license allows it. In the second case, add it
  to the `NOTICE` file of the directory that holds it. Never copy anything from a private repository.
- Do not port code from a project under another license, such as the GPL.

[ARCHITECTURE.md](docs/ARCHITECTURE.md) explains the design. [AGENTS.md](AGENTS.md) has the detailed rules. It is
written for coding agents, and its technical rules apply to everyone. If you use such a tool, you remain responsible for
what you submit: read it, understand it and test it.

## License

The project is under the [Apache License 2.0](LICENSE). Unless you say otherwise, what you submit is under the same
license, as its section 5 states. There is no other agreement to sign.
