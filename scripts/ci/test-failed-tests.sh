#!/usr/bin/env bash
# Tests check-rust.sh's failed_tests: the list it prints at the end of a red test run. The sample
# logs follow the lines of cargo-nextest 0.9.152 and of libtest.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
eval "$(sed -n '/^failed_tests() {$/,/^}$/p' "$root/scripts/check-rust.sh")"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failures=0

check() {
  local name="$1" expected="$2" actual
  actual="$(failed_tests "$work/log")"
  if [ "$actual" != "$expected" ]; then
    echo "FAIL: $name" >&2
    diff <(printf '%s\n' "$expected") <(printf '%s\n' "$actual") >&2 || true
    failures=1
  fi
}

# nextest names a failure when it happens and again in its summary; what a test printed is
# indented and is not a status line. The colour codes are what CARGO_TERM_COLOR=always writes.
{
  printf '    Starting 6 tests across 3 binaries\n'
  printf '        PASS [   0.010s] (1/6) imperium-core::it preview::passes\n'
  printf '        SLOW [>120.000s] (─────) imperium-core::it preview::slow\n'
  printf '\033[31;1m        FAIL\033[0m [   0.013s] (2/6) \033[35;1mimperium-core::it\033[0m preview::fails\n'
  printf '  stdout ───\n'
  printf '    running 1 test\n'
  printf '    failures:\n'
  printf '        preview::fails\n'
  printf '     TIMEOUT [ 240.000s] (3/6) imperium-engine::it web::hangs\r\n'
  printf '     SIGSEGV [   0.200s] (4/6) imperium-pty spawn::dies\n'
  printf '       ABORT [   0.100s] (  5/6) imperium-limits::limits aborts\n'
  printf '   LEAK-FAIL [   0.100s] (6/6) imperium-web preview::tests::leaks\n'
  printf '        FAIL [   0.013s] (─────) imperium-core::it preview::fails\n'
  printf '     Summary [ 240.500s] 6 tests run: 1 passed, 5 failed, 0 skipped\n'
  printf '        FAIL [   0.013s] (2/6) imperium-core::it preview::fails\n'
  printf 'error: test run failed\n'
  printf '     Running tests/terminal.rs (target/debug/deps/terminal-1)\n'
  printf 'test result: ok. 3 passed; 0 failed\n'
} >"$work/log"
check "nextest statuses" "
Failed tests:
  preview::fails  (imperium-core::it)
  web::hangs  (imperium-engine::it)
  spawn::dies  (imperium-pty)
  aborts  (imperium-limits::limits)
  preview::tests::leaks  (imperium-web)"

cat >"$work/log" <<'LOG'
     Running unittests src/lib.rs (target/debug/deps/imperium_protocol-1)

failures:

---- methods::names stdout ----
thread panicked

failures:
    methods::names

test result: FAILED. 4 passed; 1 failed; 0 ignored
error: 1 target failed:
    `-p imperium-protocol --lib`
LOG
check "libtest list" "
Failed tests:
  methods::names  (Running unittests src/lib.rs (target/debug/deps/imperium_protocol-1))
Failed test programs:
  \`-p imperium-protocol --lib\`"

printf 'error[E0425]: cannot find value `x` in this scope\nerror: could not compile `imperium-core`\n' >"$work/log"
check "nothing named" "
Failed tests:
  none named in the output, although a stage failed: read the log for its error."

# The job summary receives durations only, even when output is coloured or malformed.
{
  printf '\033[32m    Finished\033[0m `test` profile [unoptimized] target(s) in 8m 09s\r\n'
  printf '    Finished `test` profile [unoptimized] target(s) in 0.14s\n'
  printf '    Finished `test` profile [unoptimized] target(s) in 1s unwanted\n'
  printf '     Summary [ 344.473s] 4417 tests run: 4417 passed\n'
  printf '     Summary [unwanted] 1 test run\n'
} >"$work/log"
timings="$(awk -f "$root/scripts/ci/rust-timings.awk" "$work/log")"
if [ "$timings" != "- Cargo test build 1 took 8m 09s
- Cargo test build 2 took 0.14s
- Nextest execution took 344.473s" ]; then
  echo "FAIL: Rust timing summary" >&2
  failures=1
fi

if [ "$failures" != 0 ]; then
  exit 1
fi
echo "failed_tests: ok"
