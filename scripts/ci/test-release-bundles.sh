#!/usr/bin/env bash
# Tests release-bundles.sh on job lists, and that release.yml publishes through it.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT

jobs() { # jobs <bundle id to change, or none> <its conclusion, or missing>
  local id result
  for id in linux-x64 linux-arm64 windows-x64 windows-arm64 macos-universal; do
    result=success
    if [ "$id" = "$1" ]; then result="$2"; fi
    [ "$result" = missing ] || printf 'build / bundle (%s)\tcompleted\t%s\n' "$id" "$result"
  done
}

expect() { # expect <what> <fail|all|no-macos> <changed id> <conclusion> [macos proven]
  local what="$1" want="$2" got
  jobs "$3" "$4" > "$dir/jobs"
  : > "$dir/out"
  if JOBS_FILE="$dir/jobs" GITHUB_OUTPUT="$dir/out" MACOS_PROVEN="${5:-true}" \
    bash "$here/release-bundles.sh" > /dev/null 2>&1; then
    if grep -qxF 'pattern=imperium-*' "$dir/out"; then got=all; else
      got=no-macos
      grep -qxF 'pattern=imperium-*-{linux,windows}-*' "$dir/out"
      grep -q '^note=.*no macOS download' "$dir/out"
    fi
  else got=fail; fi
  if [ "$got" != "$want" ]; then
    echo "FAILED: $what: got $got, expected $want" >&2
    exit 1
  fi
  echo "ok: $what"
}

expect "every bundle" all none success
for result in abandoned failure skipped cancelled missing; do
  expect "macOS $result: published without it" no-macos macos-universal "$result"
  for id in linux-x64 linux-arm64 windows-x64 windows-arm64; do
    expect "$id $result: nothing" fail "$id" "$result"
  done
done
expect "CI did not pass on macOS" no-macos none success false

release="$here/../../.github/workflows/release.yml"
for line in 'run: bash scripts/ci/release-bundles.sh' 'pattern: ${{ steps.bundles.outputs.pattern }}' \
  "if: \${{ !cancelled() && needs.prepare.result == 'success' }}"; do
  grep -qF "$line" "$release" || {
    echo "FAILED: release.yml lacks: $line" >&2
    exit 1
  }
done
echo "ok: release.yml publishes through release-bundles.sh"
