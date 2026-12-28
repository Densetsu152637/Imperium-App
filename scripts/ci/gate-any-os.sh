#!/usr/bin/env bash
# The OS-matrix half of the `CI gate` on a pull request into `experimental`: each family of
# OS-specific jobs (rust, limits, ...) needs AT LEAST ONE green OS leg, and the gate does not wait for
# the other legs once one has passed. `needs:` cannot do that (it waits for every leg of a job), so
# the gate job leaves the families out of its `needs` and this script reads the run's own job list
# (actions: read, the workflow's GITHUB_TOKEN) until every family has a verdict:
#   - a leg concluded `success`            -> the family passes now; slower or stuck legs are ignored;
#   - every leg completed, none succeeded  -> the family fails (a skipped leg counts as not green);
#   - otherwise (a leg running or queued, or no leg listed yet) -> wait, until the deadline.
# A macOS leg is left out: macOS blocks nothing, so it neither fails a family nor passes one.
# Legs of a family are the jobs named `<family>` or `<family> (...)` (a matrix leg per OS of ONE test)
# or `<family> / ...` (a reusable workflow's jobs). Only like-for-like legs belong to a family: a test
# that runs on one OS only, or a different test per OS, is not a family but a REQUIRED_JOBS entry,
# an exact job name that must succeed. The caller names the families that should run in FAMILIES (those
# whose code exists and was not skipped by the documentation fast path). Pushes, merge groups, pull requests
# into main and tags never come here: their gate (gate.sh) needs every leg.
#
# A security-boundary pull request (the `security` label) is stricter, by the owner's merge rule: each
# family in BOTH_OS_FAMILIES needs a green Linux leg (a job whose name has `ubuntu`) AND a green
# Windows leg (`windows`), and fails when either OS finished with none green or never ran. The
# caller names those families only when the pull request carries the label (SECURITY=true; the script
# also reads the label live from the pull request, PR_NUMBER, so a label added after the run started
# is enforced too, and fails the gate if the Windows legs did not run: push again or re-run).
#
# A release train's own pull request (FULL_TRAIN=true) is stricter still, whatever paths changed and
# with or without the label: the Rust, script-worker and limits families need Linux and Windows, and
# Linux and Windows clippy, deny, confine, sandbox-noble and limits-dbus must succeed, and the Linux presence test when it
# applies (PRESENCE=true).
#
# Env: PRESENCE (`true` when the presence test applies; read with FULL_TRAIN), FAMILIES (`;` separated; empty passes at once), REQUIRED_JOBS (`;` separated exact job names that
#      must succeed, e.g. a Linux-only end-to-end test), SECURITY (`true` for a security-labelled pull
#      request), BOTH_OS_FAMILIES (`;` separated, the families that then need Linux and Windows green),
#      PR_NUMBER (reads the live labels), REPO, RUN_ID, GH_TOKEN (gh reads the jobs and the labels),
#      POLL_SECONDS (default 30), DEADLINE_SECONDS (default 7200).
# Test hook: JOBS_FILE holds tab separated "name status conclusion" lines instead of the API, and the
#      script judges them once: exit 0 pass, 1 a family failed, 2 still pending.
set -euo pipefail

split() { tr ';' '
' <<< "$1" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//' | grep . || true; }
families="$(split "${FAMILIES:-}")"
required="$(split "${REQUIRED_JOBS:-}")"
poll="${POLL_SECONDS:-30}"
deadline=$((SECONDS + ${DEADLINE_SECONDS:-7200}))

both="$(split "${BOTH_OS_FAMILIES:-}")"
security="${SECURITY:-false}"
# The label may have been added after this run started: read it live (not in the test hook mode).
if [ "$security" != true ] && [ -n "${PR_NUMBER:-}" ] && [ -z "${JOBS_FILE:-}" ]; then
  # Fails closed: labels that cannot be read count as the security label.
  if ! labels="$(gh api "repos/${REPO:?}/issues/${PR_NUMBER}/labels" --jq '.[].name')"; then
    echo "::warning::could not read the pull request's labels; requiring Windows and Linux both."
    labels=security
  fi
  if grep -qx security <<< "$labels"; then
    security=true
    echo "The pull request is labelled security: Windows and Linux must both be green."
  fi
fi
if [ "${FULL_TRAIN:-false}" = true ]; then
  security=true
  full_families='rust;script-worker;limits'
  families="$(split "${FAMILIES:-};$full_families" | sort -u)"
  both="$(split "${BOTH_OS_FAMILIES:-};$full_families" | sort -u)"
  full_jobs='clippy (ubuntu-22.04);clippy (windows-latest);deny;confine (ubuntu-24.04);sandbox-noble;limits-dbus'
  if [ "${PRESENCE:-false}" = true ]; then full_jobs+=';presence-e2e / presence e2e (linux)'; fi
  required="$(split "${REQUIRED_JOBS:-};$full_jobs" | sort -u)"
fi
if [ "$security" != true ]; then both=''; fi
# Windows clippy is a job of its own, and REQUIRED_JOBS follows the labels of the run's event: a
# `security` label read live requires it here too, wherever the Windows `rust` leg is required.
if [ "$security" = true ] && grep -qxF rust <<< "$families"; then
  required="$(split "$(printf '%s\n' "$required" 'clippy (windows-latest)' | awk '!seen[$0]++' | paste -sd ';' -)")"
fi

jobs_tsv() {
  if [ -n "${JOBS_FILE:-}" ]; then
    cat "$JOBS_FILE"
  else
    gh api --paginate "repos/${REPO:?}/actions/runs/${RUN_ID:?}/jobs?per_page=100&filter=latest" \
      --jq '.jobs[] | [.name, .status, (.conclusion // "")] | @tsv'
  fi
}

# one_leg_per_os: the shards of an OS (`rust (ubuntu-22.04, 1)`, `rust (ubuntu-22.04, 2)`) as the one
# leg `rust (ubuntu-22.04)`: green only when every shard is, failed as soon as one finished otherwise.
one_leg_per_os() {
  awk -F'\t' 'BEGIN { OFS = "\t" }
    NF {
      name = $1; sub(/, [0-9]+\)$/, ")", name)
      total[name]++
      if ($3 == "success") ok[name]++
      else if ($2 == "completed") bad[name]++
    }
    END {
      for (name in total) {
        if (ok[name] == total[name]) print name, "completed", "success"
        else if (bad[name]) print name, "completed", "failure"
        else print name, "in_progress", ""
      }
    }'
}

# judge: prints one line per family and sets verdict to pass, fail or pending.
judge() {
  local tsv fam job legs ok done total
  tsv="$(jobs_tsv)"
  verdict=pass
  while IFS= read -r fam; do
    [ -n "$fam" ] || continue
    legs="$(awk -F'\t' -v f="$fam" '$1 == f || index($1, f " (") == 1 || index($1, f " / ") == 1' <<< "$tsv" | grep -v macos | one_leg_per_os || true)"
    total="$(grep -c . <<< "$legs" || true)"
    ok="$(awk -F'\t' '$3 == "success"' <<< "$legs" | grep -c . || true)"
    done="$(awk -F'\t' '$2 == "completed"' <<< "$legs" | grep -c . || true)"
    if grep -qxF "$fam" <<< "$both"; then
      # Both OSes: Linux and Windows each need a green leg; a missing leg fails once the family is done.
      local os verdict_os
      for os in ubuntu windows; do
        verdict_os="$(awk -F'	' -v f="$os" '
          index($1, f) { total++; if ($3 == "success") ok++; if ($2 == "completed") done++ }
          END { if (ok > 0) print "pass"; else if (total > 0 && done == total) print "fail"; else print "wait" }' <<< "$legs")"
        if [ "$verdict_os" = wait ] && [ "$total" -gt 0 ] && [ "$done" -eq "$total" ]; then verdict_os=missing; fi
        case "$verdict_os" in
          pass) echo "$fam: $os leg green (security: both OSes required)" ;;
          fail)
            echo "::error::$fam: no $os leg passed (security pull requests need Windows and Linux green)"
            verdict=fail
            ;;
          missing)
            echo "::error::$fam: no $os leg ran (security pull requests need Windows and Linux green; push again or re-run so detect sees the label)"
            verdict=fail
            ;;
          *)
            echo "$fam: waiting for the $os leg (security)"
            [ "$verdict" = fail ] || verdict=pending
            ;;
        esac
      done
    elif [ "$ok" -gt 0 ]; then
      echo "$fam: passed ($ok of $total legs green; the rest are informational)"
    elif [ "$total" -gt 0 ] && [ "$done" -eq "$total" ]; then
      echo "::error::$fam: no OS leg passed ($total legs finished)"
      verdict=fail
    else
      echo "$fam: waiting ($done of $total legs finished, none green)"
      [ "$verdict" = fail ] || verdict=pending
    fi
  done <<< "$families"
  while IFS= read -r job; do
    [ -n "$job" ] || continue
    legs="$(awk -F'	' -v j="$job" '$1 == j' <<< "$tsv")"
    if awk -F'	' '$3 == "success"' <<< "$legs" | grep -q .; then
      echo "$job: passed (required)"
    elif awk -F'	' '$2 == "completed"' <<< "$legs" | grep -q .; then
      echo "::error::$job: required job did not succeed"
      verdict=fail
    else
      echo "$job: waiting (required)"
      [ "$verdict" = fail ] || verdict=pending
    fi
  done <<< "$required"
}

while :; do
  judge
  case "$verdict" in
    pass) echo "Every OS-specific family has a green leg."; exit 0 ;;
    fail) exit 1 ;;
  esac
  if [ -n "${JOBS_FILE:-}" ]; then exit 2; fi
  if [ "$SECONDS" -ge "$deadline" ]; then
    echo "::error::the OS-specific families still had no green leg at the deadline"
    exit 1
  fi
  sleep "$poll"
done
