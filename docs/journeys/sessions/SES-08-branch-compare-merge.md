# SES-08: Branch from a message, compare models side by side, and merge a branch back

Persona: developer trying two models or two approaches on the same prompt.
Goal: branch a session from a past message, run the same message on several models, pick the winner, and merge its files back.
Entry state: a session in a git environment with several turns and at least one file change; two or more usable models.
Preconditions: F-DEV; sessions started in worktrees (SES-01 step 7) for a merge with file changes.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Branch | Hover a past user message and use "Branch from here" | A new session opens, titled as a branch, with a note under the header ("Branched from ..."), "Open it" link back to the source, and "Merge into source..." when it has worktrees |
| 2 | Compare models | Footer button "Compare models" | Drawer "Compare models": list "Models to compare" (checkboxes), text area "Message for every model" (placeholder "The message to send to every model"), buttons Start and Cancel; "No models are set up yet." if none |
| 3 | Run the comparison | Select 2+ models, type a message, Start | Comparison view lists one branch per model with Tokens, Cost, Time columns (titles "Tokens read and written", "What the turn cost", "Time spent in model calls") |
| 4 | Pick a winner | Per branch: Open, or "Pick and merge" (title "Keep this branch, archive the others, and merge its files back") or keep only (title "Keep this branch and archive the others") | Others move to Archived; merge dialog opens for "Pick and merge" |
| 5 | Merge dialog | Header "Merge branch" -> title "Merge "<branch>" into its source" | "Working out what would change..." then a list of files/conflicts, buttons Merge and Cancel |
| 6 | Confirm | Click Merge | The branch's files apply to the source session's tree; a confirmation line; branch note updates |
| 7 | Side by side | In a branch click "Compare side by side" | The comparison panel for the shared comparison id |

Success criteria

- Source session unchanged except for merged files; losing branches are archived, not deleted; comparison costs visible per branch.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Session archived | "Branch from here" absent |
| 2 | One model only | Start disabled or comparison of one (record) |
| 3 | A branch fails (model error, budget) | That branch shows its failure; others continue |
| 5 | Merge conflicts | Dialog lists conflicting files; Merge disabled or asks how to resolve |
| 5 | No worktree on the branch | "Merge into source..." not offered |
| 5 | Branch turn running | Tab to "Merge into source…" and read "Wait for the current turn to finish before merging." Enter, Space and a pointer click leave the dialog closed. After the turn finishes, activate the same control and the merge dialog opens |
| 6 | Daemon error | Danger notice in the dialog; nothing applied |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Branch action reachable by Tab on the message (not hover-only) | "Branch from here" | n/a | opened session composer |
| 2 | Checkboxes by Space | "Models to compare" group; "Message for every model" | 4.5:1 | drawer first control; Esc closes |
| 5 | Focus "Merge into source…" for an explanation. Esc closes the dialog | Dialog titled "Merge branch" | danger/primary distinguishable | Merge not default if destructive (check) |

Variants

- 560px: drawer becomes full width; comparison table scrolls (check the scroll container is reachable by keyboard).
- Light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-26 APP-638 makes the "Merge into source…" explanation available on keyboard focus, including while the branch is busy.
