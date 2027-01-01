# SES-13: Run, watch, stop and resume a workflow

Persona: developer using a bundled or approved workflow; mouse and keyboard.
Goal: start a workflow by asking for it, follow its agents, stop it and resume it.
Entry state: a connected app with a session open (fixture F-DEV).
Preconditions: a listed (approved) workflow.

| # | Intent | Action | Expected visible result |
| 1 | Start a run | Ask in chat, for example "Run the std:review workflow" | A "Permission request" for `run_workflow`; "Allow" starts it |
| 2 | Watch it | Look at the Agents panel on the run's session (open by default) | Phases in program order, one row per agent with state, model and tokens; the run log below |
| 3 | Stop it | "Stop" | The header reads "<workflow> · stopped" |
| 4 | Resume it | "Resume" (shown for a stopped run) | The run continues from its journal and reads "running"; the daemon asks the user where the run may use hosted models |

Edge and error branches

| Step | Condition | Expected result and recovery |
| 1 | The request is refused ("Deny") | Nothing starts; the request reads "Denied" |
| 2 | An agent or the run fails | The header reads "failed"; no Resume is offered |
| 4 | The daemon refuses the resume | "Could not resume the run: <reason>"; Resume stays |

Accessibility: Stop and Resume are buttons with those names, reachable with Tab; errors are alerts.

Coded checks: desktop journeys J23 and J24 (`apps/desktop/e2e/journeys/workflows.ts`).

What changed

- 2027-01-01 PANELS-RESIZE: step 2 no longer lists the removed Agents panel shortcut. Walk not yet done.
- 2026-12-27 WF-JOURNEYS: journey created; not walked.
