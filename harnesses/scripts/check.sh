#!/usr/bin/env bash
# Static checks for the Emperor and Consul harnesses: Ratio's checker (parse, names, types and
# taint) over both packages, with no errors and no warnings allowed. Running the harnesses waits
# for Imperium's RatioHost; until then this is their gate.
#
# RATIO names the ratio binary (default: `ratio` on PATH). It must be built from the Ratio commit
# in harnesses/RATIO_REV:
#   cargo install --git https://github.com/Densetsu152637/Ratio --rev "$(cat harnesses/RATIO_REV)" ratio-cli
set -euo pipefail
cd "$(dirname "$0")/.."

RATIO="${RATIO:-ratio}"
VERSION="0.10.0"
DRAFT="0.55"

version="$("$RATIO" --version)"
echo "$version"
# The crate version and the spec draft must both match the pin (harnesses/RATIO_REV).
case "$version" in
  "ratio $VERSION "*"spec draft $DRAFT,"*) ;;
  *) echo "error: these harnesses are checked against ratio $VERSION, spec draft $DRAFT (harnesses/RATIO_REV)" >&2; exit 1 ;;
esac

out="$("$RATIO" check consul emperor aedile apparitor quaestor driver/drive 2>&1)" || { echo "$out"; exit 1; }
echo "$out"
case "$out" in
  *": 0 errors, 0 warnings"*) ;;
  *) echo "error: warnings are not allowed in the harnesses" >&2; exit 1 ;;
esac

# The `test` blocks of the worker packages, which import no other package. Consul's and Emperor's
# run in the driver (below), where Emperor can import Consul.
for pkg in aedile apparitor quaestor; do
  "$RATIO" test "$pkg" || { echo "error: $pkg's test blocks failed" >&2; exit 1; }
done

# The worker eval sets (task files under aedile/, apparitor/ and quaestor/fixtures): each checker
# validates its set, and the Quaestor one recomputes every answer from the task's own files.
if command -v python3 >/dev/null 2>&1; then PY=python3; else PY=python; fi
for pkg in aedile apparitor quaestor; do
  "$PY" -I "$pkg/fixtures/check_sets.py" || { echo "error: the $pkg eval set failed its check" >&2; exit 1; }
done

# The worker eval scorer, against a fake `imperium` (no model).
"$PY" -I scripts/test_worker_eval.py || { echo "error: the worker eval scorer's tests failed" >&2; exit 1; }

# Run the harnesses on Ratio's scripted host (the Rust driver, pinned to the same Ratio commit).
if command -v cargo >/dev/null 2>&1; then
  cargo test --quiet --locked --manifest-path driver/Cargo.toml
else
  echo "error: cargo not found: the scripted-host tests cannot run" >&2; exit 1
fi
