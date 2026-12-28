#!/usr/bin/env bash
# Build and archive the CLI, the daemon and code mode's script worker (found beside the daemon):
# package-cli.sh <platform-id> <rust-targets>
# <rust-targets> is comma-separated; two macOS targets are merged into a universal binary.
set -euo pipefail

id="$1"
IFS=',' read -ra targets <<< "$2"
name="imperium-$id"
stage="dist/stage/$name"
mkdir -p "$stage"

# Everything released for Linux, the server image included, starts on the oldest supported glibc.
if [ -n "${CI:-}" ] && [[ "${targets[0]}" == *-linux-gnu ]]; then
  bash "$(dirname "$0")/check-glibc-baseline.sh"
fi

for t in "${targets[@]}"; do
  cargo build --release --locked -p imperium-cli -p imperium-core -p imperium-script-worker --target "$t"
done

ext=""
if [[ "${targets[0]}" == *windows* ]]; then ext=".exe"; fi
for bin in imperium imperium-core imperium-script; do
  if [ "${#targets[@]}" -gt 1 ]; then
    inputs=()
    for t in "${targets[@]}"; do inputs+=("target/$t/release/$bin"); done
    lipo -create -output "$stage/$bin" "${inputs[@]}"
  else
    cp "target/${targets[0]}/release/$bin$ext" "$stage/"
  fi
done
cp LICENSE README.md "$stage/"
# The bundled default workflow pack and pets are found beside the daemon.
cp -R policy pets "$stage/"

tar -czf "dist/$name.tar.gz" -C dist/stage "$name"
# `imperium update` takes only a signed archive; the key is the desktop updater's. A build without
# it (CI on a pull request) leaves the archive unsigned, and no update manifest names it.
if [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]; then
  (cd apps/desktop && npm run tauri -- signer sign "../../dist/$name.tar.gz")
fi
rm -rf dist/stage
