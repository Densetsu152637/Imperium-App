#!/usr/bin/env bash
# Publish the server image to GHCR (image.yml):
#   publish-image.sh build <version> <commit>   build and load ghcr.io/...:ci for the smoke test
#   publish-image.sh push <version> <commit> <digest file>
#                                               push the same layers by digest, with no tag
#   publish-image.sh merge <channel> <version> <digests folder>
#                                               index, sign, verify, tag, attach the compose file
# Nothing is tagged until both architectures pushed and the index is signed and verified. A rerun
# of any step for the same version is safe.
set -euo pipefail

image=ghcr.io/densetsu152637/imperium-server
root="$(cd "$(dirname "$0")/../.." && pwd)"
issuer=https://token.actions.githubusercontent.com

fail() {
  echo "::error::$*" >&2
  exit 1
}

# image_build <version> <commit> <output flags...>: both builds take the same arguments, so the
# pushed layers are the ones the smoke test ran (from the builder's cache).
image_build() {
  local version="$1" commit="$2"
  shift 2
  docker buildx inspect imperium > /dev/null 2>&1 || docker buildx create --name imperium --driver docker-container
  docker buildx build --builder imperium --build-context "archives=$root/dist" \
    --label "org.opencontainers.image.version=$version" \
    --label "org.opencontainers.image.revision=$commit" \
    "$@" "$root/deploy/server"
}

tag_digest() {
  docker buildx imagetools inspect "$1" --format '{{json .Manifest}}' | jq -r .digest
}

# may_move <tag> <version>: true when the tag is absent or holds a version no newer than this one.
may_move() {
  local out current newest
  if ! out="$(docker buildx imagetools inspect "$image:$1" --format '{{json .Image}}' 2>&1)"; then
    if grep -qi 'not found' <<< "$out"; then return 0; fi
    fail "could not read $image:$1, so it is not moved: $out"
  fi
  current="$(jq -r '."linux/amd64".config.Labels."org.opencontainers.image.version" // empty' <<< "$out")"
  [ -n "$current" ] || fail "$image:$1 names no version, so it is not moved"
  newest="$(printf '%s\n%s\n' "${current%-experimental}" "${2%-experimental}" | sort -V | tail -n 1)"
  [ "$newest" = "${2%-experimental}" ]
}

# publish_tag <tag> <digest>: point a tag at the verified index, and check that it does.
publish_tag() {
  docker buildx imagetools create --tag "$image:$1" "$image@$2"
  [ "$(tag_digest "$image:$1")" = "$2" ] || fail "$image:$1 is not the verified index $2"
}

merge() {
  local channel="$1" version="$2" digests="$3"
  local number='[0-9]+\.[0-9]+\.[0-9]+' pattern floating="" arch digest index raw platform
  case "$channel" in
    stable) pattern="^$number\$" floating=latest ;;
    prerelease) pattern="^$number-[0-9A-Za-z.-]+\$" ;;
    experimental) pattern="^$number-experimental\$" floating=experimental ;;
    *) fail "unknown channel '$channel'" ;;
  esac
  [[ "$version" =~ $pattern ]] || fail "'$version' is not a $channel version"

  local sources=()
  for arch in amd64 arm64; do
    [ -s "$digests/$arch" ] || fail "no $arch image was pushed; publishing no index"
    digest="$(cat "$digests/$arch")"
    [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || fail "bad $arch digest"
    sources+=("$image@$digest")
  done

  # A staging tag holds the index until it is verified.
  docker buildx imagetools create --tag "$image:staging-$version" "${sources[@]}"
  index="$(tag_digest "$image:staging-$version")"
  raw="$(docker buildx imagetools inspect --raw "$image@$index")"
  # One image per architecture, each with its own provenance attestation.
  local platforms=()
  for arch in amd64 arm64; do
    platform="$(jq -r --arg a "$arch" \
      '[.manifests[] | select(.platform.os == "linux" and .platform.architecture == $a) | .digest]
       | if length == 1 then .[0] else empty end' <<< "$raw")"
    [ -n "$platform" ] || fail "the index does not hold exactly one linux/$arch image"
    jq -e --arg d "$platform" \
      'any(.manifests[]; .annotations."vnd.docker.reference.type" == "attestation-manifest"
        and .annotations."vnd.docker.reference.digest" == $d)' <<< "$raw" > /dev/null ||
      fail "the linux/$arch image has no attestation"
    platforms+=("$platform")
  done

  local identity="https://github.com/${GITHUB_REPOSITORY:?}/.github/workflows/image.yml@${GITHUB_REF:?}"
  cosign sign --yes --recursive "$image@$index"
  for digest in "$index" "${platforms[@]}"; do
    cosign verify --certificate-identity "$identity" --certificate-oidc-issuer "$issuer" \
      "$image@$digest" > /dev/null || fail "the signature of $digest does not verify"
  done

  publish_tag "$version" "$index"
  if [ -n "$floating" ]; then
    if may_move "$floating" "$version"; then
      publish_tag "$floating" "$index"
    else
      echo "$floating already holds a newer version; leaving it"
    fi
  fi

  # The release's compose file, pinned to what was just verified.
  local out
  out="$(mktemp -d)"
  sed -E "s|^(x-image: &image ).*|\1$image@$index|" "$root/deploy/server/docker-compose.yml" > "$out/docker-compose.yml"
  grep -qF "x-image: &image $image@$index" "$out/docker-compose.yml" || fail "could not pin the compose file"
  gh release upload "v$version" "$out/docker-compose.yml" --clobber
  rm -rf "$out"
  echo "Published $image:$version ($index)" >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
}

case "${1:-}" in
  build) image_build "$2" "$3" --load --provenance=false --tag "$image:ci" ;;
  push)
    metadata="$(mktemp)"
    image_build "$2" "$3" --provenance=mode=max --metadata-file "$metadata" \
      --output "type=image,name=$image,push-by-digest=true,name-canonical=true,push=true"
    jq -er '."containerimage.digest"' "$metadata" > "$4"
    ;;
  merge) merge "$2" "$3" "$4" ;;
  *) fail "usage: publish-image.sh build|push|merge ..." ;;
esac
