#!/usr/bin/env bash
# Tests check-cloud-hosts.py on a hand-made tree: the owning files and tests may name the host,
# anything else fails. No network.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/check-cloud-hosts.py"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
url='https://api.imperium-cloud.invalid/v1'
mkdir -p "$dir/crates/imperium-api/src" "$dir/crates/imperium-core/src/cloud" "$dir/crates/x/src" "$dir/crates/x/tests"
echo "const A: &str = \"$url\";" > "$dir/crates/imperium-api/src/cloud_host.rs"
echo "const B: &str = \"$url\";" > "$dir/crates/imperium-core/src/cloud/mod.rs"
echo "const C: &str = \"$url\";" > "$dir/crates/x/tests/t.rs"
printf '#[cfg(test)]\nmod tests { const D: &str = "%s"; }\n' "$url" > "$dir/crates/x/src/lib.rs"
python3 "$script" "$dir"

echo "const E: &str = \"$url\";" > "$dir/crates/x/src/other.rs"
if output="$(python3 "$script" "$dir" 2>&1)"; then
  echo "a host outside the owning files passed" >&2
  exit 1
fi
grep -q 'crates/x/src/other.rs:1' <<< "$output"
echo "check-cloud-hosts: ok"
