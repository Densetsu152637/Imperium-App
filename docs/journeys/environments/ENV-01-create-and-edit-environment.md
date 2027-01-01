# ENV-01: Create and edit an environment (name, colour, icon, pet, folders)

Persona: developer adding a project; mouse and keyboard.
Goal: create an environment for a project folder, personalise it, edit it later, and have unsaved edits protected.
Entry state: connected app, Home only (F-FRESH after ONB-02) or F-DEV without "Proj".
Preconditions: an existing project folder on disk (a git repo for later journeys). Browser preview: the folder prompt is a text prompt for an absolute path.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Start creating | Projects panel "New environment" button or Ctrl+K "New environment" | Window with nav group "New environment" and sections General, Folders & runtime, Sessions, Agents, Permissions (no Memory, Configuration file or Danger zone yet). Footer buttons Cancel and Create, disabled while Name is empty |
| 2 | Name it | Field "Name" (placeholder "Environment name"; hint "Shown in the Projects panel and wherever the environment is picked.") | Create enables |
| 3 | Pick colour and icon | Radio group "Colour" (the 15 named colours of Appearance, including Red distinct from Rose), search box "Search icons", radio group "Icon" (glyph names) | Preview tile updates; the chosen colour/glyph is marked selected |
| 4 | Choose a pet | Select "Pet": "Nursery default" or an installed pet | The Nursery shows it for this environment (when the Nursery mod is on) |
| 5 | Add folders | Section "Folders & runtime" -> field "Folder path" (placeholder /home/me/project) -> add button, or the folder picker | List "Folders" shows the path; first line marked "working directory"; each has "Remove <path>" (tooltip "Remove folder (the folder itself is untouched)") |
| 6 | Create | Click Create (or Ctrl+S / Enter) | Window closes; the environment appears in the Projects panel as a project row, open, saying "No sessions", and is selected; the New session view says "In **<name>**" |
| 7 | Edit it | Row menu "More for <name>" -> Edit (or Ctrl+K "Edit environment <name>") | The same window now says Save, with all seven sections |
| 7a | Return by keyboard | Open Edit from the project menu, narrow the window to 400 px so Projects folds away, then press Esc without making changes | The window closes and the Session pane receives focus. Reopen Edit at full width for step 8 |
| 8 | Reorder folders and save | Remove or add a folder, click Save | Saved; sessions started afterwards use the new first folder |
| 9 | Discard protection | Change the name, press Esc or click the X | Notice "Discard changes?" with "Keep editing" (focused) and Discard; Esc only dismisses the question, a click on X or backdrop while asking discards |
| 10 | Pin | Row menu -> Pin | Its project moves up after Home (mark "Pinned") |
| 11 | Fill it with a session you have | Open a session, then the project's row menu -> "Move the open session here…" | The dialog of SES-07 step 11 with this project chosen; after it the session is listed here |

Success criteria

- Environment listed with chosen name/colour/icon/folders after reload; sessions started there run in the first folder; discarding leaves the saved version intact.
- Red can be selected independently of Rose, its glyph remains legible, and the choice remains after reopening the environment.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Name only whitespace | Create stays disabled |
| 2 | Duplicate name | Daemon refuses or allows (record); error notice in the window |
| 5 | Path does not exist or is not absolute | Error notice; folder not added |
| 5 | Same folder twice | Ignored or error |
| 5 | Remote runtime chosen | Folder hint changes to "Paths inside the runtime" (ENV-02) |
| 6 | Not connected | Create disabled (needs a client) |
| 8 | Agent form has unsaved changes | Save is held, title "Save or cancel the agent you are editing first (Agents section)" |
| 9 | Esc held down | Never discards (Esc only dismisses the question) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Window is a dialog; Tab order nav then fields | Dialog labelled with the environment name; sections as nav items | disabled Create 3:1 not needed but state exposed | focus in the Name field |
| 3 | Colour is the colour row of Appearance: one tab stop, arrows move and choose, Home and End; icon tiles are radios | Colour name ("Blue", or "Current" for an own colour), checked state, the chosen name beside the row | glyph 3:1 on each tile (dark glyph where white would not reach it) | roving focus |
| 9 | alertdialog | "Discard changes?" read | warn notice 4.5:1 | "Keep editing" focused |

Variants

- Window at 560px (nav collapses); light/dark; forced colours (selected tile visible by outline).

What changed

- 2026-12-29 UX1: added step 7a to check focus when the project menu is hidden. Not yet walked.

- 2026-12-28 UX1/COL-3: Colour offers the 15 colours of Appearance; an environment with an old tile colour shows as its counterpart, and an own colour stays as "Current" (not yet walked).
- 2027-01-01 PALETTE-RED: Colour offers Red as the fifteenth swatch, distinct from Rose; select it and verify the glyph stays legible and the choice survives reopening (not yet walked).
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: with no environments the panel offers "Create an environment" (connected) or says where to reconnect (F-12, F-22). The one-time move to environments no longer adopts worktree folders or sessions that already have an environment (F-04).
- 2026-12-20 UX-REWORK/shell-1/fix-r1: the move to environments now adopts only folders opened in this app before environments existed. It never adopts session folders: not data-dir session homes, not worktrees made outside Imperium, not sessions an agent or schedule started (F-04).
- UX-PROJECTS: the Environments and Sessions panels are one Projects panel; each environment is a collapsible project row (chevron "Sessions in <name>") with its sessions under it. A folded project stays folded after a restart, also when it was folded with the panel in its own window.
- UX-PROJECTS-MOVE: a project's row menu has "Move the open session here…" (step 11); off, with the reason, when no session is open or it is here already.

Save rule (environment window and model configuration): Save and Cancel; unsaved changes ask before being discarded; Ctrl+S (Cmd+S) saves and stays (a new environment closes once created); a disabled Save shows its reason beside it. There is no Apply button.
