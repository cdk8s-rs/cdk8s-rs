#!/bin/sh
# Generates projects from templates/app with cargo-generate, as a user does,
# and checks them. It needs cargo-generate, Git and the network, and writes
# only to a temporary directory.
#
# Usage, from anywhere:
#   templates/test.sh [--no-lint] [render|published|repository|kubernetes|readme]...
#
# - render: the questions, the names and the files, without compiling;
# - published: the project as the user gets it, with the crates of crates.io;
# - repository: the same project with the crates of this repository, to find
#   what would break it before a release;
# - kubernetes: the project as the user gets it, with each version of
#   Kubernetes that its Cargo.toml announces;
# - readme: what the README tells a new user to do, with the template that is
#   on GitHub, not this one. Not on Windows, where Python has no terminal.
#
# All but `readme` by default. --no-lint leaves out rustfmt and clippy, whose
# advice changes with the version of Rust.
set -eu

lint=yes
sources=
render=no
kubernetes=no
readme=no
for arg in "$@"; do
    case $arg in
    --no-lint) lint=no ;;
    render) render=yes ;;
    published | repository) sources="$sources $arg" ;;
    kubernetes) kubernetes=yes ;;
    readme) readme=yes ;;
    *) echo "usage: $0 [--no-lint] [render|published|repository|kubernetes|readme]..." >&2 && exit 2 ;;
    esac
done
if [ "$render$sources$kubernetes$readme" = nonono ]; then
    render=yes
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

case $(uname) in
MINGW* | MSYS*) windows=yes ;;
*) windows=no ;;
esac

case $(cargo generate --version) in
*" 0.23."*) oldest=yes ;;
*) oldest=no ;;
esac

# The names of the tests, by length. A namespace has 63 characters at most.
name59=aaaaaaaaaabbbbbbbbbbccccccccccddddddddddeeeeeeeeeefffffffff
name60=${name59}f
name63=${name60}ggg

# generate <directory> <options of cargo generate>...
# Creates the project in a new directory. Its output goes to $work/log. It has
# no terminal, as in a script.
silent=--silent
generate() {
    mkdir "$work/$1" && cd "$work/$1" && shift
    cargo generate --git "$work/template" templates/app $silent "$@" >"$work/log" 2>&1 </dev/null
}

# A new directory for each test.
count=0
next() { count=$((count + 1)) && new=case-$count; }

# ---------------------------------------------------------------------------
# without_cr: Git may add carriage returns to the template on Windows.
without_cr() { if [ "$windows" = yes ]; then tr -d '\r'; else cat; fi; }

# rendered <name> <kebab> <options>...: the files of the project are exactly
# those of the template, where only the name is replaced.
rendered() {
    name=$1 kebab=$2
    shift 2
    next
    generate "$new" --name "$name" "$@" || { cat "$work/log"; fail "no project: $name $*"; }
    cd "$name" || fail "no directory $name"
    find . -path ./.git -prune -o -type f -print | LC_ALL=C sort >"$work/files.txt"
    cat >"$work/files.expected" <<'FILES'
./.gitattributes
./.gitignore
./Cargo.toml
./README.md
./src/main.rs
./src/web_service.rs
FILES
    diff "$work/files.expected" "$work/files.txt" || fail "other files than expected"
    while read -r file; do
        source=$work/template/templates/app/$file
        [ -e "$source" ] || source=$source.liquid
        sed -e "s/{{project-name | kebab_case}}/$kebab/g" -e "s/{{project-name}}/$name/g" \
            -e "s|svc/{%.*%} |svc/$kebab-web |" "$source" | without_cr >"$work/rendered"
        without_cr <"$file" | diff "$work/rendered" - || fail "$file is not the one of the template, for $name"
        if grep -nE '\{\{|\{%|%\}' "$file"; then fail "a placeholder is left in $file"; fi
    done <"$work/files.expected"
    echo "$name: the files of the template"
}

# refused <reason> <options>...: an error with this reason, and nothing left.
refused() {
    reason=$1
    shift
    next
    if generate "$new" "$@"; then fail "accepted: $*"; fi
    grep -qF -- "$reason" "$work/log" || { cat "$work/log"; fail "refused for another reason: $*"; }
    [ -z "$(ls -A "$work/$new")" ] || fail "something is left: $*"
}

# named <project> <chart> <options>...: the name is the same everywhere. The
# directory, the package and the README have the name of the project, and
# Kubernetes has the one of the chart, for the namespace too.
named() {
    project=$1 chart=$2
    shift 2
    next
    generate "$new" "$@" || { cat "$work/log"; fail "refused: $*"; }
    consistent "$project" "$chart" "$*"
}
consistent() {
    [ "$(ls -A "$work/$new")" = "$1" ] || fail "the directory is not $1: $3"
    cd "$work/$new/$1"
    grep -q "^name = \"$1\"" Cargo.toml || fail "the package is not $1: $3"
    grep -q "^# $1\$" README.md || without_cr <README.md | grep -q "^# $1\$" || fail "the README is not about $1: $3"
    grep -q "^const NAME: &str = \"$2\";" src/main.rs || fail "the chart is not $2: $3"
    grep -q "^const NAMESPACE: &str = \"$2\";" src/main.rs || fail "the namespace is not $2: $3"
}

# ignored <value> <project>: the user knows that this value is not used.
# cargo-generate 0.23 ignores it before the template can see it.
ignored() {
    if [ "$oldest" = yes ]; then return; fi
    grep -qF "\"$1\" is ignored: the project is named \"$2\"" "$work/log" || { cat "$work/log"; fail "no message about $1"; }
}

# ask <answers>...: the command of the user, in a terminal, with the template of
# this copy or the one on GitHub.
from=copy
new_ui=
ask() {
    if [ "$from" = github ]; then
        # shellcheck disable=SC2086 # no option, or one
        python3 "$repo/templates/terminal.py" "$@" -- cargo generate $new_ui cdk8s-rs/cdk8s-rs templates/app
    else
        python3 "$repo/templates/terminal.py" "$@" -- cargo generate --git "$work/template" templates/app
    fi
}

# asked <project or ""> <answers>...: answers the question in a terminal.
asked() {
    project=$1
    shift
    next
    mkdir "$work/$new"
    answered "$project" "$@"
}
answered() {
    project=$1
    shift
    cd "$work/$new"
    status=0
    ask "$@" >"$work/log" 2>&1 || status=$?
    if [ -n "$project" ]; then
        [ "$status" = 0 ] || { cat "$work/log"; fail "no project, status $status: $*"; }
        consistent "$project" "$project" "$*"
    else
        # Interrupted: stopped by the signal of Ctrl-C (128 and 2), or, with
        # the new questions of cargo-generate, 1 and a message that says so.
        case $status in
        130) ;;
        1) grep -qiE 'cancell?ed|interrupted' "$work/log" || { cat "$work/log"; fail "another error than an interruption: $*"; } ;;
        *) cat "$work/log" && fail "not interrupted, status $status: $*" ;;
        esac
        [ -z "$(ls -A "$work/$new")" ] || fail "something is left: $*"
    fi
}

if [ "$render" = yes ]; then
    cargo generate --version
    echo "== the files of the project"
    rendered my-app my-app
    rendered my_app my-app
    [ -d .git ] || fail "no Git repository"
    if grep -nE '(path|git) *=' Cargo.toml; then fail "a dependency is not from crates.io"; fi
    grep -q 'https://github.com/cdk8s-rs/cdk8s-rs/blob/main/templates/app/LICENSE' README.md || fail "the README does not give the license"

    # Without the directory of the template, the result is the same. Version
    # 0.23 asks for the directory, even if there is only one.
    if [ "$oldest" = no ]; then
        mkdir "$work/short" && cd "$work/short"
        cargo generate --git "$work/template" --silent --name my_app >"$work/log" 2>&1 </dev/null || { cat "$work/log"; fail "no project"; }
        diff -r --exclude=.git "$work/$new/my_app" my_app || fail "cargo-generate.toml selects something else"
    fi

    echo "== names that are refused"
    letter='it needs a letter first'
    windows_name='Windows reserves this name'
    for name in 2048 1app é été 'my app' 'My App' my.app my/app _app -app; do refused "$letter" --name="$name"; done
    for name in con aux nul prn com1 com2 com3 com4 com5 com6 com7 com8 com9 lpt1 lpt2 lpt3 lpt4 lpt5 lpt6 lpt7 lpt8 \
        lpt9 CON cOn Aux nUL PRN Com1 cOm9 LPT1 lpT9; do refused "$windows_name" --name "$name"; done
    for name in default Default kube-system kube_system KubeSystem kube-public kube-node-lease KUBE-NODE-LEASE; do
        refused 'this namespace belongs to Kubernetes' --name "$name"
    done
    for name in build Build BUILD bUild deps Deps examples incremental; do
        refused 'Cargo keeps this name' --name "$name"
    done
    refused '63 characters at most' --name "${name63}h"
    # --force does not turn the check off.
    refused "$letter" --force --name 2048
    refused "$letter" --force --name 'my app'
    refused "$windows_name" --force --name cOn
    refused '63 characters at most' --force --name "${name63}h"

    echo "== names that are accepted"
    for name in a web2048 console com com0 com10 lpt10 nul1 kube-tools defaults builder test match core cdk8s-core \
        "$name59" "$name60" "$name63"; do named "$name" "$name" --name "$name"; done
    # cargo-generate converts a name that is neither in kebab case nor in snake
    # case, unless --force. Kubernetes has no capital letters.
    named my-app my-app --name MyApp
    grep -q 'Renaming project' "$work/log" || fail "MyApp is renamed without a message"
    named MyApp my-app --force --name MyApp

    echo "== other ways to give a name"
    # Without a terminal: a script gives --name.
    silent=
    named my-app my-app --name my-app
    refused 'not a terminal'
    export CARGO_GENERATE_VALUE_PROJECT_NAME=my-app
    refused 'not a terminal'
    unset CARGO_GENERATE_VALUE_PROJECT_NAME
    silent=--silent
    refused 'required arguments were not provided'
    # These values come after the check of the name, once the directory exists.
    for value in 2048 other kube-system; do
        named my-app my-app --name my-app --define "project-name=$value"
        ignored "$value" my-app
        printf '[values]\nproject-name = "%s"\n' "$value" >"$work/values.toml"
        named my-app my-app --name my-app --values-file "$work/values.toml"
        ignored "$value" my-app
        named my-app my-app --name my-app --config "$work/values.toml"
        ignored "$value" my-app
    done
    named my_app my-app --name my_app --define project-name=other
    ignored other my_app
    named my-app my-app --name MyApp --define project-name=other
    ignored other my-app
    named MyApp my-app --force --name MyApp --define project-name=other
    ignored other MyApp

    echo "== where there is something already"
    next
    mkdir -p "$work/$new/my-app" && cd "$work/$new" && echo mine >my-app/README.md
    if cargo generate --git "$work/template" templates/app --silent --name my-app >"$work/log" 2>&1 </dev/null; then
        fail "an existing directory is accepted"
    fi
    grep -q 'already exists' "$work/log" || { cat "$work/log"; fail "another error"; }
    [ "$(ls -A my-app) $(cat my-app/README.md)" = "README.md mine" ] || fail "an existing directory has changed"
    # In the current directory.
    next
    mkdir "$work/$new" && cd "$work/$new" && echo mine >README.md
    if cargo generate --git "$work/template" templates/app --silent --init --name con >"$work/log" 2>&1 </dev/null; then
        fail "accepted: --init --name con"
    fi
    grep -qF "$windows_name" "$work/log" || { cat "$work/log"; fail "another error"; }
    [ "$(ls -A)" = README.md ] || fail "something is left: --init --name con"
    cargo generate --git "$work/template" templates/app --silent --init --name my-app >"$work/log" 2>&1 </dev/null ||
        { cat "$work/log"; fail "refused: --init"; }
    [ "$(cat README.md)" = mine ] || fail "--init has changed a file"
    grep -q '^name = "my-app"' Cargo.toml || fail "no project: --init"
    # A workspace does not get a project that is refused.
    next
    mkdir "$work/$new" && cd "$work/$new" && printf '[workspace]\nmembers = []\n' | tee Cargo.toml >"$work/workspace.toml"
    if cargo generate --git "$work/template" templates/app --silent --name con >"$work/log" 2>&1 </dev/null; then
        fail "accepted in a workspace: con"
    fi
    cmp "$work/workspace.toml" Cargo.toml && [ "$(ls -A)" = Cargo.toml ] || fail "the workspace has changed"

    echo "== the question"
    if [ "$windows" = yes ]; then
        echo "NOT TESTED on Windows, where Python has no terminal: see templates/README.md"
    else
        asked my-app my-app
        asked ok 2048 con Kube-System Build 'my app' été "${name63}h" ok
        [ "$(grep -c 'cannot name the project' "$work/log")" = 7 ] || { cat "$work/log"; fail "a refusal has no reason"; }
        asked ok '' ok
        asked '' '^C'
        answered ok ok # in the same directory: nothing prevents a second try
        asked '' 2048 '^C'
        answered ok ok
        next
        mkdir -p "$work/$new/my-app" && cd "$work/$new"
        if python3 "$repo/templates/terminal.py" my-app -- cargo generate --git "$work/template" templates/app >"$work/log" 2>&1; then
            fail "an existing directory is accepted"
        fi
        grep -q 'already exists' "$work/log" || { cat "$work/log"; fail "another error"; }
        [ -z "$(ls -A my-app)" ] || fail "an existing directory has changed"
        echo "answered in a terminal, interrupted and tried again"
    fi
fi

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
    generate "$source/new" --name my-app || { cat "$work/log"; fail "no project"; }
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
    generate kubernetes/new --name my-app || { cat "$work/log"; fail "no project"; }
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

# What a new user does, with what they get today: the template on GitHub, the
# crates of crates.io, and the cargo-generate and the Rust of this machine.
# This copy only gives the test, the README and the expected manifests.

# said <page> <command>...: the page gives these commands. The test runs them.
said() {
    page=$1
    shift
    for line in "$@"; do
        grep -qE -- "^$line( +#.*)?\$" "$page" || fail "$page does not say: $line"
    done
}

if [ "$readme" = yes ]; then
    echo "== the README, with $(cargo generate --version) and $(rustc --version)"
    said "$repo/README.md" 'cargo install --locked cargo-generate' \
        'cargo generate cdk8s-rs/cdk8s-rs templates/app' 'cargo run'
    from=github
    asked '' 2048 '^C'
    answered my-app con my-app # in the same directory
    echo "the question, two refusals, Ctrl-C and a second try: correct"
    cp -R "$work/$new/my-app" "$work/new-user"

    # The questions that cargo-generate announces as its next default. Once
    # they are, the option goes away, and the lines above test them.
    if cargo generate --help >"$work/help" && grep -q -- --try-new-ui "$work/help"; then
        new_ui=--try-new-ui
        asked '' 2048 '^C'
        answered my-app con my-app
        new_ui=
        diff -r --exclude=.git "$work/new-user" "$work/$new/my-app" || fail "--try-new-ui gives another project"
        echo "the same with --try-new-ui: correct"
    else
        echo "NOT TESTED: this cargo-generate has no --try-new-ui"
    fi
    from=copy

    (
        cd "$work/new-user"
        # Cargo compiles in the project, as for a user.
        unset CARGO_TARGET_DIR
        said README.md 'cargo run' 'cargo test'
        cargo run
        [ -d target ] || fail "Cargo does not compile in the project"
        git check-ignore --quiet target || fail "Git does not ignore target/"
        core=$(cargo tree --depth 1 --prefix none | grep '^cdk8s-core ')
        echo "$core"
        case $core in *"("*) fail "not the published crate" ;; esac
        diff "$repo/templates/expected/my-app.yaml" dist/my-app.yaml || fail "the manifests are not the expected ones"
        cargo test
        git add --all
        git commit --quiet --message "The first manifests"
        cargo run
        [ -z "$(git status --porcelain)" ] || { git status --short; git diff; fail "a second run changes something"; }
    )
    echo "the manifests are the expected ones, and a second run changes nothing"
fi

# The rest compiles, with the crates of the last source.
if [ -z "$sources" ]; then
    echo "the template is correct"
    exit 0
fi

# ---------------------------------------------------------------------------
echo "== projects with other names"

# The name is twice in the paths of target/, and the linker of Windows accepts
# 260 characters. It is a limit of the directory, not of the name.
if [ "$windows" = yes ] && [ "${#work}" -gt 25 ]; then
    fail "$work is too long to compile long names on Windows: set TMPDIR to a short directory, such as C:/t"
fi

# in_kubernetes <kind of value> <value>: a DNS label that starts with a letter.
in_kubernetes() {
    printf '%s\n' "$2" | grep -qxE '[a-z]([-a-z0-9]*[a-z0-9])?' && [ "${#2}" -le 63 ] || fail "$1: $2 (${#2} characters)"
}

# compiled <project> <chart> [<options>...]: the project runs, the manifests
# that it writes have valid names, and its README says the real ones. Without
# options, --name gives the name of the project.
compiled() {
    project=$1 chart=$2
    shift 2
    [ $# -gt 0 ] || set -- --name "$project"
    named "$project" "$chart" "$@"
    cargo run --quiet || fail "the project $project does not run"
    cargo test --locked --quiet >"$work/log" 2>&1 || { cat "$work/log"; fail "the test of $project fails"; }
    if [ "$lint" = yes ]; then
        cargo fmt --check || fail "rustfmt would change $project"
        cargo clippy --locked --quiet --all-targets -- -D warnings || fail "clippy refuses $project"
    fi

    manifests=dist/$chart.yaml
    [ "$(ls dist)" = "$chart.yaml" ] || fail "$project writes other manifests: $(ls dist)"
    [ "$(grep -c '^kind: ' "$manifests")" = 3 ] || fail "$project does not have three objects"
    names=$(sed -n 's/^  name: //p' "$manifests" | sort -u)
    [ "$(sed -n 's/^  name: //p' "$manifests" | wc -l | tr -d ' ')" = 3 ] || fail "an object of $project has no name"
    in_kubernetes "the name of the objects of $project" "$names" # the same for the three
    [ "$(sed -n 's/^  namespace: //p' "$manifests" | sort -u)" = "$chart" ] || fail "the namespace of $project is not $chart"
    in_kubernetes "the namespace of $project" "$chart"
    [ "$(sed -n 's|^ *app.kubernetes.io/part-of: ||p' "$manifests" | sort -u)" = "$chart" ] || fail "the label of $project is not $chart"
    [ "$(sed -n 's|^ *app.kubernetes.io/name: ||p' "$manifests" | sort -u)" = "$names" ] || fail "the pods of $project have another label"
    [ "$(sed -n 's/^ *serviceAccountName: //p' "$manifests")" = "$names" ] || fail "the pods of $project have another ServiceAccount"
    # However the project is named, the same chart gives the same manifests.
    if [ "$chart" = my-app ]; then
        diff --strip-trailing-cr "$expected" "$manifests" || fail "the manifests of $project are not the expected ones"
    fi

    # cdk8s-core shortens the names of more than 63 characters.
    service=$chart-web
    if [ "${#service}" -gt 63 ]; then service='<name of the Service in dist/>'; else
        [ "$names" = "$service" ] || fail "the Service of $project is $names"
    fi
    grep -qF "kubectl -n $chart port-forward svc/$service 8080:80" README.md || fail "the README of $project does not say $service"
    grep -qF "# writes $manifests" README.md || fail "the README of $project announces another file than $manifests"
    echo "$* (${#project} characters): project $project, chart $chart, Service $names"
}
compiled my_app my-app
# cargo-generate converts MyApp, unless --force. The objects are the same.
compiled my-app my-app --name MyApp
compiled MyApp my-app --force --name MyApp
compiled web2048 web2048
compiled "$name59" "$name59"
compiled "$name60" "$name60"
compiled "$name63" "$name63"
# Another end, another Service: the objects of one do not replace the other's.
other=$names
compiled "${name60}ggh" "${name60}ggh"
[ "$names" != "$other" ] || fail "two projects have the same Service"
# The cut falls after a dash.
compiled "aaaaaaaaaabbbbbbbbbbccccccccccddddddddddeeeeeeeeeefff-fffffffgg" \
    "aaaaaaaaaabbbbbbbbbbccccccccccddddddddddeeeeeeeeeefff-fffffffgg"
# Words of Rust: the package is a program, no code uses its name.
compiled match match
compiled test test
# The same name as a dependency.
compiled cdk8s-core cdk8s-core

echo "the template is correct"
