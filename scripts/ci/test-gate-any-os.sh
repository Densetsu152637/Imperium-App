#!/usr/bin/env bash
# Tests gate-any-os.sh, the "at least one OS leg" half of the CI gate on a pull request into
# experimental, on hand-made job lists. Needs no network and no jq.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/gate-any-os.sh"
file="$(mktemp)"
trap 'rm -f "$file"' EXIT
t=$'\t'

# expect what want(0 pass, 1 fail, 2 pending) families < job lines on stdin
expect() {
  local what="$1" want="$2" families="$3" got=0
  cat > "$file"
  REQUIRED_JOBS="${REQUIRED_JOBS:-}" FULL_TRAIN="${FULL_TRAIN:-}" PRESENCE="${PRESENCE:-}" SECURITY="${SECURITY:-}" BOTH_OS_FAMILIES="${BOTH_OS_FAMILIES:-}" FAMILIES="$families" JOBS_FILE="$file" bash "$script" > /dev/null 2>&1 || got=$?
  if [ "$got" != "$want" ]; then
    echo "FAILED: $what: exit $got, expected $want" >&2
    exit 1
  fi
  echo "ok: $what: exit $got"
}

expect "one OS green, the others failed" 0 rust <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
rust (windows-latest)${t}completed${t}failure
rust (macos-latest)${t}completed${t}failure
EOF2
expect "one OS green, the others still running or queued (not waited for)" 0 rust <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
rust (windows-latest)${t}in_progress${t}
rust (macos-latest)${t}queued${t}
EOF2
expect "every OS failed or was cancelled" 1 rust <<EOF2
rust (ubuntu-22.04)${t}completed${t}failure
rust (windows-latest)${t}completed${t}cancelled
rust (macos-latest)${t}completed${t}failure
EOF2
expect "the only finished legs failed, one still runs" 2 rust <<EOF2
rust (ubuntu-22.04)${t}completed${t}failure
rust (windows-latest)${t}in_progress${t}
EOF2
expect "no leg listed yet" 2 rust < /dev/null
expect "a green macOS leg alone passes no family" 1 rust <<EOF2
rust (ubuntu-22.04)${t}completed${t}failure
rust (macos-latest)${t}completed${t}success
EOF2
expect "a running macOS leg is not waited for" 1 rust <<EOF2
rust (ubuntu-22.04)${t}completed${t}failure
rust (macos-latest)${t}in_progress${t}
EOF2
expect "one green shard is not a green OS" 1 rust <<EOF2
rust (ubuntu-22.04, 1)${t}completed${t}success
rust (ubuntu-22.04, 2)${t}completed${t}failure
EOF2
expect "an OS with a shard still running is waited for" 2 rust <<EOF2
rust (ubuntu-22.04, 1)${t}completed${t}success
rust (ubuntu-22.04, 2)${t}in_progress${t}
EOF2
expect "one OS with every shard green is enough" 0 rust <<EOF2
rust (ubuntu-22.04, 1)${t}completed${t}success
rust (ubuntu-22.04, 2)${t}completed${t}success
rust (windows-latest, 1)${t}completed${t}success
rust (windows-latest, 2)${t}completed${t}failure
EOF2
SECURITY=true BOTH_OS_FAMILIES=rust expect "security: a failed shard fails its OS" 1 rust <<EOF2
rust (ubuntu-22.04, 1)${t}completed${t}success
rust (ubuntu-22.04, 2)${t}completed${t}success
rust (windows-latest, 1)${t}completed${t}success
rust (windows-latest, 2)${t}completed${t}cancelled
EOF2
expect "a skipped family is not green" 1 rust <<EOF2
rust${t}completed${t}skipped
EOF2
expect "each family needs its own green leg" 1 "rust;limits" <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
limits (ubuntu-22.04)${t}completed${t}failure
limits (macos-latest)${t}completed${t}failure
EOF2
expect "a similarly named job is not a leg" 1 limits <<EOF2
limits-dbus${t}completed${t}success
limits (ubuntu-22.04)${t}completed${t}failure
EOF2
H="presence-e2e / presence check on a headless runner"
L="presence-e2e / presence e2e (linux)"
expect "a reusable workflow's headless legs form a family" 0 "$H" <<EOF2
${H} (macos-latest)${t}completed${t}failure
${H} (windows-latest)${t}completed${t}success
EOF2
REQUIRED_JOBS="$L" expect "the Linux-only e2e failed, a headless leg is green: fails" 1 "$H" <<EOF2
${L}${t}completed${t}failure
${H} (windows-latest)${t}completed${t}success
EOF2
REQUIRED_JOBS="$L" expect "the Linux-only e2e still runs: waits" 2 "$H" <<EOF2
${L}${t}in_progress${t}
${H} (windows-latest)${t}completed${t}success
EOF2
REQUIRED_JOBS="$L" expect "the Linux-only e2e and a headless leg passed" 0 "$H" <<EOF2
${L}${t}completed${t}success
${H} (windows-latest)${t}completed${t}success
${H} (macos-latest)${t}completed${t}failure
EOF2
REQUIRED_JOBS="$L" expect "the required job is missing: waits" 2 "" < /dev/null
expect "no families wanted" 0 "" < /dev/null

# A security-labelled pull request: the families in BOTH_OS_FAMILIES need a green Linux leg and a
# green Windows leg, not one of the two.
export BOTH_OS_FAMILIES="rust;limits;script-worker"
SECURITY=true expect "security: Linux and Windows green" 0 "rust" <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
rust (windows-latest)${t}completed${t}success
clippy (windows-latest)${t}completed${t}success
EOF2
SECURITY=true expect "security: Windows failed, Linux green" 1 "rust" <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
rust (windows-latest)${t}completed${t}failure
EOF2
SECURITY=true expect "security: Linux failed, Windows green" 1 "rust" <<EOF2
rust (ubuntu-22.04)${t}completed${t}failure
rust (windows-latest)${t}completed${t}success
EOF2
SECURITY=true expect "security: Windows still running, Linux green waits" 2 "rust" <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
rust (windows-latest)${t}in_progress${t}
EOF2
SECURITY=true expect "security: the Windows leg never ran" 1 "rust" <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
EOF2
SECURITY=true expect "security: the Linux leg never ran" 1 "rust" <<EOF2
rust (windows-latest)${t}completed${t}success
EOF2
SECURITY=true expect "security: the Linux leg still queued, Windows green waits" 2 "rust" <<EOF2
rust (ubuntu-22.04)${t}queued${t}
rust (windows-latest)${t}completed${t}success
EOF2
SECURITY=true expect "security: an arm Linux leg counts as Linux" 0 "script-worker" <<EOF2
script-worker (ubuntu-24.04-arm)${t}completed${t}success
script-worker (windows-latest)${t}completed${t}success
script-worker (ubuntu-22.04)${t}completed${t}failure
EOF2
SECURITY=true expect "security: one family fails, the other passes" 1 "rust;limits" <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
rust (windows-latest)${t}completed${t}success
limits (ubuntu-22.04)${t}completed${t}success
limits (windows-latest)${t}completed${t}failure
EOF2
SECURITY=true expect "security: a family not in the list still needs one leg" 0 "python-cas" <<EOF2
python-cas (ubuntu-latest)${t}completed${t}success
python-cas (windows-latest)${t}completed${t}failure
EOF2
SECURITY=true expect "security: a failed Windows clippy fails without REQUIRED_JOBS" 1 "rust" <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
rust (windows-latest)${t}completed${t}success
clippy (windows-latest)${t}completed${t}failure
EOF2
SECURITY=false expect "no security label: Windows failing is informational" 0 "rust" <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
rust (windows-latest)${t}completed${t}failure
EOF2
SECURITY= expect "no label set at all: one OS is enough" 0 "rust" <<EOF2
rust (ubuntu-22.04)${t}completed${t}success
EOF2
unset BOTH_OS_FAMILIES

# A release train's pull request: the full set gates even when the caller names nothing.
train_jobs() { # train_jobs <job to fail, or none>
  local job result
  for job in 'clippy (ubuntu-22.04)' 'clippy (windows-latest)' 'rust (ubuntu-22.04)' 'rust (windows-latest)' \
    'script-worker (ubuntu-22.04)' \
    'script-worker (windows-latest)' 'limits (ubuntu-22.04)' 'limits (windows-latest)' \
    deny 'confine (ubuntu-24.04)' sandbox-noble limits-dbus; do
    result=success
    if [ "$job" = "$1" ]; then result=failure; fi
    printf '%s\tcompleted\t%s\n' "$job" "$result"
  done
}
FULL_TRAIN=true expect "full train: everything green" 0 "" < <(train_jobs none)
for failing in 'clippy (ubuntu-22.04)' 'clippy (windows-latest)' 'rust (ubuntu-22.04)' 'rust (windows-latest)' 'script-worker (windows-latest)' \
  'limits (windows-latest)' deny 'confine (ubuntu-24.04)' sandbox-noble limits-dbus; do
  FULL_TRAIN=true expect "full train: $failing failed" 1 "" < <(train_jobs "$failing")
done
FULL_TRAIN=true expect "full train: no job listed yet" 2 "" < /dev/null
for job in 'rust (windows-latest)' 'limits (ubuntu-22.04)' deny sandbox-noble limits-dbus; do
  for result in skipped cancelled; do
    FULL_TRAIN=true expect "full train: $job $result" 1 "" < <(train_jobs none |
      awk -F'\t' -v j="$job" -v r="$result" 'BEGIN { OFS = "\t" } $1 == j { $3 = r } { print }')
  done
done
# A missing leg of a family fails once the family is done; a missing single job is waited for, so the
# gate never passes and fails at its deadline.
FULL_TRAIN=true expect "full train: rust Windows leg missing" 1 "" < <(train_jobs none | grep -v '^rust (windows-latest)')
for job in deny 'confine (ubuntu-24.04)' sandbox-noble limits-dbus; do
  FULL_TRAIN=true expect "full train: $job missing" 2 "" < <(train_jobs none | grep -vF "$job")
done
P="$L"
FULL_TRAIN=true PRESENCE=true expect "full train: the presence test passed" 0 "" < <(
  train_jobs none
  printf '%s\tcompleted\tsuccess\n' "$P"
)
FULL_TRAIN=true PRESENCE=true expect "full train: the presence test skipped" 1 "" < <(
  train_jobs none
  printf '%s\tcompleted\tskipped\n' "$P"
)
FULL_TRAIN=true PRESENCE=true expect "full train: the presence test missing" 2 "" < <(train_jobs none)

# gate-report.sh: every job that did not pass is named in the job summary, the gate jobs aside, and
# the script never fails.
report="$(dirname "$script")/gate-report.sh"
summary="$(mktemp)"
trap 'rm -f "$file" "$summary"' EXIT
printf '%s\tcompleted\t%s\n' 'web-e2e (1)' success 'web-e2e (3)' cancelled 'deny' failure \
  'sandbox-noble' timed_out 'server image (amd64)' skipped 'CI gate (experimental)' failure > "$file"
printf '%s\tin_progress\t\n' 'limits (windows-latest)' 'CI gate (experimental)' >> "$file"
: > "$summary"
JOBS_FILE="$file" GITHUB_STEP_SUMMARY="$summary" GATE_STATUS=success bash "$report" > /dev/null
for want in 'Informational jobs that did not pass' '`web-e2e (3)`: cancelled or stopped at its time limit' \
  '`deny`: failed' '`sandbox-noble`: timed out' '`limits (windows-latest)`'; do
  grep -qF -- "$want" "$summary" || { echo "FAILED: report: no '$want'" >&2; exit 1; }
done
if grep -qE 'web-e2e \(1\)|server image|CI gate \(' "$summary"; then
  echo "FAILED: report: names a passed, skipped or gate job" >&2
  exit 1
fi
echo "ok: report: names the failed, cancelled, timed out and unfinished jobs"
JOBS_FILE="$file.missing" GITHUB_STEP_SUMMARY="$summary" GATE_STATUS=success bash "$report" > /dev/null 2>&1
grep -qF 'could not be read' "$summary" || { echo "FAILED: report: unreadable jobs not said" >&2; exit 1; }
echo "ok: report: says when the jobs cannot be read"
