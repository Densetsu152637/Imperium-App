# MOD-03: Install, update and choose the llama.cpp runtime

Persona: user who needs a working local runtime without surprises; wants to approve every download.
Goal: install the official llama.cpp build for this machine, update it, or point at their own llama-server.
Entry state: no llama.cpp runtime; `runtime.llamacpp.auto_install` default (offer), network available.
Preconditions: F-DEV. Optional: an existing `llama-server` on PATH or a package-manager install, to see "Found on this computer".
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | See the state | Local models, or Settings -> "llama.cpp" (before an install: Settings -> "Models" -> "Set up") -> card "llama.cpp runtime" | Source line ("Imperium's build: llama.cpp b<build the server reports> (<pack>)", or the same with "(build unknown)", "Your llama-server", "Found on this computer (<kind>)" or "Not installed yet"), rows Backend, "GPU visible", Build; text "No llama.cpp runtime yet. Imperium never downloads one without your approval: ..." |
| 2 | Re-check | Button with tooltip "Run llama-server again to check" | Status refreshes |
| 3 | Install official build | "Install official build (<pack>)" (tooltip "Shows what it downloads from ggml-org/llama.cpp on GitHub (source and size) and asks before downloading") | Confirm group "Confirm download" showing source and size; buttons "Download and install" and Cancel |
| 4 | Approve | "Download and install" | Progress "Installing <pack> - 42% of N MiB" with a progress bar; on success "Installed <pack>: <message>" and the source line updates |
| 5 | Choose my own | "Choose file..." -> pick llama-server | Native file picker (browser preview: text prompt); status re-runs; source "Your llama-server"; button "Stop using my llama-server" appears |
| 6 | Use a detected server | "Use detected..." select -> "Use this" | Chosen path becomes the runtime |
| 7 | Update | When a newer release exists: warning text and "Update to <tag>" | Confirm group as in step 3; then install; for package-manager installs the button "Update" shows the command ("Confirm update": "Run the update" or Cancel) and then runs the package manager (`runtime.llamacpp.update_external`, SET-06); "Use Imperium's build instead" offered when the system copy is outdated |
| 8 | Reinstall | "Reinstall official build (<pack>)" when already installed | Same confirm flow |
| 9 | Vulkan/CUDA choice | Settings -> "llama.cpp" -> "Loading" -> "llama.cpp backend" (auto, cpu, vulkan, cuda12, cuda13, rocm, metal) | Next install/update picks that pack; the Backend row shows it |

Success criteria

- After restart the runtime source and version persist; `imperium runtime` agrees; nothing downloads without an explicit approve click.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 3 | Offline | Notice with the error; no partial state |
| 3 | `runtime.llamacpp.auto_install` off | Offer text absent; manual button remains |
| 4 | Download fails halfway | "Installing <pack> failed - <reason>" in a danger notice; Install can be retried |
| 4 | Antivirus blocks | Reason shown; user fixes outside the app |
| 5 | Path is not llama-server | Status shows a problem under the card ("problem" notice) |
| 7 | Update check not read first | Message "Read the latest llama.cpp release first (Check), so you can see what it downloads." |
| 7 | vLLM / Cursus offers | Text "Approve it from a terminal with `<command>`; it shows what it needs and asks before downloading." (no in-app approve: by design) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 3-4 | Confirm group buttons reachable; progress has a name | `progress` named "Installing <pack>"; status text polite | bar 3:1 | focus stays on the control that started it |
| 5 | "Use detected..." select labelled by its label element | read | n/a | n/a |

Variants

- 560px: card stacks; light/dark; reduced motion.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-22 #640: the source line names the build the server reports, not the pinned release. Not yet walked.
- 2026-12-28 UX1/RUN-1: the card is also at the head of the llama.cpp settings section; a package manager's update asks first. Not walked.
