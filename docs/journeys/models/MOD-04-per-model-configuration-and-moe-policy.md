# MOD-04: Per-model configuration dialog, mixture-of-experts placement and the MoE context policy

Persona: advanced user tuning how a local or hosted model runs.
Goal: set every per-model option in the Configure models dialog, read the memory estimate, and control where a mixture-of-experts model puts its experts and how it trades context for speed.
Entry state: one dense GGUF model, one MoE GGUF model (for example a Qwen3-30B-A3B quantisation), one hosted row in the model table.
Preconditions: F-DEV with those models listed in Local models (MOD-02); runtime installed (MOD-03).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the dialog | Settings -> Models -> "Configure models" (or palette "Configure models", or a row's "Settings for <name>") | Dialog "Models": left nav with "Search models" (aria), "Local models" (tooltip "Folders, downloads, the runtime, and every local model's actions") and "Model table"; model entries carry badges off, favourite, hidden, loaded, "reload pending", edited |
| 2 | Pick a local model | Click the dense model | Form with a settings table (columns Setting, Value, Reset), each row has an info icon (aria "What <label> affects") and tags (availability, memory, speed, quality, routing, cost, names, reliability); rows: Use this model, Display name, Model card, Max context per agent (tokens), KV pool (tokens), Slots, K cache type, V cache type, Flash attention, Max GPU layers, Experts in RAM, Draft model, Draft max tokens, Draft min tokens, Draft GPU layers, Max wait (s), Max output tokens, Extra arguments (one per line) |
| 3 | Read the estimate | Panel "Memory on this computer" | Rows VRAM (graphics card memory), RAM (system memory), Total needed, Model weights, KV cache (conversation memory), Where it runs; marked "estimate" and "out of date: fix the settings below" or "updating..." while typing |
| 4 | Edit and apply | Change "Max context per agent (tokens)" to 16384, Apply (Ctrl+S saves without closing: "Saved") | Row shows "edited"; an already-loaded model shows "reload pending" and the note "Loaded with other settings; the new ones apply once no session uses it." |
| 5 | Reset a row | Row "Reset" link (title "Use the default", aria "Reset <label>") | Value returns to default |
| 6 | MoE experts | Pick the MoE model; row "Experts in RAM" offers Auto ("The fewest that let the rest fit the GPU, moved as the pool changes"), Off ("Every expert on the GPU"), "A number of layers" with a number field (aria "<label>: layers") | The estimate adds "Experts in RAM" ("the first N of M" or "none: every expert on the GPU"); a dense model shows "none (a dense model)" and the row is not editable meaningfully |
| 7 | MoE context policy | Look for a control for the policy (`runtime.llamacpp.models."<id>".moe_context_policy`, "balanced", "speed" or "context") | None exists in the dialog (gap G-1). Set it in the config file or with `models.set_config`, restart, then confirm the effective context and "Experts in RAM" estimate change when it is "speed" versus "context". Under "balanced", the default, the effective context is the one of "context" and the loaded model holds a smaller KV pool |
| 7a | Work past the pool | Under "balanced", send a message whose conversation needs more than the loaded pool | The session shows that it waits for the model's memory to grow; the model restarts once; the reply comes with nothing compacted and the context window unchanged |
| 8 | Weights do not fit | Choose a model larger than VRAM | Warning "The weights do not fit on the GPU: some layers run on the CPU, which is much slower." |
| 9 | Hosted rows | "Model table" -> a hosted row | Rows Use this model, Display name, Model card, Tier, Tags (comma-separated), Context window (tokens), Input price ($/Mtok), Output price ($/Mtok); note "This row names an endpoint that is not configured." when so |
| 10 | Reset a model | "Reset model" | All overrides removed; warning if default model is switched off ("This is your default model for new sessions. Choose the one to use instead:") |
| 11 | Notes placeholder | Field "Model card" | Placeholder "Good at: coding, tool use. Notes: fast; weak at long documents." |

Success criteria

- Saved values appear in `<config>/models.toml` (shown as "set in the model configuration" on the Settings row it overrides); the memory estimate matches `imperium models config`; after restart edits persist.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 4 | Invalid number (negative, non-integer) | Inline error naming the field, e.g. "Experts in RAM (off, auto or a number of layers)"; Apply disabled |
| 4 | vLLM model | llama.cpp-only rows are shown but not editable |
| 4 | Dialog closed with unsaved edits | Asks to save or discard (verify) |
| 6 | MoE row on a dense model | Only meaningful for MoE; estimate says "none (a dense model)" |
| 7a | Another program holds the GPU memory | One notice: "The context window of <model> is now N tokens (was M), because of the memory free now."; the conversation is compacted to it and goes on; the same notice says when the window is back. A session run by a Ratio harness shows it too |
| 7a | A second, idle model holds the GPU memory | It is unloaded and the conversation grows; the context window is unchanged and there is no notice |
| 7a | The user stops the turn while it waits for the memory to grow | The model stays loaded as it was, and the next message is answered at once |
| 7a | The restart with more memory loses the GPU | The model is paused with the reason; "Test" starts it with the memory it had before |
| 7a | Replies on the model run for longer than 10 minutes | The waiting message fails, naming the wait and that the conversation is kept; sent again it starts over |
| 7a | A message is sent while the idle model reloads with another pool | It waits for the load and is then answered; nothing is lost |
| 7 | User-only key in browser preview | Save fails (S-01); use the desktop app |
| 9 | Model switched off | Banner "This model is off: it is never routed to, offered or chosen. Turn it on below to use it again." |
| any | Search "xyz" | No match message; clear returns the list |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2 | Table is a real table; Tab moves cell to cell; info icons are buttons | "What Slots affects" with the aspect tags read | tags are text with distinct names not colours | after Apply focus stays on the Apply button |
| 6 | Radio-like choice group reachable; number field labelled | "Experts in RAM: layers" | n/a | n/a |

Variants

- Dialog at 560px: nav collapses above the form; light/dark; forced colours (edited and loaded badges legible).

What changed

- 2026-12-27 APP-GPUPOOL/balanced: step 7 knows the third value, `balanced`, which is the default; step 7a and its three branches are new. Not walked: they need the real model.
- 2026-12-27 APP-GPUPOOL/balanced/fix-r1: step 7a has three more branches (an idle second model, a stopped turn, a restart that loses the GPU), and its notice is shown in Ratio sessions too. Not walked: they need the real model.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked. Gap G-1 recorded (no UI for `moe_context_policy`).
