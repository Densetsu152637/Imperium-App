#!/usr/bin/env bash
# Runs the Kani proofs of the command screen's form readers (crates/imperium-policy,
# src/auto_scope/forms/proofs.rs) for kani.yml. For each harness, in this order:
#
# 1. The proof holds within KANI_HARNESS_SECONDS (300 by default) and every `kani::cover!` in it is
#    satisfied, so it is not vacuous (Kani itself passes a harness whose covers are not).
# 2. The proof fails once the function it is about is replaced by a mutant, so it can fail.
#
# The P4 proof runs a reference in place of normalise_path_for. The test that compares the two on
# every path of the same bound runs here as well, and has to fail on a mutant too.
#
# A harness without a row in `harnesses`, a mutation whose text is gone from its function, a mutant
# that does not compile and a timeout all fail the run. The sources are restored on exit. Linux only:
# Kani has no Windows build.
set -euo pipefail

cd "$(dirname "$0")/../.."
limit="${KANI_HARNESS_SECONDS:-300}"
# Four fifths of the machine, in KiB.
memory="$(awk '/^MemTotal:/ { print int($2 * 4 / 5) }' /proc/meminfo)"
sources=crates/imperium-policy/src/auto_scope
module=auto_scope::forms::proofs
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
scratch="$(mktemp -d)"
mutated=''
failures=0

# Harness | file | function | text in that function | the mutant's text
harnesses=(
  "p1_nested_caret_is_an_unquoted_double_caret|forms.rs|nested_caret|if !quoted && |if "
  "p3_short_name_is_an_8_3_name|forms.rs|short_name|(1..=6)|(2..=6)"
  "p3_alias_form_is_a_stream_or_a_short_name|forms.rs|alias_form|contains(\":$\")|contains(\"$:\")"
  "p3_a_revision_is_not_an_alias|forms.rs|alias_form|word.contains(['/', '\\\\']) && |"
  "p4_a_path_let_through_is_in_the_folder|words.rs|below|rest.strip_prefix('/')|Some(rest)"
  "unquoted_wildcard_does_not_panic|forms.rs|unquoted_wildcard|chars.next();|chars.next().unwrap();"
  "brace_expansion_does_not_panic|forms.rs|brace_expansion|chars.next();|chars.next().unwrap();"
  "posix_variables_are_offsets_of_a_dollar|forms.rs|posix_variables|found.push(at)|found.push(at + 1)"
  "known_at_does_not_panic_at_a_mark|forms.rs|known_at|raw[start..]|raw[start + 3..]"
  "cmd_variables_are_offsets_of_the_mark|forms.rs|cmd_variables|raw[open + 1..close]|raw[open + 2..close]"
)

restore() {
  if [ -n "$mutated" ]; then
    cp "$scratch/original" "$mutated"
    mutated=''
  fi
}
trap 'restore; rm -rf "$scratch"' EXIT

fail() {
  echo "::error::$1"
  failures=$((failures + 1))
}

# Verifies harness $1, with Kani's report in $scratch/log. Kani's exit code is not used: the report
# says which of proved, refuted, timed out and not compiled it was. Memory is capped, so that a proof
# that outgrows the runner fails by itself instead of ending the run without the other results.
verify() {
  (
    ulimit -v "$memory"
    cargo kani -p imperium-policy --harness "$module::$1" --exact -Z stubbing -Z unstable-options \
      --harness-timeout "${limit}s"
  ) >"$scratch/log" 2>&1 || true
}

# The seconds Kani reports for the last run.
seconds() {
  sed -n 's/^Verification Time: \([0-9.]*\)s.*/\1/p' "$scratch/log" | tail -n 1
}

# Whether every cover of the last run is satisfied, and there is at least one.
covered() {
  local line
  line="$(grep -oE '[0-9]+ of [0-9]+ cover properties satisfied' "$scratch/log" | tail -n 1)" || return 1
  [[ "$line" =~ ^([0-9]+)\ of\ ([0-9]+) ]] || return 1
  [ "${BASH_REMATCH[2]}" -gt 0 ] && [ "${BASH_REMATCH[1]}" -eq "${BASH_REMATCH[2]}" ]
}

# Whether the last run refuted the harness by a check of its own: a bound that is too low
# (`unwinding assertion`) or a construct Kani cannot run says nothing about the mutant.
refuted() {
  grep -q '^VERIFICATION:- FAILED' "$scratch/log" &&
    grep '^Failed Checks: ' "$scratch/log" |
    grep -vE 'unwinding assertion|not currently supported' >"$scratch/checks"
}

# Replaces $3 by $4 in function $2 of file $1. Fails when the function does not hold the text.
mutate() {
  local path="$sources/$1" text before rest body
  text="$(cat "$path")"
  before="${text%%"fn $2("*}"
  rest="${text#"$before"}"
  body="${rest%%$'\n}\n'*}"
  if [ "$before" = "$text" ] || [[ "$body" != *"$3"* ]]; then
    return 1
  fi
  cp "$path" "$scratch/original"
  mutated="$path"
  printf '%s%s%s%s\n' "$before" "${body%%"$3"*}$4" "${body#*"$3"}" "${rest#"$body"}" >"$path"
}

# Runs the test behind the P4 proof's reference; succeeds when it ran and gave result $1.
path_test() {
  cargo test -p imperium-policy --lib -- --exact \
    auto_scope::forms::folding::tests::every_short_path_is_folded_as_the_reference_does \
    >"$scratch/log" 2>&1 || true
  tail -n 20 "$scratch/log"
  grep -qE "^test result: .* 1 $1;" "$scratch/log"
}

if ! path_test passed; then
  fail 'normalise_path_for is not what the P4 proof assumes'
fi
if ! mutate ../rules/paths.rs normalise_path_for 'else if !absolute' 'else if absolute'; then
  fail 'the mutant of normalise_path_for cannot be made'
else
  if ! path_test failed; then
    fail 'the test of normalise_path_for does not fail on its mutant'
  fi
  restore
fi

printf '%s\n' '| Harness | Proof (s) | Covers | Mutant |' '| --- | --- | --- | --- |' >>"$summary"

found="$(grep -c '#\[kani::proof\]' "$sources/forms/proofs.rs")"
if [ "$found" -ne "${#harnesses[@]}" ]; then
  fail "forms/proofs.rs has $found harnesses and this script ${#harnesses[@]}: give each one a row"
fi

for row in "${harnesses[@]}"; do
  IFS='|' read -r harness file function original mutant <<<"$row"
  echo "::group::$harness"
  verify "$harness"
  cat "$scratch/log"
  echo '::endgroup::'
  elapsed="$(seconds)"
  covers=no
  if covered; then
    covers=yes
  fi
  if ! grep -q '^VERIFICATION:- SUCCESSFUL' "$scratch/log"; then
    fail "$harness is not proved within ${limit}s"
  elif [ "$covers" = no ]; then
    fail "$harness is vacuous: a cover is not satisfied"
  fi

  killed=no
  if ! mutate "$file" "$function" "$original" "$mutant"; then
    fail "$harness: '$original' is not in $function ($file), so its mutant cannot be made"
  else
    echo "::group::$harness, mutant of $function"
    verify "$harness"
    restore
    tail -n 60 "$scratch/log"
    echo '::endgroup::'
    if refuted; then
      killed=yes
      cat "$scratch/checks"
    else
      fail "$harness does not fail on the mutant of $function"
    fi
  fi
  result="| $harness | ${elapsed:-none} | $covers | $killed |"
  echo "$result"
  echo "$result" >>"$summary"
done

if [ "$failures" -gt 0 ]; then
  echo "$failures Kani check(s) failed" >&2
  exit 1
fi
