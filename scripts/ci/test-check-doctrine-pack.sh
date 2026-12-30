#!/usr/bin/env bash
# Tests for check-doctrine-pack.sh, on a small Doctrine repository made here.
#
#   scripts/ci/test-check-doctrine-pack.sh
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
src=$tmp/doctrine
app=$tmp/app
pack=$app/policy/imperium-doctrine
failures=0

commit_all() {
  git -C "$1" add --all
  git -C "$1" -c user.name=test -c user.email=test@example.invalid -c commit.gpgsign=false \
    commit -q --allow-empty -m "$2"
}

# Pins the app to the fixture's head and commits it, so each case starts from a clean checkout.
repin() {
  commit_all "$src" fixture
  bash "$app/scripts/pin-doctrine.sh" "$src" HEAD > /dev/null
  commit_all "$app" pin
}

reset_app() {
  git -C "$app" reset -q --hard
  git -C "$app" clean -q -f -d -x
}

# expect <exit status> <text in the output> <description>
expect() {
  local status=0 output
  output=$(bash "$here/check-doctrine-pack.sh" "$src" "$app" 2>&1) || status=$?
  if [ "$status" -eq "$1" ] && grep -qF -- "$2" <<< "$output"; then
    echo "ok: $3"
  else
    echo "FAIL: $3 (exit $status, expected $1 with '$2')" >&2
    echo "$output" >&2
    failures=$((failures + 1))
  fi
  reset_app
}

git init -q "$src"
git -C "$src" config core.autocrlf false
mkdir -p "$src/scripts" "$src/tests" "$src/.github" "$src/changelog.d"
echo 'workflow = true' > "$src/imperium-workflow.toml"
echo 'agents' > "$src/AGENTS.md"
echo 'tool' > "$src/scripts/tool.mjs"
echo 'dist/' > "$src/.gitignore"
echo 'left out' > "$src/tests/case.txt"
echo 'left out' > "$src/.github/ci.yml"
echo 'left out' > "$src/CHANGELOG-0.1.md"
echo 'left out' > "$src/changelog.d/feature.md"

git init -q "$app"
git -C "$app" config core.autocrlf false
mkdir -p "$app/scripts" "$app/policy"
cp "$here/../pin-doctrine.sh" "$app/scripts/"
cp "$here/../../.gitattributes" "$app/"
repin

expect 0 'is the snapshot of' "a fresh pin passes"

mkdir "$pack/changelog.d"
echo 'left out' > "$pack/changelog.d/feature.md"
expect 1 'added: policy/imperium-doctrine/changelog.d/feature.md' "an upstream release fragment fails"

echo 'edited' >> "$pack/AGENTS.md"
commit_all "$app" edit
expect 1 'differs: policy/imperium-doctrine/AGENTS.md' "a committed edit fails"
git -C "$app" reset -q --hard HEAD~1

echo 'edited' >> "$pack/AGENTS.md"
expect 1 'differs: policy/imperium-doctrine/AGENTS.md' "an edit on disk fails"

git -C "$app" rm -q policy/imperium-doctrine/scripts/tool.mjs
expect 1 'missing: policy/imperium-doctrine/scripts/tool.mjs' "a removed file fails"

echo 'extra' > "$pack/extra.md"
git -C "$app" add policy/imperium-doctrine/extra.md
expect 1 'added: policy/imperium-doctrine/extra.md' "an added file fails"

echo 'extra' > "$pack/untracked.md"
expect 1 'added: policy/imperium-doctrine/untracked.md' "an untracked file fails"

mkdir "$pack/dist"
echo 'extra' > "$pack/dist/ignored.txt"
expect 1 'added: policy/imperium-doctrine/dist/ignored.txt' "an ignored file fails"

mkdir "$pack/tests"
echo 'left out' > "$pack/tests/case.txt"
expect 1 'added: policy/imperium-doctrine/tests/case.txt' "a file the pin leaves out fails"

git -C "$app" update-index --chmod=+x policy/imperium-doctrine/AGENTS.md
expect 1 'differs: policy/imperium-doctrine/AGENTS.md' "a changed mode fails"

echo 'not a commit' > "$pack/PINNED"
expect 1 'does not start with a commit id' "a PINNED without a commit fails"

echo '0000000000000000000000000000000000000000' > "$pack/PINNED"
expect 1 'does not hold the pinned commit' "an unknown commit fails"

sum=$(sha256sum < "$src/scripts/tool.mjs")
sum=${sum%% *}
zero=0000000000000000000000000000000000000000000000000000000000000000

printf '%s  scripts/tool.mjs\n' "$sum" > "$src/tools.lock"
repin
expect 0 'is the snapshot of' "a matching tools lock passes"

printf '%s  scripts/tool.mjs\n' "$zero" > "$src/tools.lock"
repin
expect 1 'SHA-256 does not match: scripts/tool.mjs' "a wrong sum fails"

printf '%s  scripts/absent.mjs\n' "$sum" > "$src/tools.lock"
repin
expect 1 'lists a file that is not there' "a listed file that is absent fails"

printf '%s  ../imperium-doctrine/scripts/tool.mjs\n' "$sum" > "$src/tools.lock"
repin
expect 1 'lists a path outside its folder' "a path with .. fails"

echo '{"files": []}' > "$src/tools.lock"
repin
expect 1 'has a line that is not' "a lock in another form fails"

echo '# nothing' > "$src/tools.lock"
repin
expect 1 'lists no file' "a lock that lists nothing fails"

[ "$failures" -eq 0 ] || {
  echo "$failures failed" >&2
  exit 1
}

# Verify the actual runtime shipped by the App, independently of the synthetic snapshot above.
(
  cd "$here/../.."
  export CLAUDE_PLUGIN_DATA="$tmp/agent-data"
  plan="$tmp/working folder/docs/plans/sample"
  tool=policy/imperium-doctrine/scripts/plan.mjs
  node "$tool" init --plan "$plan" --title "Sample plan"
  node "$tool" add UI-1 --plan "$plan" --title "List models" --group picker --size minor-set --accept "Show the chosen model"
  node "$tool" status --plan "$plan" > "$tmp/status.txt"
  grep -Fq picker "$tmp/status.txt"
  node "$tool" check --plan "$plan"
  node --input-type=module <<'NODE'
import assert from 'node:assert/strict';
import { requestsOf } from './policy/imperium-doctrine/scripts/ledger/queue/replies.mjs';

const [request] = requestsOf(`A few improvements:

local models modal:
show the model size
the download reports: Installing local search failed
unpacking search.tar.gz: failed to unpack templates

settings modal:
show the light blue palette
move push to talk to Keyboard`);
assert.deepEqual(request.parts, [
  'local models modal: show the model size',
  'local models modal: the download reports: Installing local search failed unpacking search.tar.gz: failed to unpack templates',
  'settings modal: show the light blue palette',
  'settings modal: move push to talk to Keyboard',
]);
NODE
)
echo "ok: bundled plan status, check and grouped request intake"
echo "all passed"
