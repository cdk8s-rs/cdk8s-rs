#!/bin/sh
# Follows docs/tutorial/README.md like a user would: a separate project, the
# documented `cargo` commands, and the final program. Its output must match
# the tutorial's own step 15.
#
# One difference: the tutorial installs the crates from crates.io, and this
# script takes them from the repository (`--path`), to test a change before it
# is published. A `[patch.crates-io]` would not do: Cargo ignores it, with only
# a warning, once the repository has a version that is not compatible with the
# published one.
#
# Usage, from anywhere: examples/tutorial/follow.sh
set -eu

repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cd "$work"
cargo new demo
cd demo
cargo add --path "$repo/crates/cdk8s-core" --features k8s-openapi
cargo add k8s-openapi@0.29 --features latest
cargo add serde --features derive
cp -r "$repo/examples/tutorial/crds" .
cargo install --locked --path "$repo/crates/cdk8s-crdgen" --root "$work/tools"
"$work/tools/bin/cdk8s-crdgen" crds/team.yaml -o src/team.rs
cp "$repo/examples/tutorial/steps/step15.rs" src/main.rs
cargo run

mkdir "$work/expected" && cd "$work/expected"
cargo run --manifest-path "$repo/Cargo.toml" -p tutorial --bin step15
diff -r "$work/expected/dist" "$work/demo/dist"
echo "tutorial followed: output matches step 15"
