# ENV-04: Environment permissions and persistent agents (with initiative)

Persona: user who wants a persistent agent in a project that may suggest work on its own.
Goal: add path grants and rules for one environment, create a persistent agent with narrowed tools, and set its initiative.
Entry state: existing environment "Proj" saved with at least one folder; global permissions empty (POL-01).
Preconditions: F-DEV; a usable model.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open permissions | Edit "Proj" -> "Permissions" | Text "Added to the global permissions in Settings -> Permissions and budgets; applied with Save. ..." then "Paths outside the folders" and "Rules" (same editor as POL-01) |
| 2 | Grant a path | Click a preset (group "Presets", e.g. a package cache) or type in "Path to grant" and choose "Access for the new path": "Read-only" or "Read and write" | The path appears in "Granted paths" ("Access to <path>" select, "Remove <path>"); a preset not on this machine shows "(not found)" |
| 3 | Add a rule | Rules: "Action" (Allow/Ask/Deny), "Tool" (run_command, write_file, edit_file, read_file, list_dir, web_fetch, *), "Pattern" (placeholder per tool, e.g. "command prefix, e.g. cargo test") | Rule line appears; "Remove rule <action tool pattern>" removes it; empty state "No rules: reads run, and writes, edits, and commands ask." |
| 4 | Save | Save | Rules reach running sessions at their next tool call; paths reach sessions started afterwards |
| 5 | Open Agents | "Agents" section | Intro "Persistent agents are sessions that keep their conversation across days..." and an Add button (title "Add a persistent agent"); empty "No agents - Add one to get an always-available assistant for this environment." |
| 6 | Create an agent | Add -> one form, also used to edit: "Name", "Role template" (only fills an empty "Role"), "Role", "Model" (the default option says which model is used), "Initiative", "Permission mode" and "Effort" (each with "Follow the global setting (value)"), "Request expiry (minutes)", "Local files only", "MCP servers" and "Plugins" ("Only these" lists what is installed; a saved name that is gone stays, marked missing), "First task (optional)" | A warning appears when the environment has no existing folder. Nothing is sent until Save (Ctrl+S, not the environment Save). A first task is the agent's first message, kept until it can start. A failed save keeps the form and shows the error. "Back to agents" and "Cancel" ask "Discard changes?" when something is unsaved |
| 7 | Open its page | Click the agent's name in the list | Page with "Back to agents", the name and one status (state, reason, warning); buttons "Open chat", "Pause" ("Resume" while paused), "Restart", "Fresh conversation", "Agent settings"; "Activity", newest first, where a started session has "Open session" |
| 7a | Start working with it | "Open chat" (row or page) | The window closes on the persistent session; it keeps history across restarts |
| 7b | Stop and continue | Pause, then Resume or Restart | "Stopped by Pause" lists what was stopped ("Nothing was running." when empty); the status follows the daemon's events |
| 7c | Start over | Fresh conversation | Text says the old conversation is archived and notes are kept; checkbox "Also clear the notes"; "Start fresh conversation" or Cancel |
| 7d | Reach it from the sidebar | The session row's menu | "Agent settings" opens this page; Rename and Archive are disabled with the reason |
| 7e | Read and edit its notes | "Notes" on the page | Each note with the time and "by turn N" or "by you"; "Edit note", "Remove note", "Add note" (textarea, "Save note"); "Clear notes" asks "Clear every note?" (Clear or Keep) |
| 7f | Decide on a proposed note | "Proposed notes" -> Accept or Dismiss | Accept adds it to the notes; either removes the proposal; the section is absent with none |
| 7g | See what it reads | "Context" on the page | The latest model call by category with token counts ("No model call yet." before one) and "Loaded skills: ..." or "No skills loaded." |
| 8 | Set initiative | "Initiative" in the agent form (Off, Suggest, Act), then "Save agent" | Applies on Save; on the edit form the Initiative group then has the "Review now" button (title "Ask the agent to review the environment now, without waiting for idle time") |
| 9 | Handle a suggestion | Suggestion list "Suggestions from <agent>" -> Start or Dismiss | Start asks first when the form has unsaved changes, then opens a session told what the suggestion says (tooltip "What the new session is told"); Dismiss moves it to "Handled suggestions"; "Work left" shows the digest |
| 10 | Delete an agent | Delete icon -> "Delete? Its history is archived." -> Delete or Keep | Agent removed, its sessions archived |

Success criteria

- Rules and grants persist after reload; the agent shows in the list with its narrowed scope; initiative mode persists and respects the daemon's limits (SET `initiative.*`, CLI-03).

Edge and error branches
| Step | Condition | Expected result and recovery |
| 3 | Tool empty | Rule dropped on save (empty tool rows are filtered) |
| 3 | Deny and allow conflict | Deny wins (text under the heading) |
| 2 | Remote runtime | Grants are paths inside the runtime (hint changes, placeholder /home/me/.cargo) |
| 5 | Environment not yet created | Add disabled, title "Create the environment first" |
| 6 | Unsaved agent form while environment Save pressed | Environment Save held back |
| 8 | `notifyInitiative` on | System notification for suggestions (SHL-02) |
| 9 | Initiative limits reached | Notice naming the limit |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 3 | Selects and fields in order; Enter adds | "Action", "Tool", "Pattern" labelled | danger remove 4.5:1 | after removal focus moves to a neighbour |
| 6 | Form fields labelled; Ctrl+S saves the form | "Name", "Role" etc. | n/a | first field |

Variants

- 560px; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-22 UIX/5: step 8: "Review now" explains itself in a tooltip on hover and keyboard focus; a suggestion says "The agent read: …" and "The new session is told: …" in words. Not yet walked.
- 2026-12-23 AGENT-MODEL: step 6: a model selector for an agent; not yet walked.
- 2026-12-27 PERSIST-26A: steps 7 to 7d: the agent page, status, Pause and the session menu; not yet walked.
- 2026-12-27 PERSIST-27: steps 6, 8 and 9: one form that saves only with Save; not yet walked.
- 2026-12-27 PERSIST-26B: steps 7e to 7g: notes, proposed notes and the context list; not yet walked.

## Running unattended

An agent's page has "Running unattended": the daemon must run (switch "Start the daemon at login") and the machine must be awake. Where the daemon cannot make a login entry (server, AppImage, no daemon binary) the switch is disabled and the page says why.

An agent that cannot start shows "Not running" and the reason on its row, also when it has an
earlier conversation; "Open chat" on the row opens that conversation and is disabled when there is
none. A single notice announces the failed start; Imperium tries again by itself.

An agent's page has "Scheduled work": the tasks that send it a prompt, each with its last outcome
("held", "not delivered: why"), a form (name, prompt, every) and "Remove". Entries from the
configuration file are listed without "Remove".

"Running unattended" on an agent's page also shows whether the machine is kept awake while agents
work, and why it cannot be.
