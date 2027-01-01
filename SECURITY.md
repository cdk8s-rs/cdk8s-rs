# Security policy

## Supported versions

cdk8s-rs is a prototype (`0.x`). Security fixes are made against the latest state of the `main` branch and included in a
subsequent release. Previous releases are not maintained.

## Reporting a vulnerability

Please do not describe the problem in a public issue, discussion or pull request.

Look at the [Security tab](https://github.com/cdk8s-rs/cdk8s-rs/security) of this repository:

- if it has a **Report a vulnerability** button, use it: only you and the maintainer see the report;
- if it does not, open an issue that says only that you have a vulnerability to report, with no detail at all. The
  maintainer then opens a private security advisory on GitHub and invites you to it. Give the details there.

In the private report, please include:

- the crate and the commit you use, and your operating system;
- the smallest program, chart, CRD or YAML that shows the problem;
- what an attacker controls, and what they gain.

Use made-up data: no real manifest, credential or host name.

One person maintains this project: you will get an answer as soon as possible, but no delay is guaranteed. The advisory
credits you if you wish.

## What counts as a vulnerability

For example:

- a file written, replaced or deleted outside the output directory, or through a symbolic link on Unix;
- a value, a rendered manifest or Helm's output shown by an ordinary error or by `Debug`, although the documentation
  says it is not. The accessors named `*_sensitive` give this content on purpose;
- chart values written to disk, or passed to Helm in its arguments or its environment;
- a CRD that makes `cdk8s-crdgen` generate code other than the types it describes, or write outside its output
  directory;
- a crafted chart, CRD or YAML that is accepted with another meaning than the one Kubernetes or Helm gives it, in a way
  an attacker can use.

These are not vulnerabilities of cdk8s-rs:

- what your own program does: its code is trusted;
- a Secret in clear text in the generated files: they hold what you or the chart put there;
- a forged `.generated-files` index: it is not authenticated. The
  [design document](docs/ARCHITECTURE.md#output-writer) says what this allows;
- an insecure manifest that you or a chart wrote;
- a vulnerability of Helm, Kubernetes or a dependency: report it to that project. Report it here too if cdk8s-rs makes
  it worse.

If you are not sure, report it privately.
