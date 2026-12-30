#!/usr/bin/env bash
# The `CI gate` job's verdict. NEEDS is `toJSON(needs)` of the gate job: each job's result and the
# detect job's outputs. It fails when:
#   - detect, docs, workflows or source branch did not succeed;
#   - a release node did not get the light set, or did not run its lint/type checks;
#   - a merge-train push did not request full coverage;
#   - detect's `code` is not `true`, unless it is `false` with `docs_only=true` and
#     `base_green=true` (the documentation fast path);
#   - a build or test job whose code exists did not succeed while `code=true`, or ran when it should
#     have been skipped;
#   - any other job neither succeeded nor was skipped on the fast path;
#   - lint failed, was cancelled or was skipped when required;
# A matrix job with a macOS leg that did not succeed is judged by the run's job list instead, on its
# Linux and Windows legs: a macOS leg that never gets a runner leaves the whole job `abandoned`,
# continue-on-error or not. Every such leg must have succeeded and every expected one be there.
#   - a draft pull request (detect's draft=true, heavy=false) ran a build or test job: a draft runs
#     detect, lint, docs, workflows and the source check only, and full CI starts when it is marked
#     ready for review.
# Heavy jobs can skip only when their code is absent, the docs or draft rule applies, or the
# release node defers them to the train PR. Needs jq.
#
# A change that touches a sensitive path (detect's train_security=true, detect-train.sh) without the
# `security` label is not a failure: a warning and the job summary say that it needs a security
# review and a merge by hand.
#
# OS_FAMILIES (space separated job names, set only on a pull request into experimental): jobs whose OS
# legs gate-any-os.sh judges (at least one green leg) instead; they are not among the gate's needs, so
# they are not checked here. INFORMATIONAL (space separated job names, likewise only on a pull request
# into experimental): jobs that report but do not gate there, left out of the gate's needs and
# not checked here (gate-any-os.sh requires some of them for a `security` pull request). Everything
# else, the OS-independent jobs, is checked as above.
set -euo pipefail

needs="${NEEDS:?NEEDS must hold toJSON(needs)}"
failed=0
fail() {
  echo "::error::$*"
  failed=1
}
result() { jq -r --arg job "$1" '.[$job].result // "missing"' <<< "$needs"; }
output() { jq -r --arg key "$1" '.detect.outputs[$key] // ""' <<< "$needs"; }

for job in detect docs workflows source; do
  got="$(result "$job")"
  if [ "$got" != success ]; then fail "$job: $got"; fi
done

code="$(output code)"
fast=false
case "$code" in
  true) ;;
  false)
    if [ "$(output docs_only)" = true ] && [ "$(output base_green)" = true ]; then
      fast=true
    else
      fail "detect gave code=false without docs_only=true and base_green=true"
    fi
    ;;
  *) fail "detect gave no code output (got '$code')" ;;
esac

train_light="$(output train_light)"
train_security="$(output train_security)"
if [ "${TRAIN_PUSH:-false}" = true ]; then
  if [ "$code" != true ] || [ "$(output heavy)" != true ] || [ "$(output docs_only)" != false ] ||
    [ "$(output draft)" != false ] || [ "$train_light" = true ] || [ "$(output presence)" != true ]; then
    fail "detect did not request full CI for the merge-train push"
  fi
fi
if [ "${TRAIN_NODE:-false}" = true ]; then
  case "$train_light:$train_security" in
    true:true | true:false) ;;
    *) fail "detect did not give the light checks to a release-train pull request" ;;
  esac
fi
if [ "$train_security" = true ] && [ "${SECURITY_LABEL:-false}" != true ]; then
  notice='This pull request touches a security-sensitive path (or its changes could not be read): it needs a security review and a merge by hand.'
  echo "::warning::$notice"
  printf '%s\n' "$notice" >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
fi

# Heavy coverage requires code outside a draft or a release node.
# Tests without an explicit heavy output fall back to code.
heavy_run="$(output heavy)"
if [ -z "$heavy_run" ]; then heavy_run="$code"; fi
light=false
if [ "$train_light" = true ] && [ "$heavy_run" != false ]; then
  fail "the release node should skip its build and test suite"
fi
if [ "$code" = true ] && [ "$heavy_run" != true ]; then
  if [ "$(output draft)" = true ] || [ "$train_light" = true ]; then
    light=true
  else
    fail "detect gave heavy=$heavy_run for code=true without a draft or release node"
  fi
fi

# A release-node pull request that touches Rust code or the protocol types also needs proof that the
# lint job compared them (its `protocol` output): a skipped step leaves none.
if [ "${TRAIN_NODE:-false}" = true ]; then
  case "$(output protocol)" in
    false) ;;
    true)
      checked="$(jq -r '.lint.outputs.protocol // ""' <<< "$needs")"
      if [ "$(result lint)" != success ] || [ "$checked" != true ]; then
        fail "protocol types: lint $(result lint), check output '$checked', expected a passed check"
      fi
      ;;
    *) fail "detect did not say whether a release-node pull request needs the protocol check" ;;
  esac
fi

# Linux lint must pass whenever it owns the Linux leg, including Linux-only runs.
lint="$(result lint)"
if { [ "${TRAIN_PUSH:-false}" = true ] || [ "${TRAIN_NODE:-false}" = true ] || [ "$(output lint_first)" = true ]; } &&
  [ "$code" = true ] && [ "$(output rust)" = true ]; then
  if [ "$lint" != success ]; then fail "lint: $lint, expected success"; fi
elif [ "$lint" != success ] && [ "$lint" != skipped ]; then
  fail "lint: $lint"
fi

# Each build or test job, and the detect output that says whether its code exists (presence: the
# change touches the plugin approval paths; server: deploy/server exists and the change touches what
# the image is built from; remote_proto: the relay protocol's fuzz target exists and the change
# touches the crate).
# The run's jobs, tab separated name, status, conclusion. JOBS_FILE (tests) replaces the API.
jobs_tsv() {
  if [ -n "${JOBS_FILE:-}" ]; then
    cat "$JOBS_FILE"
  else
    gh api --paginate "repos/${REPO:?}/actions/runs/${RUN_ID:?}/jobs?per_page=100&filter=latest" \
      --jq '.jobs[] | [.name, .status, (.conclusion // "")] | @tsv'
  fi
}

# Whether only macOS legs keep job $1 from succeeding. Every expected Linux and Windows leg is named:
# from the matrix detect gave (rust, limits, clippy) or as fixed in ci.yml; anything unknown fails.
only_macos_failed() {
  local job="$1" matrix='' expected='' listed legs os name
  case "$job" in
    rust | limits | clippy)
      if [ "$job" = clippy ]; then matrix="$(output clippy_os)"; else matrix="$(output rust_os)"; fi
      matrix="$(jq -r '.[] | select(startswith("macos") | not)' <<< "$matrix" 2>/dev/null)" || return 1
      [ -n "$matrix" ] || return 1
      # Only clippy leaves Linux to `lint`.
      [[ "$matrix" == *ubuntu* ]] || [ "$job" = clippy ] || return 1
      while IFS= read -r os; do
        os="${os%$'\r'}"
        if [ "$job" = rust ]; then
          expected+="rust ($os, 1)"$'\n'"rust ($os, 2)"$'\n'
        else
          expected+="$job ($os)"$'\n'
        fi
      done <<< "$matrix"
      ;;
    script-worker) expected=$'script-worker (ubuntu-22.04)\nscript-worker (ubuntu-24.04-arm)\nscript-worker (windows-latest)' ;;
    python-cas) expected=$'python-cas (ubuntu-latest)\npython-cas (windows-latest)' ;;
    presence-e2e) expected=$'presence-e2e / presence e2e (linux)\npresence-e2e / presence check on a headless runner (windows-latest)' ;;
    *) return 1 ;;
  esac
  listed="$(jobs_tsv)" || return 1
  listed="$(awk -F'\t' -v j="$job" '$1 == j || index($1, j " (") == 1 || index($1, j " / ") == 1' <<< "$listed")"
  # A macOS leg must be what failed, or the reason is something else.
  awk -F'\t' '$1 ~ /macos/ && $3 != "success" { found = 1 } END { exit !found }' <<< "$listed" || return 1
  legs="$(awk -F'\t' '$1 !~ /macos/' <<< "$listed")"
  [ -n "$legs" ] || return 1
  awk -F'\t' '$2 != "completed" || $3 != "success" { bad = 1 } END { exit bad }' <<< "$legs" || return 1
  while IFS= read -r name; do
    [ -z "$name" ] || awk -F'\t' -v n="$name" '$1 == n { found = 1 } END { exit !found }' <<< "$legs" || return 1
  done <<< "$expected"
}

heavy='clippy:clippy snapshots:rust rust:rust deny:rust script-worker:rust limits:rust limits-dbus:rust confine-24:rust sandbox-noble:rust web:web web-e2e:web python:python
python-media-models:python_media_models python-cas:python_cas harnesses:harnesses presence-e2e:presence server:server
remote-proto-fuzz:remote_proto'
known='detect docs workflows source lint'
for pair in $heavy; do
  job="${pair%%:*}"
  known+=" $job"
  case " ${OS_FAMILIES:-} ${INFORMATIONAL:-} " in *" $job "*) continue ;; esac
  if [ "$code" = true ] && [ "$heavy_run" = true ] && [ "$(output "${pair#*:}")" = true ]; then want=success; else want=skipped; fi
  if [ "$train_light" = true ] && [ "$code" = true ] && [ "$job" = web ] && [ "$(output web)" = true ]; then
    want=success
  fi
  got="$(result "$job")"
  if [ "$got" != "$want" ]; then
    if [ "$want" = success ] && [ "$got" != skipped ] && only_macos_failed "$job"; then
      echo "::warning::$job: $got, from macOS alone; every Linux and Windows leg passed (macOS blocks nothing)."
    else
      fail "$job: $got, expected $want"
    fi
  fi
done

# A job not listed here: success, or skipped only on the fast path.
while IFS= read -r job; do
  case " $known " in *" $job "*) continue ;; esac
  got="$(result "$job")"
  if [ "$got" = success ] || { [ "$got" = skipped ] && { [ "$fast" = true ] || [ "$light" = true ]; }; }; then continue; fi
  fail "$job: $got"
done < <(jq -r 'keys[]' <<< "$needs")

if [ "$failed" = 1 ]; then exit 1; fi
if [ "$fast" = true ]; then
  echo "All required checks passed; the build and test jobs were skipped: documentation only, on a base that passed CI."
elif [ "$train_light" = true ]; then
  echo "Release node lint, type and documentation checks passed. Full CI runs on the train PR."
elif [ "$light" = true ]; then
  echo "Draft pull request: detect, lint, docs and the source check passed; the build and test jobs run once it is marked ready for review."
else
  echo "All required checks passed or were not applicable."
fi
