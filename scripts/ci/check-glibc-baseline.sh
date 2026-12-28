#!/usr/bin/env bash
# Stops a Linux build whose glibc is newer than the oldest one the release supports: what it links
# may ask for symbols that older systems and the server image's Debian do not have, which shows only
# when the program starts ("version `GLIBC_2.xx' not found").
#   check-glibc-baseline.sh [version]   (default: this machine's)
set -euo pipefail

# Ubuntu 22.04's. deploy/server/Dockerfile's base must have this or a newer one.
baseline=2.35

if [ "$#" -gt 0 ]; then version="$1"; else version="$(getconf GNU_LIBC_VERSION | awk '{ print $2 }')"; fi
if ! [[ "$version" =~ ^[0-9]+\.[0-9]+$ ]]; then
  echo "::error::cannot read this builder's glibc version (got '$version')" >&2
  exit 1
fi
if [ "$(printf '%s\n' "$version" "$baseline" | sort -V | tail -n 1)" != "$baseline" ]; then
  echo "::error::this builder has glibc $version; Linux release binaries are built with glibc $baseline or older. Run the job on ubuntu-22.04 (or ubuntu-22.04-arm), as scripts/ci/build-matrix.sh does." >&2
  exit 1
fi
echo "glibc $version: within the baseline $baseline"
