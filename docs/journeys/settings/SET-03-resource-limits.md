# SET-03: Resource caps for commands, MCP servers, hooks, browser, daemon tools, models and the watchdog

Persona: user on a small machine who wants runaway tools capped; mouse and keyboard.
Goal: set the cap mode and the per-class memory, process and CPU limits, model caps, session/total caps and the low-memory watchdog.
Entry state: Settings -> "Agents and workflow" pane open on a connected app with default values (fixture F-DEV).
Preconditions: A command that allocates memory (for example `python -c "x=bytearray(2*10**9)"`) and one that forks many processes. Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Agents", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control, under the sub-heading "Resource limits". Shares the Agents pane with SET-01 and SET-02. All `limits.*` and `hardware.*` keys are user-only. Values of 0 or empty mean "default/unlimited" (record each). |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

Effects to confirm

- `limits.mode` enforce: a command over `limits.commands.memory_mb` is killed with a message naming the limit; warn: only a notice; off: nothing.
- `limits.commands.processes` and `cpu_percent`: a fork bomb stops at the cap; CPU is throttled to the percentage.
- The same three for `limits.mcp.*`, `limits.hooks.*`, `limits.browser.*`, `limits.internal.*`, `limits.lookup.*` (check the Resources panel, MOD-07).
- `limits.models.mode` and `limits.models.margin_mb`: a model whose memory exceeds free memory minus the margin is refused or warned.
- `limits.session.*` and `limits.total.*`: sums across a session and the whole daemon.
- `limits.watchdog.enabled` and `limits.watchdog.reserve_mb`: with free memory under the reserve the daemon pauses new work and says why.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `limits.mode` | Resource caps | select | enforce, warn, off | user only |
| `limits.commands.memory_mb` | Commands: memory (MiB) | text | Memory of one unit of an agent's commands (foreground, background, scheduled, environment runtimes, installs): auto (25% of RAM, between 2 and 16 GiB) or a number of MiB (at least 64). A unit that reaches it is stopped whole, with everything it started. | user only |
| `limits.commands.processes` | Commands: processes | text | Processes in one unit of an agent's commands (foreground, background, scheduled, environment runtimes, installs): auto (1024) or a number (at least 8). Linux counts tasks, threads included, so its cap is a multiple of this. | user only |
| `limits.commands.cpu_percent` | Commands: CPU (%) | number | Share of the whole machine's CPU one unit of an agent's commands (foreground, background, scheduled, environment runtimes, installs) may use, 5 to 100; 0 is no cap. Not enforced on macOS or on Linux without a delegated cgroup. | user only |
| `limits.mcp.memory_mb` | MCP servers: memory (MiB) | text | Memory of one unit of stdio MCP servers, plugin servers included: auto (2 GiB) or a number of MiB (at least 64). A unit that reaches it is stopped whole, with everything it started. | user only |
| `limits.mcp.processes` | MCP servers: processes | text | Processes in one unit of stdio MCP servers, plugin servers included: auto (256) or a number (at least 8). Linux counts tasks, threads included, so its cap is a multiple of this. | user only |
| `limits.mcp.cpu_percent` | MCP servers: CPU (%) | number | Share of the whole machine's CPU one unit of stdio MCP servers, plugin servers included may use, 5 to 100; 0 is no cap. Not enforced on macOS or on Linux without a delegated cgroup. | user only |
| `limits.hooks.memory_mb` | Hooks: memory (MiB) | text | Memory of one unit of command hooks: auto (2 GiB) or a number of MiB (at least 64). A unit that reaches it is stopped whole, with everything it started. | user only |
| `limits.hooks.processes` | Hooks: processes | text | Processes in one unit of command hooks: auto (64) or a number (at least 8). Linux counts tasks, threads included, so its cap is a multiple of this. | user only |
| `limits.hooks.cpu_percent` | Hooks: CPU (%) | number | Share of the whole machine's CPU one unit of command hooks may use, 5 to 100; 0 is no cap. Not enforced on macOS or on Linux without a delegated cgroup. | user only |
| `limits.browser.memory_mb` | Browser: memory (MiB) | text | Memory of one unit of the browser an agent drives: auto (4 GiB) or a number of MiB (at least 64). A unit that reaches it is stopped whole, with everything it started. | user only |
| `limits.browser.processes` | Browser: processes | text | Processes in one unit of the browser an agent drives: auto (512) or a number (at least 8). Linux counts tasks, threads included, so its cap is a multiple of this. | user only |
| `limits.browser.cpu_percent` | Browser: CPU (%) | number | Share of the whole machine's CPU one unit of the browser an agent drives may use, 5 to 100; 0 is no cap. Not enforced on macOS or on Linux without a delegated cgroup. | user only |
| `limits.internal.memory_mb` | Daemon tools: memory (MiB) | text | Memory of one unit of git, gh, probes and the updater: auto (2 GiB) or a number of MiB (at least 64). A unit that reaches it is stopped whole, with everything it started. | user only |
| `limits.internal.processes` | Daemon tools: processes | text | Processes in one unit of git, gh, probes and the updater: auto (128) or a number (at least 8). Linux counts tasks, threads included, so its cap is a multiple of this. | user only |
| `limits.internal.cpu_percent` | Daemon tools: CPU (%) | number | Share of the whole machine's CPU one unit of git, gh, probes and the updater may use, 5 to 100; 0 is no cap. Not enforced on macOS or on Linux without a delegated cgroup. | user only |
| `limits.lookup.memory_mb` | Reference server: memory (MiB) | text | Memory of the built-in reference server: auto or a number of MiB. | user only |
| `limits.lookup.processes` | Reference server: processes | text | Processes in the built-in reference server: auto or a number. | user only |
| `limits.lookup.cpu_percent` | Reference server: CPU (%) | number | Share of the whole machine the built-in reference server may use; 0 is no cap. | user only |
| `limits.models.mode` | Model caps | select | enforce, warn, off | user only |
| `limits.models.margin_mb` | Model cap margin (MiB) | number | Memory added to a local model's cap above the residency planner's estimate. | user only |
| `limits.session.memory_mb` | Session: memory (MiB) | text | Memory of every capped unit of one session together: auto (half of RAM, at most 48 GiB) or a number of MiB. The unit using most is stopped when it is passed. | user only |
| `limits.session.processes` | Session: processes | text | Processes of every capped unit of one session together: auto (4096) or a number. | user only |
| `limits.total.memory_mb` | Total: memory (MiB) | text | Memory of every capped unit of every session together: auto (75% of RAM less the watchdog's reserve) or a number of MiB. | user only |
| `limits.total.processes` | Total: processes | text | Processes of every capped unit together: auto (8192) or a number. | user only |
| `limits.watchdog.enabled` | Low-memory watchdog | toggle | Stop Imperium's own processes, lowest value first, before the machine runs out of memory, whatever is using it. It never touches a program Imperium did not start. | user only |
| `limits.watchdog.reserve_mb` | Watchdog reserve (MiB) | text | Free memory the watchdog keeps: auto (8% of RAM, at least 2 GiB) or a number of MiB. | user only |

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
