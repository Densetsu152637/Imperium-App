# ENV-02: Runtime (this machine, Docker, WSL, SSH), worktree settings and how sessions start

Persona: developer whose tools must run in a container, WSL distribution or over SSH.
Goal: point an environment at a runtime, prove it is reachable, and set its worktree behaviour.
Entry state: existing environment "Proj" with a local git folder; Docker, a WSL distro and an SSH host available on the walking machine (skip what is not available; record skipped).
Preconditions: F-DEV.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the section | Edit "Proj" -> "Folders & runtime" | Field "Folder path", list "Folders", then "Runtime" select ("Where this environment's tools run."), "Test runtime", worktree rows |
| 2 | Choose Docker | Runtime -> "Docker" (option description "A container from an image, or a running container") | Fields appear: image and "Running container (optional)" (placeholder my-dev-container); note "Each command runs in a fresh container with the folders mounted." |
| 3 | Choose WSL | Runtime -> "WSL" | Field "Distribution" (placeholder Ubuntu); folders become paths inside the runtime |
| 4 | Choose SSH | Runtime -> "SSH" | Host field ("A host from your SSH config, or user@host:port") |
| 5 | Save first | Click Save | The Test button was blocked with "Save the runtime first" until now; the Folder add button also blocked with the same reason when the runtime changed |
| 6 | Test | "Test runtime" row -> button "Test" ("Testing...") | Result line: reachable or the error (container missing, SSH auth failed) |
| 7 | Existing worktrees | Switch "Use the repositories' existing worktrees" | Sessions may use worktrees the repo already has; local folders only |
| 8 | Folder override | Field "Worktree folder override" (placeholder "Inherited: <location>" or "Inherited from Settings -> Worktrees") | New worktrees for this environment go to <folder>/<repo>/<branch>; empty returns to the setting |
| 9 | Remote runtime and override | With a remote runtime type an override | Notice "A worktree folder override applies only when the runtime is this machine: <path> is not saved with this runtime. Clear it, or choose This machine." |
| 10 | Back to this machine | Runtime -> "This machine" ("Under the configured isolation tier") | Fields hide; the isolation tier from Settings -> Permissions applies |
| 11 | How sessions start | Section "Sessions" (also while creating an environment) | "New sessions start in" (Chat / Code), "Ratio profile" and "Code mode (agents may run small scripts)", each on "Follow Settings (now: ...)" until changed |
| 12 | Set Code on Consul | Choose "Code", "Consul", code mode "On", Save; then New session for the environment | The Profile picker starts on Consul ("This environment's default"); the started session says "Consul profile" |
| 13 | A pick wins | In that New session pick "Native" | This session runs the native loop; the environment's record is unchanged |

Success criteria

- After Save and reload, the runtime fields persist; a session started in the environment runs its commands in the chosen runtime (check `uname`/hostname output in a tool call); Test shows success.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Image name empty | Save shows "Name the Docker image." |
| 3 | Distribution empty | "Name the WSL distribution." |
| 4 | Host empty | "Name the SSH host." |
| 6 | Docker not installed / daemon down | Test fails with the reason; nothing else changes |
| 6 | SSH password prompt | Test reports it cannot prompt; use keys |
| 2 | Home (built-in) | Runtime is a fixed "This machine" row (no select) |
| 5 | Unsaved runtime change | Add-folder and Test blocked with reasons |
| 11 | Ratio profiles off | "Ratio profile" is disabled; the note names Settings -> Agents -> Ratio profiles, and its "Open Settings" closes the window (asking about unsaved changes first) and opens Settings on Agents |
| 11 | Script worker not installed | A note under Code mode says to install imperium-script beside Imperium Core |
| 12 | Unsaved changes, close | "Discard changes?" as for every other field |
| 12 | Profile no longer resolves | Save refuses it; a session started with a saved one that stopped resolving starts in chat with a notice, and a start that names code mode is refused |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2-4 | Select with Enter/arrows; fields in tab order | Labels "Runtime", "Distribution", etc.; Test result as status | notice text 4.5:1 | after Test focus stays on the button |
| 7 | Switch reachable | Name is the long label; hint read as description | n/a | n/a |

Variants

- 560px dialog; light/dark; Interface scale 150%.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-28 UX1/ENV-2: steps 11 to 13, how an environment's sessions start; not walked yet.
- 2026-12-29 repair-2: Sessions is its own section, no longer under General; not walked yet.
