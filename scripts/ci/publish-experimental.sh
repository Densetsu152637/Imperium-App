#!/usr/bin/env bash
# Publish one OS's bundles in dist/ into the experimental pre-release for <version>:
#   publish-experimental.sh <version> <sha> <os>
# Each OS (linux, windows, macos) publishes as soon as its own bundles are built and its own CI
# passed, without waiting for the others; they may run at the same time, and a job may be rerun.
#
# Who creates the release: the job that creates the tag (an atomic API call, so exactly one
# succeeds). It makes a draft marked as its OS's, uploads everything into it and publishes it, so
# installs never see the release half uploaded. Every other job waits for the published release
# and uploads into it. Recovery, all idempotent:
# - the tag's creator found a release already published when it published its draft (someone
#   took over below): it deletes its draft and uploads into the published one;
# - a rerun finds its own OS's draft (its earlier attempt stopped): it fills and publishes it;
# - the tag exists with no draft and no release for several polls (the creator stopped before
#   its draft), or only drafts older than EXPERIMENTAL_STALE_SECONDS (its creator stopped while
#   uploading): the waiter creates its own draft and publishes it. Publishing is first come, first
#   served; a later one deletes its draft and uploads instead. Leftover drafts are pruned.
#
# Each OS uploads its bundles first and then its parts, feed-<os>.json (its updater entries) and
# SHA256SUMS-<os>, so no part names a file that is not there yet. It then rebuilds the release's
# shared files, latest.json, SHA256SUMS and the notes, from every part present
# (experimental-merge.sh, which also drops a feed entry whose installer is missing), and repeats
# read, rebuild and upload until what it reads back matches: whoever writes last reads back and
# corrects a file written from fewer parts.
set -euo pipefail

version="$1" sha="$2" os="$3"
tag="v$version"
repo="${GITHUB_REPOSITORY:?}"
here="$(cd "$(dirname "$0")" && pwd)"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
poll="${EXPERIMENTAL_POLL_SECONDS:-20}"
wait_polls="${EXPERIMENTAL_WAIT_POLLS:-120}"
quiet_polls="${EXPERIMENTAL_TAKEOVER_POLLS:-9}"
stale_seconds="${EXPERIMENTAL_STALE_SECONDS:-1500}"
retry_seconds="${EXPERIMENTAL_RETRY_SECONDS:-5}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
# shellcheck source=scripts/ci/experimental-gh.sh
source "${EXPERIMENTAL_GH_LIB:-$here/experimental-gh.sh}"

case "$os" in
  linux | windows | macos) ;;
  *) echo "::error::unknown OS '$os'" >&2; exit 1 ;;
esac

# The bundles, and this OS's parts beside them (outside dist/, so they upload separately).
shopt -s nullglob
bundles=(dist/*)
shopt -u nullglob
if [ "${#bundles[@]}" = 0 ]; then
  echo "::error::no $os bundles in dist/" >&2
  exit 1
fi
mkdir -p "$work/own"
bash "$here/updater-manifest.sh" "$version" "$tag" "$work/own/feed-$os.json"
bash "$here/cli-manifest.sh" "$version" "$tag" "$work/own/cli-$os.json"
(cd dist && sha256sum -- *) > "$work/own/SHA256SUMS-$os"
parts=("$work/own/SHA256SUMS-$os")
if [ -e "$work/own/feed-$os.json" ]; then parts+=("$work/own/feed-$os.json"); fi
if [ -e "$work/own/cli-$os.json" ]; then parts+=("$work/own/cli-$os.json"); fi
# The shared files from this OS's parts alone, for a release this job creates.
bash "$here/experimental-merge.sh" "$work/own" "$sha"
shared=("$work/own/out/SHA256SUMS")
if [ -e "$work/own/out/latest.json" ]; then shared+=("$work/own/out/latest.json"); fi
if [ -e "$work/own/out/cli.json" ]; then shared+=("$work/own/out/cli.json"); fi

retry() {
  local attempts="$1" n=1
  shift
  until "$@"; do
    if [ "$n" -ge "$attempts" ]; then return 1; fi
    sleep $((n * retry_seconds))
    n=$((n + 1))
  done
}

# fill <id>: upload this OS's files into a release, bundles first; its parts only once every
# bundle is there. Functions here run where errexit is off (`create || rc=$?`, `until`), so every
# step checks its own status.
fill() {
  retry 3 xgh_upload "$1" "${bundles[@]}" || return 1
  retry 3 xgh_upload "$1" "${parts[@]}" || return 1
}

# create [draft id]: fill this OS's draft (making it first when no id is given) and publish it.
# 0 published (its id in $created); 3 another release of the tag was published first (the
# draft is deleted).
created=""
create() {
  local id="${1:-}" rc=0
  if [ -z "$id" ]; then
    id="$(xgh_draft_create "$tag" "$work/own/out/notes.md" "$os")" || return 1
    [ -n "$id" ] || return 1
  fi
  created="$id"
  if ! fill "$id" || ! retry 3 xgh_upload "$id" "${shared[@]}"; then
    echo "::error::uploading the $os files into draft $id failed; not publishing it (a rerun finishes it)" >&2
    return 1
  fi
  xgh_publish "$id" || rc=$?
  if [ "$rc" = 3 ]; then
    echo "Another job published $tag first; uploading the $os bundles into it instead"
    xgh_delete_release "$id" || echo "::warning::could not delete draft $id"
  fi
  return "$rc"
}

published=false
rc=0
xgh_ref_create "$tag" "$sha" || rc=$?
if [ "$rc" = 0 ]; then
  echo "Created $tag; creating its release with the $os bundles"
  rc=0
  create || rc=$?
  if [ "$rc" = 0 ]; then published=true; elif [ "$rc" != 3 ]; then exit 1; fi
elif [ "$rc" = 3 ]; then
  if [ "$(xgh_ref_sha "$tag")" != "$sha" ]; then
    echo "::error::$tag exists for another commit; not adding the $sha bundles to it"
    exit 1
  fi
else
  exit 1
fi

# Wait for the published release, taking over when its creator stopped.
quiet=0
polls=0
release=""
while [ "$published" = false ]; do
  release="$(xgh_published_id "$tag")"
  if [ -n "$release" ]; then break; fi
  drafts="$(xgh_drafts "$tag")"
  own="$(awk -v os="$os" '$3 == os { print $1; exit }' <<< "$drafts")"
  takeover=""
  if [ -n "$own" ]; then
    echo "Found this OS's draft of $tag from an earlier attempt; finishing it"
    takeover="$own"
  elif [ -z "$drafts" ]; then
    quiet=$((quiet + 1))
    if [ "$quiet" -ge "$quiet_polls" ]; then
      echo "$tag has had no release or draft for $quiet polls; creating it with the $os bundles"
      takeover=new
    fi
  else
    quiet=0
    young="$(awk -v stale="$stale_seconds" '$2 < stale' <<< "$drafts")"
    if [ -z "$young" ]; then
      echo "$tag has only drafts older than $stale_seconds seconds; creating it with the $os bundles"
      takeover=new
    fi
  fi
  if [ -n "$takeover" ]; then
    rc=0
    if [ "$takeover" = new ]; then create || rc=$?; else create "$takeover" || rc=$?; fi
    if [ "$rc" = 0 ]; then published=true; break; fi
    if [ "$rc" != 3 ]; then exit 1; fi
    quiet=0
    continue
  fi
  polls=$((polls + 1))
  if [ "$polls" -ge "$wait_polls" ]; then
    echo "::error::$tag was not published within $wait_polls polls"
    exit 1
  fi
  echo "Waiting for $tag to be published"
  sleep "$poll"
done

if [ "$published" = true ]; then
  release="$created"
else
  echo "Adding the $os bundles to $tag"
  if ! fill "$release"; then
    echo "::error::uploading the $os files into $tag failed" >&2
    exit 1
  fi
fi
if [ -z "$release" ]; then
  echo "::error::$tag has no published release to finish" >&2
  exit 1
fi

# Rebuild the shared files until a fresh read matches the parts present.
converged=false
for attempt in 1 2 3 4 5 6 7 8; do
  rm -rf "$work/parts" "$work/current"
  mkdir -p "$work/parts" "$work/current"
  xgh_assets "$release" > "$work/assets"
  names=()
  while read -r name; do
    case "$name" in feed-*.json | cli-*.json | SHA256SUMS-*) names+=("$name") ;; esac
  done < "$work/assets"
  if [ "${#names[@]}" -gt 0 ]; then
    xgh_download "$release" "$work/parts" "${names[@]}" || exit 1
  fi
  bash "$here/experimental-merge.sh" "$work/parts" "$sha" "$work/assets"
  expected="$work/parts/out"

  for name in latest.json cli.json SHA256SUMS; do
    if grep -qx "$name" "$work/assets"; then
      xgh_download "$release" "$work/current" "$name" || true
    fi
  done
  # Compared without carriage returns, in case the API normalises line endings.
  xgh_body_get "$release" | tr -d '\r' > "$work/current/notes.md"

  matches=true
  for name in latest.json cli.json SHA256SUMS; do
    if [ -e "$expected/$name" ]; then
      cmp -s "$expected/$name" "$work/current/$name" || matches=false
    fi
  done
  if [ "$(tr -d '\r' < "$expected/notes.md")" != "$(cat "$work/current/notes.md")" ]; then
    matches=false
  fi
  if [ "$matches" = true ]; then
    converged=true
    break
  fi

  echo "Updating the shared files of $tag (attempt $attempt)"
  files=("$expected/SHA256SUMS")
  if [ -e "$expected/latest.json" ]; then files+=("$expected/latest.json"); fi
  if [ -e "$expected/cli.json" ]; then files+=("$expected/cli.json"); fi
  retry 3 xgh_upload "$release" "${files[@]}" || true
  retry 3 xgh_body_set "$release" "$expected/notes.md" || true
  # Let a publisher writing at the same time finish before reading back.
  sleep "$(awk -v p="$poll" -v a="$attempt" 'BEGIN { print (p < 3 ? p : 3) * a }')"
done
if [ "$converged" != true ]; then
  echo "::error::the shared files of $tag did not settle; rerun this job to rebuild them"
  exit 1
fi

{
  echo "### Published $os to $tag"
  echo
  if [ -e "$expected/latest.json" ]; then
    echo "Updater feed platforms: $(jq -r '.platforms | keys | join(", ")' "$expected/latest.json")"
  else
    echo "No signed installers, so no updater feed."
  fi
} >> "$summary"

xgh_prune "$tag"
