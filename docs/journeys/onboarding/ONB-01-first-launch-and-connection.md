# ONB-01: First launch and connecting to the daemon

Persona: first-time desktop user on Windows 11 (also macOS, Linux), mouse and keyboard, no screen reader. Knows nothing about Imperium internals.
Goal: open Imperium for the first time and reach a connected main window with the daemon running.
Entry state: fresh install (fixture F-FRESH in the README): empty `IMPERIUM_HOME`, no config file, no models, no environments except the built-in Home. Settings document absent (all app settings at defaults, tour not yet taken).
Preconditions: in a dev checkout the daemon is started separately before `tauri dev` (README method A: `tauri dev` does not bundle imperium-core); an installed app starts its own. Desktop dev build launched as in README "Launching for a walk", method A. For the browser-preview branch use method B.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Start the app | Launch the app (`pnpm --filter @imperium/desktop tauri dev`, or the installed Imperium) | A window titled "Imperium" opens on a loading screen (no white flash in dark theme), then the main window: titlebar with the buttons Model browser, Local models, Connectors, Plugins, Edit layout, Settings, Help, and Account (signed out: "Create account", "Sign in"; signed in: the initial and balance, "Low balance" in words, then Account, Devices, Sign out; under 600 px these are in the Help menu; a window on a server has none); columns holding the Projects panel and a session area |
| 2 | See the daemon came up | Look at the connection light in the titlebar and the sidebar | No "Imperium Core is not connected." banner. The light shows connected and the text beside it says "Imperium Core <version>". Home is listed in the Projects panel. Its project shows "No sessions" and the panel its empty state |
| 3 | Confirm what is running | Settings (Ctrl+,) -> Daemon | Row "imperium-core" shows a running status; "Start imperium-core with Imperium" is on; "Keep running after Imperium closes" is visible; row "Log" has "Show log" |
| 4 | See the first-run guidance | Look at the new-session area and any overlay | The first-run tour dialog "Welcome to Imperium" appears (see ONB-03); the New session view says "Sessions need a model" (see ONB-02) |
| 5 | Reopen and keep state | Close the window, launch again | The window restores size/layout; with "Reopen where you left off" on, the last project and session are selected; the daemon is reused (no second daemon) |

Settings covered here (app settings)
`restoreSession` ("Reopen where you left off", also SHL-06) and `autoStartDaemon` (also SHL-07).

Success criteria

- Main window connected to one daemon; Settings -> Daemon shows it running; About shows `v<version> - <channel>` and `<daemon version> - protocol x.y`.
- After reload/relaunch the layout, chosen environment and settings persist (they live in the app settings document shown under Settings -> Data and changes).

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Dev build with no daemon running | Banner "Imperium Core is not connected." and Settings -> Daemon says "This build has no bundled imperium-core; start and stop it where you run it." Start `imperium-core` in a terminal and Retry |
| 1 | Daemon not running and "Start imperium-core with Imperium" off | Banner "Imperium Core is not connected." with Retry; start it via Settings -> Daemon (Start) or `imperium-core` in a terminal; Retry connects |
| 1 | Build has no bundled daemon | Settings -> Daemon says "This build has no bundled imperium-core; start and stop it where you run it." |
| 1 | Browser preview (method B, no Tauri) | Banner has fields "Daemon URL" (placeholder ws://127.0.0.1:port/rpc) and "Token" and a Connect button; after Connect the app loads; the URL and token are remembered in local storage |
| 2 | Wrong token or URL | Connect fails with a visible error and the fields stay editable (confirm exact wording during the walk) |
| 2 | Daemon drops mid-session | ConnectionBanner reappears with Retry; sessions keep their state; composer shows disabled with "Not connected to imperium-core" tooltip |
| 5 | Two app windows | Second window attaches to the same daemon |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Tab reaches every titlebar button in order | Buttons announce their labels (Settings, Help...) | Titlebar icons meet 3:1 in both themes | First focus lands on the tour dialog or the first control, never on nothing |
| 2 | Banner Retry reachable by Tab, Enter activates | Banner is announced as a status/alert | Warning banner text 4.5:1 | Focus does not jump while connecting |
| 3 | Ctrl+, opens Settings; search box autofocused | Dialog labelled "Settings" | Row text 4.5:1 | Focus in "Search settings" |

Variants

- Viewports: 1440x900 (wide), 1024x700, 560x800 (narrow: panels become sheets, check the titlebar overflow "More panels").
- Themes: System/Light/Dark first-launch default follows the OS; reduced transparency; text scale 200% via Interface scale.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created from the code as of origin/experimental 89f6d003e; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: the banner names the daemon "Imperium Core". While disconnected, the Environments and Sessions empty states and the New session view say "Imperium Core is not connected. Reconnect from the bar at the top of the window."; the Profile picker is hidden instead of "Loading profiles..." for good; no first-use tip shows until connected (F-12, F-13). Step 1 branches changed.
- 2026-12-22 UIX/3: step 2: the title bar names the core "Imperium Core <version>"; the title bar and the columns are separate rounded sheets with an 8 px gutter.

2026-12-29. Step 1 keeps the account optional and removes the unsupported checkout shortcut.
