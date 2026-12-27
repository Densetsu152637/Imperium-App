# SET-09: Memory: what agents may save and recall

Persona: privacy-aware user controlling what agents remember; mouse and keyboard.
Goal: set memory on/off, write policy for global and environment memories, recall, token budgets, session search and the embedding model.
Entry state: Settings -> "Knowledge and memory" pane open on a connected app with default values (fixture F-DEV).
Preconditions: ENV-03 for the Memory.md editor. Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Memory", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control. There is no memory browser in the desktop UI beyond Memory.md (gap G-5); `imperium memory` lists and edits memories; `imperium memory history <name>`, `show <name> --at <rev>` and `restore <name> <rev>` (daemon running) read and undo earlier texts; `imperium memory consolidate` asks a model for tidy-ups, which wait like a branch's changes until `imperium memory overlay apply|drop consolidation`. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

Effects to confirm

- `memory.enabled` off: agents neither save nor recall; the environment Memory.md is not read.
- `memory.write.global` and `memory.write.environment` (auto, ask, off): "ask" prompts per memory (SES-04); "off" refuses.
- `memory.recall`, `memory.max_index_tokens`, `memory.max_recall_tokens`: recall and index budgets visible in the Context drawer.
- `memory.session_search` and `memory.session_search_scope` (environment, all): agents can search past sessions, in the environment only or everywhere.
- `memory.embedding_model`: the model used to embed memories (spec); empty uses the default.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `memory.enabled` | Memory | toggle | Global memory and each environment's Memory.md for agents. | user or agent |
| `memory.write.global` | Save global memories | select | auto, ask, off | user only |
| `memory.write.environment` | Save environment memory | select | auto, ask, off | user only |
| `memory.recall` | Recall memories | toggle | Put the best-matching memories before each message. | user or agent |
| `memory.max_index_tokens` | Memory index budget | number | Tokens for the memory index in agent instructions. | user or agent |
| `memory.max_recall_tokens` | Recall budget | number | Tokens for recalled memories per message. | user or agent |
| `memory.session_search` | Session search | toggle | Index sessions in the background so they can be searched, and let agents search earlier sessions. | user or agent |
| `memory.session_search_scope` | Agents search sessions in | select | environment, all | user only |
| `memory.embedding_model` | Embedding model | text | Model table id or <endpoint>:<model> of an embedding model for search by meaning; empty searches by keyword only. | user only |
| `memory.search_cache` | Memory search cache | switch | on, off (default) | user only |
| `memory.cloud` | Memories in hosted services | select | allow, index-only, deny | user only |
| `memory.consolidate` | (as shown) | select | off, weekly, monthly; off by default | user only |
| `memory.branch_writes` | (as shown) | select | overlay (default), shared | user only |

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
- 2026-12-27 MG/5: step 1: the CLI history, show and restore commands; merging a branch also applies its memory changes. Not walked.
- 2026-12-27 MG/8, MG/6: the consolidate and overlay commands and their two settings. Not walked.
