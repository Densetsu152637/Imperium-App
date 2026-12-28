# SCHD-09: A due run waits: do not disturb or a hardware lease

Persona and goal: someone who is busy, or whose GPU another program has taken.

Status: written, not walked.

Entry state: imperium-core and the app on a scratch `IMPERIUM_HOME`, with `IMPERIUM_HARDWARE_LOCK_ROOT` set to an empty scratch folder, and one environment on a scratch folder.

Steps

| # | Do | See |
| --- | --- | --- |
| 1 | Turn "Do not disturb" on (Settings, Agents) and let a task come due | The row says "Waiting: do not disturb"; no model call is made |
| 2 | "Run now" | The waiting run starts: only your own run now overrides it |
| 3 | Put a live exclusive GPU lease in the scratch lock folder and let a task come due | The row says "Waiting: hardware busy: <holder>" |
| 4 | Remove the lease | The run starts; past its longest deferral it is skipped with the same reason |

Coded checks

- `crates/imperium-core/tests/it/schedules.rs`: `do_not_disturb_holds_a_due_run_until_the_user_runs_it_now`
- `crates/imperium-core/src/scheduler/admit.rs`: `another_programs_lease_defers_a_run_and_says_whose`
- `apps/desktop/e2e/schedules.spec.ts`: the SCHD-09 test

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `scheduler.dnd` | Do not disturb | toggle | on, off | user only |
| `scheduler.hardware_lock` | Hardware leases | select | auto, off, read, lease | user only |
| `scheduler.max_running` | Scheduled runs at once | text | 1 to 32 | user only |
