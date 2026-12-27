#!/usr/bin/env bash
# Write `imperium update`'s feed (dist/cli.json, or <output>) from the signed CLI archives in
# dist/: cli-manifest.sh <version> <tag> [output]. Writes nothing when none is signed.
set -euo pipefail

version="$1" tag="$2" output="${3:-dist/cli.json}"
base="https://github.com/${GITHUB_REPOSITORY:?}/releases/download/$tag"

entries='{}'
for sig in dist/imperium-*.tar.gz.sig; do
  [ -e "$sig" ] || continue
  file="$(basename "${sig%.sig}")"
  # The desktop updater's macOS bundle is not a CLI archive.
  case "$file" in *.app.tar.gz) continue ;; esac
  key="${file#imperium-}"
  key="${key%.tar.gz}"
  entries="$(jq --arg key "$key" --arg url "$base/$file" --rawfile signature "$sig" \
    '.[$key] = {url: $url, signature: ($signature | rtrimstr("\n"))}' <<< "$entries")"
done

if [ "$entries" = '{}' ]; then
  echo "::warning::No signed CLI archives; the release has no CLI update manifest."
  exit 0
fi

jq -n -S --arg version "$version" --argjson platforms "$entries" \
  '{version: $version, platforms: $platforms}' > "$output"
jq -r '.platforms | keys | join(", ") | "CLI update manifest for " + .' "$output"
