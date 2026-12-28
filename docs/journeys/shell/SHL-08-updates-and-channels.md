# SHL-08: Updates: check, install, channel switch and automatic checks

Persona: user who wants the app to stay current on the right channel.
Goal: check for and install an update, switch between Main and Experimental, and set the automatic check schedule and startup check.
Entry state: an installed build (the desktop dev build is a "development build: checks only when asked").
Preconditions: installed build for the full flow; installers published on the channel; do not install a different-channel build in a walk without a spare machine.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> "Updates and about" | One "Update channel" control (the daemon's `update.channel` row shows only without the desktop updater). Row "Installed version" (`v<version> - <channel> channel`) with buttons "Check for updates" (tooltip "Look for a newer build now; it downloads and waits for a restart...") and "Check and install" (tooltip "Check now, and install and restart if there is a newer build..."; shows "Updating..." while busy); the tooltips show on hover and on keyboard focus; status line (Up to date, Checking..., Last checked <time>, or "Development build: checks only when asked."); badge "experimental" on that channel |
| 2 | Check | "Check for updates" | Status "Checking..." then "Up to date" or the available version ready to install on restart; a notification when ready (SHL-02) |
| 3 | Install | "Check and install" | Downloads, installs, restarts; the app comes back on the new version |
| 4 | Channel | Select "Update channel": "Main - Stable releases" / "Experimental - Every build of the experimental branch; may be unstable" | Switching asks "Switch to the <channel> channel?" before offering the other channel's build; it only installs after you confirm. The choice is `update.channel`, shared with `imperium update --channel` (main = stable) |
| 5 | Schedule | Select "Check automatically": Every day, Every 7 days, Every 28 days | Description shows the next/last check ("Checks automatically on the schedule below") |
| 6 | Startup check | Switch "Check for updates when the computer starts" | Description: "Starts Imperium in the background when you sign in, without a window: it checks, installs a newer build if there is one, and exits." Only installed builds register ("Only installed builds register to start with the computer.") |
| 7 | Palette | Ctrl+K "Check for updates" | Same as step 2 (only offered when updates exist in this build) |

Settings covered here (app settings read by the native side)
`updateIntervalDays`, `checkUpdatesAtLogin`.

Success criteria

- After install the version in About matches; schedule and startup choice persist and are honoured by the native updater (verify the login item exists in the OS startup list).

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Offline | Status shows the failure; try again |
| 3 | Signature or download failure | Danger notice; app keeps running the old build |
| 4 | Switch to Main from Experimental | Offered build may be older: the confirm says so (record) |
| 6 | Dev build | Switch disabled with the explanation |
| 1 | Browser preview | "Updates are available in the desktop app." |
| 3 | Turn running at restart | App warns before restarting (record) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-3 | Buttons reachable; status text is a live status | "Checking...", "Up to date" announced | n/a | focus stays on the button |
| 4 | Confirm dialog focus trap | "Switch to the Experimental channel?" | n/a | initial focus Cancel (verify) |

Variants

- Windows/macOS/Linux installers; 560px; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-22 UIX/3/fix-r1: step 1: the two check buttons, and the version button in the title bar ("Updates"), explain themselves in the shared tooltip (hover and keyboard focus), not a native title.
