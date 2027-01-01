# SES-11: Chat settings: send key, Markdown, code wrapping, follow output, push-to-talk key, text sizing

Persona: reader who tunes how conversations look and behave; mouse and keyboard.
Goal: set every Chat setting and see each take effect in a live session without reloading.
Entry state: an open session containing a long Markdown reply with a table, a long code line (over 200 chars) and a tool output; Settings -> General open beside it (or reopen between checks).
Preconditions: F-DEV with such a transcript (the e2e fake daemon can script it).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the pane | Ctrl+, -> "Chat" | Rows: "Send with", "Render Markdown", "Wrap long code lines", "Session output", "Follow new output", "Push-to-talk key" |
| 2 | Send key | "Send with" -> "Ctrl+Enter" | Composer and new-session placeholders say "Ctrl+Enter"; the Send tooltip reads "Send (Ctrl+Enter)" and Queue "Queue for after this turn (Ctrl+Enter)"; Enter inserts a newline; Ctrl+Enter sends |
| 3 | Markdown off | Toggle "Render Markdown" off | Replies show raw text with asterisks and pipes; the session drawer "Session options" has its own "Render Markdown" switch which overrides per session |
| 4 | Wrap code | Toggle "Wrap long code lines" on | Code blocks and tool output wrap instead of scrolling sideways |
| 5 | Follow output | Toggle "Follow new output" off | While the agent writes, the view stays where it is; "Jump to latest" appears |
| 5a | Session output | "Session output" -> Summary, Normal (default), Thinking or Verbose; the row says what each shows | Open sessions change at once; a session with its own choice ("Session options" -> "Session output") keeps it until set to "As in Settings"; Ctrl+O (Settings -> Keyboard, "Session output level") steps the level of the open session |
| 6 | Push-to-talk key | Press Change and hold a combination (for example Ctrl+Shift+J or F9); Esc cancels; "Turn off" leaves the mic button only; Reset returns to Ctrl+Space | The row shows "Press the new keys…", then the chosen keys, and the composer tooltip names them. A combination used by sending (any Enter combination), a shortcut (its current keys or its default) or text editing shows a warn notice naming it ("Ctrl+K is already used by the Command palette shortcut.") and the saved key is not changed; a plain letter is refused with "Hold Ctrl (Cmd on macOS) or Alt as well" |
| 7 | Reset | Click "reset" beside a changed row | Row returns to its default (Enter, on, off, on, Ctrl+Space) and the link disappears |
| 8 | Persist | Reload / restart | All choices persist (app settings document) |

Settings covered here (app settings)
`sendKey`, `renderMarkdown`, `wrapCode`, `autoScroll`, `transcriptView`, `pushToTalkKey` (also SES-03).

Success criteria

- Each toggle changes the live view within one frame, with no reload; reset returns the default; values persist after restart.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Draft in the box while switching | Draft kept |
| 3 | Per-session switch differs | Session switch wins for that session until reset (note: the setting description says "Each session can still switch") |
| 5 | User scrolled up | Auto-follow stays off until "Jump to latest" even when the setting is on |
| 6 | Mac | Ctrl+Space shown as Ctrl (Cmd keys are not used for PTT); check labels per platform |
| 6 | Speech-to-text not set up | Setting still changeable; PTT use shows an error (SES-03) |
| search | Type "wrap" in Search settings | The row is found from any pane, and edits there behave the same |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-7 | Tab through rows; Space toggles; select opens with Enter | Switch announces name and state ("Wrap long code lines, off"); select name and value | switches show state by position and label, not colour only | stays on the changed control |
| 3 | Raw mode remains readable by a screen reader | n/a | code in raw mode 4.5:1 | n/a |

Variants

- Light/dark; Message text 50% and 300%; Code text 50% and 300%; Line length 50 and 200 ch; Message font sans, serif, monospace (SHL-01 owns those rows, check them together here once).
- Width 560.

What changed

- 2027-01-01 SESSION-TEXT: Message text and Code text start at 95%, with the Interface scale still at 100%; explicit 100% and enlarged choices persist. Check prose, inline code, code blocks and expanded tool output remain selectable at ordinary and narrow widths; walk not yet done.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-22 FU-a/ptt: step 6: the key is recorded, not picked from a list; not yet walked.
- 2026-12-20 UX-REWORK/shell-1/fix-r1: step 2: the Send and Queue tooltips follow the send key (S-03).
- 2026-12-28 UX1/VIEW-2: step 5a: Session output levels; not yet walked.
