#!/usr/bin/env bash
# Re-pin the bundled Doctrine snapshot in policy/imperium-doctrine to a released revision.
#
#   scripts/pin-doctrine.sh <Imperium-Doctrine checkout> [revision]
#
# The revision defaults to origin/main, the released branch; fetch the checkout first. Only
# committed files are copied, without CI, release change logs or fragments, evaluation data and tests.
# The test every_path_the_bundled_doctrine_requires_exists (cargo test) checks the result.
set -euo pipefail

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  echo "usage: $0 <Imperium-Doctrine checkout> [revision]" >&2
  exit 2
fi
source_dir=$1
root=$(cd "$(dirname "$0")/.." && pwd)
snapshot=$root/policy/imperium-doctrine
commit=$(git -C "$source_dir" rev-parse --verify "${2:-origin/main}^{commit}")

staging=$(mktemp -d)
trap 'rm -rf "$staging"' EXIT
mkdir "$staging/files"
# Without line ending conversion, so the snapshot is the same from every system.
git -C "$source_dir" -c core.autocrlf=false -c core.eol=lf archive --format=tar \
  --output="$staging/files.tar" "$commit"
tar -xf "$staging/files.tar" -C "$staging/files"
rm -rf "$staging/files/.github" "$staging/files/evals" "$staging/files/tests" "$staging/files/changelog.d"
rm -f "$staging/files"/CHANGELOG*.md

[ -f "$staging/files/imperium-workflow.toml" ] || {
  echo "$commit is not a Doctrine revision: it has no imperium-workflow.toml" >&2
  exit 1
}
printf '%s\n%s\n%s\n' "$commit" \
  "Imperium Doctrine runtime snapshot (source assets only)." \
  "Excluded upstream CI, release change logs and fragments, evaluation data, and test trees." \
  > "$staging/files/PINNED"

rm -rf "$snapshot"
mv "$staging/files" "$snapshot"

# Executable bits, which a copy loses on Windows.
git -C "$root" add --all -- policy/imperium-doctrine
git -C "$source_dir" ls-tree -r "$commit" | while IFS=$'\t' read -r entry path; do
  case $entry in
    100755\ *)
      if [ -f "$snapshot/$path" ]; then
        git -C "$root" update-index --chmod=+x -- "policy/imperium-doctrine/$path"
      fi
      ;;
  esac
done
echo "Pinned policy/imperium-doctrine at $commit (staged)."
