# SES-06: Stop, resume and when usage runs out

Persona: user who needs to interrupt a long turn, come back later, and survive a provider's usage limit.
Goal: stop a running session, resume it (button and shortcut), survive an app/daemon restart, and set what happens when usage runs out.
Entry state: a session mid-turn with subagents; `agents.resume_days` default.
Preconditions: a long-running prompt or `live(sessionId)` in the fake daemon. For limits a budget set to "Block" (POL-03) or a fake rate-limit.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Stop | Click "Stop" in the session header (tooltip "Stop: pause the agent and its subagents at their next safe point (Ctrl+.)") or press Ctrl+. | Status badge "Paused"; banner "Stopped. The agent and its subagents are paused where they were; messages you send wait in the queue." with a "Resume" button; header shows "Resume" |
| 2 | Message while stopped | Type and send | Message waits in "Queued messages" |
| 3 | Resume | Click "Resume" (or Ctrl+.) | Work continues from where it paused; queued message runs after; banner disappears |
| 4 | Restart survives | Quit app, relaunch, open the session | Session still listed; stopped/running state restored (within `agents.resume_days`) |
| 5 | Usage-limit wait | Hit a limit | WaitLine in the conversation: "Model: <name>" with waiting time, buttons "Resume now", "Send anyway", and Stop/Resume as appropriate; badge "Paused" |
| 6 | Set the policy | Footer/drawer "Session options" -> "Usage limits" -> select "When usage runs out" | Options: "Wait for the provider's reset", "Resume at a set time", "Retry every N minutes", "Stop and tell me"; fields for the time, "Retry every"/"Every" (minutes) and "Give up after" (hours); buttons "Save" (shows "Saving...") and "Revert" |
| 7 | Resume now | In the WaitLine click "Resume now" | Retries immediately |
| 8 | Budget stop | Send with a used-up budget configured to ask or block | Ask shows the pending message with "Send anyway" and "Don't send". Block shows the budget refusal and returns the draft |
| 9 | Subagent control | Agents panel row menu: "Open log", "Resume", "Cancel" | Row state changes; a subagent paused for a steering message shows "Paused for a steering message to the root agent. Resume it, message it to re-brief it, or cancel it." |

Success criteria

- Stop is acknowledged within the next safe point; Resume restores working state; policy persists in the session summary after reload.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Nothing running | Stop absent (button shows only while stoppable) |
| 1 | Session archived | No Stop/Resume; archived note instead |
| 3 | Daemon restarted while stopped | Session shows stopped after restart; Resume works. If a call was waiting for approval, its card is gone and the turn goes on; the call is asked again if the model repeats it |
| 5 | Waiting forever | "Give up after" ends the wait; session shows Idle with failure notice |
| 6 | Invalid time/number | Save disabled or inline error |
| 6 | Another client changed the policy | `Revert` restores the saved value |
| 8 | Cancel the send or the confirmed send fails | The message returns with its original attachments. If a newer draft occupies the composer, clear it or finish it first, then activate "Restore failed draft" |
| 8 | More than one message awaits confirmation | Each question names its own pending message. Answering one leaves the others pending |
| 8 | The connection changes while confirmation is open | The original confirmation cannot send to the replacement connection. Return the draft with "Don't send", then send again |
| any | Shortcut rebound in Settings -> Keyboard | Tooltip shows the new keys; old keys do nothing |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-3 | Ctrl+. toggles. Focus the header Stop or Resume button to see its shortcut | Stopped banner is a `status`; badge text changes | banner text 4.5:1 | focus stays on the control or composer |
| 5 | WaitLine buttons reachable | elapsed time announced as label `waiting for <time>` | n/a | n/a |
| 8 | Focus the budget indicator for usage, reset time, and what happens at the limit | The status includes the budget name and usage percentage | n/a | focus stays on the indicator |

Variants

- Widths 560/1440; light/dark; reduced motion (no spinner animation on waiting).

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-26 APP-638 adds separate decisions and draft recovery in step 8.
- 2026-12-26 APP-638 makes the header shortcuts and budget indicator details available on keyboard focus.
