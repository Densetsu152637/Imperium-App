# SHL-07: Daemon control and startup (Settings -> Daemon)

Persona: user who wants to know and control the background daemon.
Goal: see whether imperium-core runs, start/stop/restart it, read its log, decide whether it outlives the app, and set its port and local socket.
Entry state: bundled daemon running; defaults ("Start imperium-core with Imperium" on, keep running off).
Preconditions: an installed app, or a dev build where the app finds `imperium-core` beside it (a plain `tauri dev` does not; it may say "This build has no bundled imperium-core").
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> "Daemon" | Row "Start imperium-core with Imperium" (`autoStartDaemon`), then the "imperium-core" row with status text (Running, "Stopped" when you stopped it, "Not running") and buttons Start/Stop/Restart (busy states "Starting...", "Stopping...", "Restarting..."), "Keep running after Imperium closes", "Log", then the daemon rows below |
| 2 | Stop | Stop | Status "Stopped"; the main window shows the banner "Imperium Core is not connected." with Retry |
| 3 | Start | Start | Connected again; sessions resume (SES-06) |
| 4 | Restart | Restart | Brief reconnect; open sessions keep state |
| 5 | Keep running | Switch "Keep running after Imperium closes" | Off: the daemon exits when Imperium and other users (such as `imperium` commands) close and nothing is left to do; On: it stays |
| 6 | Log | "Show log" | The last 64 KB of the daemon log in a code block ("The log is empty." when empty); "Hide log" collapses |
| 7 | Auto-start off | Switch off "Start imperium-core with Imperium", restart the app | App opens disconnected with the banner; Start brings it up |
| 8 | Port and socket | Rows "Port" (`daemon.port`, 0 picks a free port each start), "Server mode" (`daemon.server`), "Local socket" (`daemon.socket`) | Port change needs a restart (notice); Server mode is environment-only: the row explains or shows overridden; Local socket off disables evaluation runs and plugin approvals in the app (record the consequence text) |

Settings in this journey
`autoStartDaemon` (app setting), plus:

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `daemon.port` | Port | number | Port of the local WebSocket listener; 0 picks a free port at each start. | user only |
| `daemon.server` | Server mode | toggle | Run as a shared server: plugin approvals, turning auto-merge on, trusting mods and granting their prompts, and the container tier are refused, and connected apps are told. The server image turns it on through its environment, which this setting cannot override. | user only |
| `daemon.socket` | Local socket | toggle | Also listen on a local socket only your user can open (a Unix domain socket, or a Windows named pipe), speaking the same protocol with the same token, which the imperium command needs for evaluation runs and the desktop app for plugin approvals, and which an SSH forward can reach. On by default. | user only |

Success criteria

- State shown matches `imperium daemon status`; changes persist; stopping never loses a running turn silently (sessions pause or the app warns).

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Turn running | Confirm or the turn stops safely (record) |
| 3 | Start fails (port busy) | Error with the log hint |
| 5 | Other clients attached | Daemon stays until they close |
| 8 | Server mode via env | Row shows "set by an environment variable" and cannot be edited from the file |
| 1 | Browser preview | "The daemon is managed here only in the desktop app." |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2-4 | Buttons reachable; busy state announced as status | "Stopping..." etc. | n/a | focus stays on the pressed button |
| 6 | Log is a scrollable region reachable by Tab | labelled "Log" | code 4.5:1 | n/a |

Secrets fallback notice

- Where the daemon has no OS keychain, the title bar shows a warning badge "Secrets in a file" beside the connection; its tooltip (tap, hover or focus) says where they are kept and that this is weaker than a keychain. With a keychain or a secrets folder, or a daemon too old to say, nothing shows.

Variants

- 560px; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1 (copy): the quoted setting descriptions follow the plain-language rewrite in the registry (no raw keys, environment variables or method names; F-02).
- 2026-12-20 UX-REWORK/settings-1 fix-r1: Settings' "Restart to apply" notice asks "Save changes before restarting?" while Permissions, Budgets or API hold a draft (POL-01 branch).
- 2026-12-20 UX-REWORK/shell-1: banner text now names "Imperium Core" (F-23).
- 2026-12-27 FU-j/a: title bar badge while secrets are in the file fallback; not yet walked.
