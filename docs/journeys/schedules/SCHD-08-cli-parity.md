# SCHD-08: The same with `imperium schedule`

Persona and goal: someone who works in a terminal.

Status: written, not walked.

Entry state: imperium-core and the app on a scratch `IMPERIUM_HOME`, with `IMPERIUM_HARDWARE_LOCK_ROOT` set to an empty scratch folder, and one environment on a scratch folder.

Steps

| # | Do | See |
| --- | --- | --- |
| 1 | `imperium schedule add --name Nightly --prompt "..." --cron "0 2 * * *" --env <id>` | "added <id>" |
| 2 | `imperium schedule list`, then `show <id>` | The row and its fields, as the panel shows them |
| 3 | `disable <id>`, then `enable <id>` | "disabled", then "enabled" |
| 4 | `run <id>`, then `runs <id>` | The run, completed |
| 5 | `pause-all`, then `resume` | "Schedules paused", then "Schedules resumed." |
| 6 | `delete <id>` | The task is gone from `list` |

Coded checks

- `crates/imperium-cli/tests/schedule_journey.rs`: `the_command_line_creates_runs_pauses_and_deletes_a_schedule`
