#!/usr/bin/env bash
# publish-image.sh merge against fake docker, cosign and gh, and the job order the workflows rely on.
set -euo pipefail
cd "$(dirname "$0")/../.."

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin" "$work/digests"
cat > "$work/bin/docker" <<'FAKE'
#!/usr/bin/env bash
# The registry is the files $FAKE/tag-<name> (the version a tag holds).
case "$*" in
  *"imagetools create"*)
    name="${5##*:}"
    echo "$name" >> "$FAKE/created"
    echo "$NEW" > "$FAKE/tag-$name" ;;
  *"--raw"*) cat "$FAKE/index.json" ;;
  *".Manifest"*) echo "{\"digest\":\"sha256:$(printf 'c%.0s' {1..64})\"}" ;;
  *".Image"*)
    ref="$4"
    if [ ! -f "$FAKE/tag-${ref##*:}" ]; then echo "$ref: not found" >&2; exit 1; fi
    printf '{"linux/amd64":{"config":{"Labels":{"org.opencontainers.image.version":"%s"}}}}\n' "$(cat "$FAKE/tag-${ref##*:}")" ;;
esac
FAKE
printf '#!/usr/bin/env bash\n[ "$1" != verify ] || [ -z "${BAD_SIGNATURE:-}" ]\n' > "$work/bin/cosign"
printf '#!/usr/bin/env bash\necho "$*" >> "$FAKE/uploaded"\n' > "$work/bin/gh"
chmod +x "$work/bin/"*

index() {
  jq -n '{manifests: [
    {digest: "sha256:a", platform: {os: "linux", architecture: "amd64"}},
    {digest: "sha256:b", platform: {os: "linux", architecture: "arm64"}},
    {digest: "sha256:x", annotations: {"vnd.docker.reference.type": "attestation-manifest", "vnd.docker.reference.digest": "sha256:a"}},
    {digest: "sha256:y", annotations: {"vnd.docker.reference.type": "attestation-manifest", "vnd.docker.reference.digest": "sha256:b"}}]}'
}
reset() {
  rm -f "$work"/tag-* "$work/created" "$work/uploaded"
  index > "$work/index.json"
  for arch in amd64 arm64; do echo "sha256:$(printf 'a%.0s' {1..64})" > "$work/digests/$arch"; done
}
merge() {
  PATH="$work/bin:$PATH" FAKE="$work" NEW="$2" GITHUB_REPOSITORY=o/r GITHUB_REF=refs/heads/x \
    bash scripts/ci/publish-image.sh merge "$1" "$2" "$work/digests" > "$work/log" 2>&1
}
created() { grep -qx "$1" "$work/created" 2> /dev/null; }
check() {
  if ! "$@"; then
    echo "FAILED: $*" >&2
    cat "$work/log" >&2
    exit 1
  fi
}
not() { ! "$@"; }

reset
check merge stable 1.2.3
check created 1.2.3
check created latest
check grep -q "release upload v1.2.3" "$work/uploaded"
check merge stable 1.2.3 # a rerun succeeds

reset
check merge prerelease 1.3.0-beta.1
check not created latest
check not created experimental

reset
echo 0.2.90-experimental > "$work/tag-experimental"
check merge experimental 0.2.100-experimental
check created experimental
reset
echo 0.2.100-experimental > "$work/tag-experimental"
check merge experimental 0.2.90-experimental
check created 0.2.90-experimental
check not created experimental

# Nothing is published when an architecture, its attestation or the signature is missing.
reset
rm "$work/digests/arm64"
check not merge stable 1.2.3
check not test -e "$work/created"
reset
index | jq 'del(.manifests[3])' > "$work/index.json"
check not merge stable 1.2.3
check not created 1.2.3
reset
check not env BAD_SIGNATURE=1 PATH="$work/bin:$PATH" FAKE="$work" NEW=1.2.3 GITHUB_REPOSITORY=o/r \
  GITHUB_REF=refs/heads/x bash scripts/ci/publish-image.sh merge stable 1.2.3 "$work/digests"
check not created 1.2.3
check not test -e "$work/uploaded"

# The push step comes after the smoke test, and the index job needs both builds.
workflow=.github/workflows/image.yml
smoke="$(grep -n 'smoke-server.sh' "$workflow" | cut -d: -f1)"
push="$(grep -n 'publish-image.sh push' "$workflow" | cut -d: -f1)"
check test "$smoke" -lt "$push"
check grep -qx '    needs: build' "$workflow"
check not grep -q 'continue-on-error\|if: .*always()' "$workflow"
echo "publish-image: ok"
