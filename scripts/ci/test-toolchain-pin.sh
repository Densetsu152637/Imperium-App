#!/usr/bin/env bash
# Every workflow installs the exact Rust release rust-toolchain.toml pins (or nightly, for cargo
# fuzz): another version would add a second toolchain to the job and miss the cache. Also holds the
# cache warm workflow to the shared keys ci.yml restores. Run by ci.yml's detect job, and locally.
set -euo pipefail

cd "$(dirname "$0")/../.."
pinned="$(sed -n 's/^channel = "\(.*\)"\r*$/\1/p' rust-toolchain.toml)"
if ! [[ "$pinned" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "rust-toolchain.toml does not pin an exact release: '$pinned'" >&2
  exit 1
fi
failed=0
while IFS= read -r line; do
  value="${line##*toolchain: }"
  value="${value%$'\r'}"
  case "$value" in
    "$pinned" | nightly) ;;
    *)
      echo "$line: expected $pinned (rust-toolchain.toml)" >&2
      failed=1
      ;;
  esac
done < <(grep -nE '^\s+(RUSTUP_TOOLCHAIN|toolchain): ' .github/workflows/*.yml | sed 's/RUSTUP_TOOLCHAIN:/toolchain:/')
# shellcheck disable=SC2016 # the expression is matched as written
for key in 'shared-key: lint' 'shared-key: rust-${{ matrix.os }}' 'shared-key: limits-${{ matrix.os }}'; do
  for workflow in ci.yml cache-warm.yml; do
    grep -qF "$key" ".github/workflows/$workflow" || {
      echo "$workflow lacks '$key', so the warmed cache is not the one CI restores." >&2
      failed=1
    }
  done
done
[ "$failed" = 0 ] && echo "Toolchain pin and cache keys agree."
exit "$failed"
