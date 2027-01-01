# SES-09: Review changes, rewind to a checkpoint, commit, and manage the pull request

Persona: developer reviewing what an agent changed before keeping it.
Goal: read each diff, accept or reject hunks and files, rewind if needed, commit, open or bind a pull request, and enable auto-fix or auto-merge.
Entry state: session in a git environment where the agent changed 2 text files and added 1 binary; GitHub access configured for the PR branch (SET-13).
Preconditions: F-DEV; a repository with a GitHub remote (for the PR card use a scratch repo). Do not enable auto-merge on a real repo during a walk.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open Review | Panel "Review" | Header "Since" select with "the session's start" and checkpoints (aria "Review changes since this checkpoint"), "Refresh the review" button, menu "Rewind to a checkpoint" (hidden while the agent is busy); list "Changed files" |
| 2 | Read a diff | Expand a file | Hunks with headers; each hunk and file has "Accept <what>" and "Reject <what>" buttons; a binary or large file shows "Binary or large file - Accept or reject it whole." |
| 3 | Reject a hunk | Click "Reject hunk ..." | Hunk is reverted in the working tree; list refreshes |
| 4 | Rewind | Menu "Rewind to a checkpoint" -> pick one | Confirmation, then files and conversation return to that checkpoint; a notice states what was restored |
| 5 | Commit | Footer: select "Repository to commit in", field "Commit message" (prefilled from the session title), Commit | Confirm group "Confirm" ("Commit ...?" ); after confirming the changes leave the list. With Models used, check `git log -1 --format=full` for your author and one coauthor line per known model whose local edits remain. Replacing all edits manually before committing should leave no new coauthor. |
| 6 | Open a pull request | "Open pull request" | Confirm "Push the branch and open a pull request?"; Cancel keeps; a PR card appears in the session when done; if `gh` is unavailable the panel shows "Commands to open the pull request" to run yourself |
| 6a | Check the evidence | Open "Evidence for the pull request" above the commit box | The checks (passed, failed, stale, not run), the reading order and, for UI changes, the first and last browser screenshot or "Screenshots: not captured"; the text is editable and "Add to the pull request" leaves it out |
| 7 | PR card | In the session header area | Card "Pull request": title, status, "Failing checks", "Open on GitHub in your browser" (opens the system browser, see LinkDialog), merge method select ("Merge method"), auto-fix and auto-merge toggles with their reasons |
| 8 | Bind an existing PR | "Bind a pull request" -> field "Pull request address" (placeholder <https://github.com/owner/repo/pull/12>) -> Bind | Card shows that PR; wrong repo gives "It must be a pull request in this session's repository." |
| 9 | Untrusted comment notice | When PR comment text was handled | Notice "Untrusted comment text was handled" with "Got it" |

Success criteria

- Working tree matches the accept/reject choices; commit exists in the chosen repo; PR card reflects status; after reload the card and review state persist.
- A row's *Open file* (hover or focus) opens the file in the Files panel at its first changed line; a deleted file has none. The Files panel gets a usable height in its stack, or opens as a sheet at a narrow window (FIL-01).

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | No session open | Empty state "No session open - Open a session to review what it changed." |
| 1 | Session has no checkpoints | "No review" with the daemon's reason |
| 1 | No changes | "No changes to review" ("No changes left to review since this checkpoint.") |
| 3 | File changed since | Reject refused with a message; Refresh |
| 5 | Nothing staged / empty message | Commit disabled |
| 5 | Several repos | Repository select appears |
| 6 | Not signed in to GitHub | Error with how to fix (SET-13 `github.token_source`); no PR opened |
| 7 | GitHub unreadable | Title "GitHub could not be read just now" |
| 7 | Auto-merge disabled by server mode or `github.automerge.allowed` off | Toggle off with reason ("daemon.server" notes) |
| 8 | Not a PR URL | Inline error |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2 | Accept/Reject are buttons with full names | "Accept hunk 2 of file.rs" etc. | diff add/remove coloured but also +/- signs | stays near the hunk |
| 5-6 | Confirm uses `alertdialog` "Confirm" | Reads the question | n/a | initial focus on Cancel (verify) |
| 7 | Status uses text not colour only | "Status" list; "Failing checks" list | status chips 4.5:1 | n/a |

Variants

- Review panel narrow (sheet) at 560px; light/dark; forced colours (diff stays legible).

What changed

- 2027-01-01 PANELS-RESIZE: step 1 no longer lists a Review panel shortcut. Walk not yet done.
- 2026-12-29. Step 5 checks Git coauthors after review commits. Walk pending.

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-22 UIX/5: step 1: with no checkpoints the header reads "Since the session's start" as text, not a disabled select. Step 2: a file's row is one button that folds its changes (the full path in its tooltip), with "Accept this file" and "Reject this file" always shown beside it, not inside it; a change's header wraps. While the session works, or an action runs, a line above the files says why Accept and Reject are off, and a line under Commit and "Open pull request" says why they are ("Enter a commit message first."). Both lines keep their height while empty, so the file rows and the buttons do not move when an Accept or Reject starts and ends; the pull-request card's line under its switches does the same. Step 9: "Got it" reads "Working…" while it works; with Imperium Core away the card says the switches cannot be changed. Not yet walked.
- 2026-12-22 UIX/5/walk-fix-r1: step 2: a file's Accept and Reject are drawn at rest (the rule that showed them lost to the one that hides row tools, so they were invisible until hovered). The reason line holds two lines, so the rows do not move when the session's turn starts and ends (its reason wrapped to two and moved them by a line). The commit message is drawn as a field. Walked in chromium at 1440 px.
- 2026-12-23 LAND-547: links between the Review and Files panels. Not walked.
- 2026-12-23 SHOWDIFF/836: the panel a link leads to gets a usable height, or opens as a sheet at a narrow window; *Show diff* lands on the first changed line. Not walked.
