#!/usr/bin/env bash
# Installs the tracked Git hooks for this clone and every linked worktree of it: copies .githooks
# into the shared Git directory and points core.hooksPath there, so a worktree on a branch cut
# before the hooks has them too. Run it again after .githooks changes.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
common="$(cd "$(git rev-parse --git-common-dir)" && pwd)"
target="$common/imperium-hooks"
# Git for Windows wants C:/..., not /c/...
! command -v cygpath >/dev/null 2>&1 || target="$(cygpath -m "$target")"

current="$(git config --local --get core.hooksPath || true)"
if [ -n "$current" ] && [ "$current" != "$target" ]; then
  echo "core.hooksPath is already $current; not replacing it." >&2
  exit 1
fi
mkdir -p "$target"
cp "$root/.githooks/"* "$target/"
chmod +x "$target/"*
git config --local core.hooksPath "$target"
echo "Hooks installed in $target."
