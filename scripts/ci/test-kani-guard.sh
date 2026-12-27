#!/usr/bin/env bash
# Tests kani-guard.sh in a scratch repository, and that .doctrine/protected-paths names files of
# this repository.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
guard="$root/scripts/ci/kani-guard.sh"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
failures=0

git -C "$scratch" init -q
git -C "$scratch" config user.name test
git -C "$scratch" config user.email test@example.invalid
git -C "$scratch" config core.autocrlf false

commit() {
  git -C "$scratch" add -A
  git -C "$scratch" commit -q --allow-empty -m case
}

proofs="$(cat <<'RUST'
#[cfg(kani)]
mod proofs {
    #[kani::proof]
    #[kani::unwind(8)]
    #[kani::stub(memchr, first_byte)]
    fn first() {
        let at: usize = kani::any();
        kani::assume(
            at < 4
                && at != 2,
        );
    }

    #[kani::proof]
    fn second() {}
}
RUST
)"
printf '%s\n' "$proofs" >"$scratch/proofs.rs"
commit
base="$(git -C "$scratch" rev-parse HEAD)"

# Name | expected exit code | KANI_REVIEW | sed script applied to the base's proofs.rs
check() {
  git -C "$scratch" reset -q --hard "$base"
  sed -i.bak "$4" "$scratch/proofs.rs"
  rm "$scratch/proofs.rs.bak"
  commit
  local got=0
  (cd "$scratch" && KANI_REVIEW="$3" bash "$guard" "$base") >"$scratch.log" 2>&1 || got=$?
  if [ "$got" -ne "$2" ]; then
    echo "FAIL $1: exit $got, expected $2"
    cat "$scratch.log"
    failures=$((failures + 1))
  fi
  rm -f "$scratch.log"
}

check 'no change' 0 false 's/$//'
check 'a comment only' 0 false 's|at < 4|at < 4 // below four|'
check 'layout only' 0 false 's|#\[kani::unwind(8)\]|#[kani::unwind( 8 )]|'
check 'unwind changed' 1 false 's|unwind(8)|unwind(3)|'
check 'assume changed' 1 false 's|at < 4|at < 2|'
check 'later line of a multi-line assume' 1 false 's|at != 2|at != 3|'
check 'stub changed' 1 false 's|first_byte)|no_byte)|'
check 'unwind removed' 1 false '/kani::unwind/d'
check 'stub removed' 1 false '/kani::stub/d'
check 'assume removed' 1 false '/kani::assume(/,/);/d'
check 'assume added' 1 false 's|fn second() {}|fn second() { kani::assume(false); }|'
check 'bound moved to another harness' 1 false '/kani::unwind/d;s|fn second|#[kani::unwind(8)] fn second|'
check 'kani imported by name' 1 false 's|mod proofs {|mod proofs { use kani::assume;|'
check 'labelled' 0 true 's|unwind(8)|unwind(3)|'

# The same proofs in another file are no change.
git -C "$scratch" reset -q --hard "$base"
git -C "$scratch" mv proofs.rs moved.rs
commit
(cd "$scratch" && bash "$guard" "$base") >/dev/null || { echo 'FAIL moved file'; failures=$((failures + 1)); }

# A base that cannot be read fails.
if (cd "$scratch" && bash "$guard" no-such-commit) >/dev/null 2>&1; then
  echo 'FAIL unknown base accepted'
  failures=$((failures + 1))
fi

# A protected path that matches nothing guards nothing, as after a file is moved.
while IFS= read -r glob; do
  if [ -z "$(git -C "$root" ls-files -- ":(glob)$glob")" ]; then
    echo "FAIL protected path matches no file: $glob"
    failures=$((failures + 1))
  fi
done <"$root/.doctrine/protected-paths"

if [ "$failures" -gt 0 ]; then
  echo "$failures test(s) failed" >&2
  exit 1
fi
echo 'kani-guard tests passed'
