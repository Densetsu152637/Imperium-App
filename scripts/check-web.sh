#!/usr/bin/env bash
# TypeScript/React checks, shared by local development and CI. Run after `pnpm install`.
# The `e2e` task drives the interface in Chromium and WebKit against a fake daemon; it needs the
# browsers (`pnpm --filter @imperium/desktop exec playwright install --with-deps chromium webkit`,
# which the `web-e2e` job runs) and is skipped with SKIP_E2E=1 where they are not installed.
# `check-web.sh e2e` runs only the end-to-end checks (CI's `web-e2e` job; the `web` job runs the rest
# with SKIP_E2E=1). Arguments after `e2e` go to Playwright (CI's `--shard=<part>/<parts>`).
set -euo pipefail

packages=()
if [ "${IMPERIUM_PHONE_TESTS:-}" != true ]; then
  packages+=(--filter '!@imperium/phone')
fi

if [ "${1:-}" = e2e ]; then
  pnpm -r ${packages[@]+"${packages[@]}"} --if-present run e2e "${@:2}"
  exit 0
fi

# The paradigm lint (eslint.config.mjs) spans every TypeScript and JavaScript package from the
# workspace root, so it runs once here and not per package.
pnpm run lint

pnpm -r --if-present run typecheck
if [ "${1:-}" = lint ]; then exit 0; fi

for task in test build; do
  pnpm -r ${packages[@]+"${packages[@]}"} --if-present run "$task"
done

if [ "${SKIP_E2E:-}" != "1" ]; then
  pnpm -r ${packages[@]+"${packages[@]}"} --if-present run e2e
fi
