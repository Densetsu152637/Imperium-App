# SCHD-03: A run needs permission: approve or deny

Persona and goal: someone who is asked about a call an unattended run wants to make.

Status: written, not walked.

Entry state: imperium-core and the app on a scratch `IMPERIUM_HOME`, with `IMPERIUM_HARDWARE_LOCK_ROOT` set to an empty scratch folder, and one environment on a scratch folder.

Without an approved classifier an `auto` run ends `needs_you`, "auto unavailable". The coded checks inject a measured fake classifier; the walk of steps 1 to 4 waits for a measured one.

Steps

| # | Do | See |
| --- | --- | --- |
| 1 | Run an `auto` task whose prompt writes a file the classifier does not allow | The banner "A scheduled run needs you"; the row says "Needs you" and shows the call |
| 2 | "Open approval", then allow | The file is written and the run completes |
| 3 | Run it again and deny | No file; the model is told and the run completes |
| 4 | Run it again and restart the daemon while it waits | The run is recorded failed, "daemon stopped", with its session; nothing was written and it is not started again |
| 5 | Run it again and answer nothing | After the wait limit the run stops |

Coded checks

- `crates/imperium-core/tests/it/schedules.rs`: `the_user_approves_or_denies_the_call_a_run_waits_on`, `a_restart_during_a_run_records_it_failed_and_does_not_start_it_again`, `a_run_nobody_answers_stops_and_waiting_is_not_running_time`, `only_the_user_acts_on_a_scheduled_session_also_after_a_restart`
- `apps/desktop/e2e/schedules.spec.ts`: the SCHD-03 test

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `scheduler.pause_limit` | Wait for an answer at most | text | a length of time such as 24h | user only |
