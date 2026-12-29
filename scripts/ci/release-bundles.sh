#!/usr/bin/env bash
# What a main release may publish, from the bundle jobs of its own run: release-bundles.sh
# Every Linux and Windows bundle job must have succeeded, or the script fails and nothing is
# published. A macOS bundle is published only when its job succeeded and CI passed on macOS
# (MACOS_PROVEN is not `false`); otherwise the release goes ahead without it and says so (macOS
# blocks nothing). Writes `pattern=` (the artifacts to download) and `note=` (the release note
# about a missing macOS download, else empty) to $GITHUB_OUTPUT.
# Env: REPO, RUN_ID, GH_TOKEN; MACOS_PROVEN; JOBS_FILE (tests: tab separated name, status,
# conclusion instead of the API).
set -euo pipefail

out="${GITHUB_OUTPUT:-/dev/stdout}"
if [ -n "${JOBS_FILE:-}" ]; then
  jobs="$(cat "$JOBS_FILE")"
else
  jobs="$(gh api --paginate "repos/${REPO:?}/actions/runs/${RUN_ID:?}/jobs?per_page=100&filter=latest" \
    --jq '.jobs[] | [.name, .status, (.conclusion // "")] | @tsv')"
fi

# Whether the bundle jobs whose id starts with $1 are there and all succeeded.
built() {
  awk -F'\t' -v id="bundle ($1" '
    index($1, id) { found = 1; if ($2 != "completed" || $3 != "success") bad = 1 }
    END { exit !(found && !bad) }' <<< "$jobs"
}

failed=0
for id in linux-x64 linux-arm64 windows-x64 windows-arm64; do
  if ! built "$id)"; then
    echo "::error::Nothing is published: the $id bundle did not succeed."
    failed=1
  fi
done
[ "$failed" = 0 ] || exit 1

pattern='imperium-*' note=''
if [ "${MACOS_PROVEN:-}" = false ] || ! built macos-; then
  pattern='imperium-*-{linux,windows}-*'
  note='**This release has no macOS download:** its macOS bundle or test evidence was unavailable or unsuccessful.'
  echo "::warning::$note"
fi
printf 'pattern=%s\nnote=%s\n' "$pattern" "$note" >> "$out"
