# SCHD-02: Run a task now and inspect the session

Persona and goal: someone checking what a task does before trusting it to the night.

Status: written, not walked.

Entry state: imperium-core and the app on a scratch `IMPERIUM_HOME`, with `IMPERIUM_HARDWARE_LOCK_ROOT` set to an empty scratch folder, and one environment on a scratch folder.

Steps

| # | Do | See |
| --- | --- | --- |
| 1 | On an approved task choose "Run now" | The row says "Running" and offers "Stop" |
| 2 | Choose "History" | The new run is listed with its status and start time |
| 3 | "Open session" | The session of the run, with the prompt, every tool call and the answer |

Coded checks

- `crates/imperium-core/tests/it/schedules.rs`: `an_agents_proposal_runs_only_after_the_user_approves_it`
- `apps/desktop/e2e/schedules.spec.ts`: "history opens a run's session" and the SCHD-01, SCHD-02 test
