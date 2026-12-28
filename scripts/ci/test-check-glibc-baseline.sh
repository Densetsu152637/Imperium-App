#!/usr/bin/env bash
# Tests check-glibc-baseline.sh: the baseline and older pass; newer and unreadable versions fail.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/check-glibc-baseline.sh"

expect() { # expect <pass|fail> <version>
  local got=fail
  if bash "$script" "$2" > /dev/null 2>&1; then got=pass; fi
  if [ "$got" != "$1" ]; then
    echo "FAILED: glibc '$2': got $got, expected $1" >&2
    exit 1
  fi
  echo "ok: glibc '$2': $got"
}

expect pass 2.35
expect pass 2.31
expect pass 2.4
expect fail 2.36
expect fail 2.43
expect fail 3.0
expect fail ''
expect fail unknown
