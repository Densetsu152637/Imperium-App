# Flake register

Tests that failed and then passed on the same commit with no change. When to rerun is in
[docs/11](11-ci-cd.md#a-red-release-train): a failure with no live entry here is not a reason to.
An entry is made from a pass already seen on the same commit (another run or attempt of that commit,
as `red-runs.mjs` reports under flake) and the log of the failure. Only the job that qualifies is
rerun, but a candidate job that passes on a rerun all the same still needs its failure explained or
registered here before the merge. Fixing the test removes its entry in the same change; an expired
entry goes back to its owner.

| Test ID | Failure signature (the decisive error line) | Frequency (failures over runs, window) | First seen (date, commit) | Owner | Expiry (date or condition) |
| --- | --- | --- | --- | --- | --- |

No entry yet. The one flake among the train runs of 1 to 28 December (`web-e2e (3)`, run
51340061907, 23 December, `release/0.2.548`) passed at its third attempt, but its log names no
failing test, so it has no entry.

**Suspected, not an entry** (no rerun is allowed on it: the failing log, its commit and a pass on
that commit are not recorded). `imperium-core::it`, `environment_agents::`
`a_restart_delivers_a_started_sessions_report_and_keeps_the_days_count` and
`sessions_an_agent_started_stay_restricted_after_the_agent_is_deleted_and_the_daemon_restarts`
failed under load on 28 December 2026. Each starts a second daemon in the same process after a fixed
200 ms sleep; `.config/nextest.toml` runs them with nothing beside them. The repair is to wait for
the first daemon to be gone instead of sleeping.
