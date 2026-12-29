#!/usr/bin/env bash
# Tests gate.sh, the `CI gate` verdict, on hand-made `needs` objects: a skipped build or test job
# passes only when its code does not exist or on the documentation fast path. Run by ci.yml's
# detect job, and runnable locally (needs jq).
set -euo pipefail

gate="$(cd "$(dirname "$0")" && pwd)/gate.sh"
heavy='clippy snapshots rust deny script-worker limits limits-dbus confine-24 sandbox-noble web web-e2e python python-media-models python-cas harnesses presence-e2e server remote-proto-fuzz'

# needs code docs_only base_green heavy-result [job=result...]: a needs object with every heavy job
# at heavy-result, every component present, presence true, and the overrides applied.
needs() {
  local code="$1" docs_only="$2" base_green="$3" heavy_result="$4" json job
  shift 4
  json="$(jq -n --arg code "$code" --arg d "$docs_only" --arg b "$base_green" '{
    detect: {result: "success", outputs: {rust: "true", web: "true", python: "true", clippy: "true",
      python_cas: "true", python_media_models: "true", harnesses: "true", presence: "true", server: "true", remote_proto: "true", code: $code, docs_only: $d,
      base_green: $b, protocol: "false"}},
    docs: {result: "success", outputs: {}}, workflows: {result: "success", outputs: {}},
    source: {result: "success", outputs: {}}, lint: {result: "success", outputs: {}}}')"
  for job in $heavy; do
    json="$(jq --arg j "$job" --arg r "$heavy_result" '.[$j] = {result: $r, outputs: {}}' <<< "$json")"
  done
  for override in "$@"; do
    case "$override" in
      output:*)
        override="${override#output:}"
        json="$(jq --arg k "${override%%=*}" --arg v "${override#*=}" '.detect.outputs[$k] = $v' <<< "$json")"
        ;;
      lint-output:*)
        json="$(jq --arg v "${override#lint-output:}" '.lint.outputs.protocol = $v' <<< "$json")"
        ;;
      drop:*) json="$(jq --arg j "${override#drop:}" 'del(.[$j])' <<< "$json")" ;;
      *) json="$(jq --arg j "${override%%=*}" --arg r "${override#*=}" '.[$j] = {result: $r, outputs: {}}' <<< "$json")" ;;
    esac
  done
  printf '%s' "$json"
}

expect() {
  local what="$1" want="$2" got
  shift 2
  if TRAIN_PUSH="${TRAIN_PUSH:-false}" TRAIN_NODE="${TRAIN_NODE:-false}" SECURITY_LABEL="${SECURITY_LABEL:-false}" OS_FAMILIES="${OS_FAMILIES:-}" INFORMATIONAL="${INFORMATIONAL:-}" NEEDS="$(needs "$@")" bash "$gate" > /dev/null 2>&1; then got=pass; else got=fail; fi
  if [ "$got" != "$want" ]; then
    echo "FAILED: $what: got $got, expected $want" >&2
    exit 1
  fi
  echo "ok: $what: $got"
}

expect "lint covered the only active OS" pass true false false success output:clippy=false output:lint_first=true clippy=skipped
expect "Linux lint cannot skip in place of clippy" fail true false false success output:clippy=false output:lint_first=true clippy=skipped lint=skipped
expect "required Windows clippy cannot skip" fail true false false success output:clippy=true clippy=skipped

# A leg that never gets a runner leaves the whole needed job `abandoned`, continue-on-error or not: the
# gate then judges the run's job list, Linux and Windows legs only.
legs() { # legs <windows leg conclusion, or none>
  local os result shard
  for os in ubuntu-22.04 windows-latest macos-latest; do
    result=success
    [ "$os" = windows-latest ] && result="$1"
    [ "$os" = macos-latest ] && result=abandoned
    [ "$result" != none ] || continue
    for shard in 1 2; do
      printf 'rust (%s, %s)\tcompleted\t%s\n' "$os" "$shard" "$result"
    done
    printf '%s (%s)\tcompleted\t%s\n' limits "$os" "$result" clippy "$os" "$result" \
      script-worker "$os" "$result" python-cas "${os/22.04/latest}" "$result"
    [ "$os" != ubuntu-22.04 ] || printf 'script-worker (ubuntu-24.04-arm)\tcompleted\t%s\n' "$result"
  done
}
jobs_file="$(mktemp)"
trap 'rm -f "$jobs_file"' EXIT
both='["ubuntu-22.04","windows-latest","macos-latest"]'
for job in rust limits clippy script-worker python-cas; do
  for leg in success:pass abandoned:fail failure:fail cancelled:fail skipped:fail none:fail; do
    legs "${leg%:*}" > "$jobs_file"
    JOBS_FILE="$jobs_file" expect "$job abandoned, its Windows leg ${leg%:*}" "${leg#*:}" \
      true false false success "$job=abandoned" "output:rust_os=$both" "output:clippy_os=$both"
  done
done
legs success | grep -v '^script-worker (ubuntu-24.04-arm)' > "$jobs_file"
JOBS_FILE="$jobs_file" expect "the script worker's Linux ARM leg is missing" fail true false false success \
  script-worker=abandoned
legs success | grep -v '^rust (windows-latest, 2)' > "$jobs_file"
JOBS_FILE="$jobs_file" expect "a Windows shard is missing" fail true false false success \
  rust=abandoned "output:rust_os=$both"
legs success | grep -v '^rust (ubuntu' > "$jobs_file"
JOBS_FILE="$jobs_file" expect "the Linux legs are missing" fail true false false success \
  rust=abandoned "output:rust_os=$both"
legs success > "$jobs_file"
JOBS_FILE="$jobs_file" expect "no matrix to compare the legs with" fail true false false success rust=abandoned
JOBS_FILE="$jobs_file.none" expect "the job list cannot be read" fail true false false success \
  rust=abandoned "output:rust_os=$both"
legs success | grep -v macos > "$jobs_file"
JOBS_FILE="$jobs_file" expect "no macOS leg explains the result" fail true false false success \
  rust=abandoned "output:rust_os=$both"
P='presence-e2e / presence'
printf '%s\tcompleted\t%s\n' "$P e2e (linux)" success "$P check on a headless runner (windows-latest)" success \
  "$P check on a headless runner (macos-latest)" abandoned > "$jobs_file"
JOBS_FILE="$jobs_file" expect "the presence test's macOS check abandoned" pass true false false success \
  presence-e2e=abandoned
sed -i 's/(windows-latest)\tcompleted\tsuccess/(windows-latest)\tcompleted\tabandoned/' "$jobs_file"
JOBS_FILE="$jobs_file" expect "the presence test's Windows check abandoned" fail true false false success \
  presence-e2e=abandoned

expect "code, every job passed" pass true false false success
expect "code, a heavy job skipped" fail true false false success rust=skipped
expect "code, a heavy job failed" fail true false false success web=failure
expect "code, no clippy leg skips clippy" pass true false false success \
  clippy=skipped output:clippy=false
expect "code, clippy skipped although it has a leg" fail true false false success clippy=skipped
expect "code, clippy failed" fail true false false success clippy=failure
expect "code, stale snapshots fail" fail true false false success snapshots=failure
expect "code, a heavy job cancelled" fail true false false success deny=cancelled
expect "code, no presence change skips presence-e2e" pass true false false success \
  presence-e2e=skipped output:presence=false
expect "code, presence-e2e ran without a presence change" fail true false false success output:presence=false
expect "code, no CAS sidecar skips python-cas" pass true false false success \
  python-cas=skipped output:python_cas=false
expect "code, no server change skips the server job" pass true false false success \
  server=skipped output:server=false
expect "code, the server job ran without a server change" fail true false false success output:server=false
expect "code, no relay protocol change skips the fuzz job" pass true false false success \
  remote-proto-fuzz=skipped output:remote_proto=false
expect "code, the fuzz job ran without a relay protocol change" fail true false false success \
  output:remote_proto=false
expect "code, the fuzz job failed" fail true false false success remote-proto-fuzz=failure
expect "lint skipped (a push)" pass true false false success lint=skipped
expect "lint failed" fail true false false success lint=failure
expect "lint cancelled" fail true false false success lint=cancelled
expect "no lint result at all" fail true false false success lint=missing
# A draft pull request runs detect, lint, docs and the source check; the build and test jobs skip.
expect "draft, the heavy jobs skipped" pass true false false skipped output:heavy=false output:draft=true
expect "draft, a heavy job ran anyway" fail true false false skipped output:heavy=false output:draft=true rust=success
expect "draft, lint failed" fail true false false skipped output:heavy=false output:draft=true lint=failure
expect "draft, docs failed" fail true false false skipped output:heavy=false output:draft=true docs=failure
expect "no heavy jobs without a draft" fail true false false skipped output:heavy=false output:draft=false
expect "ready for review, the heavy jobs ran" pass true false false success output:heavy=true output:draft=false
expect "ready for review, a heavy job skipped" fail true false false success output:heavy=true output:draft=false rust=skipped
expect "fast path, everything heavy skipped" pass false true true skipped
expect "fast path, a heavy job ran anyway" fail false true true skipped rust=success
expect "code=false without docs_only" fail false false true skipped
expect "code=false without base_green" fail false true false skipped
expect "docs only on a red base, heavy jobs skipped" fail true true false skipped
expect "no code output" fail "" false false skipped
expect "detect failed" fail true false false success detect=failure
expect "docs failed" fail true false false success docs=failure
expect "an unknown job skipped off the fast path" fail true false false success extra=skipped
expect "an unknown job skipped on the fast path" pass false true true skipped extra=skipped
expect "an unknown job failed on the fast path" fail false true true skipped extra=failure
expect "an unknown job passed" pass true false false success extra=success

# A pull request into experimental: the OS-specific families are judged by gate-any-os.sh (tested in
# test-gate-any-os.sh) and are not in the gate's needs, so gate.sh must neither check nor miss them;
# every OS-independent job still has to pass.
fam='rust script-worker limits python-cas presence-e2e'
OS_FAMILIES="$fam" expect "experimental PR, every job passed" pass true false false success
OS_FAMILIES="$fam" expect "experimental PR, an OS family job failed (judged elsewhere)" pass true false false success rust=failure
OS_FAMILIES="$fam" expect "experimental PR, an OS-independent job failed" fail true false false success web=failure
OS_FAMILIES="$fam" expect "experimental PR, deny failed" fail true false false success deny=failure
OS_FAMILIES="$fam" expect "experimental PR, an OS-independent job skipped" fail true false false success server=skipped
OS_FAMILIES="$fam" expect "experimental PR, docs failed" fail true false false success docs=failure
OS_FAMILIES="$fam" expect "experimental PR, fast path" pass false true true skipped
expect "main PR, an OS family job failed" fail true false false success limits=failure

# A pull request into a release train gets the light checks, sensitive or not, labelled or not, and
# they have to actually run.
for sensitive in false true; do
  for label in false true; do
    what="release node (sensitive: $sensitive, security label: $label)"
    TRAIN_NODE=true SECURITY_LABEL="$label" expect "$what" pass true false false skipped \
      output:heavy=false output:train_light=true output:train_security="$sensitive" web=success
    TRAIN_NODE=true SECURITY_LABEL="$label" expect "$what skipped its web check" fail true false false skipped \
      output:heavy=false output:train_light=true output:train_security="$sensitive"
    TRAIN_NODE=true SECURITY_LABEL="$label" expect "$what skipped its Rust lint" fail true false false skipped \
      output:heavy=false output:train_light=true output:train_security="$sensitive" web=success lint=skipped
    TRAIN_NODE=true SECURITY_LABEL="$label" expect "$what ran a full suite" fail true false false skipped \
      output:heavy=false output:train_light=true output:train_security="$sensitive" web=success rust=success
  done
done
# A release node that touches Rust code or the protocol types has to prove the comparison ran: a
# failed, cancelled, skipped or missing lint job, or a skipped step, cannot pass.
node=(true false false skipped output:heavy=false output:train_light=true output:train_security=false
  web=success)
checked=(output:protocol=true lint-output:true)
TRAIN_NODE=true expect "protocol check passed" pass "${node[@]}" "${checked[@]}"
TRAIN_NODE=true expect "protocol check skipped" fail "${node[@]}" output:protocol=true
TRAIN_NODE=true expect "protocol check gave no pass" fail "${node[@]}" output:protocol=true lint-output:false
for result in failure cancelled skipped; do
  # Named after the override, which would otherwise reset the job's outputs.
  TRAIN_NODE=true expect "protocol check: lint $result" fail "${node[@]}" lint="$result" "${checked[@]}"
done
TRAIN_NODE=true expect "protocol check: lint missing" fail "${node[@]}" output:protocol=true drop:lint
TRAIN_NODE=true expect "protocol check required without Rust" fail "${node[@]}" output:protocol=true \
  output:rust=false rust=skipped
for answer in '' maybe; do
  TRAIN_NODE=true expect "release node without a protocol answer ('$answer')" fail "${node[@]}" \
    output:protocol="$answer"
done
TRAIN_NODE=true expect "release node that needs no protocol check" pass "${node[@]}"
expect "another pull request needs no protocol proof" pass true false false success output:protocol=

TRAIN_NODE=true expect "release node has no coverage classification" fail true false false success
TRAIN_NODE=true SECURITY_LABEL=true expect "release node was not given the light checks" fail true false false success \
  output:train_light=false output:train_security=true

# The train's own pull request into main, and any change that goes straight there: every job has to
# succeed, so a missing, skipped or cancelled one fails. test-gate-any-os.sh covers experimental.
for job in rust deny limits limits-dbus confine-24 sandbox-noble; do
  for result in skipped cancelled; do
    expect "full suites, $job $result" fail true false false success "$job=$result"
  done
  expect "full suites, $job missing" fail true false false success "drop:$job"
done

# An unlabelled pull request that touches a sensitive path is told so, in a warning and in the job
# summary, without failing the gate.
summary="$(mktemp)"
trap 'rm -f "$summary"' EXIT
# told <what> <yes|no> <security label> <train_security>
told() {
  local what="$1" want="$2" got=no
  : > "$summary"
  if ! GITHUB_STEP_SUMMARY="$summary" TRAIN_NODE=true SECURITY_LABEL="$3" \
    NEEDS="$(needs true false false skipped output:heavy=false output:train_light=true \
      output:train_security="$4" web=success)" bash "$gate" > /dev/null 2>&1; then
    echo "FAILED: $what: the gate failed" >&2
    exit 1
  fi
  if grep -qF 'needs a security review and a merge by hand' "$summary"; then got=yes; fi
  if [ "$got" != "$want" ]; then
    echo "FAILED: $what: summary notice $got, expected $want" >&2
    exit 1
  fi
  echo "ok: $what: notice $got"
}
told "unlabelled sensitive change" yes false true
told "labelled sensitive change" no true true
told "ordinary change" no false false

# The same pull request's informational jobs (supply chain, limits and sandbox jobs, the end-to-end
# journeys, the relay fuzz, the server image) report but do not gate; the standardised tests, lint,
# docs and the workflow check still do.
info='deny remote-proto-fuzz limits-dbus confine-24 sandbox-noble web-e2e server'
INFORMATIONAL="$info" OS_FAMILIES="$fam" expect "informational jobs failed (not gating)" pass true false false success   deny=failure remote-proto-fuzz=failure limits-dbus=failure confine-24=failure sandbox-noble=failure web-e2e=failure server=failure
INFORMATIONAL="$info" OS_FAMILIES="$fam" expect "informational jobs missing from needs" pass true false false success   deny=missing web-e2e=missing server=missing
INFORMATIONAL="$info" OS_FAMILIES="$fam" expect "web (unit tests) still gates" fail true false false success web=failure
INFORMATIONAL="$info" OS_FAMILIES="$fam" expect "python (sidecar tests) still gates" fail true false false success python=failure
INFORMATIONAL="$info" OS_FAMILIES="$fam" expect "harnesses (tests) still gate" fail true false false success harnesses=failure
INFORMATIONAL="$info" OS_FAMILIES="$fam" expect "lint still gates" fail true false false success lint=failure
INFORMATIONAL="$info" OS_FAMILIES="$fam" expect "the workflow check still gates" fail true false false success workflows=failure
INFORMATIONAL="$info" OS_FAMILIES="$fam" expect "a draft needs no standardised test" pass true false false skipped   output:heavy=false output:draft=true
expect "a push still gates on the informational jobs" fail true false false success web-e2e=failure

TRAIN_PUSH=true expect "merge-train push, full suite passed" pass true false false success \
  output:heavy=true output:draft=false
TRAIN_PUSH=true expect "merge-train push cannot use the docs fast path" fail false true true skipped \
  output:heavy=false output:draft=false lint=skipped
TRAIN_PUSH=true expect "merge-train push cannot use release-node coverage" fail true false false skipped \
  output:heavy=false output:draft=false output:train_light=true web=success
TRAIN_PUSH=true expect "merge-train push cannot skip lint" fail true false false success \
  output:heavy=true output:draft=false lint=skipped
TRAIN_PUSH=true expect "merge-train push cannot filter out the presence job" fail true false false success \
  output:heavy=true output:draft=false output:presence=false presence-e2e=skipped

# gate.sh's list of build and test jobs matches ci.yml: every job whose `if:` asks for
# needs.detect.outputs.code == 'true' is listed, with the other detect output its `if:` asks for.
# A pull request that adds such a job without listing it fails here, by name.
ci="$(cd "$(dirname "$0")/../.." && pwd)/.github/workflows/ci.yml"
from_ci="$(awk '
  /^jobs:/ { in_jobs = 1; next }
  in_jobs && /^  [A-Za-z0-9_-]+:[[:space:]]*$/ { job = $1; sub(/:$/, "", job); next }
  # lint is not a build or test job: gate.sh checks it by name (success or skipped).
  in_jobs && job == "lint" { next }
  in_jobs && /^    if:/ && /needs\.detect\.outputs\.code == .true./ {
    line = $0; outputs = ""
    while (match(line, /needs\.detect\.outputs\.[a-z_]+ == .true./)) {
      name = substr(line, RSTART + 21, RLENGTH - 21)
      sub(/ == .true.$/, "", name)
      if (name != "code" && name != "heavy" && name != "train_light") outputs = outputs (outputs == "" ? "" : ",") name
      line = substr(line, RSTART + RLENGTH)
    }
    print job ":" outputs
  }' "$ci" | sort)"
# The heavy= assignment (and the known= line after it) in gate.sh, which are plain strings.
from_gate="$(bash -c 'eval "$(sed -n "/^heavy=/,/^known=/p" "$1")"; printf "%s\n" $heavy' _ "$gate" | sort)"
if [ -z "$from_ci" ] || [ "$from_ci" != "$from_gate" ]; then
  echo "FAILED: gate.sh's heavy list and ci.yml's build and test jobs differ (< ci.yml, > gate.sh):" >&2
  diff <(printf '%s\n' "$from_ci") <(printf '%s\n' "$from_gate") >&2 || true
  exit 1
fi
echo "ok: gate.sh lists every build and test job of ci.yml: $(tr '\n' ' ' <<< "$from_ci")"

# The gate jobs of ci.yml wait for every job gate.sh asks them about: a job in the heavy list that is
# neither in a gate's needs nor left to its OS_FAMILIES or INFORMATIONAL reads as missing there.
for gate_job in gate gate-any-os; do
  # The words of the job's needs, OS_FAMILIES and INFORMATIONAL lines.
  covered=" $(awk -v job="$gate_job" '
    /^  [A-Za-z0-9_-]+:[[:space:]]*$/ { here = ($1 == job ":"); next }
    here && /^    needs:|^          (OS_FAMILIES|INFORMATIONAL):/ {
      sub(/^[^:]*:/, ""); gsub(/[][,]/, " "); print
    }' "$ci" | tr -s '\r\n ' ' ') "
  for pair in $from_gate; do
    case "$covered" in *" ${pair%%:*} "*) continue ;; esac
    echo "FAILED: ci.yml's $gate_job job neither needs ${pair%%:*} nor names it in OS_FAMILIES or INFORMATIONAL" >&2
    exit 1
  done
  echo "ok: ci.yml's $gate_job job covers every build and test job"
done
