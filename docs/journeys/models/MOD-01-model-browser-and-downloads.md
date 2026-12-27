# MOD-01: Find a model in the browser and download it (and the Hugging Face form)

Persona: user choosing a local model that fits their GPU; mouse, some keyboard.
Goal: search Hugging Face, see what fits this machine, download a quantisation, watch and cancel downloads, and use the result.
Entry state: connected app, local models switched on (Settings -> Models or Local models "Enabled: local models"); a Hugging Face token optional for gated repos.
Preconditions: F-DEV with network access (or the fake daemon). Disk space for a small (<2 GiB) test model; do not start a large download in a walk.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the browser | Titlebar "Model browser" | Dialog "Model browser" with "Find a model": search box "Search models on Hugging Face", filters (aria "Filters": "Format", "Task", "Sort"); before searching a "Working out what fits..." line then recommended models for this machine (or "Nothing to recommend; search instead.") |
| 2 | Search | Type "qwen3 8b gguf", Enter | Result cards with name, downloads, fit indicator, and a "refusals removed" badge on a repository whose name or card tags say so (its tooltip says which); "No models match." when none |
| 3 | Read a model | Open a card | Detail "Model details": title, the Memory of the chosen quantisation (aria "Memory of <name>", "Context length", "KV cache type" controls), "Model card" (uploader's text, with the note "Model card, written by the uploader and not checked by Imperium." and, if over 64 KiB, "The card is longer than 64 KiB; the rest is on the Hub.") |
| 4 | Choose a quantisation | List "Quantizations" | Each option shows size and a fit verdict for this machine; picking one updates the memory estimate |
| 5 | Download | Button "Download <name>, <size>" (aria) | Row becomes a progress group "Downloading <name>" with progress bar "<name> progress" and "Cancel download of <name>"; the Downloads tray (aria "Model downloads", heading "Downloads") shows it app-wide |
| 6 | Cancel | "Cancel download of <name>" | Download stops; partial files removed; the row can be dismissed ("Dismiss <label>") |
| 7 | Finish | Let a small download complete | A notification "model download finished" (if on, SHL-02); the model appears in Local models (MOD-02) |
| 8 | Hugging Face form | Local models -> section "Download from Hugging Face" -> field "Repository" (owner/name, e.g. Qwen/Qwen3-8B-GGUF), submit, pick "Quantisation", "Download" | Same job appears under list "Downloads" with progress |
| 9 | Gated repo | Repository that needs a token | Message with the command `imperium secret set huggingface` and a Dismiss; after setting the token the download works |

Success criteria

- The file exists in the first model folder (or `models.download_dir`) and shows in Local models after Rescan; Download tray clears dismissed rows; after restart an unfinished download is shown as interrupted/resumable (record).

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Not connected | Empty state "Not connected - The model browser needs imperium-core." |
| 1 | Local models off | Button "Turn on local models" inside the options; Download disabled with the explanation |
| 2 | Offline / Hub error | Notice with the error; search can be repeated |
| 5 | Disk full | Job fails with the reason; tray row stays until dismissed |
| 5 | Model does not fit | Fit verdict warns; the download is still allowed |
| 5 | `models.suggest_downloads` on | A suggestion card in a session may offer the same (MOD-06) |
| 8 | Repo not found | Inline error under the form |
| 8 | Same file twice | Existing download reused or refused (record) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-2 | Search box autofocus; Tab to filters; Enter searches | "Search models on Hugging Face" | placeholder 4.5:1 | stays on the box |
| 5 | Progress bars have names and values | "<name> progress, 40%" | bar track vs fill 3:1 | focus on the cancel button |
| 3 | Card content readable in reading order | Region "Model card" | n/a | n/a |

Variants

- Browser at 560px: results and detail stack, not side by side; light/dark; reduced motion (no animated progress shimmer).

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-22 AUTO-NOABLIT: steps 2 and 3: the "refusals removed" badge on the card and in the details. Not yet walked.

Save rule (environment window and model configuration): Save and Cancel; unsaved changes ask before being discarded; Ctrl+S (Cmd+S) saves and stays (a new environment closes once created); a disabled Save shows its reason beside it. There is no Apply button.
