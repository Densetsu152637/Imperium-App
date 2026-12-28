# MOD-07: Benchmark local models and watch Resources and Telemetry

Persona: user comparing local models and watching the machine.
Goal: run the local benchmark, read results per machine, and monitor CPU/RAM/GPU/VRAM, loaded models and endpoint health.
Entry state: runtime installed and one or two local models enabled (MOD-02/03); nothing else running on the GPU.
Preconditions: F-DEV with real local models (the benchmark needs them; the fake daemon returns canned rows).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the benchmark | Settings -> Models -> section "Local model benchmark" | Row "Run a benchmark" (long description: loads the model like any call, waits while the machine is saturated, sends fixed prompts, measures load time, time to first token, prompt and generation speed, peak memory); select "Model to benchmark" (default "All local models"); switch "Keep a loaded model loaded" (description "Skips unloading an idle model first, so its load time is not measured."); buttons "Run benchmark" and Cancel |
| 2 | Run | "Run benchmark" | Progress per model; results table columns Model, Load, First token, Prompt, Generation, "Peak RAM / VRAM", Date; row appended |
| 3 | Cancel | "Cancel" mid-run | Stops; partial row marked or omitted (record) |
| 4 | Empty state | Before any run | "No results for this machine yet. Run a benchmark to see how fast your models are here." plus the note that a different GPU, memory or runtime counts as another machine |
| 5 | Resources panel | Panel "Resources" | "Machine usage": CPU, RAM (swap in the tooltip "Swap x / y"), per-GPU rows "GPU <n>" (load; a dash when unknown, as for AMD and Intel on Windows with more than one display adapter) and VRAM; or "No GPU reported (NVIDIA, AMD, Intel and Apple Silicon GPUs are read through their tools or drivers)." Watchdog events, if any, appear above the meters; the section "Processes Imperium started" lists each program, its kind, memory against its cap and its process count. |
| 6 | Local models table | Same panel | Table Model, Placement, Memory, State, Sessions; "Unload <model>" action; "No local model is loaded" when none; busy model tooltip "An agent is mid-turn on it, so it stays loaded" |
| 7 | Endpoints | Same panel | "Endpoints - last 15 min": Requests, Tokens, Latency, Errors; "No hosted endpoint in use" with body "Endpoints appear here while a session uses one." |
| 8 | Telemetry | Panel "Telemetry" | Live models with tokens/s; empty "No models in use - Models appear here while a session or subagent uses them." |
| 9 | Not connected | Stop the daemon | Panels say "Not connected - Resources appear once imperium-core is connected." |

Success criteria

- A completed benchmark row survives restart and is keyed to this machine and runtime build; Resources numbers move when a model loads or unloads.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Machine saturated | Run waits ("waits while the machine is saturated") and says so |
| 2 | Model fails to load | Row shows an error, other models continue |
| 2 | No local models | Run disabled with a reason |
| 5 | Sensor unreadable (no nvidia-smi) | The GPU line explains; CPU/RAM still show |
| 6 | Unload while in use | Disabled with the mid-turn tooltip |
| 5 | Reading slow | "Reading resources..." loading state, no blank panel |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2 | Run and Cancel reachable | Progress announced; results as table | n/a | focus stays on Run |
| 5 | Gauges have text values ("Machine usage" label) | CPU/RAM/VRAM percent read as text | gauge fill vs track 3:1; not colour-only | n/a |

Variants

- Panels in a narrow sheet; light/dark; forced colours for gauges.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-22 CLOSE-1: step 5 covers watchdog events and the processes section. Not walked.
- 2026-12-22 UIX/5: Resources and Telemetry keep nothing in a native title. The CPU and RAM labels, a loaded model's name, a program's name, an endpoint's model and a Telemetry row's model take keyboard focus and show their details (each core, swap, the process, what ctx and pool mean, the sessions, the endpoint and its last error, the full name) in a tooltip on hover, focus or a tap. While a model unloads, its Unload button stays where it is (off, still holding keyboard focus) with "Unloading…" beside it. Not yet walked.
- 2026-12-22 UIX/5/walk-fix-r1: while a model unloads its row's state reads "Unloading…" and Unload stays exactly where it was pressed (the words beside the button moved it by 37 px). Walked in chromium at 1440 px.
- 2026-12-28 FU-b/gpu-load: step 5 shows the load of a sole AMD or Intel card on Windows. No UI change. Not yet walked.
