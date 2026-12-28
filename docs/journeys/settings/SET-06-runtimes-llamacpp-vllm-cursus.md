# SET-06: Runtime settings: llama.cpp, vLLM and Cursus

Persona: user tuning the local inference runtimes; mouse and keyboard.
Goal: set backend, custom path, update policy, parallel slots, KV cache type, idle unload, GPU rebalance, RAM headroom and extra arguments for llama.cpp, and the vLLM and Cursus options.
Entry state: Settings -> "llama.cpp" (or "vLLM", "Princeps") section open on a connected app with default values (fixture F-DEV).
Preconditions: llama.cpp installed (MOD-03). vLLM and Cursus are optional (Linux/WSL2; Cursus has no public build): record "not walked" when absent. Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "llama.cpp", "vLLM" or "Princeps" in the Models group, or type a row label in "Search settings" | A section is listed while its runtime is installed or one of its keys is set (when not installed it says "<runtime> is not installed."); a runtime that is not listed is under "Not installed" in "Models" with "Set up", which opens its section. Each section starts with the runtime's status card (the one of Local models; the Princeps card names the cursus-server and the terminal commands that install, update and remove it), then its rows under "Loading", "Memory" and "Advanced"; "Use tuned profiles" is under llama.cpp "Loading". After an install the section appears, and after a removal it goes, without a restart. Rows marked "Needs restart" show the notice "Restart to apply" after a change. File-only runtime keys (pool tokens, slots, flash attention, swap cache, residency, swap gain...) are in CLI-03. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

vLLM card (Models -> Local models; needs Linux, or Windows with WSL2, and local models on)

| # | Intent | Action | Expected visible result |
| --- | --- | --- | --- |
| V1 | Read the state | Open Local models | The vLLM card says not set up with one button per allowed way, or set up with version, way and size, or why this computer cannot run it. A server shows the state and no buttons; an older imperium-core shows no card |
| V2 | See what it costs | "Download and set up ..." | A group lists every plan line, the download size among them, with "Download and set up" and "Cancel"; focus is on Cancel. Cancel starts nothing |
| V3 | Set up | "Download and set up" | The current step is announced in a status region with the last output line below; on failure the step, the last lines and "Try again" |
| V4 | Apply | "Restart now" (desktop app) | imperium-core restarts; if the window then says it is not connected, "Retry" reconnects; the card says set up |
| V5 | Remove | "Remove...", then "Remove vLLM" | First a sentence names what is deleted, with Cancel; then the card says not set up and offers the restart |

Cursus runtime (terminal and Local models; needs a `cursus-server` built from Imperium-Models `models/cursus` and a Cursus model file; record "not walked" when either is absent)

| # | Intent | Action | Expected visible result |
| --- | --- | --- | --- |
| C1 | Refusal before approval | With nothing approved, open Local models and load (Test) a `cursus:` model | The row's problem and the failed load say that `cursus-server` is not installed, how to build it, and to approve it with `imperium runtime cursus use <path to cursus-server>`; nothing is started |
| C2 | Approve | In an interactive terminal, `imperium runtime cursus use <path>` and confirm | Path, size and SHA-256 are shown before anything runs; after the confirmation the command prints the SHA-256 and whether the build has CUDA; `imperium runtime cursus status` shows the approved copy it runs from |
| C3 | Start | Restart imperium-core, then load (Test) the `cursus:` model | The model answers; the server runs from the approved copy; its log is `<data>/logs/cursus-<id>.log` |
| C4 | Refusal of an unapproved build | Change the approved copy in `<data>/runtimes/cursus-server/user/<sha256>/` (a test data folder only), then load again | The load fails, names the mismatch, says the copy is not run and to approve a build again with `imperium runtime cursus use`; a pipe or an agent running `use` is refused and nothing is written |

Effects to confirm

- `runtime.llamacpp.backend`/`custom_path`/`find_existing`/`auto_install`/`update_external`/`check_updates`/`prefer_user_build`: see MOD-03 for the card they drive; change here and re-check the card.
- `runtime.llamacpp.context`, `initial_pool`, `parallel`, `cache_type`, `idle_unload_s`, `gpu_rebalance`, `ram_headroom_mb`, `extra_args`: change, restart the daemon, load a model (MOD-02 Test) and read the effective values in the model configuration dialog (MOD-04) and `imperium models config`.
- `runtime.llamacpp.max_thinking_tokens`: set it to 200, restart the daemon and ask a local thinking model something hard. Expected: the reasoning stops, a notice names the effort, the limit used and what to raise, and the answer follows in the same turn. At Max effort the same question may think for 800 tokens. Set it to 0: the model thinks until its reply limit, at every effort.
- `runtime.vllm.*`: `command`, `version`, `docker_image`, `wsl_distro`, `max_gpu_memory_utilization`, `extra_args` take effect at the next `imperium runtime vllm setup` or serve.
- `runtime.cursus.*`: `custom_path` is set with `imperium runtime cursus use <path>`, `device`, `context`, `extra_args`.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `runtime.llamacpp.backend` | llama.cpp backend | select | auto, cpu, vulkan, cuda12, cuda13, rocm, metal | user only |
| `runtime.llamacpp.custom_path` | Custom llama-server | text (typed path, no picker) | Your own llama-server executable, used instead of an installed runtime for models loaded from then on. | user only |
| `runtime.llamacpp.find_existing` | Use a llama-server found here | toggle | With no runtime installed and no custom llama-server, use one already on this computer (on PATH or in a llama.cpp build in your home folder) that starts and supports the flags Imperium passes. | user only |
| `runtime.llamacpp.context` | Max context per agent | text | Most tokens one agent may use on a local model: auto (what the model was trained for, capped to what fits in memory) or a number of tokens. | user only |
| `runtime.llamacpp.initial_pool` | Starting KV pool | text | Tokens of KV cache a local model starts with when no pool size is fixed: auto (the most one agent may use, as Max context per agent sets it, so a long conversation never restarts the model to grow it) or a number of tokens to start at and grow from on demand, which restarts the model between calls. | user only |
| `runtime.llamacpp.auto_install` | Offer to download llama.cpp | toggle | With no usable llama-server (or only a CPU build on a machine with a GPU), offer llama.cpp's official build for this computer the first time a local model is needed. It is only offered: nothing is downloaded until you approve it, in Local models or with imperium runtime install. | user only |
| `runtime.llamacpp.update_external` | Update a package-manager llama.cpp | select | off, ask, auto | user only |
| `runtime.llamacpp.check_updates` | Check for llama.cpp updates | toggle | Look for a newer llama.cpp release at most once a day (a small request to GitHub, only while local models are on) and show it as an available update. A check downloads nothing; updating always asks first. | user only |
| `runtime.llamacpp.prefer_user_build` | Prefer my own llama.cpp build | toggle | Use the llama.cpp builds installed for you alone (in your data folder) before the machine-wide install. Off: once an administrator installs llama.cpp machine-wide, that one build serves every account and tool. | user only |
| `runtime.llamacpp.parallel` | Parallel slots | number | Slots per loaded model (agents served at once). | user only |
| `runtime.llamacpp.cache_type` | KV cache type | select | f16, q8_0, q4_0 | user only |
| `runtime.llamacpp.idle_unload_s` | Idle unload (seconds) | number | Seconds an unused model stays loaded. | user only |
| `runtime.llamacpp.gpu_rebalance` | Rebalance GPU offload | toggle | Re-plan how many layers of each running llama.cpp model sit on the GPU as VRAM frees up. A model that started with layers on the CPU restarts, once its calls have drained and its saved slots are restored, with more (or all) of them on the GPU. Never moves layers off the GPU; at most one upgrade per model per 5 minutes. | user only |
| `runtime.llamacpp.max_thinking_tokens` | Thinking per call (tokens) | number | Most tokens a local model may think in one call at medium effort (4096 by default). The effort of the call scales it: a quarter at low, twice that at high, four times that at max. At the limit its thinking is ended and the call is sent once more with thinking off, carrying the last part of what it worked out. For a hard task choose a higher effort first, then raise this; 0 is no limit at any effort. The answer keeps its own room, it never limits how many calls an agent makes, and hosted models are not affected. | user only |
| `runtime.llamacpp.ram_headroom_mb` | RAM headroom (MB) | number | System memory kept free when placing models. | user only |
| `runtime.llamacpp.extra_args` | Extra llama-server arguments | list, one per line | Arguments added to every llama-server, such as --flash-attn on. | user only |
| `runtime.vllm.command` | vLLM command | text | The vllm executable for Hugging Face model folders (Linux, and Windows through WSL2). Empty uses the managed environment (imperium runtime vllm setup) when there is one, else vllm on PATH; vllm forces the one on PATH. | user only |
| `runtime.vllm.max_gpu_memory_utilization` | vLLM GPU memory share | number (decimal) | Upper bound for vLLM's share of GPU memory (0-1). | user only |
| `runtime.vllm.extra_args` | Extra vLLM arguments | list, one per line | Arguments added to vllm serve. | user only |
| `runtime.vllm.version` | vLLM version | text | The vLLM release the managed environment installs (imperium runtime vllm setup); empty is the one Imperium pins. | user only |
| `runtime.vllm.docker_image` | vLLM Docker image | text | The Docker image the managed environment pulls (imperium runtime vllm setup --docker); empty is the one Imperium pins. | user only |
| `runtime.vllm.wsl_distro` | vLLM WSL distribution | text | On Windows, the WSL2 distribution vLLM runs in (imperium runtime vllm setup --wsl); empty is WSL's default distribution. | user only |
| `runtime.cursus.custom_path` | cursus-server | text (typed path, no picker) | The cursus-server you built (cargo build --release -p cursus-server --features cuda in Imperium-Models models/cursus), for Princeps (cursus:) models. Set it with imperium runtime cursus use <path> at a terminal, which shows its SHA-256 without running it and, once you confirm, copies it into Imperium's data folder and records whether it has CUDA; that copy is what runs. There are no cursus-server releases yet, and none is looked for on PATH. | user only |
| `runtime.cursus.device` | Cursus device | select | auto, cuda, cpu | user only |
| `runtime.cursus.context` | Cursus context per call | text | Most tokens one call to a Cursus model may use: auto (the model's ceiling, capped to what fits) or a number of tokens. Default 32768: prefill, not memory, is what a long context costs. | user only |
| `runtime.cursus.extra_args` | Extra cursus-server arguments | list, one per line | Arguments added to every cursus-server. --host and --port are refused: it always listens on 127.0.0.1. | user only |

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
- 2026-12-28 FU-b: the vLLM card sets up and removes vLLM (steps V1-V5). Not walked.
- 2026-12-28 CURSUS-APP/c: the runtime and its command are named Cursus; steps C1-C4 walk approval, start and the refusal of an unapproved build. Not walked.
- 2026-12-28 UX1/RUN-1: each runtime has its own section with its status card and rows under Loading, Memory and Advanced; runtimes not installed are offered in Models. Not walked.
