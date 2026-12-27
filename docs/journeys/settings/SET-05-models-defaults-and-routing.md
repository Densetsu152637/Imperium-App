# SET-05: Model defaults, folders, downloads and routing

Persona: user steering which model runs and how work is routed; mouse and keyboard.
Goal: set the default model, model folders, download folder, reasoning effort, suggestions and agent model list, and the router preferences (cheapest, local, cloud), queue wait, cost scoring, deadlines and escalation retries.
Entry state: Settings -> "Models" pane open on a connected app with default values (fixture F-DEV).
Preconditions: A local model and a hosted row (MOD-02, MOD-05). Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Models", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control, under the sub-headings "Models" and "Routing". This pane also holds rows "Model configuration" (button "Configure models", MOD-04), "Add a model folder" (button "Add folder...") and the benchmark section (MOD-07); `routing.knowledge_model` is shown in the Knowledge pane (SET-08). `hardware.*`, `gpu.*` and `runtime.*` rows are in SET-06 and SET-07. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

Effects to confirm

- `models.default`, `models.local.enabled`, `models.folders`, `models.download_dir`, `models.effort`, `models.suggest_downloads`, `models.list_models`: see MOD-02, MOD-06 and SES-05 for the visible effects; change each here and confirm the matching screen updates without restart (these apply at once).
- `routing.prefer`: with "local" delegated subagents choose local models when they fit, with "cheapest" the lowest price, with "cloud" hosted ones (check the Agents panel model column).
- `routing.builtin_cpu_lane`, `routing.max_queue_wait_s`, `routing.cost_score`, `routing.score_mtok`, `routing.wait_usd_per_min`, `routing.deadline_tokens`, `routing.long_context_tokens`, `routing.escalation_attempts`: tune and observe routing choices in the tool log with a long-context task and a queued local model.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `models.default` | Default model | text | Model for new sessions, as <endpoint>:<model>. | user only |
| `models.folders` | Model folders | list, one per line | Folders scanned for GGUF models, LM Studio and Hugging Face cache folders, and Hugging Face model folders; scanned again at once when changed. | user only |
| `models.local.enabled` | Local models | toggle | Local models (llama.cpp, vLLM) are off until you turn them on: while off, none is routed to, picked for a session, started, downloaded or installed, though they and their runtimes stay listed (as off) and can be set up. Each model also has its own switch; a local model runs only when both are on. The daemon writes it once, at the first start of the version that introduced it: on if you had set up local models before (a model folder or download folder with models, a local model row, per-model settings, a custom llama-server, a local default), else off. After that an unset value means off, and adding a folder or a download folder never turns it on. Downloads and runtime installs are refused while it is off. An agent cannot turn it on. | user only |
| `models.local.tuned_profiles` | Use tuned profiles | toggle | Load a local model with the settings that tuning found fastest for it on this computer. Off: every model loads as your own settings say; the profiles are kept. | user only |
| `models.download_dir` | Model downloads folder | text (typed path, no picker) | Where Hugging Face downloads go (absolute). Defaults to the first model folder, else <data>/models. | user only |
| `models.effort` | Reasoning effort | select | low, medium, high, max | user or agent |
| `models.suggest_downloads` | Suggest model downloads | toggle | Sessions offer to download a suitable local model from Hugging Face when the best one available is poor for the task. Nothing downloads without your consent. | user or agent |
| `models.list_models` | Model list for agents | select | root, all, off | user or agent |
| `routing.prefer` | Routing preference | select | cheapest, local, cloud | user only |
| `routing.builtin_cpu_lane` | CPU lane for critiques | toggle | Send critique, review, verify and proof-check subagent tasks to a model pinned to the CPU lane when one can take them now, unless a rule of yours matches the task. | user or agent |
| `routing.max_queue_wait_s` | Longest queue wait (seconds) | number | A local model whose expected wait for a slot is longer than this is skipped for the next eligible route, with a notice; 0 turns the check off. | user or agent |
| `routing.cost_score` | Cost score | toggle | Rank subagent models by price plus the cost of waiting for them to load and queue, instead of by price alone; ties within a cent go to local models. Off by default. | user only |
| `routing.score_mtok` | Cost score task size (Mtok) | number (decimal) | Millions of tokens a task is priced at in the cost score (0.02 is about 20,000 tokens). | user only |
| `routing.wait_usd_per_min` | Cost of waiting (USD per minute) | number (decimal) | What a minute of model load and queue time counts for in the cost score. | user only |
| `routing.deadline_tokens` | Deadline check (tokens) | number | Tokens a task is assumed to generate when a task's deadline_s is checked against a local model's measured speed; a model too slow to finish in time is skipped. | user or agent |
| `routing.long_context_tokens` | Long context (tokens) | number | Context window a model needs to count as long-context for a task that requires it. | user or agent |
| `routing.escalation_attempts` | Escalation retries | number | Times a failed subagent is retried on a stronger route (a rule's escalate list, else the next tier up); Off by default (0): each retry is another model run and is charged to its budget. An unsure local model is never retried on a hosted one. | user or agent |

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
