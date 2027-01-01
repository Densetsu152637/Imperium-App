# AUT-01: The Schedules panel: create, approve, watch and stop scheduled tasks

User: someone who wants an agent to do a task unattended. Goal: make a task, see what it may do
before approving it, and answer or stop its runs. Surface: the Schedules panel.
Status: written, not walked.

| # | Step | Do | See |
| --- | --- | --- | --- |
| 1 | Open the panel | Settings -> Panels -> Schedules, or Ctrl+K and search "Open Schedules" | "Loading schedules", then the tasks, or "No schedules" with one "New schedule" button; a refusal is shown with "Try again" |
| 2 | Create | "New schedule" | "What a run may do" comes first: Permission (auto preselected, full not offered) with what auto allows with nobody there, allowed tools, environment, folders, budgets and a plain-words summary; then name, prompt, triggers and the rest; "Create" |
| 3 | Approve a proposed task | "Review and approve" on a task an agent or your configuration proposed | Every field and the grant, as plain text; "Approve". If the task changes meanwhile, "This task changed after you opened it" and "Show the new fields" |
| 4 | A run needs you | A run pauses | The banner "A scheduled run needs you"; the row shows the call asked about and why, with "Open approval" to its session |
| 5 | Control | "Disable" / "Enable", "Run now", "Stop", "Delete" (confirmed), "Edit" | The row updates; a configuration task is read-only and names the file |
| 6 | History | "History" | The runs, each with "Open session" |
| 7 | Pause | "Pause all" | "All schedules are paused." with "Resume" |

Keyboard: every action is a button or a labelled field.

What changed

- 2027-01-01 PANELS-RESIZE: the panel shortcut was removed; step 1 uses the command palette or Settings. Walk not yet done.
