#!/usr/bin/env bash
# build-signed.sh <version> <out-dir>: build the signed Android release APK and check its signature.
# Reads the signing secrets IMPERIUM_ANDROID_KEYSTORE_B64, IMPERIUM_ANDROID_KEYSTORE_PASSWORD,
# IMPERIUM_ANDROID_KEY_ALIAS and IMPERIUM_ANDROID_KEY_PASSWORD, and the expected certificate digest
# IMPERIUM_ANDROID_CERT_SHA256 (public). Writes <out-dir>/imperium-phone-<version>.apk and its
# .sha256. No secret is printed; the decoded keystore is deleted when the script ends.
set -euo pipefail
version="$1" out="$2"

for name in IMPERIUM_ANDROID_KEYSTORE_B64 IMPERIUM_ANDROID_KEYSTORE_PASSWORD \
  IMPERIUM_ANDROID_KEY_ALIAS IMPERIUM_ANDROID_KEY_PASSWORD IMPERIUM_ANDROID_CERT_SHA256; do
  [[ -n "${!name:-}" ]] || { echo "::error::$name is not set"; exit 1; }
done

umask 077
keystore=$(mktemp "${RUNNER_TEMP:-/tmp}/imperium-keystore.XXXXXX")
trap 'rm -f "$keystore"' EXIT
printf '%s' "$IMPERIUM_ANDROID_KEYSTORE_B64" | base64 --decode > "$keystore"
unset IMPERIUM_ANDROID_KEYSTORE_B64
export IMPERIUM_ANDROID_KEYSTORE_FILE="$keystore"
export IMPERIUM_ANDROID_VERSION="$version"
export NDK_HOME="${NDK_HOME:-$ANDROID_NDK_LATEST_HOME}"

pnpm --filter @imperium/phone exec tauri android build --ci --apk --target aarch64 --target x86_64

# An unsigned build is named *-unsigned.apk, so it is never picked up here.
apk=$(find apps/phone/src-tauri/gen/android/app/build/outputs/apk -path '*release*' -name '*-release.apk' | head -1)
[[ -n "$apk" ]] || { echo "::error::the build left no signed release APK"; exit 1; }

apksigner=$(find "$ANDROID_HOME/build-tools" -name apksigner -type f | sort -V | tail -1)
[[ -n "$apksigner" ]] || { echo "::error::apksigner was not found"; exit 1; }
certs=$("$apksigner" verify --print-certs "$apk")
actual=$(sed -n 's/^Signer #[0-9]* certificate SHA-256 digest: //p' <<<"$certs" | tr -d ': ' | tr 'A-F' 'a-f')
expected=$(printf '%s' "$IMPERIUM_ANDROID_CERT_SHA256" | tr -d ': \r\n' | tr 'A-F' 'a-f')
if [[ "$actual" != "$expected" ]]; then
  echo "::error::the APK is signed with another certificate than IMPERIUM_ANDROID_CERT_SHA256"
  exit 1
fi

mkdir -p "$out"
name="imperium-phone-$version.apk"
cp "$apk" "$out/$name"
(cd "$out" && sha256sum -- "$name" > "$name.sha256")
