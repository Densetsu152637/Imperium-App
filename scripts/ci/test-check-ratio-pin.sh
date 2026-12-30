#!/usr/bin/env bash
# Tests check-ratio-pin.sh on copies of this repository's pin files: the real ones pass, and a
# `branch`, a `[patch]`, a Cargo tag other than the release, a lock from another commit and a
# RATIO_REV that is not the release's commit each fail. The tag cases run as `main` on a tree
# converted to the release-tag form. The rev cases cover the experimental rule: a rev pin passes
# only on `experimental`, and only when it is RATIO_REV. Offline (RATIO_TAG_COMMIT stands for the
# release's commit, RATIO_EXPERIMENTAL_CONTAINS=1 for the experimental-branch reachability check). Run by ci.yml's deny job, and runnable locally from the repository root.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
check="$here/check-ratio-pin.sh"
source_root="$(cd "$here/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

rev="$(tr -d '[:space:]' <"$source_root/harnesses/RATIO_REV")"
other="0000000000000000000000000000000000000001"

# Each run unsets GITHUB_BASE_REF and GITHUB_REF_NAME (the script falls back to them when RATIO_PIN_BRANCH is empty), so CI and a local run behave alike.
# The branch the check runs for (RATIO_PIN_BRANCH); `fresh` trees are in the release-tag form.
BR=main
export RATIO_EXPERIMENTAL_CONTAINS=1
# Use the locked crate version as the release tag in the synthetic tag fixture.
tagname="$(awk -F '"' '$0 == "name = \"ratio-lang\"" { getline; print "v" $2; exit }' "$source_root/Cargo.lock")"

# A tree with the files the check reads, in the rev form of the repository's pin.
freshrev() {
  rm -rf "$work/t"
  mkdir -p "$work/t/harnesses/driver" "$work/t/crates/imperium-engine"
  cp "$source_root/Cargo.toml" "$source_root/Cargo.lock" "$work/t/"
  cp "$source_root/harnesses/RATIO_REV" "$work/t/harnesses/"
  cp "$source_root/harnesses/driver/Cargo.toml" "$work/t/harnesses/driver/"
  cp "$source_root/crates/imperium-engine/Cargo.toml" "$work/t/crates/imperium-engine/"
  # If the checkout uses a tag, convert only Ratio entries to the rev form.
  sed -i.bak -E "/^ratio-lang = /s/tag = \"v[0-9]+\.[0-9]+\.[0-9]+\"/rev = \"$rev\"/" "$work/t/crates/imperium-engine/Cargo.toml"
  sed -i.bak -E "s|(git\+https://github\.com/Densetsu152637/Ratio)\?tag=v[0-9]+\.[0-9]+\.[0-9]+#|\1?rev=$rev#|" "$work/t/Cargo.lock"
}

# The same tree in the release-tag form: `tag = "$tagname"` and a lock from that tag.
fresh() {
  freshrev
  sed -i.bak -E "s/rev = \"$rev\"/tag = \"$tagname\"/" "$work/t/crates/imperium-engine/Cargo.toml"
  sed -i.bak "s/?rev=$rev#/?tag=$tagname#/" "$work/t/Cargo.lock"
  BR=main
}

passes() {
  if ! env -u GITHUB_BASE_REF -u GITHUB_REF_NAME RATIO_PIN_BRANCH="$BR" RATIO_TAG_COMMIT="${2:-$rev}" bash "$check" "$work/t" >/dev/null 2>"$work/err"; then
    echo "FAIL: $1 should pass:" >&2
    cat "$work/err" >&2
    exit 1
  fi
  echo "ok: $1"
}

fails() {
  if env -u GITHUB_BASE_REF -u GITHUB_REF_NAME RATIO_PIN_BRANCH="$BR" RATIO_TAG_COMMIT="${2:-$rev}" bash "$check" "$work/t" >/dev/null 2>"$work/err"; then
    echo "FAIL: $1 should fail" >&2
    exit 1
  fi
  echo "ok: $1 fails: $(cat "$work/err")"
}

engine="$work/t/crates/imperium-engine/Cargo.toml"

freshrev
BR=experimental
passes "the repository's own rev pin on experimental"
BR=main
fails "the repository's own rev pin on main"
BR=feature
fails "a rev pin for another base"
BR=
fails "a rev pin with no branch known"
BR=experimental
sed -i.bak -E "s/rev = \"$rev\"/rev = \"$other\"/" "$engine"
fails "a manifest rev that is not RATIO_REV, on experimental"
freshrev
BR=experimental
sed -i.bak -E '0,/^ratio-lang = /s/rev = "([^"]+)"/tag = "'"$tagname"'", rev = "\1"/' "$engine"
fails "a tag beside the rev on experimental"
freshrev
BR=experimental
sed -i.bak -E '0,/^ratio-lang = /s/rev = "[^"]+"/branch = "experimental"/' "$engine"
fails "a branch on experimental"
freshrev
BR=experimental
sed -i.bak "s/#$rev/#$other/" "$work/t/Cargo.lock"
fails "a rev pin whose lock is from another commit"
fresh
passes "the repository's pin in the release-tag form on main"
BR=experimental
passes "the release-tag form on experimental"
BR=main

fresh
sed -i.bak -E '0,/^ratio-lang = /s/tag = "[^"]+"/branch = "main"/' "$engine"
fails "a branch in place of the tag"

fresh
sed -i.bak -E '0,/^ratio-lang = /s/tag = "([^"]+)"/tag = "\1", rev = "'"$rev"'"/' "$engine"
fails "a rev beside the tag"

fresh
printf '\n[patch."https://github.com/Densetsu152637/Ratio"]\nratio-eval = { path = "../ratio/crates/ratio-eval" }\n' >>"$work/t/Cargo.toml"
fails "a [patch] of Ratio"

fresh
sed -i.bak -E 's/tag = "v[0-9.]+"/tag = "v9.9.9"/' "$engine"
fails "a Cargo tag that differs from the lock and the release"

fresh
sed -i.bak -E '0,/^ratio-lang = /s/tag = "v[0-9.]+"/tag = "v9.9.9"/' "$engine"
fails "two manifests lines with different tags"

fresh
sed -i.bak "s/#$rev/#$other/" "$work/t/Cargo.lock"
fails "a lock from another commit"

fresh
printf '%s\n' "$other" >"$work/t/harnesses/RATIO_REV"
fails "a RATIO_REV that is not the release's commit"

fresh
printf 'v0.5.1\n' >"$work/t/harnesses/RATIO_REV"
fails "a RATIO_REV that is not a commit id"

fresh
passes "the same tree" "$rev"
fails "a tag whose release is another commit" "$other"

fresh
sed -i.bak "s/rev = \"$rev\"/rev = \"$other\"/" "$work/t/harnesses/driver/Cargo.toml"
fails "a driver pinned to another commit"

# A manifest of its own, added beside the engine's, for the forms below.
extra="$work/t/crates/extra/Cargo.toml"
manifest() {
  mkdir -p "$(dirname "$extra")"
  printf '[package]\nname = "extra"\n\n%s\n' "$1" >"$extra"
}
good="git = \"https://github.com/Densetsu152637/Ratio\", tag = \"$tagname\""

fresh
manifest "[package.metadata.cargo-machete.renamed]
ratio-lang = \"ratio\"
[dependencies]
ratio-lang = { $good }"
passes "a cargo-machete library name followed by a pinned dependency"

fresh
manifest "[package.metadata.cargo-machete.renamed]
ratio-lang = \"ratio\"
[dev-dependencies]
ratio-lang = \"ratio\""
fails "the same library name used as an unpinned dependency after cargo-machete metadata"

fresh
manifest "[dependencies]
ratio = { package = \"ratio-lang\", ${good} }"
passes "a renamed dependency at the tag"

fresh
manifest "[dependencies]
ratio = { package = \"ratio-lang\", git = \"https://github.com/Densetsu152637/Ratio\", branch = \"main\" }"
fails "a renamed dependency on a branch"

fresh
manifest "[dependencies.ratio-lang]
git = \"https://github.com/Densetsu152637/Ratio\"
branch = \"main\""
fails "a [dependencies.ratio-lang] table on a branch"

fresh
manifest "[dev-dependencies.ratio]
package = \"ratio-lang\"
git = \"https://github.com/Densetsu152637/Ratio\"
rev = \"$rev\""
fails "a renamed dependency table by rev"

fresh
manifest "[dependencies]
ratio-lang.git = \"https://github.com/Densetsu152637/Ratio\""
fails "a dotted ratio-lang key"

fresh
manifest "[dependencies]
ratio-lang = { workspace = true }"
passes "a workspace = true dependency"

fresh
mkdir -p "$work/t/.cargo"
printf '[patch."https://github.com/Densetsu152637/Ratio"]\nratio-eval = { path = "x" }\n' >"$work/t/.cargo/config"
fails "a [patch] in the legacy .cargo/config"

fresh
printf '\npatch."https://github.com/Densetsu152637/Ratio".ratio-eval = { path = "x" }\n' >>"$work/t/Cargo.toml"
fails "a dotted patch key"

fresh
printf '\n[ patch."https://github.com/Densetsu152637/Ratio" ]\nratio-eval = { path = "x" }\n' >>"$work/t/Cargo.toml"
fails "a [ patch ] header with spaces"

fresh
sed -i.bak '/^name = "ratio-syntax"$/,+2 { /^source = /d; }' "$work/t/Cargo.lock"
fails "a Ratio crate in the lock with no source"

fresh
printf '\n[replace]\n"ratio-eval:0.5.1" = { path = "x" }\n' >>"$work/t/Cargo.toml"
fails "a [replace] table"

fresh
mkdir -p "$work/t/.cargo"
printf 'paths = ["../ratio"]\n' >"$work/t/.cargo/config.toml"
fails "paths = [...] in Cargo's config"

fresh
cp "$source_root/harnesses/driver/Cargo.lock" "$work/t/harnesses/driver/"
passes "the driver's own lock"
printf '\n[patch."https://github.com/Densetsu152637/Ratio"]\nratio-eval = { path = "x" }\n' >>"$work/t/harnesses/driver/Cargo.toml"
fails "a [patch] of Ratio in the driver"

fresh
cp "$source_root/harnesses/driver/Cargo.lock" "$work/t/harnesses/driver/"
sed -i.bak "s/?rev=$rev#$rev/?rev=$other#$other/" "$work/t/harnesses/driver/Cargo.lock"
fails "a driver lock from another commit"

fresh
awk '
  /^name = "ratio-syntax"$/ { print; skip = 1; next }
  skip && /^source = / { skip = 0; next }
  { print }
' "$source_root/harnesses/driver/Cargo.lock" >"$work/t/harnesses/driver/Cargo.lock"
fails "a driver lock with a Ratio crate from a path"

echo "check-ratio-pin.sh: all cases pass."
