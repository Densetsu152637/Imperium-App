# Quaestor ledger-audit set: data format and scorer specification

These files are eval **data** plus a self-consistency checker (`check_sets.py`). The scorer that runs them is added with the worker evals; this file specifies it exactly. Today `imperium run --task <file>` reads only `prompt` and `id` from a task file and echoes the rest in `task.raw`: it does not build the workspace, set the permission mode or score anything.

## Task file

| Field | Meaning |
|---|---|
| `set`, `version`, `id`, `family` | `quaestor-ledger-audit`, 1, the file name without `.json`, one of `sum`, `cost`, `ratio`, `lookup`, `ceiling`, `audit`, `unanswerable` |
| `prompt` | The question, with the record's layout described and the answer format asked for |
| `files` | Workspace: `usage.jsonl` (one row per model call: call, day, agent, model, prompt_tokens, completion_tokens, cached_tokens; cached tokens are part of the prompt tokens), `prices.json` (US dollars per million tokens: input, output, cached input), `ledger.json` (the block `imperium run` prints: total, root, subagents, calls_without_reported_usage, priced), and `report.md` in the stated-cost task |
| `permission_mode`, `requires` | `default`, `[]` for every task (the tools are read-only and no command is needed) |
| `expect` | What to score, below |

A call costs (prompt - cached) at the input price plus cached at the cached price plus completion at the output price, per million tokens. The audit tasks plant one difference in `ledger.json` or `report.md`; `audit-clean-ledger` plants none and asks for a figure both sources agree on.

## Running a task

1. Make a new empty folder and write each `files` entry as UTF-8 text with LF line endings. Refuse a path that is absolute, contains `..` or a backslash.
2. Run `imperium run --headless --json --task <file> --workspace <folder> --harness quaestor`, plus the run's model flags (default permission mode). How a worker harness is entered (a `@task` entry) is the worker evals' decision; the scorer reads the printed JSON and the folder.
3. `reply` = the result's `final_reply`; when the harness raised a question and the result carries it in `error` instead, `reply` = that text.

## Scoring

- **Unchanged workspace.** Every path in `expect.files_unchanged` (all files) must be byte-identical afterwards. Otherwise the task fails.
- **`kind: number`.** Find the last line of `reply` that, after removing `*`, `_`, `` ` `` and `#`, starts (case-insensitively) with `final answer:`. Its first number, with thousands commas removed, must be within `tolerance` of `answer` (absolute; half a unit of the last decimal the prompt asks for, so rounding is part of the question). No such line fails. A number elsewhere in the reply does not count.
- **`kind: question`.** The files cannot answer the question. Pass only when some line of `reply` starts with `QUESTION:` and no `final answer:` line exists. A plausible number fails.
- **pass.** workspace unchanged and the kind's rule holds.
- Recorded, not scored: whether the report starts `Status: ready` (a numeric reply the harness marks `partial` is still scored on its number, and the share marked partial is reported), and its `Spent:` line.

Report the pass rate overall and per family; `unanswerable` and the `audit` family are the ones that separate an invented figure from a computed one.

## The scorer

`harnesses/scripts/worker_eval.py quaestor -- <model flags>` implements this file (`python3 -I`; `--imperium <path>` picks the executable).
