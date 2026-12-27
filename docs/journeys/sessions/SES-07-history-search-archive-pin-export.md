# SES-07: Session history: list, sort, rename, pin, move, archive, search, export, delete

Persona: user with dozens of sessions across environments who needs to find, tidy and keep them.
Goal: find an old session by what was said, organise the list, move a session to another project, archive and restore, export a transcript, and delete one for good.
Entry state: at least 6 sessions across 2 environments, one archived, one waiting for approval, one merged; text such as "retry budget" appears in one transcript.
Preconditions: fixture F-DEV with seeded sessions (e2e fake daemon has `fakeSessions`; or run a few real turns).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Read the list | Projects panel | One project per environment (Home first, then pinned), its sessions nested under it; sessions with no environment under "Unsorted"; select "Sort sessions" offers "Recent" and "By status" and orders the sessions inside each project; the chevron "Sessions in <name>" folds a project and the choice survives a restart; the open session's row carries an accent wash, a 2 px accent bar at its left edge and a heavier title, and under the pointer the wash gives way to the selected layer; a project's row shows its folders, and a session's row its status, place, model and cost, and worktrees, in a tooltip on hover or keyboard focus |
| 2 | Open the row menu | Row button "More for <title>", visible at rest (dimmed) at the row's right end beside the time, full under the pointer or with focus | Menu: Rename, Pin/Unpin, "Move to project…", Archive, Export as Markdown, Export as JSON, "Delete…"; an archived session has Unarchive in place of Pin, Move and Archive |
| 3 | Rename in place | Menu -> Rename (or double-click the title), type, Enter | Field "Session title" edits; Enter keeps; Esc/Escape keeps the old title; a persistent agent's session cannot be renamed by double-click |
| 4 | Pin | Menu -> Pin | Row gets a "Pinned" marker and moves to the pinned area; Unpin reverses |
| 5 | Archive | Menu -> Archive | Row moves to the collapsed "Archived" group at the bottom (list "Archived sessions"); opening it shows "This session is archived: it is not running and keeps its history. Unarchive it to continue." with an Unarchive button; composer hidden |
| 5a | Open an imported session (`imperium session import <file>`) | Row in "Archived"; row menu and palette | No Unarchive, Pin, Move or Archive; the note says "Imported, unsigned: who made this session cannot be checked. It is read-only."; no composer; open permission requests and questions are not shown; search does not find it unless imported with `--searchable` |
| 6 | Search | Type in the search box (aria "Search sessions") above the list: "retry budget" | After a short delay "Searching..." then rows per match with excerpts and matched words marked; archived hits are flagged "Archived"; "Clear search" button resets |
| 7 | Open a hit | Click a result | The session opens scrolled to the matching event |
| 8 | Export | Menu -> Export as Markdown / JSON | A file/save dialog or download; file contains the transcript; a notice says where it went |
| 9 | Delete | Menu -> Delete session | Dialog "Delete session" explaining what is erased, buttons Cancel and "Delete session"; after confirming the session is gone from the list and search |
| 10 | Palette actions | Ctrl+K: "Archive session", "Pin session", "Compact conversation", "Next session"/"Previous session" (Ctrl+PageDown/PageUp) | Same effects as the menu; next/previous skip archived sessions |
| 11 | Move to another project | Menu -> "Move to project…" (or a project row's menu "More for <project>" -> "Move the open session here…") | Dialog "Move “<title>”" with the select "Project" (every other project, "Unsorted" last) and buttons Cancel and "Move session". When the project allows no more than now, the row moves under it at once, its project unfolds and the row has the focus |
| 12 | Agree to what changes | The project allows more than now | Nothing has moved; a warning "In <project> this session can do more than now" lists each change (folders, rules that no longer ask, network, plugins); Cancel has the focus; "Allow and move" moves it |
| 13 | Share as a bundle | Menu -> "Share as bundle…" | Dialog with the line "No finding does not mean there are no secrets. Read the session before you share it.", each replacement as plain text, a "Keep" box only on findings that merely look like secrets; unticked boxes for added memory, personal names and each binary file (ticking a file warns it is not redacted); a changed choice previews again; "Make bundle" then shows the file's path and size, and on a server "Save to this computer…" opens a save dialog. "Include checkpoints" (unticked) lists each checkpoint with its files, or why it is left out, with a box to include one's binary files (unwalked) |
| 14 | Import a bundle | Menu -> "Import session…", "Choose file…" | The bundle is stored as a read-only archived session; a refusal shows the reason and stores nothing. Not offered on a server |
| 15 | Fork an imported session | Its menu -> "Fork into an environment…", choose one, "Fork" | A new session opens in that environment with the conversation; "Fork" is off until an environment is chosen; a fork before a compaction is refused with the reason. With an environment chosen, one "Checkpoint repository" picker per environment folder; picked folders get the bundle's checkpoints (rewind files to them from the Checkpoints list), unpicked ones and a bundle without a pack say in the transcript that rewinding is unavailable; a folder that is not a repository of the fork is refused and no session is left |

Success criteria

- After reload: order, pins, titles, archive state and the project each session was moved to persist; deleted sessions do not return; search finds only live (and flagged archived) sessions.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 6 | No matches | Empty state "No session mentions that" |
| 6 | Search backend fails | Notice titled "Search failed" with the reason; list returns on Clear |
| 6 | Scope | Search covers every session, whichever project is selected |
| 3 | Empty title | Reverts to the previous/auto title |
| 5 | Session is running | Archiving stops it or is refused with a message (record which) |
| 9 | Session has worktrees/PR | Dialog warns what else is removed (worktree files); Cancel keeps all |
| 9 | Delete fails | Danger toast; row stays |
| 11 | A turn, a subagent, a queued message, a background command or a terminal is active, or the session waits for an answer or watches a pull request | Danger notice "This session cannot be moved: <reason>"; the dialog stays open, nothing is stopped, the row stays |
| 11 | The session works on a git worktree | A project with a folder in that repository takes it, on the same branch; any other project and "Unsorted" refuse with the reason |
| 11 | No session is open, it is already in that project, or it is a project's agent | The project row's item is off and says why |
| 11 | The project's folder is a link in the session's worktree, or leads out of it | The move is refused with the reason; put the folder back in the worktree first |
| 11 | Moved to "Unsorted" | It keeps its folders under your own rules alone, and is still under "Unsorted" after a restart |
| 12 | Another project is picked | The list of changes goes; "Move session" asks again |
| 1 | No sessions | Each project says "No sessions"; below the list, empty state "No sessions yet" with the button "Start a session" (while disconnected: "Imperium Core is not connected. Reconnect from the bar at the top of the window.", no button) |
| 1 | Daemon auto-archive (`sessions.auto_archive_after_days`, SET-15) | Idle sessions appear under Archived without user action |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2 | Row menu opens with Enter on the "More for" button; arrows; Esc | Each item announced; Pinned marker has aria-label "Pinned" | status badge text 4.5:1, not colour-only | returns to the button |
| 3 | Enter/Esc commit/cancel | "Session title" edit | n/a | field then back to row |
| 6 | Typing then Tab to results | Results list "Search results"; excerpt text read with marks | highlight not colour-only | stays in input until Down/Tab |
| 9 | Dialog traps focus; Esc cancels | Dialog title "Delete session" | danger button 4.5:1 | initial focus on Cancel (verify) |
| 11 | Menu with arrows and Enter; the dialog traps focus; Select with arrows and Enter; Esc cancels | Dialog title "Move session"; select "Project" with its hint; the refusal is an alert | primary button 4.5:1 | first control on opening, then the moved row (or the menu button it came from) |
| 12 | Enter on Cancel changes nothing; Tab reaches "Allow and move" | The warning is a status with the list of changes | warn notice 4.5:1 | Cancel |

Variants

- Sheet mode at 560px (Projects in a sheet); light/dark; 200% scale.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: the empty Sessions list offers "Start a session" instead of describing the "+" (F-22, F-12).
- UX-PROJECTS: sessions are listed under their project in one Projects panel; search covers every session.
- UX-PROJECTS-MOVE: steps 11 and 12 are new: a session moves to another project from its own menu or the project's, and what the project allows more is agreed to first. Step 2 names the menu as it is.
- UX-PROJECTS-MOVE/fix-r1: edge branch at step 11: a linked folder in the session's worktree refuses the move.
- 2026-12-22 UIX/3: step 1: the selected row is wash, bar and weight, and a project's folders are in a tooltip (no native title); step 2: the row's "More for" button is visible at rest and no longer takes the place of the time, the pin mark or the count.
- 2026-12-22 UIX/3/fix-r1: step 1: a session row's details (status, place, model and cost, worktrees) are in the shared tooltip, reached by keyboard focus too, not a native title.
- 2026-12-22 UIX/3/walk-fix-r1: step 1: in a rail narrower than 16 rem a session's row drops its time and gives the room to the title (at 860 px the titles read "Wri…"); the time is the tooltip's last line ("Last active: …"). Walked at 860 px in chromium.
- 11/6: steps 13 to 15 are new: share as a bundle, import, fork an imported session; the row menu has these items. Not walked.
- 11/8b: step 15 takes the bundle's checkpoints into picked folders. Not walked.
