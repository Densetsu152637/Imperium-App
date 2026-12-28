# ENV-04: Environment permissions and persistent agents (with initiative)

Persona: user who wants a persistent agent in a project that may suggest work on its own.
Goal: add path grants and rules for one environment, create a persistent agent with narrowed tools, set its initiative, and work with it from its page: status, Pause, requests, notes, scheduled work and running unattended.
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
| 6 | Create an agent | Add -> one form, also used to edit: "Name", "Role template" (only fills an empty "Role"), "Role", "Model" (the default option says which model is used; then "On this computer", the local models that are on, and "Hosted", favourites first in each; the lists are read again when the field is reached, so a model just turned on appears; a list that cannot be read is named in the form while the others stay offered), "Initiative", "Permission mode" and "Effort" (each with "Follow the global setting (value)"), "Request expiry (minutes)", "Local files only", "MCP servers" and "Plugins" ("Only these" lists what is installed; a saved name that is gone stays, marked missing), "First task (optional)" | A warning appears when the environment has no existing folder. Nothing is sent until Save (Ctrl+S, not the environment Save). A first task is the agent's first message, kept until it can start. A failed save keeps the form and shows the error. "Back to agents" and "Cancel" ask "Discard changes?" when something is unsaved |
| 7 | Open its page | Click the agent's name in the list | Page with "Back to agents", the name and one status (state, reason, warning); buttons "Open chat", "Pause" ("Resume" while paused), "Restart", "Fresh conversation", "Agent settings"; "Activity", newest first, where a started session has "Open session" |
| 7a | Start working with it | "Open chat" (row or page) | The window closes on the persistent session; it keeps history across restarts |
| 7b | Stop and continue | Pause, then Resume or Restart | "Stopped by Pause" lists what was stopped ("Nothing was running." when empty); the status follows the daemon's events |
| 7c | Start over | Fresh conversation | Text says the old conversation is archived and notes are kept; checkbox "Also clear the notes"; "Start fresh conversation" or Cancel |
| 7d | Reach it from the sidebar | The session row's menu | "Agent settings" opens this page; Rename and Archive are disabled with the reason |
| 7e | Read and edit its notes | "Notes" on the page | Each note with the time and "by turn N" or "by you"; "Edit note", "Remove note", "Add note" (textarea, "Save note"); "Clear notes" asks "Clear every note?" (Clear or Keep) |
| 7f | Decide on a proposed note | "Proposed notes" -> Accept or Dismiss | Accept adds it to the notes; either removes the proposal; the section is absent with none |
| 7g | See what it reads | "Context" on the page | The latest model call by category with token counts ("No model call yet." before one) and "Loaded skills: ..." or "No skills loaded." |
| 7h | Answer its requests | The "Waiting on you" list | A request of an agent's turn names the agent; a permission is approved or denied there, a question offers "Decline" and "Answer in the session" |
| 7i | Give it recurring work | "Scheduled work" on the page: "Name", "Prompt", "Every", "Add scheduled work" | Each entry shows its trigger and last outcome ("never run", "ok", "failed", "held", "not delivered ...: why"); "Remove" deletes it; an entry from the configuration file says "set in the configuration file" and has no "Remove" |
| 7j | Let it run unattended | "Running unattended" on the page: switch "Start the daemon at login" | Text says it works only while the daemon runs and the machine is awake; a line shows "Keep awake while agents work (initiative.keep_awake): on/off" and, when on and not possible, why |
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
| 7 | The agent cannot start | Its row and page show "Not running" with the reason, also with an earlier conversation; "Open chat" opens that conversation and is disabled with none. One notice; the daemon tries again by itself |
| 7 | No status received yet | "Status unknown"; three failed summaries in a row add a "Warning:" line until one succeeds; a conversation that does not fit the model shows as blocked |
| 7b | Pause, Resume or Restart refused | A red notice on the page says why; the status stays as the daemon reports it |
| 7b | Daemon restarted during a turn | The turn is taken up again (at most twice); if it is given up the agent shows waiting for you with the finished calls, and `imperium env agent continue` or `discard` settles it |
| 7b | Messages or schedules while paused | They wait and run in order on Resume |
| 7e | A note over the size limit | The save is refused naming the limit; nothing changes |
| 7f | The note came from a turn that read outside text | It is only proposed, and reaches no prompt until accepted |
| 7h | An unattended request is not answered | It expires after "Request expiry (minutes)": a permission is denied as "not answered", a question is answered "no answer; take no irreversible step", and the turn goes on |
| 7h | The daemon restarts | Waiting cards are gone |
| 7i | The agent is stopped or paused when a task fires | The run reads "held"; for a deleted or not running agent "not delivered" with the reason |
| 7j | Server daemon, AppImage, or no installed imperium-core | The switch is disabled and the page says why |
| 7j | The machine sleeps | Work waits; with `initiative.keep_awake` on the daemon keeps the machine awake only while a turn runs |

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
- 2026-12-27 PERSIST-33a: steps 7h to 7j and their error branches; the unattended notes are now steps; the points to prove by walking are listed. Not yet walked.

## To prove by walking

Statements of [14](../../14-projects-and-automation.md) that no coded test covers yet.

- W1: a turn's requests show the agent's name in "Waiting on you", and a turn the user started never expires.
- W2: the daemon reviews the most overdue agent first, and only `initiative.max_parallel_reviews` at once.
- W3: a persistent agent's queue refuses the 51st waiting message; reports and reviews are never refused.
- W4: a review runs in its own session and leaves one short note in the conversation.
- W5: "Start the daemon at login" brings the daemon back after a restart of the machine, and the agent goes on.
- W6: the agent page, its form, notes and context list behave as steps 6 to 7g say.
- W7: an agent with a role and name follows them after a long conversation on a small local model.
- 2026-12-28 UX1/MOD-1: step 6: the model list offers the local models again (it asked the daemon for a method it does not have). Covered by e2e/agent-models.spec.ts; not yet walked.
