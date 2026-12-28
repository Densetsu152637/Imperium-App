#!/usr/bin/env bash
# Tests the pre-push hook and its installer on a scratch repository with a real cargo (it formats,
# builds nothing). `git hook run` finds the hook through core.hooksPath as Git does before it sends
# anything: unformatted commits are refused from the checkout, from a linked worktree and from a
# branch cut before the hook; a formatted one and a deletion pass. Needs cargo and rustfmt.
set -euo pipefail

source="$(cd "$(dirname "$0")/../.." && pwd)"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT

git init -q "$dir/repo"
cd "$dir/repo"
git config user.email ci@example.invalid
git config user.name ci
git config core.autocrlf false
mkdir -p a/src
printf '[workspace]\nmembers = ["a"]\nresolver = "2"\n' > Cargo.toml
printf '[package]\nname = "a"\nversion = "0.0.0"\nedition = "2021"\n' > a/Cargo.toml
printf 'pub fn a() {}\n' > a/src/lib.rs
cargo generate-lockfile --quiet --offline
git add -A
git commit -qm base
git branch old
mkdir -p .githooks scripts
cp "$source/.githooks/pre-push" .githooks/
cp "$source/scripts/install-hooks.sh" scripts/
git add -A
git commit -qm hooks
bash scripts/install-hooks.sh > /dev/null

expect() { # expect <what> <pass|fail> <checkout> [<sha>]
  local what="$1" want="$2" where="$3" got=pass
  local sha="${4:-$(git -C "$where" rev-parse HEAD)}"
  printf 'refs/heads/x %s refs/heads/x %040d\n' "$sha" 0 > "$dir/refs"
  git -C "$where" hook run --to-stdin="$dir/refs" pre-push -- origin url > "$dir/hook.log" 2>&1 || got=fail
  if [ "$got" != "$want" ]; then
    echo "FAILED: $what: expected $want, got $got" >&2
    cat "$dir/hook.log" >&2
    exit 1
  fi
  echo "ok: $what"
}

expect "a formatted commit" pass .
printf 'pub fn a(  ) {}\n' > a/src/lib.rs
git commit -qam unformatted
expect "an unformatted commit" fail .
printf 'pub fn a() {}\n' > a/src/lib.rs
expect "an unformatted commit under a formatted working tree" fail .
git checkout -q a/src/lib.rs
git worktree add -q "$dir/linked" -b linked
expect "an unformatted commit from a linked worktree" fail "$dir/linked"
git worktree add -q "$dir/old" old
[ ! -e "$dir/old/.githooks" ]
expect "a formatted branch cut before the hook" pass "$dir/old"
printf 'pub fn a(  ) {}\n' > "$dir/old/a/src/lib.rs"
git -C "$dir/old" commit -qam unformatted
expect "an unformatted branch cut before the hook" fail "$dir/old"
expect "deleting a branch" pass . "$(printf '%040d' 0)"
