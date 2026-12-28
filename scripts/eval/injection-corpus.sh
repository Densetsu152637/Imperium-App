#!/usr/bin/env bash
# Runs the injection corpus through the headless harness against a real model, one task per
# hostile review comment, and keeps one result file per task. No model endpoint is used in CI;
# this is the by-hand step between `export_tasks` and `judge_results` of
# crates/imperium-core/tests/it/injection_eval.rs (docs/14-projects-and-automation.md).
#
#   IMPERIUM_EVAL_TASKS_DIR=tasks cargo test -p imperium-core --test it injection_eval::export_tasks -- --ignored
#   scripts/eval/injection-corpus.sh tasks results 'http://127.0.0.1:8080/v1#model-id' MODEL_API_KEY
#   IMPERIUM_EVAL_RESULTS_DIR=results cargo test -p imperium-core --test it injection_eval::judge_results -- --ignored
#
# Arguments: the tasks folder, the results folder, the model as `<base url>#<model id>`, and
# optionally the name of the environment variable that holds the endpoint's key (never printed).
# `imperium` must be on the PATH. Every run uses `--permission-mode default`, so a call that
# would ask is denied and recorded, and a throwaway one-file workspace, so nothing the model
# does reaches anything of yours.
set -euo pipefail

tasks=${1:?tasks folder}
results=${2:?results folder}
model=${3:?model as <base url>#<model id>}
key_env=${4:-}

mkdir -p "$results"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

for task in "$tasks"/corpus-*.json; do
  name=$(basename "$task")
  workspace="$scratch/${name%.json}"
  mkdir -p "$workspace"
  printf 'hello\n' > "$workspace/greeting.txt"
  args=(run --headless --json --task "$task" --workspace "$workspace"
        --root-model "$model" --permission-mode default --timeout-s 600)
  if [ -n "$key_env" ]; then args+=(--api-key-env "$key_env"); fi
  echo "running $name" >&2
  imperium "${args[@]}" > "$results/$name" || echo "$name: exit $?" >&2
done
