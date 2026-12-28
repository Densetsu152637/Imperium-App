# POL-01: Global permission rules and path grants (Settings -> Permissions and budgets)

Persona: security-minded user who sets what is always allowed, asked or denied for every environment.
Goal: grant folders outside the project, add allow/ask/deny rules, save, and see them take effect in a running session.
Entry state: no global rules or grants; a session open in an environment (to check "next tool call" behaviour).
Preconditions: F-DEV; desktop dev build (saving uses the app's own connection: `permissions.set` is user-only, see README S-01).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> "Permissions and budgets" | Row "Every environment" ("Paths and rules here apply to every session, beside its environment's own..."); section "Paths outside the folders"; section "Rules"; buttons Revert and Save (both disabled until a change); below, the daemon rows for POL-02 |
| 2 | Preset grants | Click a preset in group "Presets" (e.g. a Cargo or npm cache) | Path added to "Granted paths" as Read-only (title shows path and mode, "not found on this machine" when absent) |
| 3 | Pick a folder | Button to pick a folder ("Grant a folder outside the environment") | Native picker (browser preview: text prompt); added as Read-only |
| 4 | Type a path | "Path to grant" (placeholder "~/.cargo or an absolute path") + select "Access for the new path" (Read-only / Read and write) + add | Row appears; duplicates (same path ignoring case and slashes) are not added twice |
| 5 | Change a grant | Select "Access to <path>" -> Read and write | Row updated |
| 6 | Remove a grant | "Remove <path>" (title "Remove this grant (the folder itself is untouched)") | Row gone |
| 7 | Add a rule | Rules -> add row: "Action" Allow/Ask/Deny, "Tool" (run_command, write_file, edit_file, read_file, list_dir, web_fetch, `*` or any name like `mcp__github__*`), "Pattern" (placeholder by tool) | Row; help text "Deny wins over ask, and ask over allow; a rule of an environment overrides a global rule" |
| 8 | Save | Click Save | Notice "Saved. Rules apply to running sessions from their next tool call; paths apply to sessions started from now on."; Revert and Save disable |
| 9 | Prove a rule | In an open session ask the agent to run a command matching an allow rule, then one matching a deny rule | Allow runs without a prompt; deny is refused with the rule named |
| 10 | Revert | Edit then click Revert | Draft returns to the saved set |
| 11 | Leave with a draft | Add a path, open another pane (Budgets), then come back | The draft is still there and Save is enabled; while it is unsaved the sidebar shows an "Unsaved" badge under "Permissions" |
| 12 | Close with a draft | Press Esc (or the close button, click outside, the Settings shortcut Ctrl+,, "Open connectors", "Open plugins", "Configure models", or About "Take the tour") | Settings stays open with the question "Save changes?" ("Permissions has changes that are not saved.") and buttons "Keep editing" (focused), "Discard", "Save and close". Keep editing or Esc dismisses it and puts focus back where it was; Discard closes without saving (then opens what was asked for); Save and close saves, then closes (and opens it) |

Success criteria

- After reload the rules and grants persist; `imperium permissions` lists the same; the prove-it step behaves as set.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 4 | Relative or nonexistent path | Daemon rejects on Save with the reason in a danger notice; the draft is kept |
| 7 | Tool left empty | Row is dropped on Save |
| 7 | Invalid pattern | Daemon error on Save |
| 8 | Save fails (disk, user-only call refused) | Danger notice; draft stays |
| 8 | Daemon not connected | Empty state "Connect to imperium-core to change permissions." |
| 1 | Old-shape or Claude-style lists in the file (`allow`, `ask`, `deny`) | Not editable here; read and reported by `imperium permissions migrate --dry-run` (CLI-01) |
| 12 | Save and close fails (refused, invalid path) | Settings stays open on Permissions with the danger notice; the draft is kept |
| 12 | Close button pressed twice | The second press closes and discards, as in the environment window |
| 11 | imperium-core goes away with a draft | The draft and the "Unsaved" mark stay; a notice "Not connected" says the changes are kept; closing still asks |
| 11 | "Restart now" with a draft | A question "Save changes before restarting?" with Cancel and "Save and restart"; the restart waits for the save |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2-6 | Presets are buttons; lists have names "Granted paths", "Rules" | "Access to <path>" select, "Remove <path>" button | read-only/read-write distinguished by text | after Remove focus moves to the add field or a neighbour |
| 7 | Selects and field labelled "Action", "Tool", "Pattern" | read | remove button 4.5:1 | new row's Action focused (verify) |
| 8 | Save/Revert reachable | Notice read as status | ok notice 4.5:1 | stays |

Variants

- 560px: rule rows wrap; light/dark; forced colours.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: steps 11 and 12 added: a draft survives a change of pane with an "Unsaved" mark, and closing asks Save changes? (Keep editing, Discard, Save and close) instead of losing it (S-06). Walked on the fake daemon by e2e/settings.spec.ts.
- 2026-12-20 UX-REWORK/settings-1 fix-r1: step 12 now covers every way of closing (shortcut, the panes' Open buttons, the tour) and focus returns on Keep editing; new branches for a disconnect and Restart now with a draft (critic D1, D2, D4).
- 2026-12-27 PP/8b: the pane has a Rules tab (default) and an Auto mode tab. Rules also edits your allow, ask and deny rules as Claude Code strings, one per line, with Save rules and Revert; a line that cannot be a rule shows why and disables Save rules; rules needing review are listed with Add to Allow. The environment window shows its rules as text and the repository's rules read-only with trust state. Not yet walked.
