# SCHD-05: Pause every schedule

Persona and goal: someone who wants nothing to start unattended, now.

Status: written, not walked.

Entry state: imperium-core and the app on a scratch `IMPERIUM_HOME`, with `IMPERIUM_HARDWARE_LOCK_ROOT` set to an empty scratch folder, and one environment on a scratch folder.

Steps

| # | Do | See |
| --- | --- | --- |
| 1 | "Pause all" in the panel | "All schedules are paused." with "Resume"; a running run is stopped |
| 2 | "Run now" on a task | Refused; the history records the run skipped, "paused" |
| 3 | Restart the daemon | Still paused |
| 4 | "Resume" | The schedules are ready again |

Coded checks

- `crates/imperium-core/tests/it/schedules.rs`: `the_kill_switch_survives_a_restart_and_holds_every_start`
- `apps/desktop/e2e/schedules.spec.ts`: the SCHD-05 test
