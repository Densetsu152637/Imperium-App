# MOD-02: Local models: switch, folders, rescan, use, test, unload, remove

Persona: user managing GGUF files and what is loaded in memory.
Goal: turn local models on, add and remove model folders, see each model's fit, make one the default, test it, free its memory, and delete its files.
Entry state: local models off; a folder with 2 GGUF files (one with a vision projector) and one broken file.
Preconditions: F-DEV; a working llama.cpp runtime (MOD-03) for Test/Unload; otherwise rows show a problem.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open Local models | Titlebar "Local models", or "Open Local models" in the Models panel's "Local models" summary (a badge "on" or "off", the count such as "2 models · 1 loaded", and that one button) | Dialog on the Local models page: card "Local models" with switch "Enabled: local models" (off), runtime card "llama.cpp runtime", section "Model folders", model table |
| 2 | Turn on | Switch "Enabled: local models" | Text "On. Each model below has its own switch too; a model runs only when both are on."; while off the house models list ("House models") shows "off" badges |
| 3 | Add a folder | "Add folder" in "Model folders" | Native picker (browser preview: text prompt); folder listed as code with "Stop scanning <folder>" (tooltip "Stop scanning this folder (its files stay)"); models appear |
| 4 | Rescan | "Rescan" (tooltip "Scan the model folders and the download folder again. Turns nothing on.") | "Scanning..." then rows refresh; files left out show in a details group "Left out N item(s) that are not usable chat models" with reasons |
| 5 | Read the table | Table columns Model, Quant, Size, Context, On this machine, (Actions) | Badges: "vision", "default", "refusals removed" (its tooltip says why, such as a tag of the repository it was downloaded from, or that the tags could not be read; the model still works, and does not decide auto-mode permissions unless allowed), "loaded", off reasons; the "On this machine" column explains fit ("needs 6.2 GiB") |
| 6 | Make it the default | Row "Make default" (tooltip "Use for new sessions: <description>"); unavailable, with the reason, for a model with a problem, a model that is off, and a model without refusals named in "Auto-mode classifier without refusals" | "default" badge moves; Settings -> Models "Default model" shows it; new sessions start on it. A default the llama.cpp in use later cannot run stays the setting: it keeps the badge, a notice says why, and new sessions wait for a model to be picked instead of taking another |
| 7 | Per-model switch | Switch "<name>" (announced on or off), first column of the page's one list of every local model | Off: "Make default" unavailable with "Off: <reason>"; the model disappears from pickers (SES-05) and from the dialog's left list, which holds only models that are on (also while searching) and a line "N off, see Local models" leading to this page; a model that is open or has unsaved edits stays there, marked "off", until left or saved; with local models off as a whole the left holds only the Local models page. On brings it back, and focus stays on the switch |
| 8 | Test | "Test" (tooltip "Load it and send one short prompt") | "Testing..." then a pass/fail line with timing or the error |
| 9 | Unload | "Unload" (tooltip "Stop its server and free the memory it holds") | "loaded" badge clears; memory (Resources panel) drops. Disabled while an agent is mid-turn on it |
| 10 | Settings | "Settings for <name>" (tooltip "Context, slots, GPU layers...") | The model configuration dialog on that model (MOD-04) |
| 11 | Tune (llama.cpp models) | "Tune" on a row that says "Not tuned" | The row shows the configuration being measured and a Cancel button. When it ends the row shows the date and how much faster it is, with "Re-tune" |
| 12 | Remove | "Remove <name>" (tooltip "Delete the downloaded files") | Confirm group "Confirm removing <name>": question text, "Delete files", "Cancel" |
| 13 | Check a model | "Checks" under the row (hidden on a daemon without model checks; vLLM and Cursus rows read "Checks: not checked") | "File:" and "Placement:" lines (nothing loads) and "Smoke test: not checked", or the saved result |
| 14 | Smoke test | "Run smoke test" (unavailable while local models or the model are off) | "loading and calling one test tool...", then "tool call passed, N tok/s decode, N tok/s prefill" or "failed: <reason>"; the row stays usable |

A model the installed llama.cpp is too old for shows "cannot run here", with the build it needs and the update command below its row; "Make default" and "Test" are unavailable. If it is already the default it stays marked "default": the setting is kept, a notice says why, the new-session panel does not preselect it ("No model"), and it is used again once llama.cpp can run it. After an update the row is usable again. When such a model was the default, a warning above the model folders says that it no longer is, and why. A model with experts in RAM shows "experts of N layers in RAM" in its fit.

Success criteria

- Switch states, folders and the default persist after restart; removed files are gone from disk; unloaded models free VRAM/RAM.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Daemon refuses (user-only key in browser preview) | Notice: userCaller needs the desktop app (see README suspected issue S-01) |
| 3 | Folder missing/unreadable | Notice and the folder is not added |
| 4 | Corrupt GGUF | Row shows a problem message and is unusable |
| 6 | Model off or problem | "Make default" unavailable with the reason |
| 8 | No runtime | Test fails with "no llama.cpp runtime" and points at the runtime card |
| 8 | Automatic loading paused after a graphics failure | The model row shows the cause and keeps Test available. Once the GPU is ready, keep Local models open and run `imperium models test <model>` from your own terminal. The pause message clears and the row shows the model as loaded, even if an older listing arrives afterward. The in-app Test action can retry it too. |
| 9 | In use | Unload disabled, title "An agent is mid-turn on it, so it stays loaded" in Resources |
| 12 | Model is the default | Removal asks to choose another default first (dialog "This is your default model for new sessions. Choose the one to use instead:" with select "New default model", option "choose a model...") or "No other model is on to take over." |
| 12 | Files shared with another app (LM Studio cache) | Warning in the confirm text (record) |
| 14 | Loading would unload another model | Group "Confirm unloading <model>": "Unload and run" or "Cancel"; nothing is unloaded without "Unload and run" |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2 | Space toggles; | "Enabled: local models, on" | n/a | stays |
| 5 | Table uses real table roles with headers | Cell values read with headers; badges have text | badge text 4.5:1 | row actions reachable |
| 12 | Confirm group focus trap not needed; Esc cancels | group named "Confirm removing <name>" | danger button 4.5:1 | initial focus on Cancel (verify) |

Variants

- Table at 560px scrolls horizontally inside a labelled scroll container (check keyboard reachability); light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: an off, unusable or hidden model row reads in muted text at full opacity, its state in the "off" badge or problem line, so it passes 4.5:1 on light themes (F-05); row actions wrap inside the dialog (F-08).
- 2026-12-20 UX-REWORK/shell-1/fix-r1: F-08 is partly done: row actions wrap inside the dialog, but the footer still offers Close, Apply and Save side by side (open for shell-2).
- 2026-12-22 #639: with no default model set and local models on, a notice above the table offers the first model that can run, with "Make default" and "Not now"; once answered it is not shown again. A context that was never read shows "unknown". Not yet walked.
- 2026-12-22 UIX/5: the Models panel carries a "Local models" summary (state badge, count, one primary action "Open Local models") that opens this page; it fits a 280 px side column. While local models are off, or Imperium Core is not connected, "Add folder" and "Download" on the setup cards are disabled with the reason in words under the button ("Turn on local models first"). Not yet walked.
- 2026-12-22 UIX/5: until the local models listing is read (start-up, Imperium Core away, a failed read) the summary shows no "on" or "off" badge, only "Not read yet". Not yet walked.
- 2026-12-22 UIX/5/walk-fix-r2: with no model table the Models panel's empty state and the Local models summary share one element, so a stacked panel too low for the summary leaves it out whole (with UIX/3's rule) and no longer draws its card's top edge. Walked in chromium at 860 px on the two nodes merged.
- 2026-12-22 AUTO-NOABLIT: step 5: the "refusals removed" badge, also from the repository's tags. Not yet walked.
- 2026-12-23 RT-OPT/surface: a llama.cpp row shows its tuning state, with Tune, Re-tune and Cancel (step 11). Not yet walked.
- 2026-12-23 LAND-547: "Use" is "Make default"; models the runtime is too old for. Not walked.
- 2026-12-26 #839: step 8 shows the graphics recovery pause until Test has started the model and saved the clearance. Other models can load while that save is pending if they fit. The cross-client recovery journey awaits its walk.
- 2026-12-27 MODEL-ONBOARD/b: "Checks" on each row with the header, placement and smoke-test lines. Not yet walked.
- 2026-12-28 UX1/MOD-2: step 7: only models that are on stand on the left; the switch is the first column. Covered by e2e/local-models.spec.ts; not yet walked.
