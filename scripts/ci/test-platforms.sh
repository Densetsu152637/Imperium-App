#!/usr/bin/env bash
# Matrix outputs for detect and the gate. Linux lint can already be covered by the lint job.
set -euo pipefail
rust=(ubuntu-22.04)
clippy=()
if [ "$LINT_FIRST" != true ]; then clippy+=(ubuntu-22.04); fi
if [ "$WINDOWS" = true ]; then rust+=(windows-latest); clippy+=(windows-latest); fi
if [ "$MACOS" = true ]; then rust+=(macos-latest); clippy+=(macos-latest); fi

echo "lint_first=$LINT_FIRST"
rust_os=$(jq -cn --args '$ARGS.positional' "${rust[@]}")
echo "rust_os=$rust_os"
clippy_os=$(jq -cn --args '$ARGS.positional' "${clippy[@]}")
echo "clippy_os=$clippy_os"
if [ "$RUST" = true ] && [ "${#clippy[@]}" -gt 0 ]; then
  echo clippy=true
else
  echo clippy=false
fi
