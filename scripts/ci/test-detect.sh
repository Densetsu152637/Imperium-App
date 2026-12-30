#!/usr/bin/env bash
# Tests detect.sh's change detection for the presence end-to-end test on a scratch repository:
# renaming a watched file away, editing one, and an unreadable base must run it; an unrelated edit
# must not. Run by ci.yml's detect job, and runnable locally.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
detect="$here/detect.sh"
repo="$(mktemp -d)"
stub="$(mktemp -d)"
trap 'rm -rf "$repo" "$stub"' EXIT

# A stand-in for gh, for base-green.sh: it answers with GitHub-shaped JSON, one page per item, and
# applies --jq with the real jq to each page as gh does (--paginate returns every page, else only the
# first), so base-green.sh's filters and its pagination are what is tested. The merge base is
# 1111..., the pull request that produced it has head 4444.... STUB_OWN and STUB_PR are the
# `CI gate` runs of each (space-separated status:conclusion, or none); a failed `github live check`
# sits beside them. STUB_STAGING adds a same-SHA staging gate to test exact gate names.
# STUB_PULLS is the pull requests listed for the merge base (state:merge_commit_sha:base_ref:head,
# with state merged or open). STUB_ERROR makes every call fail.
command -v jq > /dev/null || {
  echo "test-detect.sh needs jq" >&2
  exit 1
}
mb=1111111111111111111111111111111111111111
pr=4444444444444444444444444444444444444444
cat > "$stub/gh" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
if [ -n "${STUB_ERROR:-}" ]; then exit 1; fi
mb=1111111111111111111111111111111111111111
pr=4444444444444444444444444444444444444444
paginate=false filter='' path=''
while [ $# -gt 0 ]; do
  case "$1" in
    api) ;;
    --paginate) paginate=true ;;
    --jq)
      filter="$2"
      shift
      ;;
    *) path="$1" ;;
  esac
  shift
done
pages=()
check_runs() {
  local spec="$1" run
  if [[ "$path" != *"check_name=CI%20gate"* ]]; then
    pages+=('{"total_count":1,"check_runs":[{"name":"github live check","status":"completed","conclusion":"failure"}]}')
  fi
  if [ -n "${STUB_STAGING:-}" ]; then
    pages+=("$(jq -cn --arg c "$STUB_STAGING" \
      '{total_count: 1, check_runs: [{name: "CI gate (staging)", status: "completed", conclusion: $c}]}')")
  fi
  [ "$spec" = none ] && spec=''
  for run in $spec; do
    pages+=("$(jq -cn --arg s "${run%%:*}" --arg c "${run#*:}" \
      '{total_count: 1, check_runs: [{name: "CI gate", status: $s, conclusion: (if $c == "null" then null else $c end)}]}')")
  done
  [ "${#pages[@]}" -gt 0 ] || pages+=('{"total_count":0,"check_runs":[]}')
}
case "$path" in
  *"check_name=CI%20gate%20%28experimental%29"*) pages+=('{"total_count":0,"check_runs":[]}') ;;
  *"/compare/"*) pages+=("{\"merge_base_commit\":{\"sha\":\"$mb\"}}") ;;
  *"/commits/$mb/check-runs"*) check_runs "${STUB_OWN:-none}" ;;
  *"/commits/$pr/check-runs"*) check_runs "${STUB_PR:-completed:success}" ;;
  *"/commits/$mb/pulls"*)
    spec="${STUB_PULLS-merged:$mb:experimental:$pr}"
    for p in $spec; do
      IFS=: read -r state merge base head <<< "$p"
      pages+=("$(jq -cn --arg st "$state" --arg m "$merge" --arg b "$base" --arg h "$head" \
        '[{merged_at: (if $st == "merged" then "2026-12-01T00:00:00Z" else null end),
           merge_commit_sha: $m, base: {ref: $b}, head: {sha: $h}}]')")
    done
    [ "${#pages[@]}" -gt 0 ] || pages+=('[]')
    ;;
  *) exit 1 ;;
esac
[ "$paginate" = true ] || pages=("${pages[0]}")
for page in "${pages[@]}"; do
  if [ -n "$filter" ]; then jq -r "$filter" <<< "$page"; else printf '%s\n' "$page"; fi
done
STUB
chmod +x "$stub/gh"
export GH="$stub/gh" GITHUB_REPOSITORY=owner/repo BASE_REF=experimental
export BASE_SHA=2222222222222222222222222222222222222222 HEAD_SHA=3333333333333333333333333333333333333333

cd "$repo"
git init -q
git config user.email ci@example.invalid
git config user.name ci
git config core.autocrlf false
mkdir -p crates/imperium-core/src/app_identity docs
printf 'pub fn check() {}\n' > crates/imperium-core/src/app_identity/mod.rs
printf '# notes\n' > docs/notes.md
git add -A
git commit -qm base
base="$(git rev-parse HEAD)"

presence() {
  local out
  out="$(mktemp)"
  DIFF_BASE="$1" GITHUB_OUTPUT="$out" bash "$detect"
  sed -n 's/^presence=//p' "$out"
  rm -f "$out"
}

expect() {
  local what="$1" want="$2" got="$3"
  if [ "$got" != "$want" ]; then
    echo "FAILED: $what: got $got, expected $want" >&2
    exit 1
  fi
  echo "ok: $what: $got"
}

printf 'more\n' >> docs/notes.md
git commit -qam unrelated
expect "an unrelated edit" false "$(presence "$base")"

git mv crates/imperium-core/src/app_identity/mod.rs crates/imperium-core/src/moved.rs
git commit -qm rename
expect "a rename of a watched file out of the watched paths" true "$(presence "$(git rev-parse HEAD~1)")"

printf 'pub fn other() {}\n' >> crates/imperium-core/src/moved.rs
git commit -qam edit
printf 'x\n' > Cargo.lock
git add Cargo.lock
git commit -qm lock
expect "an edit of a watched file" true "$(presence "$(git rev-parse HEAD~1)")"
for watched in file_write webview2_policy; do
  mkdir -p apps/desktop/src-tauri/src
  printf 'x\n' > "apps/desktop/src-tauri/src/$watched.rs"
  git add apps
  git commit -qm "$watched"
  expect "an edit of $watched.rs" true "$(presence "$(git rev-parse HEAD~1)")"
done
for watched in editor/save.ts files/bridge.ts panels/FilesPanel.tsx; do
  mkdir -p "apps/desktop/src/$(dirname "$watched")"
  printf 'x\n' > "apps/desktop/src/$watched"
  git add apps
  git commit -qm "$watched"
  expect "an edit of $watched" true "$(presence "$(git rev-parse HEAD~1)")"
done
for watched in imperium-lsp/src/client.rs imperium-core/src/lang/mod.rs imperium-core/src/rpc/lang.rs; do
  mkdir -p "crates/$(dirname "$watched")"
  printf 'x\n' > "crates/$watched"
  git add crates
  git commit -qm "$watched"
  expect "an edit of $watched" true "$(presence "$(git rev-parse HEAD~1)")"
done
expect "an unreadable base" true "$(presence deadbeefdeadbeefdeadbeefdeadbeefdeadbeef)"
expect "no base" true "$(presence "")"

# The server image job: it needs deploy/server/Dockerfile, and a change must touch what the image is
# built from.
server() {
  local out
  out="$(mktemp)"
  DIFF_BASE="$1" GITHUB_OUTPUT="$out" bash "$detect"
  sed -n 's/^server=//p' "$out"
  rm -f "$out"
}
expect "no server image files" false "$(server "")"
mkdir -p deploy/server
printf 'FROM scratch
' > deploy/server/Dockerfile
git add -A
git commit -qm "server image"
expect "the server image files, no base" true "$(server "")"
expect "the server image files added" true "$(server "$(git rev-parse HEAD~1)")"
before="$(git rev-parse HEAD)"
printf 'more
' >> docs/notes.md
git commit -qam "docs again"
expect "an unrelated edit skips the server job" false "$(server "$before")"
before="$(git rev-parse HEAD)"
printf 'x
' >> deploy/server/Dockerfile
git commit -qam "dockerfile"
expect "an edit in deploy/server" true "$(server "$before")"
before="$(git rev-parse HEAD)"
printf 'pub fn more() {}
' >> crates/imperium-core/src/moved.rs
git commit -qam "crate"
expect "a crate edit" true "$(server "$before")"
before="$(git rev-parse HEAD)"
mkdir -p runtimes
printf 'LLAMA_CPP_REF=b2
' > runtimes/llama-cpp.env
git add -A
git commit -qm "pin"
expect "a llama.cpp pin edit" true "$(server "$before")"
expect "an unreadable base runs the server job" true "$(server deadbeefdeadbeefdeadbeefdeadbeefdeadbeef)"

# The relay protocol's fuzz job: it needs the crate's fuzz target, and a change must touch the crate,
# the lockfile, the fuzz script or the workflow.
remote_proto() {
  local out
  out="$(mktemp)"
  DIFF_BASE="$1" GITHUB_OUTPUT="$out" bash "$detect"
  sed -n 's/^remote_proto=//p' "$out"
  rm -f "$out"
}
expect "no relay protocol fuzz target" false "$(remote_proto "")"
mkdir -p crates/imperium-remote-proto/fuzz
printf '[package]\n' > crates/imperium-remote-proto/fuzz/Cargo.toml
git add -A
git commit -qm "fuzz target"
expect "the fuzz target, no base" true "$(remote_proto "")"
expect "the fuzz target added" true "$(remote_proto "$(git rev-parse HEAD~1)")"
before="$(git rev-parse HEAD)"
printf 'more\n' >> docs/notes.md
git commit -qam "docs for the fuzz job"
expect "an unrelated edit skips the fuzz job" false "$(remote_proto "$before")"
before="$(git rev-parse HEAD)"
printf 'pub fn more() {}\n' >> crates/imperium-core/src/moved.rs
git commit -qam "another crate"
expect "another crate's edit skips the fuzz job" false "$(remote_proto "$before")"
before="$(git rev-parse HEAD)"
mkdir -p crates/imperium-remote-proto/src
printf 'pub fn decode() {}\n' > crates/imperium-remote-proto/src/lib.rs
git add -A
git commit -qm "protocol"
expect "a relay protocol edit" true "$(remote_proto "$before")"
before="$(git rev-parse HEAD)"
printf 'y\n' >> Cargo.lock
git commit -qam "lock again"
expect "a lockfile edit alone does not run the fuzz job (nightly.yml covers it)" false "$(remote_proto "$before")"
before="$(git rev-parse HEAD)"
printf 'z
' >> crates/imperium-remote-proto/fuzz/Cargo.toml
git commit -qam "fuzz target edit"
expect "a fuzz target edit" true "$(remote_proto "$before")"
expect "an unreadable base runs the fuzz job" true "$(remote_proto deadbeefdeadbeefdeadbeefdeadbeefdeadbeef)"

# The sidecar outputs: each job runs only when its own sidecar exists.
output() {
  local out
  out="$(mktemp)"
  DIFF_BASE="" GITHUB_OUTPUT="$out" bash "$detect"
  sed -n "s/^$1=//p" "$out"
  rm -f "$out"
}
expect "no CAS sidecar" false "$(output python_cas)"
mkdir -p sidecars/cas
printf '[project]\n' > sidecars/cas/pyproject.toml
expect "the CAS sidecar" true "$(output python_cas)"
expect "the media job ignores the CAS sidecar" false "$(output python)"
mkdir -p sidecars/media
printf '[project]\n' > sidecars/media/pyproject.toml
expect "the media sidecar" true "$(output python)"
expect "no real speech pipeline" false "$(output python_media_models)"
mkdir -p sidecars/media/src/imperium_media/pipelines
: > sidecars/media/src/imperium_media/pipelines/kokoro.py
expect "the real speech pipeline" true "$(output python_media_models)"

# The code output: a pull request or merge group whose every changed path is documentation skips
# the build and test jobs; anything else, a push, or a diff that cannot be read runs them.
code() {
  local out
  out="$(mktemp)"
  EVENT_NAME="$2" DIFF_BASE="$1" GITHUB_OUTPUT="$out" bash "$detect"
  sed -n 's/^code=//p' "$out"
  rm -f "$out"
}
# changes "what" want event path... : commit the paths on top of the current head, then check.
changes() {
  local what="$1" want="$2" event="$3" before
  shift 3
  before="$(git rev-parse HEAD)"
  for path in "$@"; do
    mkdir -p "$(dirname "$path")"
    printf 'x%s\n' "$RANDOM" >> "$path"
  done
  git add -A
  git commit -qm "$what"
  expect "$what" "$want" "$(code "$before" "$event")"
}
git add -A
git commit -qm sidecars
changes "docs markdown only" false pull_request docs/a.md docs/guides/b.md docs/guides/deep/c.md
changes "docs only in a merge group" false merge_group docs/a.md
changes "docs only on a push" true push docs/a.md
changes "a root readme" true pull_request README.md
changes "a root CONTRIBUTING.md" true pull_request CONTRIBUTING.md
changes "a root AGENTS.md, read as project notes" true pull_request AGENTS.md
changes "a licence" true pull_request LICENSE
changes "an issue template" true pull_request .github/ISSUE_TEMPLATE/bug.yml
changes "a non-markdown file under docs" true pull_request docs/diagram.svg
changes "docs and a source file" true pull_request docs/a.md crates/imperium-core/src/lib.rs
changes "a workflow" true pull_request .github/workflows/ci.yml
changes "a script" true pull_request scripts/ci/detect.sh
changes "a harness" true pull_request harnesses/x/harness.toml
changes "policy markdown, compiled into a crate" true pull_request policy/x/personalities/a.md
changes "prompt markdown a test reads" true pull_request crates/imperium-protocol/schemas/prompts/plan.md
changes "a crate readme" true pull_request crates/imperium-core/README.md
changes "a non-ASCII path git quotes" true pull_request "docs/café.md"
changes "a workflow notes file is not an issue template" true pull_request .github/workflows/notes.txt
changes "a text file at the top" true pull_request notes.txt
# A docs-only change skips only when the commit it branched from passed its CI gate, or (with no
# finished gate of its own) the pull request merged as that commit passed its gate.
STUB_OWN=completed:success STUB_PULLS='' changes "docs only on a base whose own gate passed" false pull_request docs/a.md
STUB_OWN=completed:failure changes "docs only on a base whose own gate failed" true pull_request docs/a.md

STUB_STAGING=success STUB_PULLS='' changes "staging success cannot make an experimental base green" true pull_request docs/a.md
STUB_STAGING=success STUB_PULLS='' BASE_REF=main changes "staging success cannot make a main base green" true pull_request docs/a.md
STUB_STAGING=failure STUB_OWN=completed:success STUB_PULLS='' changes "staging failure cannot override an experimental gate" false pull_request docs/a.md
STUB_OWN="completed:success completed:failure" changes "docs only on a base with a passed and a failed gate" true pull_request docs/a.md
STUB_OWN=completed:timed_out changes "docs only on a base whose own gate timed out" true pull_request docs/a.md
changes "docs only on a base whose pull request passed its gate" false pull_request docs/a.md
STUB_OWN="completed:success completed:skipped" changes "docs only on a base with a passed gate and the skipped twin of a pull request into experimental" false pull_request docs/a.md
STUB_OWN=completed:skipped changes "docs only on a base whose only own gate was skipped, its pull request's passed" false pull_request docs/a.md
STUB_OWN=completed:cancelled changes "docs only on a base whose own gate was cancelled, its pull request's passed" false pull_request docs/a.md
STUB_OWN=in_progress:null changes "docs only on a base whose own gate runs, its pull request's passed" false pull_request docs/a.md
STUB_OWN="completed:failure in_progress:null" changes "docs only on a base with a failed and a running gate, its pull request's passed" false pull_request docs/a.md
STUB_OWN="completed:success in_progress:null" STUB_PR=none changes "docs only on a base with a passed and a running gate, no pull request gate" true pull_request docs/a.md
STUB_PR="completed:success in_progress:null" changes "docs only on a base whose pull request has a passed and a running gate" true pull_request docs/a.md
STUB_PR=completed:failure changes "docs only on a base whose pull request's gate failed" true pull_request docs/a.md
STUB_PR=completed:cancelled changes "docs only on a base whose pull request's gate was cancelled" true pull_request docs/a.md
STUB_PR=in_progress:null changes "docs only on a base whose pull request's gate runs" true pull_request docs/a.md
STUB_PR=none changes "docs only on a base whose pull request has no gate" true pull_request docs/a.md
STUB_PULLS='' changes "docs only on a base with no gate and no pull request" true pull_request docs/a.md
STUB_PR="completed:success completed:failure" changes "docs only on a base whose pull request has a passed and a failed gate" true pull_request docs/a.md
STUB_PULLS="open:$mb:experimental:$pr" changes "docs only on a base whose pull request is not merged" true pull_request docs/a.md
STUB_PULLS="merged:2222222222222222222222222222222222222222:experimental:$pr" changes "docs only on a base that is not the pull request's merge commit" true pull_request docs/a.md
STUB_PULLS="merged:$mb:main:$pr" changes "docs only on a base whose pull request went into another branch" true pull_request docs/a.md
STUB_PULLS="open:$mb:experimental:$pr merged:$mb:experimental:$pr" changes "docs only, the merged pull request on the second page" false pull_request docs/a.md
STUB_PULLS="merged:$mb:experimental:$pr merged:$mb:experimental:$pr" changes "docs only on a base with two matching pull requests" true pull_request docs/a.md
STUB_ERROR=1 changes "docs only when the API fails" true pull_request docs/a.md
BASE_SHA="" changes "docs only with no base commit for the API" true pull_request docs/a.md
BASE_REF="" changes "docs only with no base branch for the API" true pull_request docs/a.md
GITHUB_REPOSITORY="" changes "docs only with no repository for the API" true pull_request docs/a.md
expect "docs only with an unreadable base" true "$(code deadbeefdeadbeefdeadbeefdeadbeefdeadbeef pull_request)"
expect "docs only with no base" true "$(code "" pull_request)"
expect "an empty diff" true "$(code "$(git rev-parse HEAD)" pull_request)"

# A .rs renamed to .md, and a deletion: the old path is listed (no rename detection), so each is code.
mkdir -p crates/imperium-core/src
printf 'fn main() {}
' > crates/imperium-core/src/lib.rs
printf 'fn gone() {}
' > crates/imperium-core/src/gone.rs
git add -A
git commit -qm sources
before="$(git rev-parse HEAD)"
git mv crates/imperium-core/src/lib.rs docs/lib.md
git commit -qm "rs to md"
expect "a .rs renamed to .md" true "$(code "$before" pull_request)"
before="$(git rev-parse HEAD)"
git rm -q crates/imperium-core/src/gone.rs
git commit -qm delete
expect "a deleted source file" true "$(code "$before" pull_request)"
before="$(git rev-parse HEAD)"
git rm -q docs/a.md
git commit -qm "delete doc"
expect "a deleted doc" true "$(code "$before" pull_request)"
before="$(git rev-parse HEAD)"
git mv docs/guides/b.md docs/guides/renamed.md
git commit -qm "rename doc"
expect "a doc renamed within docs" true "$(code "$before" pull_request)"
before="$(git rev-parse HEAD)"
chmod +x docs/guides/deep/c.md
git update-index --chmod=+x docs/guides/deep/c.md
git commit -qm "mode change"
expect "a doc made executable (modified)" false "$(code "$before" pull_request)"

# The path filters of a pull request: the CAS sidecar, the web job and the Windows legs. Anything but
# a pull request (a push, a merge group) keeps everything that exists, and so does an unreadable
# base; a pull request into experimental drops Windows unless OS-specific code or the `security`
# label is involved. pr_output <key> <base> <event> <base_ref> <labels json>
pr_output() {
  local out
  out="$(mktemp)"
  EVENT_NAME="$3" DIFF_BASE="$2" BASE_REF="$4" PR_LABELS="$5" GITHUB_OUTPUT="$out" bash "$detect"
  sed -n "s/^$1=//p" "$out"
  rm -f "$out"
}
mkdir -p apps/desktop/src-tauri packages/protocol sidecars/cas crates/imperium-limits/src
printf '{}
' > package.json
git add -A
git commit -qm "web and cas files"
# A change that touches only the Rust core.
before="$(git rev-parse HEAD)"
printf 'pub fn core() {}
' >> crates/imperium-core/src/moved.rs
git commit -qam "core only"
expect "a core-only pull request skips python-cas" false "$(pr_output python_cas "$before" pull_request experimental '[]')"
expect "a core-only pull request skips the web job" false "$(pr_output web "$before" pull_request experimental '[]')"
expect "a core-only pull request into experimental skips Windows" false "$(pr_output windows "$before" pull_request experimental '[]')"
expect "a core-only pull request into main runs Windows" true "$(pr_output windows "$before" pull_request main '[]')"
expect "a core-only pull request into main keeps python-cas" true "$(pr_output python_cas "$before" pull_request main '[]')"
expect "a core-only pull request into main keeps the web job" true "$(pr_output web "$before" pull_request main '[]')"
expect "a core-only push keeps python-cas" true "$(pr_output python_cas "$before" push experimental '[]')"
expect "a core-only push keeps the web job" true "$(pr_output web "$before" push experimental '[]')"
expect "a core-only push keeps Windows" true "$(pr_output windows "$before" push experimental '[]')"
expect "a core-only merge group keeps python-cas" true "$(pr_output python_cas "$before" merge_group main '[]')"
expect "an unreadable base keeps python-cas" true "$(pr_output python_cas deadbeefdeadbeefdeadbeefdeadbeefdeadbeef pull_request experimental '[]')"
expect "an unreadable base keeps Windows" true "$(pr_output windows deadbeefdeadbeefdeadbeefdeadbeefdeadbeef pull_request experimental '[]')"
expect "the security label brings Windows back" true "$(pr_output windows "$before" pull_request experimental '["docs","security"]')"
expect "another label does not" false "$(pr_output windows "$before" pull_request experimental '["security-review"]')"
# Each filtered family on its own paths.
change() { # change <path> <content>: commit one file on top of the current head, print the base
  before="$(git rev-parse HEAD)"
  mkdir -p "$(dirname "$1")"
  printf '%s
' "$2" >> "$1"
  git add -A
  git commit -qm "edit $1"
}
change sidecars/cas/src.py x
expect "a CAS sidecar edit skips the speech model job" false "$(pr_output python_media_models "$before" pull_request experimental '[]')"
expect "a CAS sidecar edit runs python-cas" true "$(pr_output python_cas "$before" pull_request experimental '[]')"
change scripts/limited.sh x
expect "an edit of a script the CAS checks run through runs python-cas" true "$(pr_output python_cas "$before" pull_request experimental '[]')"
change apps/desktop/src/App.tsx x
expect "an interface edit runs the web job" true "$(pr_output web "$before" pull_request experimental '[]')"
expect "an interface edit alone skips python-cas" false "$(pr_output python_cas "$before" pull_request experimental '[]')"
change packages/protocol/index.ts x
expect "a shared package edit runs the web job" true "$(pr_output web "$before" pull_request experimental '[]')"
change pnpm-lock.yaml x
expect "a pnpm lock edit runs the web job" true "$(pr_output web "$before" pull_request experimental '[]')"
change mods/example/src/view.ts x
expect "a linted file outside the interface runs the web job" true "$(pr_output web "$before" pull_request experimental '[]')"
change eslint.config.mjs x
expect "a lint configuration edit runs the web job" true "$(pr_output web "$before" pull_request experimental '[]')"
change mods/example/notes.json x
expect "a file the lint does not read skips the web job" false "$(pr_output web "$before" pull_request experimental '[]')"
change crates/imperium-limits/src/lib.rs x
expect "a limits crate edit runs Windows" true "$(pr_output windows "$before" pull_request experimental '[]')"
change crates/imperium-policy/src/auto_scope/forms.rs x
expect "an edit of only the command screen runs Windows" true "$(pr_output windows "$before" pull_request experimental '[]')"
change crates/imperium-policy/src/rules/reader/cmdline.rs x
expect "an edit of the shell reader the screen uses runs Windows" true "$(pr_output windows "$before" pull_request experimental '[]')"
change crates/imperium-policy/tests/screen_windows_oracle.rs x
expect "an edit of the screen's tests runs Windows" true "$(pr_output windows "$before" pull_request experimental '[]')"
change crates/imperium-policy/src/settings.rs x
expect "another policy crate edit skips Windows" false "$(pr_output windows "$before" pull_request experimental '[]')"
change apps/desktop/src-tauri/tauri.conf.json x
expect "a desktop shell edit runs Windows" true "$(pr_output windows "$before" pull_request experimental '[]')"
change scripts/ci/gate.sh x
expect "a CI script edit runs Windows" true "$(pr_output windows "$before" pull_request experimental '[]')"
change .config/nextest.toml x
expect "a nextest config edit runs Windows" true "$(pr_output windows "$before" pull_request experimental '[]')"
expect "a CI script edit runs python-cas (detect.sh and ci.yml are the listed CI paths only)" false "$(pr_output python_cas "$before" pull_request experimental '[]')"
change sidecars/cas.lock.json x
expect "an edit of the CAS pin runs python-cas" true "$(pr_output python_cas "$before" pull_request experimental '[]')"
change scripts/sync-cas.mjs x
expect "an edit of the CAS sync script runs python-cas" true "$(pr_output python_cas "$before" pull_request experimental '[]')"
change scripts/ci/detect.sh x
expect "an edit of detect.sh runs python-cas" true "$(pr_output python_cas "$before" pull_request experimental '[]')"
expect "an edit of detect.sh runs the web job" true "$(pr_output web "$before" pull_request experimental '[]')"

train_output() {
  DIFF_BASE="$2" BASE_REF="$3" HEAD_REF="$4" bash "$here/detect-train.sh" |
    sed -n "s/^$1=//p"
}
coverage() { # coverage <output> <base ref> <head ref> [security label]
  BASE_REF="$2" HEAD_REF="$3" SECURITY_LABEL="${4:-false}" bash "$here/detect-train.sh" coverage |
    sed -n "s/^$1=//p"
}
expect "a CI edit is sensitive in a train node" true "$(train_output security "$before" release/0.2.545 node)"
expect "a CI edit is sensitive on departure" true "$(train_output security "$before" experimental release/0.2.545)"
expect "a direct experimental node is not classified" false "$(train_output security "$before" experimental node)"
expect "a missing diff counts as sensitive" true "$(train_output security "" release/0.2.545 node)"
change apps/desktop/src/App.tsx y
expect "a normal web edit is not sensitive" false "$(train_output security "$before" release/0.2.545 node)"
for label in false true; do
  expect "a train node gets the light checks (security label: $label)" true \
    "$(coverage light release/0.2.545 node "$label")"
  expect "a train node is not a full train (security label: $label)" false \
    "$(coverage full release/0.2.545 node "$label")"
done
for base in experimental main; do
  expect "a release train into $base runs the full suites" true "$(coverage full "$base" release/0.2.545)"
  expect "a release train into $base gets no light checks" false "$(coverage light "$base" release/0.2.545)"
  expect "a direct pull request into $base is not a train" false "$(coverage full "$base" node true)"
  expect "a direct pull request into $base gets no light checks" false "$(coverage light "$base" node true)"
done

# The protocol check: a pull request into a release train that touches Rust code or the generated
# types, never a documentation or web change, and always on the train's own pull request: node pull
# requests start no CI, and only this mode removes the generated types before comparing them.
protocol() { # protocol <diff base> <base ref> <head ref>
  DIFF_BASE="$1" BASE_REF="$2" HEAD_REF="$3" bash "$here/detect-train.sh" coverage |
    sed -n 's/^protocol=//p'
}
for path in crates/imperium-core/src/pets.rs Cargo.lock crates/imperium-cli/Cargo.toml \
  rust-toolchain.toml .cargo/config.toml packages/protocol/src/generated/Accepted.ts \
  crates/imperium-protocol/schemas/tools/index.json scripts/check-rust.sh; do
  change "$path" protocol
  expect "$path runs the protocol check" true "$(protocol "$before" release/0.2.545 node)"
done
for path in docs/11-ci-cd.md changelog.d/node.md apps/desktop/src/App.tsx packages/ui/src/index.ts; do
  change "$path" protocol
  expect "$path does not run the protocol check" false "$(protocol "$before" release/0.2.545 node)"
done
expect "a missing diff runs the protocol check" true "$(protocol "" release/0.2.545 node)"
expect "an unreadable diff runs the protocol check" true \
  "$(protocol 0000000000000000000000000000000000000000 release/0.2.545 node)"
for base in experimental main; do
  expect "a release train into $base runs the protocol check" true "$(protocol "" "$base" release/0.2.545)"
  expect "a direct pull request into $base leaves it to the Rust suite" false "$(protocol "" "$base" node)"
done
before="$(git rev-parse HEAD)"
git mv crates/imperium-limits/src/lib.rs docs/old-limits.md
git commit -qm "move a security path"
expect "moving a security path is still sensitive" true "$(train_output security "$before" release/0.2.545 node)"

# One case per sensitive area, then ordinary files of the mixed crates, which are not sensitive.
for path in \
  crates/imperium-policy/src/floor.rs crates/imperium-engine/src/agent/auto.rs \
  crates/imperium-engine/src/ratio/gate.rs crates/imperium-engine/src/ratio/approvals.rs \
  crates/imperium-sandbox/src/new.rs crates/imperium-limits/src/confine.rs \
  crates/imperium-core/src/rpc.rs crates/imperium-core/src/rpc/access.rs crates/imperium-core/src/server.rs \
  crates/imperium-config/src/permissions.rs crates/imperium-config/src/secrets_file.rs \
  crates/imperium-mcp/src/oauth/token.rs crates/imperium-phone-link/src/pairing.rs \
  crates/imperium-extensions/src/hooks/run.rs crates/imperium-extensions/src/plugins/load.rs \
  crates/imperium-cli/src/mcp_serve/workspace.rs crates/imperium-local/src/runtime_update.rs \
  crates/imperium-new/src/permission_store.rs apps/desktop/src-tauri/src/update.rs \
  apps/desktop/src/mods/ModFrame.tsx apps/desktop/src/panels/ApprovalsPanel.tsx \
  harnesses/emperor/guard.ratio harnesses/RATIO_REV sidecars/cas/src/imperium_cas/guard.py \
  crates/imperium-config/src/layers.rs crates/imperium-config/src/settings/extensions.rs \
  crates/imperium-config/src/settings/remote.rs crates/imperium-core/src/mcp.rs \
  crates/imperium-core/src/state/harness.rs crates/imperium-core/src/files/judge.rs \
  crates/imperium-core/src/writers.rs crates/imperium-core/src/state/merge.rs \
  crates/imperium-core/src/openai/mod.rs crates/imperium-core/src/automerge.rs \
  crates/imperium-core/src/review.rs crates/imperium-core/src/agent_files.rs \
  crates/imperium-core/src/review/publish.rs crates/imperium-core/src/writers/commit.rs \
  crates/imperium-core/src/plugin_suggestions.rs crates/imperium-core/src/eval.rs \
  crates/imperium-core/src/state/agent_config.rs crates/imperium-core/src/state/environments.rs \
  crates/imperium-core/src/initiative/run.rs crates/imperium-core/src/initiative/watch.rs \
  crates/imperium-core/src/autofix/fix.rs crates/imperium-core/src/autofix/review/work.rs \
  crates/imperium-core/src/llama_runtime/update.rs crates/imperium-engine/src/agent.rs \
  crates/imperium-engine/src/agent/delegation.rs crates/imperium-engine/src/agent/memory.rs \
  crates/imperium-engine/src/agent/parallel.rs crates/imperium-engine/src/agent/script/program.rs \
  crates/imperium-engine/src/session/shared.rs crates/imperium-engine/src/session/run.rs \
  crates/imperium-engine/src/skill_invocation.rs crates/imperium-engine/src/turn_changes.rs \
  crates/imperium-extensions/src/lib.rs crates/imperium-client/src/lib.rs \
  crates/imperium-github/src/http.rs crates/imperium-local/src/caller.rs \
  crates/imperium-web/src/archive.rs crates/imperium-web/src/browser/tools.rs \
  crates/imperium-config/src/cloud_endpoint.rs crates/imperium-api/src/cloud_host.rs \
  crates/imperium-core/src/autofix/review/feedback.rs crates/imperium-core/src/autofix/targets.rs \
  .github/actions/setup/action.yml .config/nextest.toml .githooks/pre-push scripts/install-hooks.sh scripts/ci/gate.sh deny.toml runtimes/monty.env; do
  change "$path" sensitive
  expect "$path is sensitive" true "$(train_output security "$before" release/0.2.545 node)"
done
for path in \
  crates/imperium-engine/src/agent/prompts.rs crates/imperium-engine/src/agent/compaction.rs \
  crates/imperium-core/src/pets.rs crates/imperium-config/src/budgets.rs \
  crates/imperium-extensions/src/skills.rs crates/imperium-mcp/src/sampling.rs \
  crates/imperium-local/src/planner.rs crates/imperium-workflow/src/lib.rs \
  crates/imperium-cloud-fake/src/world.rs crates/imperium-core/tests/permission_mode.rs \
  packages/ui/src/styles/tokens/base.css docs/journeys/policy/rules.md; do
  change "$path" ordinary
  expect "$path is not sensitive" false "$(train_output security "$before" release/0.2.545 node)"
done

# The train's own pull request runs the full suites: ci.yml must keep that wired, without regard to
# the changed paths or the security label. test-gate-any-os.sh covers what then gates.
ci="$here/../../.github/workflows/ci.yml"
wired() {
  if grep -qF -- "$1" "$ci"; then echo true; else echo false; fi
}
# A base change (`edited`) must start a new run, or the checks of the old base keep standing: a pull
# request moved out of a release train would keep its light gate and a skipped experimental one.
expect "ci.yml re-runs on a base change" true \
  "$(wired '    types: [opened, synchronize, reopened, ready_for_review, edited, labeled, unlabeled]')"
expect "ci.yml skips nothing by event action (a skipped gate passes a required check)" false \
  "$(wired 'github.event.action')"
expect "the bundle check re-runs on a base change" true "$(
  grep -qF -- '    types: [opened, synchronize, reopened, ready_for_review, edited]' \
    "$here/../../.github/workflows/bundle-check.yml" && echo true || echo false
)"
# A pull request into a release train starts no hosted CI; one moved out of the train does.
for workflow in ci bundle-check kani macos-cli-path; do
  file="$here/../../.github/workflows/$workflow.yml"
  trigger="$(sed -n '/^  pull_request:/,/^[^ #]/p' "$file")"
  expect "$workflow.yml ignores pull requests into a release train" true "$(
    grep -qF -- "    branches-ignore: ['release/**']" <<< "$trigger" && echo true || echo false
  )"
  expect "$workflow.yml starts on a base change" true "$(
    grep -qE -- '^    types: \[opened, synchronize, reopened, (.*, )?edited(, .*)?\]' <<< "$trigger" &&
      echo true || echo false
  )"
done
for workflow in phone presence-live searxng-live skill-corpus advisories github-live lookup-packs; do
  trigger="$(sed -n '/^  pull_request:/,/^[^ #]/p' "$here/../../.github/workflows/$workflow.yml")"
  expect "$workflow.yml starts on a base change" true "$(
    grep -qE -- '^    types: \[opened, synchronize, reopened, (.*, )?edited(, .*)?\]' <<< "$trigger" &&
      echo true || echo false
  )"
done
# The path-limited checks decide in a job: a paths: filter misses files of a large train.
for workflow in bundle-check kani macos-cli-path; do
  file="$here/../../.github/workflows/$workflow.yml"
  expect "$workflow.yml has no paths filter" false "$(grep -qE '^ +paths:' "$file" && echo true || echo false)"
  expect "$workflow.yml decides by paths-changed.sh" true "$(
    grep -qF -- 'bash scripts/ci/paths-changed.sh' "$file" &&
      grep -qF -- "needs.changes.outputs.run == 'true'" "$file" && echo true || echo false
  )"
done
# paths_run <event> <base_ref> <head_ref>: the answer for HEAD's diff against its first parent.
paths_run() {
  EVENT_NAME="$1" BASE_REF="$2" HEAD_REF="$3" GITHUB_OUTPUT=/dev/stdout \
    bash "$here/paths-changed.sh" 'watched/*' 'exact.txt' 2> /dev/null
}
paths_repo="$(mktemp -d)"
(
  cd "$paths_repo"
  git init -q
  git config user.email t@example.invalid
  git config user.name t
  git commit -q --allow-empty -m base
  git commit -q --allow-empty -m empty
)
pushd "$paths_repo" > /dev/null
expect "an unchanged path does not run" run=false "$(paths_run pull_request experimental feat/x)"
expect "a train into experimental runs" run=true "$(paths_run pull_request experimental release/0.2.550)"
expect "a train into main runs" run=true "$(paths_run pull_request main release/0.2.550)"
expect "a manual or scheduled run runs" run=true "$(paths_run workflow_dispatch '' '')"
mkdir -p watched/deep
: > watched/deep/file
git add -A
git commit -qm watched
expect "a nested watched file runs" run=true "$(paths_run pull_request experimental feat/x)"
git mv watched/deep/file other
git commit -qm moved
expect "a file moved out of a watched path runs" run=true "$(paths_run pull_request experimental feat/x)"
: > not-exact.txt
git add -A
git commit -qm other
expect "another file does not run" run=false "$(paths_run pull_request experimental feat/x)"
git checkout -q --orphan root
git commit -qm root
expect "an unreadable diff runs" run=true "$(paths_run pull_request experimental feat/x)"
popd > /dev/null
rm -rf "$paths_repo"
full="steps.train.outputs.full == 'true' || "
expect "ci.yml takes light and full from the branches alone" true \
  "$(wired 'bash scripts/ci/detect-train.sh coverage >> "$GITHUB_OUTPUT"')"
expect "ci.yml runs the protocol check in compare mode when detect asks" true \
  "$(wired 'bash scripts/check-rust.sh protocol')"
expect "ci.yml gives the gate the protocol check's evidence" true \
  "$(wired 'protocol: ${{ steps.protocol.outputs.passed }}')"
expect "ci.yml takes only the sensitive-path answer from the base's detector" true \
  "$(wired "grep '^security=' <<< \"\$classified\" >> \"\$GITHUB_OUTPUT\"")"
expect "a sensitive path does not start the full suites" false "$(wired "steps.train.outputs.security == 'true'")"
expect "a full train runs the code jobs" true "$(wired "code: \${{ $full")"
expect "a full train runs the Windows legs" true "$(wired "windows: \${{ $full")"
expect "a full train that is not a draft runs the heavy jobs" true "$(wired "&& ($full")"
expect "the experimental gate is told of a full train" true \
  "$(wired "FULL_TRAIN: \${{ needs.detect.outputs.full_train == 'true' && needs.detect.outputs.draft != 'true' }}")"

train_base="$(git rev-parse HEAD)"
printf '\nMerge train fixture.\n' >> docs/notes.md
git commit -qam "merge train docs only"
for check in code presence server remote_proto python_cas web windows; do
  expect "a docs-only change on a merge-train push enables $check" true \
    "$(GITHUB_REF=refs/heads/train/release/fixture pr_output "$check" "$train_base" push '' '[]')"
done
expect "a docs-only change on a merge-train push does not use the docs fast path" false \
  "$(GITHUB_REF=refs/heads/train/release/fixture pr_output docs_only "$train_base" push '' '[]')"
expect "an ordinary push still filters the presence test" false \
  "$(GITHUB_REF=refs/heads/experimental pr_output presence "$train_base" push '' '[]')"
expect "a PR from a merge-train branch keeps its normal coverage" false \
  "$(GITHUB_REF=refs/heads/train/release/fixture pr_output presence "$train_base" pull_request experimental '[]')"
