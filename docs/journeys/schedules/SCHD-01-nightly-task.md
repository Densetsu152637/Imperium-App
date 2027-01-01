# SCHD-01: Create a nightly task and see it run

Persona and goal: someone who wants a report every night without being there.

Status: written, not walked.

Entry state: imperium-core and the app on a scratch `IMPERIUM_HOME`, with `IMPERIUM_HARDWARE_LOCK_ROOT` set to an empty scratch folder, and one environment on a scratch folder.

Steps

| # | Do | See |
| --- | --- | --- |
| 1 | Open the Schedules panel from the command palette and choose "New schedule" | The form starts with "What a run may do"; Permission is auto and full is not offered |
| 2 | Set Permission to "dont_ask", a name, a prompt, a cron trigger `0 2 * * *` and the environment; "Create" | The row shows the trigger and the next run at 02:00 |
| 3 | Restart the daemon, then let 02:00 pass (or move the machine clock past it) | The task is still there; the row says "Last run completed" with the time |
| 4 | Choose "History", then "Open session" | The run is listed as completed and its session holds the report |
| 5 | Choose "Edit" on a task for a workflow, change its name and save | The form names the workflow instead of asking for a prompt, and the task still runs that workflow |
| 6 | Choose "Edit" on a task for a persistent agent and save | The form offers no permission, folders, budgets, model or worktree, which the agent sets itself, and the save is accepted |

Coded checks

- `crates/imperium-core/tests/it/schedules.rs`: `a_nightly_task_runs_after_a_restart_and_a_missed_night_follows_its_setting`
- `apps/desktop/test/schedules.test.ts`: what the edit form sends for a workflow or agent task
- `apps/desktop/e2e/schedules.spec.ts`: the SCHD-01, SCHD-02 test

What changed

- 2027-01-01 PANELS-RESIZE: step 1 opens the Schedules panel from the command palette; its removed keyboard shortcut is no longer listed. Walk not yet done.
