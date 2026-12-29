#!/usr/bin/env bash
# The job condition is evaluated before its matrix. No extra clippy runner is needed on
# Linux-only changes if lint already covers Linux.
set -euo pipefail
matrix="$(dirname "$0")/test-platforms.sh"
expect() {
  local actual
  actual="$(LINT_FIRST="$1" WINDOWS="$2" MACOS="$3" RUST=true bash "$matrix")"
  grep -Fxq "lint_first=$1" <<< "$actual"
  grep -Fxq "rust_os=$4" <<< "$actual"
  grep -Fxq "clippy_os=$5" <<< "$actual"
  grep -Fxq "clippy=$6" <<< "$actual"
}
linux='["ubuntu-22.04"]'
both='["ubuntu-22.04","windows-latest"]'
all='["ubuntu-22.04","windows-latest","macos-latest"]'
expect true false false "$linux" '[]' false
expect true true false "$both" '["windows-latest"]' true
expect false true false "$both" "$both" true
expect false false false "$linux" "$linux" true
expect true false true '["ubuntu-22.04","macos-latest"]' '["macos-latest"]' true
expect false true true "$all" "$all" true
