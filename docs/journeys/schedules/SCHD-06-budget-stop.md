# SCHD-06: A run stops at its budget

Persona and goal: someone limiting what one unattended run may spend.

Status: written, not walked.

Entry state: imperium-core and the app on a scratch `IMPERIUM_HOME`, with `IMPERIUM_HARDWARE_LOCK_ROOT` set to an empty scratch folder, and one environment on a scratch folder.

Steps

| # | Do | See |
| --- | --- | --- |
| 1 | Give a task a small token budget and a time budget; "Run now" on work that needs more | The run ends `budget_exceeded`; no further model call is made |
| 2 | Choose "History", then "Open session" | The reason names the budget; the session shows where it stopped |

Coded checks

- `crates/imperium-core/tests/it/schedules.rs`: `the_call_that_crosses_the_token_budget_is_the_last`, `a_run_out_of_time_ends_budget_exceeded`
- `apps/desktop/e2e/schedules.spec.ts`: the SCHD-04, SCHD-06 test
