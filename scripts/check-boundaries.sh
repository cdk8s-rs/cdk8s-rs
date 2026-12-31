#!/usr/bin/env bash
# The crate boundaries of docs/ARCHITECTURE.md § 2, checked on the dependency
# graph Cargo resolves for each crate. Run by the CI and listed in AGENTS.md
# § 3.
#
#     scripts/check-boundaries.sh
#
# Every crate of crates/ has its rules below. A crate that has rules but is
# not in the workspace yet is reported as skipped, by name. A cdk8s-* crate in
# the workspace without rules fails, so a new crate cannot escape them.
set -euo pipefail

cd "$(dirname "$0")/.."

# The crates the rules below know, in dependency order.
known=(cdk8s-core cdk8s-helm cdk8s-crdgen cdk8s-flux-crds cdk8s-gitops cdk8s-gitops-cli)

# Clients that reach the network or hold TLS sessions. The synthesis side of
# the GitOps layer must never pull one in: network access and forge tokens
# stay in cdk8s-gitops-cli (docs/ARCHITECTURE.md § 2). A guard on the names of
# known crates, not a proof that no code reaches the network.
network=(attohttpc curl curl-sys h2 hyper isahc native-tls openssl openssl-sys reqwest rustls surf ureq)

members=$(cargo tree --locked --workspace --depth 0 --prefix none -f '{p}' | awk 'NF { print $1 }' | sort -u)
metadata=$(cargo metadata --locked --no-deps --format-version 1)
failed=0

for member in $members; do
    case $member in
        cdk8s-*)
            if ! printf '%s\n' "${known[@]}" | grep -qxF "$member"; then
                echo "error: $member is in the workspace but has no rules in scripts/check-boundaries.sh" >&2
                failed=1
            fi
            ;;
    esac
done

# forbid CRATE REASON FORBIDDEN... -- CARGO-TREE-OPTIONS...
#
# Fails when the graph of CRATE, resolved with the options, holds one of the
# forbidden packages.
forbid() {
    local crate=$1 reason=$2
    shift 2
    local forbidden=()
    while [[ $1 != -- ]]; do
        forbidden+=("$1")
        shift
    done
    shift
    if ! grep -qxF "$crate" <<<"$members"; then
        echo "skip: $crate is not in the workspace yet: $reason"
        return
    fi
    local tree found
    tree=$(cargo tree --locked -p "$crate" "$@" --prefix none -f '{p}')
    found=$(awk 'NF { print $1 }' <<<"$tree" | sort -u | grep -xF -f <(printf '%s\n' "${forbidden[@]}") || true)
    if [[ -n $found ]]; then
        echo "error: $reason; $crate depends on: ${found//$'\n'/ }" >&2
        failed=1
    else
        echo "ok: $reason"
    fi
}

# require CRATE REASON PACKAGE -- CARGO-TREE-OPTIONS...
#
# Fails when the graph of CRATE, resolved with the options, lacks PACKAGE.
require() {
    local crate=$1 reason=$2 package=$3
    shift 4
    if ! grep -qxF "$crate" <<<"$members"; then
        echo "skip: $crate is not in the workspace yet: $reason"
        return
    fi
    local tree
    tree=$(cargo tree --locked -p "$crate" "$@" --prefix none -f '{p}')
    if awk 'NF { print $1 }' <<<"$tree" | grep -qxF "$package"; then
        echo "ok: $reason"
    else
        echo "error: $reason; $crate does not depend on $package" >&2
        failed=1
    fi
}

# compiles CRATE REASON CARGO-CHECK-OPTIONS...
#
# Fails when CRATE does not compile with the options.
compiles() {
    local crate=$1 reason=$2
    shift 2
    if ! grep -qxF "$crate" <<<"$members"; then
        echo "skip: $crate is not in the workspace yet: $reason"
        return
    fi
    if cargo check --locked --quiet -p "$crate" "$@"; then
        echo "ok: $reason"
    else
        echo "error: $reason; cargo check failed" >&2
        failed=1
    fi
}

# features_of CRATE: the features CRATE declares, one per line.
features_of() {
    python3 -I -c '
import json, sys
for package in json.load(sys.stdin)["packages"]:
    if package["name"] == sys.argv[1]:
        print("\n".join(sorted(package["features"])))
' "$1" <<<"$metadata"
}

# without_defaults CRATE DEPENDENCY FEATURE REASON
#
# Fails when a normal or build dependency of CRATE on DEPENDENCY keeps its
# default features or enables FEATURE, as declared in the manifest.
without_defaults() {
    local crate=$1 dependency=$2 feature=$3 reason=$4
    if ! grep -qxF "$crate" <<<"$members"; then
        echo "skip: $crate is not in the workspace yet: $reason"
        return
    fi
    local problems
    problems=$(python3 -I -c '
import json, sys
crate, dependency, feature = sys.argv[1:4]
for package in json.load(sys.stdin)["packages"]:
    if package["name"] != crate:
        continue
    for dep in package["dependencies"]:
        if dep["name"] != dependency or dep["kind"] == "dev":
            continue
        if dep["uses_default_features"]:
            print("default features kept")
        if feature in dep["features"]:
            print("feature " + feature + " enabled")
' "$crate" "$dependency" "$feature" <<<"$metadata")
    if [[ -n $problems ]]; then
        echo "error: $reason; $crate on $dependency: ${problems//$'\n'/, }" >&2
        failed=1
    else
        echo "ok: $reason"
    fi
}

# The core is usable without k8s-openapi, and knows no other crate of the
# workspace: no Helm, no generator, no GitOps.
forbid cdk8s-core "cdk8s-core depends on k8s-openapi only through its feature" \
    k8s-openapi -- -e normal --features include
forbid cdk8s-core "cdk8s-core depends on no other crate of the workspace" \
    cdk8s-helm cdk8s-crdgen cdk8s-flux-crds cdk8s-gitops cdk8s-gitops-cli -- --all-features

# Helm depends on the core, and on nothing above it.
forbid cdk8s-helm "cdk8s-helm depends on no crate of the workspace but cdk8s-core" \
    cdk8s-crdgen cdk8s-flux-crds cdk8s-gitops cdk8s-gitops-cli -- --all-features

# The generator emits code against the core, without linking any crate of the
# workspace (the core is only a dev-dependency, for the generated fixtures).
forbid cdk8s-crdgen "cdk8s-crdgen links no crate of the workspace" \
    cdk8s-core cdk8s-helm cdk8s-flux-crds cdk8s-gitops cdk8s-gitops-cli -- --all-features -e normal,build

# Generated Flux types: the core and k8s-openapi, like any generated crate.
forbid cdk8s-flux-crds "cdk8s-flux-crds depends on no crate of the workspace but cdk8s-core" \
    cdk8s-helm cdk8s-crdgen cdk8s-gitops cdk8s-gitops-cli -- --all-features -e normal,build

# The GitOps library is linked into the consumer's synthesis binary: no
# network client, no tooling.
forbid cdk8s-gitops "cdk8s-gitops links neither the generator nor the CLI" \
    cdk8s-crdgen cdk8s-gitops-cli -- --all-features -e normal,build
forbid cdk8s-gitops "cdk8s-gitops links no network client" \
    "${network[@]}" -- --all-features -e normal,build

# Its base (project model, layout) is usable without Kubernetes types: Flux
# and k8s-openapi come only with its k8s-openapi feature, off by default.
forbid cdk8s-gitops "cdk8s-gitops links neither k8s-openapi nor cdk8s-flux-crds by default" \
    k8s-openapi cdk8s-flux-crds -- -e normal,build
if grep -qxF cdk8s-gitops <<<"$members"; then
    gitops_features=$(features_of cdk8s-gitops)
    for feature in $gitops_features; do
        [[ $feature == k8s-openapi ]] && continue
        forbid cdk8s-gitops "cdk8s-gitops feature $feature links neither k8s-openapi nor cdk8s-flux-crds" \
            k8s-openapi cdk8s-flux-crds -- -e normal,build --no-default-features --features "$feature"
    done
else
    echo "skip: cdk8s-gitops is not in the workspace yet: no other feature of cdk8s-gitops links k8s-openapi or cdk8s-flux-crds"
fi
require cdk8s-gitops "cdk8s-gitops feature k8s-openapi links cdk8s-flux-crds" \
    cdk8s-flux-crds -- -e normal,build --no-default-features --features k8s-openapi
compiles cdk8s-gitops "cdk8s-gitops compiles without k8s-openapi" \
    --lib --no-default-features
# With the feature, through its dev-dependency on k8s-openapi with a version
# feature, as for cdk8s-core and cdk8s-helm.
compiles cdk8s-gitops "cdk8s-gitops compiles with k8s-openapi" \
    --all-targets --no-default-features --features k8s-openapi

# The CLI never synthesizes: it runs the consumer's synthesis binary, so it
# selects no Kubernetes version and links no Kubernetes types, directly or
# through cdk8s-gitops.
forbid cdk8s-gitops-cli "cdk8s-gitops-cli links no Kubernetes types" \
    k8s-openapi cdk8s-flux-crds -- --all-features -e normal,build
without_defaults cdk8s-gitops-cli cdk8s-gitops k8s-openapi \
    "cdk8s-gitops-cli uses cdk8s-gitops with default-features = false, without k8s-openapi"

exit $failed
