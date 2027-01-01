# SES-12: Reading the transcript: thinking, tool calls, plan, failures and assumptions

Persona: developer following an agent's work; mouse and screen-reader passes.
Goal: understand what the agent thought, which tools it ran with what result, its plan, and why a turn failed, without drowning in detail.
Entry state: a session with a long turn that includes reasoning, 6+ tool calls (reads, a failed command, an edit), a plan, and one failed turn later.
Preconditions: F-DEV or the fake daemon `live(sessionId)`. Settings -> General defaults, so "Session output" is Normal.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | See reasoning | Ctrl+O once (Thinking level; Normal hides reasoning), then while the model thinks | One quiet collapsed row "Thinking..." with a small pulse and elapsed time; afterwards "Thought for N seconds" |
| 2 | Read it | Click the row (or Enter/Space) | The reasoning text expands (`aria-expanded` true); click again collapses |
| 3 | Tool groups | Consecutive tool calls (in Normal, thinking between them does not split them) | One button line per group (for example "Read 3 files, ran 1 command") with the current call's summary while running and the number of failed calls; it stays one line as calls arrive; open it with a click or Enter (`aria-expanded`) to list its calls |
| 3a | Change the level | Ctrl+O, or "Session options" -> "Session output" | Summary: per turn your messages, one work line (time, calls, files changed, lines added and removed when known; the newest text while running) and the final reply. Normal: full text, calls folded. Thinking: plus reasoning. Verbose: every call on its own, input and output open, long ones cut. The new level is announced once, the reading position and an open approval stay, and a subagent's view follows |
| 4 | One call | Open a call | Icon states "running", "succeeded" or "failed" (accessible names); body shows "Arguments" and "Result"; long text is cut with "Show more" |
| 5 | Failed tool | Open the failed command | Marked failed with its output; the agent's next message addresses it |
| 6a | Tasks | With task scopes on, open "Tasks" under the plan | Each task shows its title, state and size; "Recall" shows the stored text as plain text to the user only, and "Pin" keeps it in the conversation. With task scopes off nothing is shown |
| 6 | Plan | When the agent keeps a plan | A plan view above the conversation lists steps with their states and updates as steps finish |
| 7 | Waiting line | While waiting on a model or queue | Line with "Model: <name>", elapsed time and Stop/Resume actions (SES-06) |
| 8 | Failed turn | Force a failure (kill the endpoint) | An entry titled "Turn failed" with the daemon's reason and what to do; the status badge says "Needs attention"; a notification if enabled |
| 9 | Assumptions and open questions | A turn that ends with them | Entries titled "Assumptions" and "Open questions" |
| 10 | Subagent notices | A delegation | Entry with the task id, title and model; clicking opens the agent view (SES-10) |
| 11 | Copy and branch | Hover or focus a message | Actions such as "Branch from here" appear (SES-08); text is selectable for comments (SES-02 step 9) |
| 12 | Open a file the reply names | Click `src/lib.rs:12` (or Enter on it) | The Files panel opens at line 12 with the line marked; a name outside the session's folders is dotted text whose tooltip says why it does not open |
| 12 | Thinking that was ended | A local model thinks past its allowance (SET-06) | The reasoning row closes; a notice says how long the model thought, names the effort and its limit, suggests a higher effort first and `runtime.llamacpp.max_thinking_tokens` second, and says the call goes out once more with thinking off; the answer follows in the same turn |
| 13 | The answer is being checked | A profile that reviews its work (Emperor) after a turn with edits | After the answer, one notice "checking the answer: ..." names the reviewer and the model; the turn stays running until the review ends, and Stop ends it (SES-06) |

A failed or denied tool call shows a "Failed" chip on its row (and on a program card); a folded
group of calls shows how many failed. The session header shows "N failed tool calls", including
subagents' calls, with a tooltip saying what is counted; it is absent when nothing failed. Screen
readers hear "failed" once per row, from the icon.

Success criteria

- Collapsed by default so a long turn stays scannable; every state (running, ok, failed) is visible by text or icon name, not colour only; reload shows the same entries.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Model emits no reasoning | No row |
| 2 | Very long reasoning | Scrolls inside the row, page still reachable |
| 4 | Huge output | Cut with "Show more"; the full output is in the Context drawer's Outputs (SES-10) |
| 4 | A `run_script` program | One card: the program, the calls it makes nested as rows while it runs, what it printed and a line of counts; open while it runs, closed after unless clicked, and the same after resuming the session |
| 6 | Plan replaced mid-turn | Updates in place |
| 8 | Offline during a turn | Banner (ONB-01) and the turn marked failed or paused on return |
| any | Render Markdown off | Raw text in messages; tool bodies unchanged |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-2 | Real button; Enter/Space toggle; time ticking is hidden from screen readers | "Thinking" or "Thought for N seconds", expanded state | muted text 4.5:1 | stays on the row |
| 3-4 | `details`/`summary` operable by keyboard | summary read; icons named "running"/"succeeded"/"failed" | failed marked beyond red | stays on summary |
| 8 | Failure entry in the polite log | read once | danger text 4.5:1 | n/a |

Variants

- Message text 50%-300%; code text and wrap on/off (SES-11); width 560; light/dark; reduced motion (no pulse).

What changed

- 2027-01-01 SESSION-TEXT: Message text and Code text default to 95% while the Interface scale remains 100%; verify prose, inline code, code blocks and expanded tool output stay selectable at ordinary and narrow widths; walk not yet done.
- 2026-12-20 UX-JOURNEYS/map-fix-r1: journey added (surface-completeness pass).
- 2026-12-22 65/3b: program card added to the edge branches; not yet walked.
- 2026-12-23 TOOLFAIL/3: failure chip and session counter; not yet walked.
- 2026-12-23 LAND-547: step 12, file links. Not walked.
- 2026-12-28 UX1/VIEW-2: steps 1, 3 and 3a: levels of detail; not yet walked.
- 2026-12-29 repair-5: step 3a: a screen reader hears the new level, not the rows it adds; not yet walked.
