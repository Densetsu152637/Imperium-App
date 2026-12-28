# Aedile fix-the-test set: data format and scorer specification

Eval **data**, a self-consistency checker (`check_sets.py`, run by `harnesses/scripts/check.sh`) and the scorer `harnesses/scripts/worker_eval.py`. Each task is a small Python workspace with a failing test.

## Task file

| Field | Meaning |
|---|---|
| `set`, `version`, `id`, `family` | `aedile-fix`, 1, the file name without `.json`, one of `bounds`, `edge`, `logic`, `multi-file`, `parsing`, `state` |
| `prompt` | The brief. Its `Check:` line names one command in backticks, exactly `python3 <file>.py` |
| `files` | Workspace: relative path to UTF-8 text |
| `permission_mode`, `requires` | `accept_edits` (the model edits files), `[]` |
| `expect.files_unchanged` | The test files, the `Check:` file among them |
| `expect.solution` | A reference fix, used only by `check_sets.py`. The model never sees it: only `prompt` is sent |

## Running a task

1. Make a new empty folder and write each `files` entry as UTF-8 text with LF line endings. Refuse a path that is absolute, contains `..` or a backslash.
2. Run `imperium run --headless --json --task <file> --workspace <folder> --permission-mode accept_edits --harness aedile`, plus the run's model flags.

## Scoring

A task passes when every `files_unchanged` file is byte-identical to `files`, and the scorer's own run of the `Check:` file (`python -I -B <file>` in the workspace) exits 0 and prints `OK` as its last line. The report's own claim is not read. Report the pass rate overall and per family.

**The check executes code the model wrote**, on the machine that scores and without a sandbox. The scorer therefore refuses this set unless `--run-checks` is given. Give it on a throwaway machine or container. The check sees only `PATH` and the temporary-folder variables of the environment, so it gets no API key from there, but it can do whatever the account can.
