#!/bin/sh
# Generates projects from templates/app with cargo-generate, as a user does,
# and checks them. It needs cargo-generate, Git and the network, and writes
# only to a temporary directory.
#
# Usage, from anywhere: templates/test.sh [--no-lint] [published|repository]...
#
# - published: the project as the user gets it, with the crates of crates.io;
# - repository: the same project with the crates of this repository, to find
#   what would break it before a release.
#
# Both by default. --no-lint leaves out rustfmt and clippy, whose advice
# changes with the version of Rust.
set -eu

lint=yes
sources=
for arg in "$@"; do
    case $arg in
    --no-lint) lint=no ;;
    published | repository) sources="$sources $arg" ;;
    *) echo "usage: $0 [--no-lint] [published|repository]..." >&2 && exit 2 ;;
    esac
done
: "${sources:=published repository}"

fail() {
    echo "FAILED: $*" >&2
    exit 1
}

# On Windows, `pwd -W` gives a path that Cargo understands. Other shells
# refuse the option.
here() { pwd -W 2>/dev/null || pwd; }

repo=$(cd "$(dirname "$0")/.." && here)
work=$(cd "$(mktemp -d)" && here)
trap 'cd / && rm -rf "$work" || true' EXIT
export CARGO_TARGET_DIR="$work/target"
# cargo-generate needs a name for the author, and Git for the commit below.
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.com
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.com

# A Git repository with only the files of the template, from the working tree.
mkdir "$work/template"
cp -R "$repo/cargo-generate.toml" "$repo/templates" "$work/template/"
cd "$work/template"
git init --quiet
git add --all
git commit --quiet --message test

# generate <directory> <options of cargo generate>...
# Creates the project in a new directory. Its output goes to $work/log.
generate() {
    mkdir "$work/$1" && cd "$work/$1" && shift
    cargo generate --git "$work/template" templates/app --silent "$@" >"$work/log" 2>&1
}

# ---------------------------------------------------------------------------
echo "== the files of the project"

generate files --name my-app --no-fmt || { cat "$work/log"; fail "no project"; }
cd my-app
find . -path ./.git -prune -o -type f -print | LC_ALL=C sort >"$work/files.txt"
cat >"$work/files.expected" <<'FILES'
./.gitignore
./Cargo.toml
./LICENSE
./README.md
./src/main.rs
./src/web_service.rs
FILES
diff "$work/files.expected" "$work/files.txt" || fail "other files than expected"
[ -d .git ] || fail "no Git repository"
if grep -rnE '\{\{|\{%|%\}' --exclude-dir=.git .; then fail "a placeholder is left"; fi
if grep -nE '(path|git) *=' Cargo.toml; then fail "a dependency is not from crates.io"; fi
grep -q 'LICENSE' README.md || fail "the README does not give the license"

# Without the directory of the template, the result is the same.
mkdir "$work/short" && cd "$work/short"
cargo generate --git "$work/template" --silent --name my-app --no-fmt >"$work/log" 2>&1 || { cat "$work/log"; fail "no project"; }
diff -r --exclude=.git "$work/files/my-app" "$work/short/my-app" || fail "cargo-generate.toml selects something else"

# ---------------------------------------------------------------------------
echo "== names and namespaces that are refused"

# refused <directory> <reason> <options>...
refused() {
    dir=$1 reason=$2
    shift 2
    if generate "$dir" "$@"; then fail "accepted: $*"; fi
    grep -qF -- "$reason" "$work/log" || { cat "$work/log"; fail "refused for another reason: $*"; }
    [ -z "$(find "$work/$dir" -type f)" ] || fail "files were written: $*"
}
name59=aaaaaaaaaabbbbbbbbbbccccccccccddddddddddeeeeeeeeeefffffffff
name60=${name59}f
long=${name60}ggg # 63 characters
refused name-digit 'cannot name the project' --name 2048
refused name-accent 'cannot name the project' --name été
refused name-long 'cannot name the project' --name "${long}h"
refused name-digit-after 'cannot name the project' --force --name _2048
refused name-space 'cannot name the project' --force --name 'my app'
refused ns-case 'not a valid value for namespace' --name my-app --define namespace=Team
refused ns-underscore 'not a valid value for namespace' --name my-app --define namespace=team_a
refused ns-dash 'not a valid value for namespace' --name my-app --define namespace=team-
refused ns-long 'not a valid value for namespace' --name my-app --define "namespace=${long}h"

# ---------------------------------------------------------------------------
# The requirement of the template, and the version of the repository.
wanted=$(sed -n 's/^cdk8s-core = .*version = "\([0-9]*\.[0-9]*\)\..*/\1/p' "$repo/templates/app/Cargo.toml.liquid")
current=$(sed -n 's/^version = "\([0-9]*\.[0-9]*\)\..*/\1/p' "$repo/Cargo.toml")
[ -n "$wanted" ] && [ -n "$current" ] || fail "no version found"

for source in $sources; do
    echo "== the project with the $source crates"
    if [ "$source" = repository ] && [ "$wanted" != "$current" ]; then
        # Cargo would ignore the patch below, and test the published crates again.
        echo "SKIPPED: the template asks for cdk8s-core $wanted and the repository has $current."
        echo "Update the template once $current is published (templates/README.md)."
        continue
    fi

    mkdir "$work/$source"
    if [ "$source" = repository ]; then
        mkdir "$work/$source/.cargo"
        cat >"$work/$source/.cargo/config.toml" <<CONFIG
[patch.crates-io]
cdk8s-core = { path = "$repo/crates/cdk8s-core" }
CONFIG
    fi
    # --no-fmt: cargo-generate must not hide that the template is badly formatted.
    generate "$source/new" --name my-app --no-fmt || { cat "$work/log"; fail "no project"; }
    cd my-app

    cargo run
    core=$(cargo tree --locked --depth 1 --prefix none | grep '^cdk8s-core ')
    echo "$core"
    case "$source $core" in
    "published "*"("* | "repository "*[!\)]) fail "not the $source crates" ;;
    esac

    expected=$repo/templates/expected/my-app.yaml
    # Present only while the repository writes another YAML than the published crates.
    if [ "$source" = repository ] && [ -f "$repo/templates/expected/repository.yaml" ]; then
        expected=$repo/templates/expected/repository.yaml
    fi
    diff --strip-trailing-cr "$expected" dist/my-app.yaml || fail "the manifests are not the expected ones"
    cp -R dist "$work/$source/first"
    cargo run --locked --quiet >/dev/null
    diff -r "$work/$source/first" dist || fail "a second run gives another result"

    cargo test --locked
    if [ "$lint" = yes ]; then
        cargo fmt --check
        cargo clippy --locked --all-targets -- -D warnings
    fi

    # What the README says: the Service, and the second service to add.
    grep -q 'svc/my-app-web ' README.md || fail "the README does not use the Service"
    # Without the carriage returns that Git may add on Windows.
    tr -d '\r' <README.md |
        awk '/^```rust/ { inside = 1; next } /^```/ { inside = 0 } inside' >"$work/$source/second.rs"
    tr -d '\r' <src/main.rs >"$work/$source/main.rs.orig"
    awk -v new="$work/$source/second.rs" '
        /^    chart\.construct\($/ { while ((getline line < new) > 0) print line; skipped = 1 }
        !skipped { print }
        /^    \);/ { skipped = 0 }
    ' "$work/$source/main.rs.orig" >"$work/$source/main.rs"
    cp "$work/$source/main.rs" src/main.rs
    cargo run --locked --quiet 2>"$work/log" || { cat "$work/log"; fail "the second service of the README does not compile"; }
    [ ! -s "$work/log" ] || { cat "$work/log"; fail "the second service of the README gives warnings"; }
    if [ "$lint" = yes ]; then cargo fmt --check; fi
    grep -q 'value: http://my-app-api$' dist/my-app.yaml || fail "the second service of the README is missing"
    grep -q '^  name: my-app-api$' dist/my-app.yaml || fail "the second service of the README is missing"

    # An error is readable, and leaves the files as they are.
    cp dist/my-app.yaml "$work/$source/before.yaml"
    sed 's/^const NAMESPACE: .*/const NAMESPACE: \&str = "Bad";/' "$work/$source/main.rs.orig" >src/main.rs
    if cargo run --locked --quiet 2>"$work/log"; then fail "a wrong namespace is accepted"; fi
    grep -q '^  - my-app: invalid namespace "Bad"' "$work/log" || { cat "$work/log"; fail "unreadable error"; }
    diff "$work/$source/before.yaml" dist/my-app.yaml || fail "an error changed the files"
done

# ---------------------------------------------------------------------------
echo "== names and namespaces that are accepted"

# accepted <directory> <name> <package> <chart>: the project runs, its package
# and its objects have the expected names, and its README uses them.
accepted() {
    generate "$1" --name "$2" --define namespace=team-a || { cat "$work/log"; fail "refused: $2"; }
    cd "$3" || fail "no directory $3"
    grep -q "^name = \"$3\"" Cargo.toml || fail "the package of $2 is not $3"
    cargo run --quiet || fail "the project $2 does not run"
    grep -q "app.kubernetes.io/part-of: $4\$" "dist/$4.yaml" || fail "the chart of $2 is not $4"
    grep -q '^  namespace: team-a$' "dist/$4.yaml" || fail "the namespace of $2 is not team-a"

    # The name that `kubectl port-forward` gets in the README is the one of the
    # Service, and the file that the README announces is there.
    service=$(awk '/^kind: / { kind = $2 } kind == "Service" && /^  name: / { print $2 }' "dist/$4.yaml")
    documented=$(sed -n 's|^kubectl -n team-a port-forward svc/\([^ ]*\) 8080:80.*|\1|p' README.md)
    [ -n "$service" ] || fail "no Service in the manifests of $2"
    [ "$documented" = "$service" ] || fail "the README of $2 says $documented, the Service is $service"
    grep -qF "# writes dist/$4.yaml" README.md || fail "the README of $2 announces another file than dist/$4.yaml"
    echo "$2: package $3, chart $4, Service $service"
}
accepted ok-underscore my_app my_app my-app
accepted ok-space 'My App' my-app my-app
accepted ok-digits web2048 web2048 web2048
# Up to 59 characters, the chart has the name of the project. From 60 to 63,
# the limit, it has a shorter one, or `<chart>-web` would not fit in 63.
# The name is twice in the paths of the build: together, more than the 260
# characters that the linker of Windows accepts.
case $(uname) in
MINGW* | MSYS*) echo "SKIPPED on Windows: names of 59, 60 and 63 characters" ;;
*)
    start=aaaaaaaaaabbbbbbbbbbccccccccccddddddddddeeeeeeeeeeff # 52 characters
    accepted ok-59 "$name59" "$name59" "$name59"
    accepted ok-60 "$name60" "$name60" "$start-1f0d20"
    accepted ok-63 "$long" "$long" "$start-59ee67"
    # Another end, another chart: the objects of one do not replace the other's.
    accepted ok-63-end "${name60}ggh" "${name60}ggh" "$start-59ee68"
    # The cut falls after a dash.
    accepted ok-63-dash "aaaaaaaaaabbbbbbbbbbccccccccccddddddddddeeeeeeeeeef-fffffffffgg" \
        "aaaaaaaaaabbbbbbbbbbccccccccccddddddddddeeeeeeeeeef-fffffffffgg" \
        "aaaaaaaaaabbbbbbbbbbccccccccccddddddddddeeeeeeeeeef-ec187f"
    ;;
esac
# Words of Rust: the package is a program, no code uses its name.
accepted ok-keyword match match match
accepted ok-test test test test
# The same name as a dependency.
accepted ok-dependency cdk8s-core cdk8s-core cdk8s-core
# Cargo accepts these packages, but not a program of this name.
for name in build deps examples incremental; do
    accepted "ok-$name" "$name" "$name" "$name"
    grep -q "^name = \"$name-manifests\"" Cargo.toml || fail "the program of $name has no name of its own"
done

echo "the template is correct"
