#!/usr/bin/env bash
# Python sidecar checks, shared by local development and CI.
# Usage: check-python.sh [media|cas]   (media by default, so the media job is unchanged)
set -euo pipefail

sidecar="${1:-media}"
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root/sidecars/$sidecar"

# The test run is a cap unit (4 GiB; IMPERIUM_TEST_MEMORY_MB changes it, 0 turns it off), so a
# runaway test is stopped instead of taking the machine down, wherever it is run from.
capped() {
  bash "$root/scripts/limited.sh" "${IMPERIUM_TEST_MEMORY_MB:-4096}" -- "$@"
}

case "$sidecar" in
  media)
    uv sync --locked
    uv run ruff check .
    capped uv run pytest
    ;;
  cas)
    # A pinned copy of Imperium-Tools' package (scripts/sync-cas.mjs): its tests and lint run
    # there. Here: the copy equals the pin, and one calculation runs through a real worker.
    node --test "$root/scripts/sync-cas.test.mjs"
    node "$root/scripts/sync-cas.mjs" --check
    # --no-build: the lock holds dependencies only (`package = false`), so no build backend runs.
    uv sync --locked --no-build --no-dev
    # The workers start with -I, which ignores PYTHONPATH: only a .pth file puts the package there.
    uv run --no-sync python -c 'import pathlib, sysconfig; pathlib.Path(sysconfig.get_path("purelib"), "imperium_cas_src.pth").write_text(str(pathlib.Path("src").resolve()), encoding="utf-8")'
    request='{"schema":"cas-request/1","calculations":[{"id":"a","function":"solve","args":{"equations":["x^2 = 4"]}}]}'
    # A non-zero status (a failed calculation or a missing protection) stops the script here.
    result="$(printf '%s' "$request" | capped uv run --no-sync python -I -B -m imperium_cas run --json)"
    printf '%s\n' "$result"
    grep -qF '"failed":0' <<< "$result"
    grep -qF -- '-2' <<< "$result"
    ;;
  *)
    echo "unknown sidecar: $sidecar (expected media or cas)" >&2
    exit 2
    ;;
esac
