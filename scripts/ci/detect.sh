#!/usr/bin/env bash
# Report which parts of the repository exist, whether the change touches plugin approval's presence
# check (which the presence end-to-end test then gates) and whether it is more than documentation,
# as GitHub Actions step outputs. DIFF_BASE is the commit the change is compared with; empty or
# unreadable means "run it". EVENT_NAME is the workflow's event; only pull_request and merge_group
# may skip the code jobs, and only when base-green.sh (beside this script, given BASE_SHA, HEAD_SHA,
# GITHUB_REPOSITORY and GH_TOKEN) says the commit the change branched from passed CI.
set -euo pipefail

out="${GITHUB_OUTPUT:-/dev/stdout}"
has() { if [ -e "$1" ]; then echo true; else echo false; fi; }
{
  echo "rust=$(has Cargo.toml)"
  echo "python=$(has sidecars/media/pyproject.toml)"
  echo "desktop=$(has apps/desktop/src-tauri/tauri.conf.json)"
  echo "harnesses=$(has harnesses/RATIO_REV)"
} >> "$out"

# The server image job (deploy/server) runs when the image's files exist and the change touches what
# the image is built from: its own folder, the Rust crates and lock the release binaries come from,
# the packaging script, the pins the compose overrides must match, and the workflow or this script.
server_exists="$(has deploy/server/Dockerfile)"
server_paths='^('
server_paths+='deploy/server/|crates/|Cargo\.lock|Cargo\.toml|rust-toolchain\.toml|policy/|pets/|'
server_paths+='runtimes/llama-cpp\.env|runtimes/vllm\.env|scripts/ci/package-cli\.sh|scripts/ci/check-glibc-baseline\.sh|scripts/ci/smoke-server\.sh|scripts/ci/smoke-model\.py|'
server_paths+='scripts/ci/install-linux-deps\.sh|scripts/ci/detect\.sh|\.github/workflows/ci\.yml'
server_paths+=')'

# The relay wire protocol's fuzz job (10 minutes of cargo fuzz) runs when the crate's fuzz target
# exists and the change touches the crate (its fuzz target included), the fuzz script, the workflow
# or this script. A change to the lockfile or toolchain alone does not run it: the nightly workflow
# (nightly.yml) fuzzes the protocol on whatever the lock then holds.
remote_proto_exists="$(has crates/imperium-remote-proto/fuzz/Cargo.toml)"
remote_proto_paths='^('
remote_proto_paths+='crates/imperium-remote-proto/|'
remote_proto_paths+='scripts/ci/fuzz-remote-proto\.sh|scripts/ci/detect\.sh|\.github/workflows/ci\.yml'
remote_proto_paths+=')'

# Pull requests into experimental only (a push, a merge group, a pull request into main and a tag run
# everything that exists):
# - the CAS sidecar's checks (three OS legs of Python) run when the sidecar, the scripts it runs
#   through, this script or the workflow change;
# - the web job (lint, typecheck, unit tests and the end-to-end journeys in Chromium and WebKit) runs
#   when the interface, the shared packages, the workspace's package files, its script, this script,
#   the workflow or any JavaScript or TypeScript file (the lint's scope) change (the generated
#   protocol types live in packages/).
python_cas_exists="$(has sidecars/cas/pyproject.toml)"
python_cas_paths='^('
python_cas_paths+='sidecars/cas/|scripts/check-python\.sh|scripts/limited\.sh|'
python_cas_paths+='sidecars/cas\.lock\.json|scripts/sync-cas(\.test)?\.mjs|'
python_cas_paths+='scripts/ci/detect\.sh|\.github/workflows/ci\.yml'
python_cas_paths+=')'
# - the real speech pipeline's checks (PyTorch and the Kokoro weights) run when the media sidecar,
#   this script or the workflow change.
python_media_models_exists="$(has sidecars/media/src/imperium_media/pipelines/kokoro.py)"
python_media_models_paths='^(sidecars/media/|scripts/ci/detect\.sh|\.github/workflows/ci\.yml)'
web_exists="$(has package.json)"
web_paths='^('
web_paths+='apps/desktop/|packages/|package\.json|pnpm-lock\.yaml|pnpm-workspace\.yaml|'
web_paths+='scripts/check-web\.sh|scripts/ci/detect\.sh|\.github/workflows/ci\.yml|'
# The paradigm lint covers JavaScript and TypeScript anywhere, not only under the folders above.
web_paths+='.*\.[cm]?[jt]sx?$'
web_paths+=')'

# The Windows legs of the rust, limits and script-worker families. Everywhere but a pull request
# into experimental they always run. On one, a normal change needs only Linux (the owner's merge rule
# of 2026-12-20: the standardised tests on one OS); Windows runs when the change touches code that
# differs per OS (the limits, terminal, sandbox, tools, local-model and script-worker crates, the
# desktop shell, the toolchain, the CI scripts and workflows, the nextest configuration; the auto-mode command screen of the
# policy crate with the shell reader and read-only set it reads through, and its tests, which on
# Windows check it against the real cmd and NTFS), or the pull request carries the
# `security` label (gate-any-os.sh then requires Windows and Linux green). PR_LABELS is the JSON list
# of the pull request's label names.
windows_paths='^('
windows_paths+='crates/imperium-(limits|lsp|pty|sandbox|tools|local|script-worker)/|'
windows_paths+='crates/imperium-policy/(src/(auto_scope/|rules/|read_only\.rs)|tests/(screen_|auto_corpus))|'
windows_paths+='apps/desktop/src-tauri/|Cargo\.toml|rust-toolchain\.toml|\.cargo/|deny\.toml|'
windows_paths+='scripts/ci/|scripts/check-rust\.sh|scripts/limited\.sh|\.config/|\.github/workflows/'
windows_paths+=')'

# The paths the presence end-to-end test covers (.github/workflows/presence-e2e.yml): the approval
# flow, what it is built and run with, and this detection itself.
presence_paths='^('
presence_paths+='\.github/workflows/presence-e2e\.yml|\.github/workflows/ci\.yml|'
presence_paths+='scripts/ci/presence-e2e/|scripts/ci/detect\.sh|scripts/ci/install-linux-deps\.sh|'
presence_paths+='crates/imperium-core/src/app_identity/|crates/imperium-core/src/plugin_records\.rs|'
presence_paths+='crates/imperium-core/src/rpc/config\.rs|crates/imperium-core/src/server\.rs|'
presence_paths+='crates/imperium-core/src/plugin_install\.rs|crates/imperium-extensions/src/plugins\.rs|crates/imperium-extensions/src/plugins/|'
presence_paths+='crates/imperium-ipc/|'
presence_paths+='apps/desktop/src-tauri/src/plugin_approval\.rs|apps/desktop/src-tauri/src/main\.rs|'
presence_paths+='apps/desktop/src-tauri/capabilities/|apps/desktop/src-tauri/tauri\.conf\.json|'
presence_paths+='apps/desktop/src-tauri/src/(file_write|webview2_policy|mod_latch)\.rs|'
presence_paths+='apps/desktop/src/(editor|files)/|apps/desktop/src/panels/FilesPanel\.tsx|'
presence_paths+='crates/imperium-lsp/|crates/imperium-core/src/lang/|crates/imperium-core/src/rpc/lang\.rs|'
presence_paths+='apps/desktop/src-tauri/linux/|Cargo\.lock'
presence_paths+=')'
# Documentation-only changes skip the build and test jobs when their base passed CI: every changed
# path is a Markdown file under docs/ that was added or modified. Nothing builds from or tests
# against docs/. Anything else is code: other Markdown (policy/ is compiled in, prompts are read by
# tests, a root AGENTS.md is read as project notes), other files under docs/, licences, workflows,
# scripts and harnesses. So is any deletion, type change or rename (read as a delete and an add).
docs_only_paths='^docs/.+[.]md$'
presence=true
server="$server_exists"
remote_proto="$remote_proto_exists"
python_cas="$python_cas_exists"
python_media_models="$python_media_models_exists"
web="$web_exists"
windows=true
code=true
docs_only=false
base_green=false
summary='no change set to classify, so everything runs'
base="${DIFF_BASE:-}"
if [[ "${EVENT_NAME:-}" == push && "${GITHUB_REF:-}" == refs/heads/train/* ]]; then
  # The temporary merge train validates the entire combined tree, regardless of changed paths.
  base=''
  summary='merge train push, so everything runs'
fi
if [ -n "$base" ] && [ "$base" != 0000000000000000000000000000000000000000 ] &&
  { git cat-file -e "$base^{commit}" 2>/dev/null || git fetch -q --no-tags --depth=1 origin "$base" 2>/dev/null; }; then
  # Without rename detection, a moved file lists its old path too, so moving watched code away
  # still runs the test.
  if git diff --name-only --no-renames "$base" HEAD | grep -qE "$presence_paths"; then
    presence=true
  else
    presence=false
  fi
  if [ "$server_exists" = true ] && ! git diff --name-only --no-renames "$base" HEAD | grep -qE "$server_paths"; then
    server=false
  fi
  if [ "$remote_proto_exists" = true ] &&
    ! git diff --name-only --no-renames "$base" HEAD | grep -qE "$remote_proto_paths"; then
    remote_proto=false
  fi
  if [ "${EVENT_NAME:-}" = pull_request ]; then
    names="$(git diff --name-only --no-renames "$base" HEAD)"
    # Only a pull request into experimental is filtered; one into main runs everything (full green).
    if [ "${BASE_REF:-}" = experimental ]; then
      if [ "$python_cas_exists" = true ] && ! grep -qE "$python_cas_paths" <<< "$names"; then
        python_cas=false
      fi
      if [ "$python_media_models_exists" = true ] && ! grep -qE "$python_media_models_paths" <<< "$names"; then
        python_media_models=false
      fi
      if [ "$web_exists" = true ] && ! grep -qE "$web_paths" <<< "$names"; then
        web=false
      fi
      if grep -qE "$windows_paths" <<< "$names" || grep -q '"security"' <<< "${PR_LABELS:-}"; then
        windows=true
      else
        windows=false
      fi
    fi
  fi
  # Only a pull request or a merge group may skip the code jobs.
  # An empty or unreadable diff runs everything too, and so does a path git has to quote.
  case "${EVENT_NAME:-}" in
    pull_request | merge_group)
      if changed="$(git diff --name-status --no-renames "$base" HEAD)" && [ -n "$changed" ]; then
        # The first line that is not an added or modified Markdown file under docs/.
        first_code="$(awk -F '	' -v docs="$docs_only_paths"           '!(($1 == "A" || $1 == "M") && $2 ~ docs) { print $1 " " $2; exit }' <<< "$changed")"
        summary="$(printf '%s\n' "$changed" | wc -l | tr -d ' ') changed paths; first non-docs path: ${first_code:-none}"
        if [ -z "$first_code" ]; then
          docs_only=true
          # Skip only when the commit the change branched from passed CI; any doubt runs everything.
          base_green="$(bash "$(dirname "$0")/base-green.sh" || true)"
          if [ "$base_green" = true ]; then
            code=false
          else
            base_green=false
            summary+="; its base has not passed CI, so everything runs"
          fi
        fi
      fi
      ;;
  esac
fi
{
  echo "presence=$presence"
  echo "server=$server"
  echo "remote_proto=$remote_proto"
  echo "python_cas=$python_cas"
  echo "python_media_models=$python_media_models"
  echo "web=$web"
  echo "windows=$windows"
  echo "docs_only=$docs_only"
  echo "base_green=$base_green"
  echo "code=$code"
} >> "$out"
# What was decided and why, in the step summary and the log.
echo "Change classification: code=$code docs_only=$docs_only base_green=$base_green (event ${EVENT_NAME:-none}): $summary" >&2
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  echo "Change classification: \`code=$code\` \`docs_only=$docs_only\` \`base_green=$base_green\` (event ${EVENT_NAME:-none}): $summary" >> "$GITHUB_STEP_SUMMARY"
fi
