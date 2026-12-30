#!/usr/bin/env bash
# Rust checks, shared by local development and CI.
set -euo pipefail

# The whole check runs in a cap unit, so a runaway build or test is stopped instead of taking the
# machine down: half of RAM, at most 32 GiB (IMPERIUM_RUST_MEMORY_MB sets it in MiB, 0 turns it
# off). CI does not cap it unless it sets the variable: its runners are small, and a cap there
# is a failure of the build rather than of a runaway. Inside an agent's command unit the smaller
# cap of that unit binds, because a unit cannot exceed the one it runs in.
if [ -z "${IMPERIUM_LIMITED:-}" ]; then
  memory="${IMPERIUM_RUST_MEMORY_MB:-}"
  if [ -z "$memory" ] && [ -z "${CI:-}" ]; then
    memory="auto:50:32768"
  fi
  if [ -n "$memory" ] && [ "$memory" != 0 ]; then
    export IMPERIUM_LIMITED=1
    exec bash "$(dirname "$0")/limited.sh" "$memory" -- bash "$0" "$@"
  fi
fi

# Fails when what a test run wrote under the given paths differs from what is checked in, and prints
# the difference in full, new files included, so it can be committed from a CI log.
exports_match() {
  local message="$1" file untracked
  shift
  untracked="$(git ls-files --others --exclude-standard -- "$@")"
  if git diff --quiet -- "$@" && [ -z "$untracked" ]; then
    return 0
  fi
  echo "$message" >&2
  git status --short -- "$@" >&2
  git --no-pager diff -- "$@" >&2
  while IFS= read -r file; do
    [ -n "$file" ] || continue
    echo "--- new file: $file" >&2
    cat "$file" >&2
  done <<<"$untracked"
  return 1
}

# The tests of imperium-protocol only write the bindings, schemas and method names (they compare
# nothing), so the comparison is this: what a test run wrote against what is checked in. Every group
# is compared before the script fails, so one run shows all that is out of date.
verify_exports() {
  local stale=0
  # cargo test regenerates the protocol's TypeScript bindings; they must match what is checked in.
  exports_match "Generated protocol types are out of date. Run cargo test and commit what it writes:" \
    packages/protocol/src/generated || stale=1
  # The same for the tool schemas the protocol crate exports; the prompts next to them are
  # hand-written files, so this also catches stray or modified files there.
  exports_match "Exported tool schemas are out of date. Run cargo test and commit what it writes:" \
    crates/imperium-protocol/schemas || stale=1
  # Snapshots written by tests: the protocol's method names and the command-line help (the
  # latter only where the test runs, on Linux). A change to either shows up here, in review.
  exports_match "Snapshots are out of date. Run cargo test and commit what it writes:" \
    crates/imperium-protocol/snapshots crates/imperium-cli/snapshots || stale=1
  if [ "$stale" != 0 ]; then
    exit 1
  fi
}

# Prints the failed tests in the output of the test stages in file $1, each once, with its test
# program. cargo nextest names a test on its status line (`FAIL [ time] (n/m) program test`, or
# TIMEOUT, ABORT, a signal); libtest (`cargo test --no-fail-fast`) lists the names last, before its
# result line. Then the programs cargo counts as failed, for one that died before it could name a
# test. Says so when the output names neither, so an empty list does not read as "no test failed".
failed_tests() {
  echo
  echo "Failed tests:"
  # Cargo's and nextest's lines may be coloured (CARGO_TERM_COLOR).
  sed $'s/\x1b\\[[0-9;]*m//g; s/\r$//' "$1" | awk '
    function failed(test, program) {
      found = 1
      if (!seen[program, test]++) print "  " test "  (" program ")"
    }
    /^ *(TRY [0-9]+ )?(FAIL( \+ LEAK)?|LEAK-FAIL|LKFAIL|FL\+LK|XFAIL|TIMEOUT|TMT|ABORT( SIG[A-Z0-9]+)?|SIG[A-Z0-9]+( \+ LEAK)?) +\[[^]]*\] / {
      line = $0
      sub(/^[^]]*\] +/, "", line)
      sub(/^\([^)]*\) +/, "", line)
      space = index(line, " ")
      if (space) failed(substr(line, space + 1), substr(line, 1, space - 1))
      next
    }
    /^ *(Running|Doc-tests) / { sub(/^ */, ""); running = $0; next }
    /^failures:$/ { listing = 1; names = 0; next }
    listing && /^    [^ ]/ { name[names++] = $1; next }
    /^test result: / {
      if (/FAILED/) for (i = 0; i < names; i++) failed(name[i], running)
      listing = 0; names = 0
    }
    /^error: [0-9]+ targets? failed:$/ { print "Failed test programs:"; targets = 1; found = 1; next }
    targets && /^    / { sub(/^ */, "  "); print; next }
    { targets = 0 }
    END {
      if (!found) print "  none named in the output, although a stage failed: read the log for its error."
    }
  '
}

# Checks the formatting of every workspace member, one package at a time: `cargo fmt --all` names
# every target's file in a single rustfmt command, which is longer than Windows allows (32,767
# characters). All packages are checked before the script fails, so one run shows all there is to
# format; a list that cannot be read or is empty fails.
check_format() {
  local listed packages package unformatted=0
  listed="$(cargo tree --workspace --locked --depth 0 --prefix none --format '{p}')"
  packages="$(awk 'NF { print $1 }' <<<"$listed" | sort -u)"
  if [ -z "$packages" ]; then
    echo "cargo tree lists no workspace members; the formatting was not checked." >&2
    exit 1
  fi
  for package in $packages; do
    cargo fmt --package "$package" --check || unformatted=1
  done
  if [ "$unformatted" != 0 ]; then
    echo "Run cargo fmt on the packages above (cargo fmt --package <name>)." >&2
    exit 1
  fi
}

# `protocol` as the first argument regenerates and compares only imperium-protocol's exports (CI's
# `lint` job of a pull request into a release train). The generated types are removed first: ts-rs
# never deletes, so a type that no longer exists would otherwise leave its file unnoticed.
if [ "${1:-}" = protocol ]; then
  rm -rf packages/protocol/src/generated
  cargo test --locked -p imperium-protocol
  verify_exports
  exit 0
fi

# `snapshots` as the first argument writes and compares every checked-in export (CI's `snapshots`
# job, which reports beside the tests): the protocol's, and the command-line help on Linux.
if [ "${1:-}" = snapshots ]; then
  rm -rf packages/protocol/src/generated
  cargo test --locked -p imperium-protocol
  cargo test --locked -p imperium-cli --bins help_snapshot
  verify_exports
  exit 0
fi

# `lint` as the first argument runs only the formatting and clippy checks (CI's fast-fail `lint` job
# of a pull request, and its `clippy` job); the full run below repeats them before the tests.
if [ "${1:-}" = lint ]; then
  check_format
  cargo clippy --workspace --all-targets --locked --keep-going -- -D warnings
  exit 0
fi
if ! cargo nextest --version >/dev/null 2>&1; then
  echo "The tests run under cargo-nextest: cargo install --locked cargo-nextest@0.9.152" >&2
  exit 1
fi
# CI splits the tests into shards that run side by side: IMPERIUM_TEST_SHARD=<k>/<n>. What must not
# run twice (the exports, the doc tests, the programs with their own main, the checks) is shard 1's.
shard="${IMPERIUM_TEST_SHARD:-}"
first=1
partition=()
if [ -n "$shard" ]; then
  if ! [[ "$shard" =~ ^[1-9]/[1-9]$ ]]; then
    echo "IMPERIUM_TEST_SHARD must be <shard>/<shards>, not '$shard'." >&2
    exit 1
  fi
  [ "${shard%/*}" = 1 ] || first=0
  partition=(--partition "hash:$shard")
fi
# CI's test jobs set IMPERIUM_SKIP_LINT: its `lint` and `clippy` jobs run these two checks.
if [ -z "${IMPERIUM_SKIP_LINT:-}" ]; then
  check_format
fi

if [ "$first" = 1 ]; then
  # The test-only `test-host` feature of imperium-github (any API host) must not reach a shipped build.
  for package in imperium-core imperium-cli imperium-desktop; do
    # Captured first, so a failing `cargo tree` stops the script instead of reading as "not found".
    tree="$(cargo tree --locked -p "$package" --edges normal,features)"
    if grep -F 'imperium-github feature "test-host"' <<<"$tree"; then
      echo "$package enables imperium-github's test-host feature in a normal build." >&2
      exit 1
    fi
    # Nor may code mode's test hooks (forcing a confinement stage to fail), nor the confinement
    # probe's (imperium-tools' test-support, which pulls in the landlock crate).
    if grep -E 'imperium-(script(-worker)?|tools|ipc) feature "test-support"' <<<"$tree"; then
      echo "$package enables a test-support feature in a normal build." >&2
      exit 1
    fi
    # Nor the browser proxy's test switch that opens loopback on every port.
    if grep -F 'imperium-web feature "test-support"' <<<"$tree"; then
      echo "$package enables imperium-web's test-support feature in a normal build." >&2
      exit 1
    fi
    # Nor the daemon's own test hooks, one of which lets an evaluation client act as the user.
    if grep -F 'imperium-core feature "testing"' <<<"$tree"; then
      echo "$package enables imperium-core's testing feature in a normal build." >&2
      exit 1
    fi
    # Nor the machine pool, which is not in a release yet: neither through a dependency, nor as the
    # package's own feature, which the tree does not list.
    own="$(cargo tree --locked -p "$package" --edges normal --depth 0 --format '{p} [{f}]')"
    if grep -F 'imperium-protocol feature "pool"' <<<"$tree" ||
      grep -E '\[(.*,)?pool(,.*)?\]' <<<"$own"; then
      echo "$package enables the pool feature in a normal build." >&2
      exit 1
    fi
  done
  # The tree does not list the features of the package it is asked about, so the daemon's own are
  # read here (`default = ["testing"]` would pass above).
  features="$(cargo tree --locked -p imperium-core --edges normal --depth 0 --format '{p} [{f}]')"
  if grep -E '\[(.*,)?testing(,.*)?\]' <<<"$features"; then
    echo "imperium-core enables its own testing feature in a normal build." >&2
    exit 1
  fi
  # Positive controls: with dev edges the features are listed, so the greps above match the real
  # format.
  tree="$(cargo tree --locked -p imperium-github --edges all,features)"
  grep -qF 'imperium-github feature "test-host"' <<<"$tree" || {
    echo "cargo tree no longer lists imperium-github's test-host feature; fix the leak check." >&2
    exit 1
  }
  tree="$(cargo tree --locked -p imperium-core --edges all,features)"
  grep -qF 'imperium-web feature "test-support"' <<<"$tree" || {
    echo "cargo tree no longer lists imperium-web's test-support feature; fix the leak check." >&2
    exit 1
  }
  grep -qF 'imperium-core feature "testing"' <<<"$tree" || {
    echo "cargo tree no longer lists imperium-core's testing feature; fix the leak check." >&2
    exit 1
  }
  grep -qF 'imperium-protocol feature "pool"' <<<"$tree" || {
    echo "cargo tree no longer lists imperium-protocol's pool feature; fix the leak check." >&2
    exit 1
  }
  # The pool without its inner features (pool-relay, handover) still compiles. The tests and clippy
  # turn them on through the crate's own dev-dependency, so only this line builds it that way.
  cargo check --locked -p imperium-core --features pool
fi
if [ -z "${IMPERIUM_SKIP_LINT:-}" ]; then
  cargo clippy --workspace --all-targets --locked --keep-going -- -D warnings
fi

# Every test program runs, also after one failed, so a single run shows all there is to repair.
log="$(mktemp)"
trap 'rm -f "$log"' EXIT
tested=0
run() {
  "$@" 2>&1 | tee -a "$log" || tested=$?
}

# Not under nextest: imperium-protocol's tests write the exports, several types to a file, which
# only works within one process; these three programs have their own `main` (`harness = false`),
# which cannot be listed. check-test-inventory.py holds the same names.
filter='not (package(imperium-protocol) | binary_id(imperium-core::terminal) | binary_id(imperium-local::held_exec) | binary_id(imperium-local::unit_ledger))'
source scripts/ci/test-workspace.sh
# Match check-test-inventory.py. Shared protocol exports and access-control tests still run.
if [ "${IMPERIUM_PHONE_TESTS:-}" != true ]; then
  filter="$filter and not test(/^phone(_pair)?::/)"
fi
if [ "$first" = 1 ]; then
  run cargo test --locked --no-fail-fast -p imperium-protocol
fi
run cargo nextest run "${workspace[@]}" --locked --no-fail-fast -E "$filter" ${partition[@]+"${partition[@]}"}
if [ "$first" = 1 ]; then
  run cargo test "${workspace[@]}" --locked --no-fail-fast --test terminal --test held_exec --test unit_ledger
  run cargo test "${workspace[@]}" --locked --no-fail-fast --doc
  if [ -n "$shard" ]; then
    run "$(command -v python3 || command -v python)" scripts/ci/check-test-inventory.py "${shard#*/}"
  fi
fi

# Report only durations from this shard's existing log. An unavailable summary must
# never hide the original test result.
if [ -n "$shard" ] && [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  awk -f scripts/ci/rust-timings.awk "$log" >>"$GITHUB_STEP_SUMMARY" ||
    echo "Could not summarize Rust timings." >&2
fi

if [ "$tested" != 0 ]; then
  failed_tests "$log"
  # What the tests wrote is compared as well; the run fails either way.
  (verify_exports) || true
  exit "$tested"
fi

verify_exports
