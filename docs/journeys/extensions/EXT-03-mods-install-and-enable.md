# EXT-03: Mods: list, enable, install from git or a folder, and faults

Persona: tinkerer extending the UI with mods (panels, themes); some trust decisions.
Goal: see installed and bundled mods, turn them on or off, install one from a Git URL or folder after seeing what it does, and understand a mod that failed to load.
Entry state: bundled mods present (the Nursery is on by default); a test mod repository or folder available.
Preconditions: F-DEV; desktop dev build (installing asks the OS to confirm; the dialog says "Waiting for your operating system's confirmation...").
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open installed Mods directly | Titlebar button "Installed mods" | Modal "Installed mods" shows the existing Mods inventory and install action. Bundled and user-installed mods have distinct badges; every row keeps its switch and problem notices. With no mods, show "No mods are installed." and the config-folder guidance. Close or press Escape to return focus to "Installed mods". |
| 1a | Open Mods from Settings | Settings -> "Mods" | Buttons "Install a mod..." (disabled without a client); a row per mod with a switch, badges (bundled, installed by an agent, modified); empty state "No mods are installed." with "Put one in the mods folder of the Imperium config folder." |
| 2 | Toggle | Switch a mod | Its panels appear or disappear (Settings -> Panels / palette "Open <panel>"); the choice is stored by mod id |
| 3 | Start installing | "Install a mod..." | Dialog "Install a mod": "Git URL or folder" (placeholder <https://example.com/my-mod.git>), "Branch, tag or commit (optional)", "Folder inside it (optional)"; buttons Cancel and the inspect action |
| 4 | Review | Submit | The daemon inspects the source: shows name, version, what it contributes and a trust summary (a mod asking for `sessions:select` is listed as "switch which session the app shows (and bring its window forward)"); title "Not trusted; nothing was installed" appears if refused; buttons "Trust and install" and "Back" |
| 5 | Install | "Trust and install" | OS confirmation; dialog shows "Done"; the mod list refreshes |
| 6 | Fault | A mod whose entry throws | Row shows "<id> was not loaded" with the reason; other mods keep working; the console shows the fault |
| 7 | Modified mod | Edit a trusted mod's files on disk | The mod switches off ("modified": files changed since approval) until re-approved |
| 8 | Agent-installed mod | A mod an agent installed | Opt-in: off until you enable it; the row says who installed it (POL-04) |
| 9 | Mod commands | Palette | Mod-provided commands appear with the mod's name |

Settings covered here (app settings)
`enabledMods` (the per-mod on/off choices).

Success criteria

- Enabled mods persist (`enabledMods` in the app settings); a modified mod stays off after restart; installs leave a record in "Changes by agents" only when an agent did it.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Mod inventory unavailable | The Problems section names each failed mod load; an empty inventory still shows its empty state |
| 1 | Daemon not connected | Empty state "Connect to imperiumd to see the mods it found." (stale name; suspected S-10) |
| 3 | Not connected | Dialog message "Connect to imperium-core first." |
| 4 | Bad URL / not a mod | Error under the field |
| 4 | Source asks for dangerous capabilities | Trust summary lists them; "Trust and install" explicit |
| 5 | OS confirmation cancelled | Nothing installed |
| 2 | Mod panel in a detached window | Window closes with the mod |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Enter/Space opens; Escape closes; titlebar action is not a drag target | Dialog named "Installed mods"; bundled and installed badges announce source | status has text labels | focus enters dialog and returns to the opener |
| 2 | Switches labelled by mod name; Space changes state | state read | n/a | stays |
| 3-5 | Dialog fields labelled; Tab order; Esc cancels | "Install a mod" dialog | notice 4.5:1 | first field focused; returns to the button |

Variants

- 400px: titlebar controls wrap with no horizontal overflow and remain reachable. 560px; light/dark; mod panels in sheet mode.

What changed

- 2027-01-01 INSTALLED-MODALS adds a separate titlebar control that opens the installed Mods inventory directly; existing install, enable, trust and problem states remain available, and closing returns focus to the control. The hosted installed-modals spec distinguishes bundled from user-installed rows and checks keyboard enablement.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-22 NURSERY/dblclick-session: step 4: the review can list the permission to switch which session the app shows. Not walked.
