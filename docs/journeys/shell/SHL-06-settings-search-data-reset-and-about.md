# SHL-06: Settings window: sections, search, General, Data and storage (working folders), reset and About

Persona: user finding "that one setting".
Goal: navigate Settings by section and by search, set the startup behaviour, move the working-folders root, reset app settings, and read About.
Entry state: defaults; connected.
Preconditions: F-DEV; desktop dev build for moving the working folders (user-only call).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Ctrl+, / titlebar "Settings" / palette "Open Settings" | Dialog "Settings" with nav: group App (General, Appearance, Panels, Notifications, Keyboard, Editor, Speech, Pets, Mods), group Account (Imperium Cloud, Devices, Team), group Agents (Agents and workflow, Personality, Knowledge and memory, Permissions, Budgets, Images and video), group Models (Models, then llama.cpp, vLLM and Princeps while installed or with a key you set), group Connections (Connectors, Web and search, GitHub), group System (Sessions, Worktrees, Data and changes, Daemon, Self-hosting, Updates and about); Arrow, Home and End move in the list; search box "Search settings" focused |
| 2 | General | Section "General" | Row "Reopen where you left off" (`restoreSession`): "Select the last project and session when Imperium opens." |
| 3 | Search | Type "context" | Results from app fields (by label, description, section) and daemon settings (by label, description, key and pane label); no section highlighted; "No settings match "<query>"." when none; clearing the box returns to the last section |
| 4 | Edit from search | Change a found setting | Works exactly as in its pane |
| 5 | Palette jump | Ctrl+K "Settings: Budgets" | Opens that section directly |
| 6 | Working folders | Section "Data and storage" row "Working folders" (`workspaces.root`) | Shows the path with a way to change it; moving asks first and moves existing folders (a "Move them back to the default folder" action when changed); never a path inside the config or data folder |
| 7 | Where files live | Same section | Rows "App settings and layout" (path), "Config file" ("Where imperium-core keeps every setting under Agent and daemon."; the path, or "Connect to imperium-core to see where.") |
| 8 | Reset app settings | Row "Reset app settings" (description names how many changed) -> danger button "Reset..." | A question "Reset app settings?" counts and names the changed settings (up to three, then a count: "5 app settings go back to the default: Theme, Density, Accent colour and 2 more.") and says what is kept (mods turned on or off, favourite and hidden models, the tour and tips, the settings under Agent and daemon, the layout and sessions), with Cancel (focused) and "Reset app settings". Cancel changes nothing. Confirming resets every app setting except those kept, and shows "App settings reset to their defaults." with "Undo", which restores them. The button is disabled when nothing changed |
| 9 | Reset layout | Row "Reset layout" -> "Reset" | Default panels and sizes |
| 10 | About | Section "About" | Rows: Imperium (`v<version> - <channel>` or "browser preview"), imperium-core (`<version> - protocol x.y` or "not connected"), Tour ("Take the tour"), Source (github.com/Densetsu152637/Imperium-App, plain text not a link: suspected S-13) |
| 11 | Close | Esc or the close button | Settings closes; focus returns to the opener. With an unsaved draft in Permissions, Budgets or API it asks "Save changes?" first (POL-01 step 12) |

Settings covered here
`restoreSession` (app); `workspaces.root` via the table below.

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `workspaces.root` | Working folders | text + button to pick a folder (moves the working folders) | The folder that holds a working folder for every environment: its Memory.md and a scratch folder per session (deleted when the session is archived). Changing it moves what is there. Empty: <data>/workspaces. | user only |

Success criteria

- Search finds every setting by label; reset returns defaults; after restart with "Reopen where you left off" on the last environment and session are selected.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Daemon down | Daemon panes show "Connect to imperium-core to change these settings."; app panes still work |
| 3 | Hidden key (`sessions.worktree_dir`) | Never found |
| 6 | Folder exists/has files | Move reports the outcome; failure leaves the old root |
| 6 | Path rejected (inside config/data) | Daemon error shown |
| 8 | Settings changed by reset while another window is open | Other window updates |
| 8 | Another setting changed after the reset | Undo is withdrawn (it would undo more than the reset) |
| 2 | Off | Next launch opens with nothing selected |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Nav items are buttons in groups with labels; arrow keys optional | "Settings" dialog; groups named | active item not colour only | search field |
| 3 | Results are the same rows; empty state is a status | read | n/a | stays in search |

Variants

- Dialog at 560px (nav stacks); light/dark; 200% scale.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 7 row renamed "Config file"; step 8: Reset asks first and offers Undo (S-08); step 11: closing with an unsaved draft asks first (S-06). Walked on the fake daemon by e2e/settings.spec.ts.
- 2026-12-20 UX-REWORK/settings-1 fix-r1: step 8: a reset no longer clears mods' on/off choices or favourite and hidden models (owner decision); the question counts every key and states what is kept (critic D3).
