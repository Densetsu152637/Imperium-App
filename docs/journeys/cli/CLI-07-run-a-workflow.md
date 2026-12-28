# CLI-07: Run, watch, stop and resume a workflow from the command line and over MCP

Persona: developer at a terminal, or a program driving `imperium mcp-serve`.
Goal: start a run, watch it, stop it and resume it.

| # | Intent | Command line | MCP tool | Expected result |
| 1 | Find it | `imperium workflow list` | `list_workflows` | The approved workflows |
| 2 | Run it | `imperium workflow run <name> --env <name>` (`--detach` to leave) | `run_workflow` | The run id; the command follows the run |
| 3 | Watch it | `imperium workflow status <run-id>` | `get_workflow_run`, `wait_for_workflow` | Phases, agents and state |
| 4 | Stop it | `imperium workflow stop <run-id>`, or Ctrl-C while following | `stop_workflow` | "stopped", resumable |
| 5 | Resume it | `imperium workflow resume <run-id>` | `resume_workflow` | The run continues with what it started with; with `ratio.secrets` on it is refused, saying so |

Failure branches: a run that fails exits non-zero and reads "failed"; an unapproved workflow is
refused ("not an approved workflow"); an unknown run id fails; over MCP, a run the server did not
start is refused ("not started by this server").

Coded checks: `crates/imperium-cli/tests/mcp_serve.rs`.

What changed

- 2026-12-27 WF-JOURNEYS: journey created; not walked.
