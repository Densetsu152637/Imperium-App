#!/usr/bin/env bash
# Classify release train PRs, from BASE_REF, HEAD_REF and DIFF_BASE, as GitHub Actions step outputs.
# `detect-train.sh coverage` prints `light` (a pull request into a release train runs the light
# checks, whatever it touches or is labelled) and `full` (the train's own pull request into
# experimental or main runs the full suites, whatever changed). It also prints `protocol`: true for
# that train pull request (only this mode removes the generated types first, so a stale file for a
# deleted type fails), and whether a pull request into a release train touches Rust code or the generated protocol types (or the check
# itself), so CI regenerates them with imperium-protocol's tests and compares; a diff it cannot read
# counts as touching them. Without an argument it prints
# `security`: whether the change touches a sensitive path, which only makes the gate say that it
# needs a security review and a merge by hand. A missing diff counts as sensitive.
set -euo pipefail

train=false
security=false
if [[ "${BASE_REF:-}" == release/* ]]; then
  train=true
fi

if [[ "${1:-}" == coverage ]]; then
  full=false
  if [[ ( "${BASE_REF:-}" == experimental || "${BASE_REF:-}" == main ) && "${HEAD_REF:-}" == release/* ]]; then
    full=true
  fi
  protocol="$full"
  if [[ "$train" == true ]]; then
    # Rust sources and manifests, the lockfile and toolchain, .cargo/ (where ts-rs writes), the
    # protocol crate's exported schemas and snapshots, the generated types and the check itself.
    rust_or_protocol='\.rs$|(^|/)Cargo\.(toml|lock)$|^(rust-toolchain\.toml|scripts/check-rust\.sh)$'
    rust_or_protocol+='|^(\.cargo|packages/protocol|crates/imperium-protocol)/'
    if ! [[ "${DIFF_BASE:-}" =~ ^[0-9a-f]{40}$ ]] ||
      ! changed="$(git -c core.quotePath=false diff --name-only --no-renames "$DIFF_BASE" HEAD)" ||
      [[ -z "$changed" ]] || grep -qE "$rust_or_protocol" <<< "$changed" || grep -q '^"' <<< "$changed"; then
      protocol=true
    fi
  fi
  printf 'light=%s\nfull=%s\nprotocol=%s\n' "$train" "$full" "$protocol"
  exit 0
fi

if [[ "$train" == true || ( "${BASE_REF:-}" == experimental && "${HEAD_REF:-}" == release/* ) ]]; then
  # Match the checked-out merge result against the base, including deletions and both sides of
  # renames. Only code that decides or enforces authority is sensitive.
  # Build, CI, pins and deny configuration.
  sensitive='^(\.github/(workflows|actions)/|\.cargo/|\.config/nextest\.toml$|\.githooks/|policy/|scripts/ci/|scripts/(check-rust|limited|install-hooks)\.sh$'
  sensitive+='|deny\.toml$|rust-toolchain\.toml$|harnesses/RATIO_REV$|packs/lookup\.lock$'
  sensitive+='|runtimes/([^/]+\.env|searxng/requirements\.lock)$|sidecars/cas/'
  sensitive+='|sidecars/cas\.lock\.json$|scripts/sync-cas(\.test)?\.mjs$'
  sensitive+='|sidecars/cas\.lock\.json$|scripts/sync-cas(\.test)?\.mjs$'
  # Crates that are wholly policy, containment, IPC or pairing.
  sensitive+='|crates/imperium-(policy|sandbox|limits|pty|tools|script|script-worker|ipc|remote-proto|phone-link)/'
  # Mixed crates: the files that hold authority.
  sensitive+='|crates/imperium-core/src/((rpc|server|peer|tls_listener|remote_tls|token|github_token|safe_git'
  sensitive+='|phone|connectors|harnesses|mod_install|extension_install|plugin_install|plugin_records'
  sensitive+='|environment_access|app_identity)(\.rs$|/)|cloud/sign_in\.rs$'
  sensitive+='|state/(caller_keys|protect|config_access|extensions|create)\.rs$)'
  sensitive+='|crates/imperium-engine/src/(agent/(auto|tools)\.rs$|ratio/harness/scope\.rs$)'
  sensitive+='|crates/imperium-config/src/(environment|mcp_servers|marketplaces)\.rs$'
  sensitive+='|crates/imperium-extensions/src/(hooks|plugins|marketplace)(\.rs$|/)'
  sensitive+='|crates/imperium-mcp/src/(oauth/|mcp_json\.rs$|servers/spawn\.rs$)'
  sensitive+='|crates/imperium-cli/src/((mcp_serve|remote)(\.rs$|/)|mcp_(bridge|login)\.rs$)'
  sensitive+='|crates/imperium-(cloud-client/src/key|client/src/tls|github/src/secret)\.rs$'
  sensitive+='|crates/imperium-web/src/browser/proxy/'
  sensitive+='|crates/imperium-local/src/(runtime_shared/|runtime_update\.rs$|runtime/download\.rs$)'
  sensitive+='|apps/desktop/src-tauri/(capabilities/|permissions/|linux/|tauri\.conf\.json$|entitlements\.plist$'
  sensitive+='|src/(main|update|plugin_approval|mod_frames|runtime_call)\.rs$)'
  sensitive+='|apps/desktop/src/(mods/|daemon/userCall\.ts$|editor/preview/sanitize\.ts$|shared/openExternal\.ts$))'
  # Files that hold an authority decision: project trust, the safety floor, permission modes and
  # session allowances, tool refusal, and who may reach a listener or receive a token.
  sensitive+='|^crates/imperium-core/src/((mcp|automerge|agent_files|plugin_suggestions|eval)\.rs$|(writers|review)(\.rs$|/)'
  sensitive+='|openai/|files/judge\.rs$|state/(harness|merge|agent_config|environments)\.rs$'
  sensitive+='|initiative/(run|watch)\.rs$|autofix/(fix|review/work)\.rs$|llama_runtime/update\.rs$)'
  sensitive+='|^crates/imperium-engine/src/((agent|skill_invocation|turn_changes)\.rs$'
  sensitive+='|agent/(delegation|memory|parallel|script/program)\.rs$|session/(shared|run)\.rs$)'
  sensitive+='|^crates/imperium-config/src/(layers|settings/(extensions|remote))\.rs$'
  sensitive+='|^crates/imperium-(extensions/src/lib|client/src/lib|github/src/http|local/src/caller)\.rs$'
  sensitive+='|^crates/imperium-web/src/(archive|browser/tools)\.rs$'
  sensitive+='|^crates/imperium-(config/src/cloud_endpoint|api/src/cloud_host|core/src/autofix/(review/feedback|targets))\.rs$'
  # Source files named after what they guard, so that new ones are caught. Tests are left out.
  named='([Pp]ermission|[Pp]olic(y|ies)|[Aa]pproval|[Ss]andbox|[Cc]onfine|[Ss]ecret|[Cc]redential|[Tt]rust'
  named+='|[Oo][Aa]uth|[Pp]airing|Auth|Access|(Gate|Guard)([^a-z]|$)|[/_]token\.(rs|ts|py)$'
  named+='|[/_.-](auth([_./-]|[A-Z]|oriz|enticat)|access|(gate|guard|signature)s?([_./-]|[A-Z])))'

  if ! [[ "${DIFF_BASE:-}" =~ ^[0-9a-f]{40}$ ]] ||
    ! changed="$(git -c core.quotePath=false diff --name-only --no-renames "$DIFF_BASE" HEAD)" ||
    [[ -z "$changed" ]] || grep -qE "$sensitive" <<< "$changed" || grep -q '^"' <<< "$changed" ||
    [[ -n "$(grep -E '^(crates|apps|packages|harnesses|sidecars|deploy|mods)/' <<< "$changed" |
      grep -vE '/(tests?|e2e)/' | grep -E "$named")" ]]; then
    security=true
  fi
fi

printf 'security=%s\n' "$security"
