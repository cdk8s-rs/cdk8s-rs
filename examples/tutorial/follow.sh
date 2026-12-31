#!/bin/sh
# Follows docs/tutorial/README.md like a user would: a separate project next
# to the repository, the documented `cargo` commands, and the final program.
# Its output must match the tutorial's own step 15.
#
# Usage, from anywhere: examples/tutorial/follow.sh
set -eu

repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# The tutorial refers to the repository as ../cdk8s-rs.
ln -s "$repo" "$work/cdk8s-rs"

mkdir "$work/cdk8s-rs-demo" && cd "$work/cdk8s-rs-demo"
cargo init --name demo
cargo add --path ../cdk8s-rs/crates/cdk8s-core --features k8s-openapi
cargo add k8s-openapi@0.29 --features latest
cargo add serde --features derive
cp ../cdk8s-rs/examples/tutorial/crds/team.yaml .
cargo run --manifest-path ../cdk8s-rs/Cargo.toml -p cdk8s-crdgen -- team.yaml -o src/team.rs
cp ../cdk8s-rs/examples/tutorial/steps/step15.rs src/main.rs
cargo run

mkdir "$work/expected" && cd "$work/expected"
cargo run --manifest-path ../cdk8s-rs/Cargo.toml -p tutorial --bin step15
diff -r "$work/expected/dist" "$work/cdk8s-rs-demo/dist"
echo "tutorial followed: output matches step 15"
