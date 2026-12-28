# SCHD-04: A run missed while the computer was off

Persona and goal: someone whose computer sleeps through the due time.

Status: written, not walked.

Entry state: imperium-core and the app on a scratch `IMPERIUM_HOME`, with `IMPERIUM_HARDWARE_LOCK_ROOT` set to an empty scratch folder, and one environment on a scratch folder.

Steps

| # | Do | See |
| --- | --- | --- |
| 1 | Store a nightly task with missed runs "run_once_on_wake", stop the daemon, pass several due times, start it | One run, not one per missed night |
| 2 | The same with missed runs "skip" | No run starts; the next run is the next night |
| 3 | Choose "History" | What ran and what was skipped, with the reason |

Coded checks

- `crates/imperium-core/tests/it/schedules.rs`: `a_nightly_task_runs_after_a_restart_and_a_missed_night_follows_its_setting`
- `apps/desktop/e2e/schedules.spec.ts`: the SCHD-04, SCHD-06 test
