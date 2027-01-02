#!/bin/sh
# Generates projects from templates/app with cargo-generate, as a user does,
# and checks them. It needs cargo-generate, Git and the network, and writes
# only to a temporary directory.
#
# Usage, from anywhere:
#   templates/test.sh [--no-lint] [published|repository|kubernetes]...
#
# - published: the project as the user gets it, with the crates of crates.io;
# - repository: the same project with the crates of this repository, to find
#   what would break it before a release;
# - kubernetes: the project as the user gets it, with each version of
#   Kubernetes that its Cargo.toml announces.
#
# All by default. --no-lint leaves out rustfmt and clippy, whose advice
# changes with the version of Rust.
set -eu

lint=yes
sources=
kubernetes=no
for arg in "$@"; do
    case $arg in
    --no-lint) lint=no ;;
    published | repository) sources="$sources $arg" ;;
    kubernetes) kubernetes=yes ;;
    *) echo "usage: $0 [--no-lint] [published|repository|kubernetes]..." >&2 && exit 2 ;;
    esac
done
if [ -z "$sources" ] && [ "$kubernetes" = no ]; then
    sources="published repository"
    kubernetes=yes
fi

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
./.gitattributes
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

# same_files <directory> <directory>: the same files, byte for byte. `cmp`
# never ignores the line endings, on any system.
same_files() {
    [ "$(cd "$1" && find . -type f | LC_ALL=C sort)" = "$(cd "$2" && find . -type f | LC_ALL=C sort)" ] || return 1
    for file in $(cd "$1" && find . -type f); do
        cmp "$1/$file" "$2/$file" || return 1
    done
}

# has_cr <file>: the file has carriage returns.
has_cr() { [ "$(tr -cd '\r' <"$1" | wc -c)" -gt 0 ]; }

# intact <dist> <situation>: in the current project, Git left dist/ as it was
# written, `cargo run` accepts it, and there is nothing to commit.
intact() {
    if ! same_files "$1" dist; then
        cargo run --locked --quiet || true
        fail "$2: Git changed the files of dist/"
    fi
    cargo run --locked --quiet >"$work/log" 2>&1 || { cat "$work/log"; fail "$2: the project does not run"; }
    same_files "$1" dist || fail "$2: a run changes dist/"
    [ -z "$(git status --porcelain)" ] || { git status --short; fail "$2: there is something to commit"; }
    echo "$2: dist/ is intact"
}

# change <branch> <file> <sed expression>: a branch from $base with a change of
# the program, and the manifests it gives. Then back to $base.
change() {
    git checkout --quiet -b "$1" "$base"
    sed "$3" "$2" >"$work/edited"
    if cmp -s "$work/edited" "$2"; then fail "the branch $1 does not change $2"; fi
    cp "$work/edited" "$2"
    cargo run --locked --quiet >/dev/null
    git add --all
    git commit --quiet --message "$1"
    git checkout --quiet "$base"
}

# conflict <command>...: this merge stops, with conflicts in dist/ only.
conflict() {
    if "$@" >"$work/log" 2>&1; then fail "no conflict: $*"; fi
    conflicts=$(git diff --name-only --diff-filter=U)
    if [ -z "$conflicts" ] || echo "$conflicts" | grep -qv '^dist/'; then
        cat "$work/log"
        fail "other conflicts than in dist/: $conflicts"
    fi
    conflicts=$(echo "$conflicts" | paste -s -d ' ' -)
}

# up_to_date: what the README gives to check dist/ in a CI.
up_to_date() { sh -c "$check" >/dev/null 2>&1; }

# written_again <situation> <command>...: after this merge, the commands of the
# README give the manifests of the program. The last command finishes the merge.
written_again() {
    situation=$1
    shift
    sh -e "$work/steps" >"$work/log" 2>&1 || { cat "$work/log"; fail "$situation: the commands of the README fail"; }
    "$@" >"$work/log" 2>&1 || { cat "$work/log"; fail "$situation: the merge does not finish"; }
    up_to_date || fail "$situation: dist/ is not up to date after the commands of the README"
    [ -z "$(git status --porcelain)" ] || { git status --short; fail "$situation: the merge is not finished"; }
}

# has <file> <line>: the manifests have this line.
has() { grep -q "^ *$2\$" "dist/$1" || fail "$situation: no \"$2\" in dist/$1"; }

# team <dist>: what several people do with the project of the current directory,
# which has just run and written <dist>. They commit dist/, as the README says.
team() {
    project=$(here)
    base=$(git symbolic-ref --short HEAD)
    git add --all
    git commit --quiet --message "The first manifests"

    # With the configuration of this machine. On Windows, it is the one that
    # Git for Windows installs.
    git clone --quiet "$project" "$project-clone"
    cd "$project-clone"
    echo "core.autocrlf here: $(git config --show-origin core.autocrlf || echo "not set")"
    if has_cr src/main.rs; then echo "Git converts the line endings here"; else echo "Git does not convert the line endings here"; fi
    intact "$1" "a clone"

    # With the line endings of Windows, on any system.
    git clone --quiet -c core.autocrlf=true "$project" "$project-crlf"
    cd "$project-crlf"
    has_cr src/main.rs || fail "Git did not convert the line endings: this clone tests nothing"
    intact "$1" "a clone with core.autocrlf=true"

    # The same clone without .gitattributes: the test above sees the difference.
    cd "$project"
    git checkout --quiet -b unprotected
    git rm --quiet .gitattributes
    git commit --quiet --message "No attributes"
    git checkout --quiet "$base"
    git clone --quiet -c core.autocrlf=true --branch unprotected "$project" "$project-unprotected"
    cd "$project-unprotected"
    if cargo run --locked --quiet >"$work/log" 2>&1; then fail "a clone runs without .gitattributes: what is it for?"; fi
    # Windows writes dist\my-app.yaml.
    grep -q 'my-app\.yaml: was modified since synth wrote it' "$work/log" || { cat "$work/log"; fail "another error"; }

    # The commands that the README gives after a merge, and for the CI.
    cd "$project-crlf"
    tr -d '\r' <README.md | awk '
        /^\*\*After a merge/ { found = 1 }
        inside && /^```/ { exit }
        inside { print }
        found && /^```bash/ { inside = 1 }
    ' >"$work/steps"
    [ -s "$work/steps" ] || fail "the README does not say what to do after a merge"
    check=$(tr '\r\n' '  ' <README.md | sed -n 's/.*`\(cargo run --locked && [^`]*\)`.*/\1/p')
    [ -n "$check" ] || fail "the README does not say how to check dist/ in a CI"

    change replicas src/main.rs 's/\.replicas(2)/.replicas(3)/'
    intact "$1" "a change of branch with core.autocrlf=true"
    change user src/web_service.rs 's/Some(65532)/Some(65533)/'

    git checkout --quiet -b rebased user
    conflict git rebase replicas
    written_again "a rebase with conflicts in $conflicts" env GIT_EDITOR=true git rebase --continue
    has my-app.yaml 'replicas: 3'
    has my-app.yaml 'runAsUser: 65533'
    echo "$situation: resolved as the README says"
    git checkout --quiet "$base"

    git merge --quiet replicas
    conflict git merge user
    written_again "a merge with conflicts in $conflicts" git commit --no-edit
    has my-app.yaml 'replicas: 3'
    has my-app.yaml 'runAsUser: 65533'
    echo "$situation: resolved as the README says"

    # One branch changes a default that no manifest uses yet, the other adds a
    # chart that uses it. Git sees no conflict, and the manifests are wrong.
    change default src/web_service.rs 's/replicas: 1,/replicas: 4,/'
    change other src/main.rs 's/^    app\.add(chart);/& let mut other = Chart::new("other"); other.construct("web", WebService::new("other:1", 8080)); app.add(other);/'
    git merge --quiet default
    git merge --quiet --no-edit other >"$work/log" 2>&1 || { cat "$work/log"; fail "a conflict: this merge tests nothing"; }
    situation="a merge without a conflict"
    has other.yaml 'replicas: 1'
    if up_to_date; then fail "$situation: the check of the CI accepts wrong manifests"; fi
    written_again "$situation" git commit --message "Manifests"
    has other.yaml 'replicas: 4'
    echo "$situation: the check of the CI finds the wrong manifests, corrected as the README says"

    change renamed src/main.rs 's/Chart::new("other")/Chart::new("renamed")/'
    change user-2 src/web_service.rs 's/Some(65533)/Some(65534)/'
    git merge --quiet renamed
    conflict git merge user-2
    written_again "a chart renamed, and conflicts in $conflicts" git commit --no-edit
    has renamed.yaml 'runAsUser: 65534'
    [ ! -e dist/other.yaml ] || fail "$situation: dist/other.yaml is still there"
    echo "$situation: resolved as the README says"

    change removed src/main.rs 's/ let mut other.*app\.add(other);//'
    change user-3 src/web_service.rs 's/Some(65534)/Some(65535)/'
    git merge --quiet removed
    conflict git merge user-3
    written_again "a chart removed, and conflicts in $conflicts" git commit --no-edit
    has my-app.yaml 'runAsUser: 65535'
    [ ! -e dist/renamed.yaml ] || fail "$situation: dist/renamed.yaml is still there"
    echo "$situation: resolved as the README says"
    cd "$project"
}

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
    team "$work/$source/first"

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
# announced <Cargo.toml>: the versions of Kubernetes that it announces.
announced() {
    line='# Kubernetes versions:'
    case $(grep -c "^$line" "$1") in
    0) fail "Cargo.toml has no comment \"$line\"" ;;
    1) ;;
    *) fail "Cargo.toml has several comments \"$line\"" ;;
    esac
    list=$(tr -d '\r' <"$1" | sed -n "s/^$line *//p")
    [ -n "$list" ] || fail "the comment \"$line\" of Cargo.toml is empty"
    echo "$list" | grep -qxE 'v1_[0-9]+(, v1_[0-9]+)*' ||
        fail "the comment \"$line\" of Cargo.toml is not a list such as \"v1_33, v1_34\": $list"
    list=$(echo "$list" | tr -d ' ' | tr ',' '\n')
    [ -z "$(echo "$list" | sort | uniq -d)" ] || fail "the comment \"$line\" of Cargo.toml has a version twice"
    echo "$list"
}

# unreadable <reason> <lines of Cargo.toml>: an error, not a shorter test.
unreadable() {
    printf '%s\n' "$2" >"$work/kubernetes/unreadable.toml"
    if (announced "$work/kubernetes/unreadable.toml") >"$work/log" 2>&1; then fail "accepted: $2"; fi
    grep -qF -- "$1" "$work/log" || { cat "$work/log"; fail "refused for another reason: $2"; }
}

# selects <version>: the project gives the same manifests with this version.
selects() {
    grep -q "^k8s-openapi = .*features = \[\"$1\"\]" Cargo.toml || fail "Cargo.toml does not select $1"
    if [ "$lint" = yes ]; then
        cargo clippy --locked --quiet --all-targets -- -D warnings || fail "clippy refuses the project with $1"
    fi
    rm -rf dist
    cargo run --locked --quiet >/dev/null || fail "the project does not run with $1"
    diff --strip-trailing-cr "$repo/templates/expected/my-app.yaml" dist/my-app.yaml || fail "other manifests with $1"
    rm -rf "$work/kubernetes/first"
    cp -R dist "$work/kubernetes/first"
    cargo run --locked --quiet >/dev/null || fail "the project does not run twice with $1"
    same_files "$work/kubernetes/first" dist || fail "a second run gives another result with $1"
    cargo test --locked --quiet >"$work/log" 2>&1 || { cat "$work/log"; fail "the tests of the project fail with $1"; }
    echo "$1: the expected manifests"
}

if [ "$kubernetes" = yes ]; then
    echo "== the versions of Kubernetes"
    mkdir "$work/kubernetes"
    unreadable 'has no comment' '[dependencies]'
    unreadable 'has several comments' '# Kubernetes versions: v1_36
# Kubernetes versions: v1_37'
    unreadable 'is empty' '# Kubernetes versions: '
    unreadable 'is not a list' '# Kubernetes versions: v1_33 to v1_37'
    unreadable 'is not a list' '# Kubernetes versions: v1_36, latest'
    unreadable 'is not a list' '# Kubernetes versions: v1_36,'
    unreadable 'has a version twice' '# Kubernetes versions: v1_36, v1_36'
    generate kubernetes/new --name my-app --no-fmt || { cat "$work/log"; fail "no project"; }
    cd my-app
    versions=$(announced Cargo.toml)
    echo "announced:" $versions
    cargo generate-lockfile --quiet

    # The project as it is generated. "latest" is not in the list: it is
    # tested even if it is the same as one of the versions.
    selects latest
    # Not named Cargo.toml: this is a parent of the project, and Cargo would read it.
    cp Cargo.toml "$work/kubernetes/latest.toml"
    for version in $versions; do
        sed "s/^\(k8s-openapi = .*\)\"latest\"/\1\"$version\"/" "$work/kubernetes/latest.toml" >Cargo.toml
        selects "$version"
    done
fi
# The rest is about names: it does not depend on the version of Kubernetes.
if [ -z "$sources" ]; then
    echo "the template is correct with the versions of Kubernetes"
    exit 0
fi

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
