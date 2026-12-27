#!/usr/bin/env bash
# The hosted relay's host is defined in one source file. Fails when it, or another default relay
# host, appears anywhere else in the repository given as $1.
set -euo pipefail
cd "${1:-.}"
allowed='crates/imperium-config/src/relay_endpoint.rs'
pattern='relay\.imperium[a-z0-9-]*\.[a-z]+|DEFAULT_RELAY_HOST[^=;()]*=[[:space:]]*"'
status=0
found=$(git grep -nIiE "$pattern" -- . ":(exclude)$allowed" ':(exclude)scripts/ci/*check-relay-host.sh') || status=$?
case "$status" in
0)
  echo "A default relay host outside $allowed:" >&2
  echo "$found" >&2
  exit 1
  ;;
1) ;;
*) exit "$status" ;;
esac
