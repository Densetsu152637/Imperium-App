# SET-02: Ratio profiles and the small-model harness aids

Persona: power user of local small models who wants prompt rewriting, session state, ambiguity hints and tool-loading aids; mouse and keyboard.
Goal: toggle Ratio profiles, pick the default profile, and set each harness aid (auto / on / off) and its limits.
Entry state: Settings -> "Agents and workflow" pane open on a connected app with default values (fixture F-DEV).
Preconditions: A local model (MOD-02) and profiles listed (PRF-01). Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Agents", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control, under the sub-headings "Ratio profiles" and "Small-model aids". Shares the Agents pane with SET-01 and SET-03; the "Default profile" row is a select of profiles that can run a session. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

Effects to confirm

- Under **Git commits**, tab to **Git commit coauthors**. Confirm the reader announces **Models used** and the row shows **Needs restart**. Select **Imperium**. Check for **Restart to apply** before closing Settings. Reopen Settings and confirm the saved choice.
- Restart `imperium-core`, then start a new session before asking the agent to edit a file. Commit the edit through [SES-09](../sessions/SES-09-review-checkpoints-commit-and-pull-request.md). Check `git log -1 --format=%B` for a single Imperium credit. Use the review pane for this check because shell commits receive guidance only.
- Repeat with **Off**, including the restart and new session. Expect no added credit. Select **Reset** and confirm **Models used** returns, **Reset** disappears and **Restart to apply** appears. Restart the daemon before the next session.
- `ratio.enabled` off: the New session profile picker is inert (PRF-01 step 6).
- `harness.select` is edited by the special "Default profile" row (PRF-01 step 4), not a plain field.
- `harness.dereference`, `harness.state`, `harness.hints`, `harness.clarify`, `harness.tool_loading`, `harness.workflow_core`, `harness.task_scope` (each auto, on or off): with "on" the session shows the aid (rewritten message, state block, clarifying question, tool-search, a manifest that requires only core rules, scoped context); with "off" it never does; "auto" depends on the model; for `harness.tool_loading` and `harness.workflow_core`, the default "auto" shows them for a model on this machine with a context of at most 65,536 tokens.
- Numeric limits (`*_tokens`, `*_chars`, `*_timeout_s`, `*_mib`, `clear_after_turns`): change and observe in the Context drawer (SES-10) that regions grow or shrink accordingly.
- `harness.result_spill`, `harness.clear_stale_results`, `harness.parallel_reads`, `harness.adaptive_effort`: confirm via the tool log (large results saved to a file, stale results cleared first, read-only calls run in parallel, effort lowered on easy turns).
- `harness.code_mode` On or Auto with the `imperium-script` worker missing: the row description ends with the reason ("Not available: ..."). New sessions use a change at once, without a restart.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `harness.dereference` | Rewrite messages | select | auto, on, off | user only |
| `harness.dereference_max_tokens` | Rewrite length (tokens) | number | Most tokens the rewriting call may write. | user only |
| `harness.dereference_timeout_s` | Rewrite timeout (seconds) | number | Seconds the rewriting call may take before the original message is used. | user only |
| `harness.dereference_history_chars` | Rewrite history (characters) | number | Characters of earlier conversation the rewriting call reads. | user only |
| `harness.state` | Session state | select | auto, on, off | user only |
| `harness.state_max_chars` | Session state size (characters) | number | Most characters the session state may take; the oldest entries are dropped first. | user only |
| `harness.state_reemit_turns` | Repeat the state after (turns) | number | Repeat the session state at the top of a turn when its newest copy is this many user turns back; 0 repeats it only when it changes. | user only |
| `harness.hints` | Ambiguity hints | select | auto, on, off | user only |
| `harness.clarify` | Ask instead of guessing | select | auto, on, off | user only |
| `harness.clarify_below` | Ask below confidence | number (decimal) | Confidence (0 to 1) below which the root agent asks with request_clarification instead of guessing. | user only |
| `harness.adaptive_effort` | Adaptive reasoning effort | toggle | Think at low effort on a model call that follows a tool result that worked, and at the session's effort on the first call of a turn and after a failure. Off sends the session's effort on every call. | user only |
| `harness.tool_loading` | Reach tools on demand | select | auto, on, off | user only |
| `harness.workflow_core` | Short core of rules | select | auto, on, off | user only |
| `harness.task_scope` | Scope context to the task | select | auto, on, off | user only |
| `harness.task_scope_summary_tokens` | Scope summary size (tokens) | number | Most tokens the summary that replaces a finished task's tool results may take. | user only |
| `harness.task_scope_min_tokens` | Smallest scope to eject (tokens) | number | A finished task whose tool results are smaller than this stays in the conversation: a summary would save little. | user only |
| `harness.task_scope_store_mib` | Scope store size (MiB) | number | Most MiB the scope store may take for one session. Only your own configuration sets it. | user only |
| `harness.task_scope_max_mib` | Largest scope (MiB) | number | Most MiB one finished task's results may take in the scope store; a larger one is not ejected. Never more than the whole store. | user only |
| `harness.commit_coauthors` | Git commit coauthors | select | Models used (default), Imperium, Off | user only |
| `harness.result_spill` | Save large tool results to a file | toggle | When a tool result is too large for the conversation (a sixteenth of the agent's context window, never below the minimum), save it to a file in the session's results folder and show the agent its first and last lines and the path, so it reads ranges with read_file or searches with grep. Applies to every agent. Off keeps results in the conversation. | user only |
| `harness.result_spill_min_chars` | Large result minimum (characters) | number | The fewest characters of a tool result kept whole in the conversation before it is saved to a file, whatever the context window. | user only |
| `harness.clear_stale_results` | Clear stale tool results first | toggle | When a conversation reaches the compaction threshold, first replace the results of file reads, searches and fetches from older turns with a short stub (the call and its arguments stay), and skip the summary when that frees enough room. Nothing changes below the threshold. | user only |
| `harness.parallel_reads` | Parallel read-only calls | number | When a model step makes several file reads, listings or searches in a row, run up to this many at the same time (0 or 1 runs them one after another, 8 is the most). Results go back to the model in the order it called them; anything that writes, runs a command or asks for approval keeps its place in the order. | user only |
| `harness.clear_after_turns` | Keep tool results of the last (turns) | number | How many of the latest user turns keep their tool results when stale ones are cleared; at least 1. | user only |
| `harness.summary_timeout_s` | Summary timeout (seconds) | number | Seconds one call that summarises a conversation may take before it is ended. The conversation is then fitted without a summary: older tool results give way first, then the oldest messages. At least 1, at most 3600. | user only |
| `harness.code_mode` | Code mode | select | off, on, auto | user only |
| `ratio.enabled` | Ratio profiles | toggle | Let sessions run a Ratio profile (Emperor, Consul, or one of your own) instead of Imperium's own agent loop. On by default; off, every session runs the native loop and the new-session profile picker is disabled. Only your own settings set it, never an environment's or an agent's (an environment's file can only turn it off). New sessions use a change at once. | user only |
| `harness.select` | Default profile | select (special row: Native plus profiles that can run a session) | The Ratio profile code mode runs: a profile such as emperor or consul, a package name, or the absolute path of a .ratio file; native or empty means std:default. New sessions in a custom environment start on it; Home sessions start in chat (Imperium's own agent loop). A pick in the new-session picker is for that session only. Needs Ratio profiles on; only your own settings set it, never an environment's or an agent's. New sessions use a change at once. | user only |

Success criteria

- Every row above was changed, observed, reset and re-checked after restart; the daemon file (shown under Settings -> Data and changes "Config file") contains exactly the changed keys while set and none after reset.

Edge and error branches
| Step | Condition (SRP) | Expected result and recovery |
| 2 | Invalid value (text in a number row, out-of-range, bad path or secret name) | The number row ignores non-numbers and reverts; the daemon refuses other invalid values and a danger notice shows its message; the row keeps the typed text until reload (suspected S-02: it should revert) |
| 2 | Empty text/number | Sends null: default returns |
| 2 | A user starts the daemon with `IMPERIUM_HARNESS__COMMIT_COAUTHORS=off`, then selects Imperium | The row shows **set by an environment variable**. The warning explains that the override wins, the picker stays **Off** and **Reset** is absent. Remove the variable and restart the daemon to use the saved choice in a new session. |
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

- 2026-12-30. Steps 2–5 distinguish saving Git commit coauthors from applying the choice after restart and cover the environment override. Walk pending.
- 2026-12-29. Steps 1–5 now include Git commit coauthors under Git commits. Walk pending.

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 1: descriptions no longer end in the key (S-20) and rows that apply after a restart carry a "Needs restart" badge (F-03); step 2 notice is "Restart to apply" and Esc saves a typed value; step 4 button reads "Reset"; the config file row is "Config file". Rows now sit under sub-headings (S-19). Not walked.
- 2026-12-22 CLOSE-1: added the Code mode row and its missing-worker reason. Not walked.

## Resume an interrupted turn

1. Turn on `ratio.resume` ("Resume Ratio turns") in your own settings.
2. Restart Imperium while a profile's turn is running. The turn goes on by itself when the session is resumed; a tool call that was running is reported as interrupted and is not run again.
3. If the turn cannot be resumed, the session says so once and why, and you send the message again.
