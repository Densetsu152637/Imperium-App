#!/usr/bin/env bash
# Tests build-matrix.sh's bundle selection: the full release set, one OS, the Apple silicon macOS
# build and the x64-only set the bundle check of a pull request into experimental builds. Needs jq.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/build-matrix.sh"

ids() { # ids <os> <macos-target> <arch>: the bundle ids, sorted, comma separated
  local out
  out="$(mktemp)"
  GITHUB_OUTPUT="$out" bash "$script" "$@"
  sed -n 's/^matrix=//p' "$out" | jq -r '[.include[].id] | sort | join(",")'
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

expect "the full set" "linux-arm64,linux-x64,macos-universal,windows-arm64,windows-x64" "$(ids all universal all)"
expect "the defaults are the full set" "linux-arm64,linux-x64,macos-universal,windows-arm64,windows-x64" "$(ids)"
expect "Linux and Windows, x64 only (bundle check, pull request into experimental)" "linux-x64,windows-x64" "$(ids linux,windows universal x64)"
expect "Linux and Windows, both architectures (the experimental push)" "linux-arm64,linux-x64,windows-arm64,windows-x64" "$(ids linux,windows arm64 all)"
expect "x64 of every OS leaves macOS out (no x64 macOS bundle)" "linux-x64,windows-x64" "$(ids all arm64 x64)"
expect "Apple silicon only" "macos-arm64" "$(ids macos arm64 all)"
if bash "$script" all universal sparc > /dev/null 2>&1; then
  echo "FAILED: an unknown architecture was accepted" >&2
  exit 1
fi
echo "ok: an unknown architecture is refused"
if GITHUB_OUTPUT=/dev/null bash "$script" macos universal x64 > /dev/null 2>&1; then
  echo "FAILED: x64 of macOS alone selected nothing but succeeded" >&2
  exit 1
fi
echo "ok: an empty selection is refused"

# Run the package smoke-test regression alongside the bundle matrix checks in hosted CI.
bash "$(dirname "$script")/test-fedora-installer-retry.sh"
