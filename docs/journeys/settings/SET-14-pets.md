# SET-14: Pets (the Nursery)

Persona: user enjoying the Nursery pets; mouse and keyboard.
Goal: turn pets on, choose a pet, add pet folders, tune sleep and fidget behaviour, allow a pet package's own behaviour, and open a pet's session from the Nursery.
Entry state: Settings -> "Appearance" pane open on a connected app with default values (fixture F-DEV).
Preconditions: The Nursery mod enabled (EXT-03); a pet in a custom folder optional. For steps 6-10: two sessions, one with a running subagent, and at least one extra pet added in the Nursery panel. Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Pets", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control. Agents may set all pets keys but `pets.behaviours`, which is the user's alone. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |
| 6 | See how to open a session | Open the "Nursery" and "Session nursery" panels | Each shows the hint "Double-click a pet, or focus it and press Enter, to open its session." A pet with a session is named "<name>: Enter opens its session, Space pats"; an extra pet is named "Pat <name>" |
| 7 | Open a pet's session | Select the other session in the sidebar, then double-click a session pet or one of its subagent pets; repeat with your own pet | The main session panel switches to the pet's session (both clicks also pat it). Your own pet opens the session it follows. A double-click on an extra pet changes nothing |
| 8 | Open by keyboard | Tab to a pet, press Enter, hold Enter, then press Space | Enter opens the session once (held Enter does not repeat) and does not pat; Space pats and does not switch; arrow keys still move the pet |
| 9 | Drop, then double-click | Drag a pet, drop it, double-click it at once; wait a second and double-click again | The first double-click (within 400 ms of the drop) does not open; the later one does |
| 10 | Open from a panel window | Detach or pin the Nursery panel into its own window, focus it and double-click a pet of another session | The main window switches to that session and comes forward. Desktop app only |

Effects to confirm

- `pets.enabled` off: the Nursery shows nothing.
- `pets.pet`: the default pet (environments can override in ENV-01 "Pet"); `pets.folders`: extra folders scanned for pets; `pets.sleep_after_minutes`: the pet sleeps after idle; `pets.fidget`: idle animations on/off (also off under Reduce motion, check); `pets.behaviours` (needs restart): a selected pet whose `pet.json` names `imperium.behaviour` now and then waves, jumps, celebrates or fidgets while idle, never over another animation; a refused or failing module changes nothing but a log line.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `pets.enabled` | Pets | toggle | Show a desktop pet. | user or agent |
| `pets.pet` | Pet | text | The pet's id; the first found when empty. | user or agent |
| `pets.folders` | Pet folders | list, one per line | More folders of Pixel Pets v3 packages, besides <config>/pets. | user or agent |
| `pets.sleep_after_minutes` | Pet sleeps after (minutes) | number | Idle minutes before the pet sleeps. | user or agent |
| `pets.fidget` | Pet fidgets | toggle | Idle fidget animations. | user or agent |
| `pets.behaviours` | Pet behaviours | toggle | Run the WebAssembly behaviour of the selected pet's package (code from the package, sandboxed and metered). | user only |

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
| 7-10 | The pet's session is no longer listed | Nothing changes and no error is shown |
| 7-10 | A second open within 500 ms | Ignored; the next one after that works |
| 7-10 | The panel asks without a new press of yours inside it | Nothing changes; each press allows one switch |
| 7-10 | You click Allow, Always allow or an answer within 500 ms of the switch | The click is ignored; click again |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-4 | Tab through rows; Space toggles; select opens with Enter; text commits on Enter/blur; list fields commit on blur | Each control has the row label as its accessible name; switches announce on/off; enum selects announce value | muted descriptions 4.5:1; "set by..." badges 4.5:1 | stays on the edited control; the "reset" link is reachable next in order |
| 6-10 | Tab to a pet; Enter opens its session, Space pats | The button name states both actions (`aria-keyshortcuts` is Enter) | hint text 4.5:1 | stays on the pet in the same window |

Variants

- Viewports 1440x900, 1024x700, 560x800 (rows stack, controls full width); light, dark, reduced transparency, forced colours; Interface scale 200%.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 1: descriptions no longer end in the key (S-20) and rows that apply after a restart carry a "Needs restart" badge (F-03); step 2 notice is "Restart to apply" and Esc saves a typed value; step 4 button reads "Reset"; the config file row is "Config file". Not walked.
- 2026-12-22 NURSERY/dblclick-session: added steps 6-10 (double-click or Enter on a pet opens its session, the hint line, panel windows). Not walked.
- 2026-12-22 PR-577: a switch needs your own press in the panel; permission buttons pause briefly after it. Not walked.
- 2026-12-28 FU-j/b: added the `pets.behaviours` row (user only, off by default) and its effect. Not walked.
