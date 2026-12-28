# SCHD-07: An agent proposes a task and the user approves it

Persona and goal: someone whose agent suggests recurring work.

Status: written, not walked.

Entry state: imperium-core and the app on a scratch `IMPERIUM_HOME`, with `IMPERIUM_HARDWARE_LOCK_ROOT` set to an empty scratch folder, and one environment on a scratch folder.

Steps

| # | Do | See |
| --- | --- | --- |
| 1 | Ask an agent to schedule a daily check | A row "Waiting for your approval" and a request in the approvals queue; nothing runs |
| 2 | "Review and approve" | Every field and the grant as plain text |
| 3 | "Approve" | The task is ready; "Run now" starts it |
| 4 | Let the agent change the prompt | The task waits for approval again |

Coded checks

- `crates/imperium-core/tests/it/schedules.rs`: `an_agents_proposal_runs_only_after_the_user_approves_it`, `an_unapproved_task_never_starts_until_the_user_approves_what_was_shown`, `a_proposed_task_is_held_to_the_agent_budget_and_its_environment`
- `apps/desktop/e2e/schedules.spec.ts`: "approve sends the hash that was shown, and a changed task asks again"

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `scheduler.agent_max_budget_usd` | Highest budget an agent may set (US$) | text | a number | user only |
