# SET-08: Knowledge agents

Persona: user who keeps finished subagents as question-answering experts; mouse and keyboard.
Goal: enable knowledge agents and set their limits and the model they prefer.
Entry state: Settings -> "Knowledge and memory" pane open on a connected app with default values (fixture F-DEV).
Preconditions: SES-10 steps 3-6 work. Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Knowledge", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control. Agents may change `knowledge.enabled` and `knowledge.stale_threshold`; the rest are user-only. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

Effects to confirm

- `knowledge.enabled` off: "Keep as knowledge..." disappears and the tools are not offered to the agent.
- `knowledge.max_per_session`, `parallel_answers`, `answer_max_steps`, `max_questions_per_turn`, `answer_reserve`, `stale_threshold`, `default_timeout_s`: change and exercise via SES-10; a changed value applies to new sessions, not running ones.
- `routing.knowledge_model`: the model such agents prefer (shown here though it is a routing key).

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `routing.knowledge_model` | Knowledge agent model | text | The model subagents meant to be kept as knowledge agents prefer, as a model table id or <endpoint>:<model>. Empty prefers Emperor when it is installed. A model that is turned off, missing or not in the model table falls back to normal routing, with a note. | user only |
| `knowledge.enabled` | Knowledge agents | toggle | Let agents keep finished research subagents as knowledge agents and ask them questions instead of reading the same files again. | user or agent |
| `knowledge.max_per_session` | Knowledge agents per session | number | Most knowledge agents one session keeps. | user only |
| `knowledge.parallel_answers` | Parallel answers | number | Questions one knowledge agent answers at once on a hosted model (a local model always answers one at a time). | user only |
| `knowledge.answer_max_steps` | Steps per answer | number | Most model calls one answer may make. | user only |
| `knowledge.max_questions_per_turn` | Questions per turn | number | Most questions one agent may ask in one turn. | user only |
| `knowledge.answer_reserve` | Answer reserve | number (decimal) | Share of the model's context window a knowledge agent's conversation must leave free for answers (0.25 is 25%). | user only |
| `knowledge.stale_threshold` | Stale share | number (decimal) | Share of a knowledge agent's file sources that changed since they were read, above which its answers are marked degraded. | user or agent |
| `knowledge.default_timeout_s` | Question timeout (seconds) | number | How long a question waits for its answer unless the call asks for another time (at most 600). The wait pauses while the session is stopped. | user only |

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
- 2026-12-20 UX-REWORK/settings-1: step 1: descriptions no longer end in the key (S-20) and rows that apply after a restart carry a "Needs restart" badge (F-03); step 2 notice is "Restart to apply" and Esc saves a typed value; step 4 button reads "Reset"; the config file row is "Config file". Not walked.
- 2026-12-28 FU-g/stream-ui: a waiting question in a kept agent's view (SES-10) shows the answer as it is written, plain text labelled "Still being written, not yet checked for outside material", replaced by the answer when it ends; screen readers are not told of each piece. No settings row changed. Not walked.
