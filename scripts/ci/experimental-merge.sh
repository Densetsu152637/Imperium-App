#!/usr/bin/env bash
# Build an experimental release's shared files from its per-OS parts:
#   experimental-merge.sh <dir> <sha> [assets]
# <dir> holds the parts each OS uploaded when it published: feed-<os>.json (that OS's updater
# entries, a complete feed on its own) and SHA256SUMS-<os>. Writes <dir>/out/latest.json (when any
# feed part exists), <dir>/out/SHA256SUMS and <dir>/out/notes.md. The result depends only on the
# parts, so every publisher that sees the same parts writes the same bytes.
#
# latest.json keeps the updater's static format, {version, notes, pub_date, platforms}, with the
# union of the parts' platforms: a platform whose OS has not published for this version is absent
# (the feed has one version, so it cannot point a platform at an older build without offering
# that build again and again). With [assets], a file listing the release's asset names, an entry
# whose installer is not among them is dropped too, so the feed never names a file that is not
# uploaded yet.
set -euo pipefail

dir="$1" sha="$2" assets="${3:-}"
out="$dir/out"
rm -rf "$out"
mkdir -p "$out"

shopt -s nullglob
feeds=("$dir"/feed-*.json)
clis=("$dir"/cli-*.json)
sums=("$dir"/SHA256SUMS-*)

uploaded='null'
if [ -n "$assets" ]; then uploaded="$(jq -R . "$assets" | jq -s .)"; fi
if [ "${#feeds[@]}" -gt 0 ]; then
  jq -s -S --argjson uploaded "$uploaded" '
    if (map(.version) | unique | length) != 1 then
      error("feed parts disagree on the version: \(map(.version) | unique | join(", "))")
    else . end
    | {version: .[0].version, notes: .[0].notes, pub_date: (map(.pub_date) | max),
       platforms: (map(.platforms) | add
         | if $uploaded == null then . else with_entries(select(
             (.value.url | split("/") | last) as $file | $uploaded | index($file))) end)}
  ' "${feeds[@]}" > "$out/latest.json"
  if [ "$(jq '.platforms | length' "$out/latest.json")" = 0 ]; then rm "$out/latest.json"; fi
fi

# The CLI update manifest, the same way: only archives already uploaded.
if [ "${#clis[@]}" -gt 0 ]; then
  jq -s -S --argjson uploaded "$uploaded" '
    if (map(.version) | unique | length) != 1 then
      error("CLI manifest parts disagree on the version: \(map(.version) | unique | join(", "))")
    else . end
    | {version: .[0].version,
       platforms: (map(.platforms) | add
         | if $uploaded == null then . else with_entries(select(
             (.value.url | split("/") | last) as $file | $uploaded | index($file))) end)}
  ' "${clis[@]}" > "$out/cli.json"
  if [ "$(jq '.platforms | length' "$out/cli.json")" = 0 ]; then rm "$out/cli.json"; fi
fi

: > "$out/SHA256SUMS"
if [ "${#sums[@]}" -gt 0 ]; then
  cat "${sums[@]}" | LC_ALL=C sort -k2 -u > "$out/SHA256SUMS"
fi

# The OS families present, in a fixed order, with what each ships.
present=()
for os in linux windows macos; do
  if [ -e "$dir/SHA256SUMS-$os" ]; then
    case "$os" in
      linux) present+=("Linux (x64, arm64)") ;;
      windows) present+=("Windows (x64, arm64)") ;;
      macos) present+=("macOS (Apple silicon)") ;;
    esac
  fi
done
platforms="none yet"
if [ "${#present[@]}" -gt 0 ]; then
  platforms="$(printf '%s, ' "${present[@]}")"
  platforms="${platforms%, }"
fi

cat > "$out/notes.md" <<EOF
Experimental build of \`experimental\` at $sha. May be unstable. Installs on the experimental update channel update to the next experimental build automatically.

Platforms in this release: $platforms.

Each platform is published as soon as its own bundles are built and its own CI jobs pass for this commit. A platform missing here is still building or did not pass CI; its installs stay on their last good experimental build.

macOS experimental builds are for Apple silicon only. Intel Macs on the experimental channel stay on their last experimental build; main-channel releases stay universal.
EOF
