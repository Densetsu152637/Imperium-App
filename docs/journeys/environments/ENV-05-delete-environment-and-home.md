# ENV-05: Delete an environment, and what Home is

Persona: user tidying projects; cautious.
Goal: delete an environment safely (folders untouched), and understand that Home cannot be deleted and has no folders.
Entry state: environments Home and "Scratch" with 2 sessions and a persistent agent.
Preconditions: F-DEV.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Start deletion from the list | Row menu "More for Scratch" -> "Delete..." | The environment window opens on "Danger zone" |
| 2 | Read the warning | Read | "Removes the environment and its settings. Its folders on disk are untouched. Worktrees made for its sessions are removed unless they hold work." |
| 3 | Confirm | Button "Delete environment" (title "Delete environment (your folders are untouched)") then the confirm group "Confirm delete": "Delete" / "Keep" | After Delete the window closes and Scratch is gone from Environments; its sessions are archived or removed per the dialog text (record which) |
| 4 | Keep | Choose "Keep" instead | Nothing changes |
| 5 | Open Home's editor | Edit Home | Sections General, Folders & runtime, Sessions, Agents, Memory..., Permissions; no "Danger zone"; folders text "Home has no project folders: its sessions work in their own scratch folders. Add a folder only to open a project to them." |
| 6 | New session in Home | New session with Home | Subfolder and Read-only controls absent; Environment select describes Home "Built in: web files and connectors" |

Success criteria

- Folders on disk are untouched; the environment is gone after reload; Home remains undeletable.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 3 | Running sessions in it | Sessions stop or the delete refuses with the reason (record) |
| 3 | Daemon error | Danger notice in the window; nothing deleted |
| 3 | Esc during confirm | Dismisses the confirm only |
| 1 | Last non-Home environment | Deleting works; New session falls back to Home |
| any | Environment shared with a project layout (`.imperium/layout.json`) | Layout badge "Repo layout" disappears with the environment |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 3 | Confirm buttons reachable; Delete is not the default focus | "Confirm delete" group; Delete labelled | danger button 4.5:1 | initial focus on Keep (verify) |

Variants

- 560px; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: the environment menu item is "Delete..." (it asks first, F-20).
- 2026-12-27 ENV-OWN/A: the confirmation lists the worktrees and branches the environment owns, each removed or kept with a reason, with "Keep" or "Remove anyway" per folder; Delete waits for that list and focus starts on Keep. Steps 2 and 3 text changed; not walked.
- 2026-12-20 UX-REWORK/shell-1/fix-r1: step 1 names the menu item "Delete..." (was a note only).
