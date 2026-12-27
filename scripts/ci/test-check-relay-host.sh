#!/usr/bin/env bash
# check-relay-host.sh allows the one definition and fails on a planted host elsewhere.
set -euo pipefail
check="$(cd "$(dirname "$0")" && pwd)/check-relay-host.sh"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
git init -q "$dir"
mkdir -p "$dir/crates/imperium-config/src" "$dir/docs"
host='relay.imperium-cloud.example'
echo "pub const DEFAULT_RELAY_HOST: &str = \"$host\";" >"$dir/crates/imperium-config/src/relay_endpoint.rs"
git -C "$dir" add -A
bash "$check" "$dir"
echo "Use $host." >"$dir/docs/planted.md"
git -C "$dir" add -A
if bash "$check" "$dir" 2>/dev/null; then
  echo "a planted relay host passed" >&2
  exit 1
fi
echo 'const DEFAULT_RELAY_HOST: &str = "other.example";' >"$dir/docs/planted.md"
git -C "$dir" add -A
if bash "$check" "$dir" 2>/dev/null; then
  echo "a second definition passed" >&2
  exit 1
fi
