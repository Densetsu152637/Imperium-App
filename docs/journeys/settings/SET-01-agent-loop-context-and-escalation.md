# SET-01: Agent turn limits, loop guard, resume window, auto-compaction and escalation

Persona: power user tuning how long agents run and when they stop themselves; mouse and keyboard.
Goal: set the step cap, loop guard, resume window, compaction point and escalation rules, and see each take effect in a session.
Entry state: Settings -> "Agents and workflow" pane open on a connected app with default values (fixture F-DEV).
Preconditions: A model that can loop cheaply (or the fake daemon `live(sessionId)` scripting repeated identical calls). Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Agents", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control, under the sub-headings "Agent loop", "Context" and "Escalation" (SET-02 and SET-03 hold the other groups). These rows share the Agents pane with SET-02 and SET-03; all appear in the daemon order. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

The "Consul escalation" switch (above the rows, not yet walked)

| # | Intent | Action | Expected visible result |
| C1 | Turn it on | Tick "Consul escalation" | A confirmation names what a takeover may spend and do, in every permission mode. Cancel writes nothing; "Turn on" sets profile consul, all three kinds and threshold 2 |
| C2 | See it work | After restarting imperium-core, let a work-mode subagent task be rejected twice | A takeover notice, any question as plain text, and "Consul handed <task> back: <status>"; the task's cancel control stops it. A chat session says once that it does not escalate |
| C3 | Turn it off | Untick | The profile is unset without a question |

Effects to confirm

- `agents.max_steps` = 3: a turn that needs more stops after 3 model calls with a clear notice; 0 means no cap.
- `agents.loop_detection` on with `agents.loop_repeat_limit` 2 and `agents.loop_window` 6: the same call repeated shows the "change approach" notice, a second detection ends the turn as "needs attention".
- `agents.resume_days` 1: a session idle for longer is not resumed after a daemon restart.
- `context.auto_compact_at`: a long session compacts at that fraction/point and the conversation shows a compaction notice.
- `escalation.profile`/`kinds`/`threshold`: after repeated failures the task escalates to the named profile (check the Agents panel row). A finished takeover is judged by a read-only critic on another frontier model (listed as its own task) or handed back unverified; a takeover that asks a question shows it in the delegating agent's report, and in a headless session it ends as an error.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `agents.max_steps` | Steps per turn | number | Model calls an agent may make in one turn before it stops; 0 (the default) is no cap. Token, cost and time budgets and the loop guard still end a turn. | user only |
| `agents.loop_detection` | Loop detection | toggle | Watch each turn for an agent going round in circles (the same call with the same result, a cycle of 2 to 4 calls, or the same reply with no new tool result). The first detection tells the agent to change approach and shows a notice; a second in the same turn ends the turn (needs attention). | user only |
| `agents.loop_repeat_limit` | Loop repeat limit | number | How many times the same call with the same result, a cycle, or a reply must repeat to count as a loop (at least 2). | user only |
| `agents.loop_window` | Loop window | number | How many recent calls the same-call check looks at. | user only |
| `agents.resume_days` | Resume sessions (days) | number | Sessions active within this many days continue after the daemon restarts. | user or agent |
| `escalation.profile` | Escalation profile | text | The harness profile (one of your own agent files, or a built-in one such as consul) that takes over a subagent task that keeps being rejected: it continues that task from where it stands, with the same conversation, tools, permission mode, budget and location, at most once per task. Empty (the default) binds nothing. Only you set it, in your own config.toml: an agent, a project file, the environment or the app settings file cannot, and changing it asks you every time. | user only |
| `escalation.kinds` | Escalation counts | list, one per line | Which rejections count toward a takeover, one per line: approval_declined (you declined an approval), tool_failed (a tool did not run or returned an error), critic_rejected (a critic started for that task refused its result). Default: only a critic's rejection counts. | user only |
| `escalation.threshold` | Escalation threshold | number | Counted rejections of one subagent task within one turn that start a takeover (1 to 10). Default 2. The count is per task, never across tasks. | user only |
| `context.auto_compact_at` | Compact at | number (decimal) | Compact an agent's conversation mid-turn when the next model call would use this share of its model's context window (0.85 is 85%); 0 never does. Needs a known context window. | user or agent |

Success criteria

- Every row above was changed, observed, reset and re-checked after restart; the daemon file (shown under Settings -> Data and changes "Config file") contains exactly the changed keys while set and none after reset.

Edge and error branches
| Step | Condition (SRP) | Expected result and recovery |
| 2 | Invalid value (text in a number row, out-of-range, bad path or secret name) | The number row ignores non-numbers and reverts; the daemon refuses other invalid values and a danger notice shows its message; the row keeps the typed text until reload (suspected S-02: it should revert) |
| 2 | Empty text/number | Sends null: default returns |
| 2 | Environment variable or project file sets the key | Badge "set by an environment variable" / "set by the project" / "set in the model configuration"; after editing a notice "<key> is set by an environment variable, a project file, or the model configuration, which wins." |
| 2 | Daemon not connected | Pane shows "Connect to imperium-core to change these settings." and rows are disabled |
| 2 | Agent-settable key changed by an agent | Appears in Settings -> Data and changes when logged (POL-04); the row updates on reload |
| 5 | Browser preview | User-only keys fail with an error from the app bridge (S-01) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-4 | Tab through rows; Space toggles; select opens with Enter; text commits on Enter/blur; list fields commit on blur | Each control has the row label as its accessible name; switches announce on/off; enum selects announce value | muted descriptions 4.5:1; "set by..." badges 4.5:1 | stays on the edited control; the "reset" link is reachable next in order |

Variants

- Viewports 1440x900, 1024x700, 560x800 (rows stack, controls full width); light, dark, reduced transparency, forced colours; Interface scale 200%.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 1: descriptions no longer end in the key (S-20) and rows that apply after a restart carry a "Needs restart" badge (F-03); step 2 notice is "Restart to apply" and Esc saves a typed value; step 4 button reads "Reset"; the config file row is "Config file". Rows now sit under sub-headings (S-19). Not walked.
- 2026-12-20 UX-REWORK/settings-1 (copy): the quoted setting descriptions follow the plain-language rewrite in the registry (no raw keys, environment variables or method names; F-02).
