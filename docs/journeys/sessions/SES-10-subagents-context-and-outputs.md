# SES-10: Subagents, the context drawer and knowledge agents

Persona: power user watching delegation and context use.
Goal: follow subagents, open one, read the context window breakdown and totals, and keep a finished subagent as a knowledge agent.
Entry state: session whose root agent delegated 2 subagents (one finished, one running); a model with a known context window.
Preconditions: F-DEV; the fake daemon `live(sessionId)` can script subagents. Knowledge feature on (SET-08).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | See delegation | Open the Agents panel | List "Subagents": each row has a status dot, the title and the elapsed time; where the panel is at least 352 px wide a second line gives model, cost and task id; at every width the same details are a tooltip on hover and keyboard focus; empty state "No subagents - Subagents appear here when the agent delegates work." |
| 2 | Open one | Click a subagent | Agent view with breadcrumb ("Back to <session>", Esc), status, cost (title "Subagent cost"), its own conversation, and a "Working..." line when running. A steering message appears in that conversation immediately and is absent from the separate queue list; delivery leaves one entry. A partial assistant reply remains once and is marked "Interrupted by steering". |
| 3 | Row actions | Row menu "More for <title>" | "Open log", "Resume", "Cancel", "Keep as knowledge...", "Retire knowledge agent" (where valid) |
| 4 | Keep as knowledge | "Keep as knowledge..." | Form "Knowledge agent": field "What it knows about" (placeholder "The billing crate and its invoice rounding"), buttons Keep and Cancel (tooltip "Other agents can then ask it questions instead of reading what it read again") |
| 5 | Ask it | In the knowledge section field "Ask <title> a question" | A question entry under "Questions"; answers listed; "Nobody has asked it anything yet." initially |
| 6 | Retire | "Retire" | Stops keeping it (tooltip "Stop keeping it as a knowledge agent; it stays a finished subagent") |
| 7 | Context drawer | Click the context meter at the right of the session footer (it opens the drawer named "Context and outputs") | Drawer with "Context window" (breakdown chart + table: Region and category, Tokens, Used (in the request), Pre-allocated buffer, Allocated (used + buffer), Unallocated), "Session totals" (Prompt tokens, Cached, Completion, Model calls, Cost) and "Outputs" (last 8 tool outputs or "No tool output yet.") |
| 8 | Change the agent shown | In the breakdown select "Agent" | Table switches to that agent's context |
| 9 | Compact | Palette "Compact conversation" | Conversation summarised; context window numbers drop; a compaction notice appears |
| 10 | Telemetry and Resources | Panels Telemetry / Resources | Models in use with live tokens/s; "No models in use" empty state |

Success criteria

- Numbers in the drawer equal the Usage panel's session totals (MOD-07/POL-03); a kept knowledge agent persists after reload with its questions.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Subagent failed | Row shows the failure and "Open log" explains |
| 2 | Imperium Core disconnects in the subagent view | Send or Queue is disabled with the connection reason. The text and chips remain in the subagent's composer |
| 2 | Message or follow-up refused | The failure toast appears and the draft stays with that subagent. If a newer draft is present, finish it or clear it, then use "Restore failed draft" |
| 4 | `knowledge.enabled` false or `knowledge.max_per_session` reached | Keep refused with the list and a notice naming the setting |
| 5 | Agent busy / timed out (`knowledge.default_timeout_s`) | Question shows pending then a timeout message |
| 7 | No model call yet | "No model call yet." |
| 7 | Context nearly full | Breakdown shows high usage and the compaction auto point (`context.auto_compact_at`, SET-01) |
| 9 | Session busy | Compact disabled or queued |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2 | Esc returns to the session | Breadcrumb navigation landmark | n/a | returns to the clicked row |
| 7 | Focus the context meter for its explanation and an output row for the tool output | The chart summary and table include buffer and unallocated tokens | chart categories distinguishable by label, not hue only | drawer first control; Close button |

Variants

- Drawer in narrow width; light/dark; forced colours for the chart.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-26 APP-638 covers offline Queue and draft recovery in step 2.
- 2026-12-26 APP-638 makes context and tool output details available on keyboard focus in step 7.
- 2026-12-22 UIX/5: an Agents row keeps its model, cost and task id in a second line where the panel has room and in a tooltip on hover and keyboard focus (no native title); a knowledge agent's topic is in that tooltip. In the agent view a paused subagent's Resume button reads "Working…" while its action runs, and Cancel in its menu gives the reason while disabled. Not yet walked.
- 2026-12-22 UIX/5: steps 4 to 6: Keep and Ask show why they cannot run in words under their form (also the button's description); "Keep as knowledge" and Retire explain themselves in a tooltip on hover and keyboard focus, and the buttons say what they are doing while they work. Not yet walked.
- 2027-01-01 STEERING-INTERRUPT: step 2 includes immediate pending-steer projection and one delivered entry in the agent conversation. Hosted journey still pending.

## Running a subagent on a pool worker

With a paired worker, an agent may start a read-only subagent with `run_there`. The user sees the
usual approval prompt, which only they can answer: the first time, it lists the paths that would be
sent and left out; after that, each command the worker asks to run, unless a rule decides it. A
denied first prompt sends nothing. A lost connection leaves the subagent interrupted: Resume carries it on here once the worker's lease
has passed (before that it says how long to wait), and Cancel ends it. With `pool.dispatch.auto`
it resumes by itself. Not yet walked.

## The Agents panel

| Intent | Action | Expected visible result |
|---|---|---|
| See what is running | Open the Agents panel | Header totals (cost, tokens, elapsed, running/done/failed), the main agent's row, a card per running or paused subagent and one line per finished one. Unknown values are a dash. Each subagent has a placeholder mark with its profile |
| Make room | "Collapse agents" (Enter or click) | A strip of marks; choosing one opens its log. The panel stays collapsed after a restart until "Expand agents" |
| Narrow panel | Narrow the column | Card lines wrap; nothing is cut off sideways and nothing moves |

## A workflow run

For a session that is a workflow run, the Agents panel shows the run instead. Written, not walked.

| Step | Do | Expect |
| --- | --- | --- |
| Watch a run | Open the run's session, then the Agents panel | The workflow name and status, tokens and agents used against the run's caps, each phase in program order, and per agent its label, profile, model, state (queued, waiting for lease and who holds it, running, completed, failed, stopped), tokens and cost, then the run's log lines as plain text |
| Read an agent | Choose its row | Its log opens in the main panel; choosing it again goes back |
| Stop | Press "Stop" while the run is queued or running | Every agent is cancelled and the run reads stopped. There is no Resume |
| Reconnect | Lose and regain the daemon connection | The tree is fetched again and moved on by events, one row per agent |
| Older daemon | A daemon without workflows | No session is marked as a run, so the view never appears |
