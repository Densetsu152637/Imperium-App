#!/usr/bin/env bash
# e2e-absent.sh <release-apk> <e2e-apk>: the end-to-end entry point, which pairs without the user,
# must not be in a release build. It logs under a fixed mark, so the mark's bytes are looked for in
# the native libraries. The e2e APK is the positive control: the same search must find it there.
# A release APK may carry more than one architecture: none of its libraries may hold the mark.
set -euo pipefail
mark=IMPERIUM_PHONE_E2E
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# How many of the APK's libimperium_phone_lib.so files hold the mark, and how many there are.
count() {
  local apk="$1" dir="$2" total=0 marked=0 library
  mkdir -p "$dir"
  unzip -q "$apk" 'lib/*/libimperium_phone_lib.so' -d "$dir"
  while IFS= read -r library; do
    total=$((total + 1))
    if grep -qaF "$mark" "$library"; then marked=$((marked + 1)); fi
  done < <(find "$dir" -name libimperium_phone_lib.so)
  echo "$marked of $total"
}

release=$(count "$1" "$work/release")
control=$(count "$2" "$work/control")
echo "libraries with $mark: release $release, e2e build $control"
[[ "$control" == "1 of 1" ]] || { echo "the search does not find the entry point where it is"; exit 1; }
[[ "$release" =~ ^0\ of\ [1-9] ]] || { echo "the release build holds the end-to-end entry point"; exit 1; }
