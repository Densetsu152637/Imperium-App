# SHL-03: Keyboard shortcuts, rebinding and the command palette

Persona: keyboard-first user, sometimes screen-reader user.
Goal: drive the whole app from the keyboard, rebind shortcuts without conflicts, and find any action in the palette.
Entry state: default shortcuts; at least 3 sessions, 2 environments.
Preconditions: F-DEV. On macOS Mod is Cmd; the walk records the platform.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the palette | Ctrl+K | Dialog "Command palette": search "Search commands, sessions, environments, models, settings..."; groups Actions, Sessions, Environments, Models, Panels, Settings; each row shows its shortcut |
| 2 | Run a command | Type "new sess", Enter | "New session" runs; Up/Down move, Tab jumps to the next group (Shift+Tab previous), Esc closes; "Nothing matches "<query>"" when empty. After a command that changes the view (switching session), focus is in the window, never on the page: on what had it before, or on the session pane (with the focus ring) when that is gone |
| 3 | Palette scope | Try these | Actions: New session (and "New session in <env>"), New environment, Next/Previous session, Compact conversation, Archive/Unarchive session, Pin/Unpin session, Open Settings, Open Extensions, Open Extensions, Configure models, Open Local models, Open model browser, Switch to light/dark theme, Take the tour, Check for updates; Panels: Open/Close/Detach/Dock <panel>; "Settings: <section>" for every section; "Use <model>" for each model; "Edit environment <name>" |
| 4 | Open the shortcut list | Settings -> "Keyboard" (or Help -> "Keyboard shortcuts") | Below the table: the push-to-talk key (Change, Turn off, Reset) and the recording key and mode. Table Action / Shortcut / (Change or reset): Command palette Ctrl+K, Settings Ctrl+, , Stop or resume session Ctrl+., Next session Ctrl+PageDown, Previous session Ctrl+PageUp, Projects panel Ctrl+Shift+E, Review panel Ctrl+Shift+D, Models panel Ctrl+Shift+M, Usage panel Ctrl+Shift+U, Toggle files Ctrl+Shift+F, Approvals Ctrl+Shift+A, Agents panel Ctrl+Shift+G, Telemetry panel Ctrl+Shift+L, Resources panel Ctrl+Shift+H, Worktrees panel Ctrl+Shift+K, Schedules panel Ctrl+Shift+S, Preview panel Ctrl+Shift+Y, Browser panel Ctrl+Shift+B, Stop reading aloud Ctrl+Shift+.; then "Fixed shortcuts": palette keys, Esc closes Settings, Enter / Ctrl+Enter sends, Shift+Enter newline |
| 5 | Rebind | Click "Change" on "Usage panel" | The cell shows "Press the new keys..."; press Ctrl+Alt+U; it saves; a "Reset" link appears ("Back to Ctrl+Shift+U") |
| 6 | Conflict | "Change" on another action and press Ctrl+K | Message in the status line: "<keys> is already used by Command palette. Press another combination, or Esc." |
| 7 | Reserved | Press Ctrl+C or Ctrl+Enter | Refused with "text editing" / "sending a message" wording; push-to-talk key is also reserved (SES-11) |
| 8 | Cancel | Press Esc while capturing, or click away | Capture ends, binding unchanged |
| 9 | AltGr | Press an AltGr combo | Message "AltGr combinations can't be shortcuts." |
| 10 | Use the new binding | Press Ctrl+Alt+U | The Usage panel toggles; the old chord does nothing; the palette row shows the new keys |
| 11 | Reset | "Reset" | Default restored |

Settings covered here (app settings)
`shortcuts` (the per-action override map).

Success criteria

- No two actions share a chord; bindings persist; the palette and tooltips (Stop button, panel menus) display current chords.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 5 | Modifier only pressed | Waits (no binding) |
| 5 | Key held down from before | Ignored until a new press |
| 5 | Tab while capturing | Moves focus (and cancels) instead of binding Tab |
| 5 | Capturing in a panel window | Other shortcut handlers stand down |
| 10 | Typing in a text box | Chords with Mod still work except reserved editing chords |
| 1 | In a panel window (detached) | Ctrl+K opens the palette there too |
| any | Settings changed from an older version | Stale or clashing overrides are dropped on load |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-2 | Fully operable; Esc restores focus to where it was; after a command, and after Settings opened from the palette closes, focus is on the session pane when the element that had it is gone | Palette is a dialog with a labelled list "Commands" | selected row not colour only | search field focused; a ring round the session pane when focus returns to it from the keyboard |
| 5-6 | The prompt and error are announced (role=status on the status cell) | "Press the new keys..." then the message | Kbd chips 4.5:1 | stays on the Change button |

Variants

- macOS (Cmd, symbols); Linux/Windows; 560px; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: every built-in panel has a shortcut (S-22). Ctrl+Shift+A goes to the first approval waiting (focus on its Allow) or shows the toast "No approvals waiting"; the others show or hide their panel. The palette always lists "Go to approvals", so typing "approv" finds it (F-10). Step 4 changed; walk: Ctrl+Shift+A with and without a request waiting, Ctrl+Shift+T twice.
- 2026-12-20 UX-REWORK/shell-1/fix-r1: Worktrees moved to Ctrl+Shift+K and Preview to Ctrl+Shift+Y: browsers reserve Ctrl+Shift+T and Ctrl+Shift+P. Still open for shell-2: focus after the palette runs a command (F-10 second half, the J14 known gap).
- 2026-12-22 UIX/3: step 2 and the accessibility row for steps 1-2: focus is never left on the page after the palette runs a command or a dialog it opened closes; it goes to the session pane, which shows the focus ring (F-10 second half; the J14 known gap is closed). Walk: Ctrl+K, switch session by name, then Ctrl+K "Settings: Appearance" and Esc, keyboard only.
- 2026-12-22 UIX/3/walk-fix-r1: step 2: the Tab after focus returned to the session pane lands on the pane's ⋯ menu ("Session options"), whose header is hidden; it now shows as a small bar in the pane's top corner while it holds focus or its menu is open. Walked with Ctrl+, then Esc, then Tab.
