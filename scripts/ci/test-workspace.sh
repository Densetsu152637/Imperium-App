#!/usr/bin/env bash
# Sourced by cache-warm and check-rust. The independent inventory lists the same packages.
workspace=(--workspace)
if [ "${IMPERIUM_PHONE_TESTS:-}" != true ]; then
  workspace+=(--exclude imperium-phone --exclude imperium-phone-link --exclude imperium-phone-harness --exclude imperium-remote-client)
fi
