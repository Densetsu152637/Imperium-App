# SHL-04: Panels, layout editing, detached windows, presets and project layouts

Persona: user arranging a workspace; mouse, with a keyboard-only pass.
Goal: show and hide panels, rearrange columns, pop a panel into its own window, export/import a layout, and keep a per-project layout.
Entry state: default layout (Files closed). Two environments, one with a repo layout file `.imperium/layout.json` (optional).
Preconditions: F-DEV; desktop dev build for detached windows (the browser preview shows panels in the page only).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | List panels | Settings -> "Panels" | One row per panel (Projects, Approvals, Agents, Review, Models, Telemetry, Resources, Usage, Worktrees, Preview, Browser, Files, plus mod panels): description "Shown in the workspace. Close it from its panel menu or edit layout." or "In its own window." with a "Dock" button, and a switch named after the panel |
| 2 | Hide and show | Toggle a switch off then on | Panel leaves/returns to the workspace; the command palette shows "Open <panel>" / "Close <panel>" |
| 3 | Use a panel action | Ctrl+K, search "Open <panel>" or "Close <panel>" | The panel action is available in the command palette; no panel, pane or window has its own keyboard shortcut |
| 4 | Panel menu | Outside edit mode, a panel's "<title> options" menu | Items: "Collapse/Expand all in this column", "Open in its own window", and "Close panel" when closable |
| 5 | Edit layout and restore | Titlebar "Edit layout"; use the editor's "Add panel" menu and named remove buttons | Edit mode: the editor's bar and, under it, the "Windows" strip are rounded sheets of their own with the panes' gutter and a solid fill (their words never lie on the backdrop); columns show drag handles and "Drop a panel here"; the menu offers each available hidden built-in or mod panel; restoring returns it to its saved place; each closable panel and hosted module has a named remove button that does not drag the panel; the main Session panel has no remove button; "Remove column"; "Collapse/Expand <panel>" per panel; modules list "Modules in <panel>" |
| 6 | Move and resize | Drag a panel to another column; drag the gutter between two columns | Layout updates live; the title bar and each column stay separate rounded sheets with an 8 px gutter between them and round the window's edge; minimum widths keep text readable; keyboard alternative exists (arrow-key move handles; verify) |
| 7 | Detach | Menu "Open in its own window" | A separate OS window titled "<panel> - Imperium" with "<title> options", "Keep above other windows" (pressed state) and "Dock" ("Dock: return to the main window"); in the layout editor the main window lists it under "Windows" as a chip, after the words "In their own windows (press one to dock it, or drag it into a column):" |
| 8 | Dock | "Dock" or Settings -> Panels "Dock" | Panel returns to its column |
| 9 | Presets | Settings -> Panels -> "Layout presets": "Export..." / "Import..." | Export writes a JSON file (panel places, closed panels and modules, never code); Import shows "Replace the current layout with "<name>"?" with Replace and Cancel |
| 10 | Project layout | Row "Project layout": "Save as project layout" / "Use global layout" | The environment gets its own layout (titlebar badge "Project layout", title "<env> uses its own layout; Settings -> Panels switches back to the global one"); a repo layout shows the badge "Repo layout" (title "...from .imperium/layout.json in the repository...") or "Repo layout ignored" with the reason |
| 11 | Reset | "Reset layout" (also in Data and storage) | Defaults restored (Files starts closed) |
| 12 | Narrow window | Resize below the column minimums | A window exactly as wide as the minimums (220 + 360 + 280) still shows every column: the gutter comes out of the sheets, not the minimums. Narrower, panels move into sheets with a close button ("Close <label>"); titlebar "More panels" reaches the rest. Below 600 px "Edit layout" is dimmed but focusable (aria-disabled); pressing it shows the toast "Editing the layout needs a window at least 600 px wide. Widen the window, then try again." and no editor opens |
| 13 | Reach each open panel | At 700 px high, scroll a crowded side rail, then drag a divider between two open panels and reopen the app at the same height | Each open body has room for a complete line or control. The rail scrolls to panels below the fold. Dragging grows the panel above the divider, adding rail scroll height when the next panel is already at its minimum. The resized height is restored on reopening. Resting bodies show complete lines and controls at their lower edge. |

Settings covered here (app settings / local layout documents)
Panel visibility, layout and detached windows are stored in the layout document (not in `AppSettings`); `restoreSession` is exercised in SHL-06.

Success criteria

- Layout persists after restart per project; detached windows reopen where they were; a repo layout never runs code and is ignored with a visible reason when invalid.
- Restoring a hidden panel keeps its saved placement and applies to the active project layout or the global layout; Settings and the editor show the same visibility state.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 6 | Dropping outside | Panel returns to its place |
| 7 | Browser preview | "Open in its own window" unavailable |
| 9 | Import invalid JSON | Error row; layout unchanged |
| 9 | Preset names a panel that does not exist | Skipped with a note |
| 10 | Repo layout file malformed | "Repo layout ignored" badge with the reason |
| 12 | Sheet open and Esc | Closes the sheet and returns focus to the opener |
| 13 | Resources starts with a watchdog warning taller than its body | The body shows complete warning lines from the top. Scroll inside Resources to read the rest. |
| 13 | A crowded rail starts Approvals with a tall pending card | The summary starts with a complete line. Scroll inside the panel to read the rest and reach Allow or Deny. |
| 5 | No hidden panels are available | The add/restore menu stays present and announces "No hidden panels" as disabled. |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-2 | Switches reachable | each named by the panel | n/a | stays |
| 5-6 | Moving panels must be possible without a mouse (record the keys; failure = finding); open the add/restore menu and activate a named remove button with the keyboard | handles, restore actions and remove buttons named | drop targets visible beyond colour | focus remains on the moved panel or returns to the add/restore trigger after restore/remove |
| 12 | Sheet is a dialog with a focus trap | "Close <label>" button | sheet scrim contrast | returns to the opener |
| 13 | Tab to a control below the fold | Control keeps its accessible name | focus ring visible | Rail scrolls the focused control into view |

Variants

- 1440, 1200 and 860 px wide at 900 and 700 px high for stacked panels. Also 1024x700, 900x800, 560x800 and 390x800 in a narrow desktop browser; light/dark; reduced transparency (the sheets are solid and the gutter shows the flat background); reduced motion (no sliding sheets).

What changed

- 2027-01-01 PANEL-EDITOR: normal panel menus keep "Close panel"; edit mode adds direct accessible remove buttons for closable panels and hosted modules, while Session stays protected. Step 5 covers keyboard add/restore, saved placement, and project/global parity. J13 and layout-editor checks updated; manual walk not yet done.
- 2027-01-01 PANELS-RESIZE: step 3 now uses panel actions from the command palette because panel-specific shortcuts were removed. Interface scale keys apply to the whole window, including detached panels, and remain covered by SHL-03. Walk not yet done.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: below 600 px "Edit layout" stays focusable (aria-disabled); pressing it shows the toast "Editing the layout needs a window at least 600 px wide. Widen the window, then try again." (F-11).
- 2026-12-20 UX-REWORK/shell-1/fix-r1: step 12 carries the narrow Edit layout result (was a note only).
- 2026-12-22 UIX/3: the title bar and every column are separate sheets with an 8 px gutter (steps 6 and 12, variants); a detached panel's chip no longer carries a native title: the editor's Windows strip says in words how to dock it (step 7).
- 2026-12-22 UIX/3/fix-r1: step 5: the editor's bar and its Windows strip are sheets with the gutter, a pane's edge and a solid fill (no text on the backdrop, no full-width rule under the strip). Walk step 5 and 7 in light, dark and reduced. The journey's screenshots now include 860x900.
- 2026-12-22 UIX/3/walk-fix-r1: the default window at 1440 px: a side panel's empty-state hint has its panel's whole width (the gutter had narrowed the side column, the hints wrapped, and the second line was cut). Still cut: a hint that needs two lines in a stacked panel about 92 px high (Telemetry at 1440 px; most at 860 px), as before UIX/3.
- 2026-12-22 UIX/3/walk-fix-r2: stacked side panels at 1440, 1200 and 860 px by 900 and 700 px: an empty state, and a bar or card beside one, is shown whole or left out (title first, then a hint with all its lines, then the action), so the note above about hints still cut no longer holds. At 860 px Preview's two-row address bar does not fit and its panel is blank until it has room or the keyboard reaches the field. A panel with content (Resources' meters, Usage's budgets) scrolls and can still meet its body's edge mid-line. Walked in chromium at 1440 and 860 px.
- 2026-12-26 APP-752: open panels keep room for useful content, including in a short window with a crowded rail. A link scrolls its destination panel into view. Step 13 covers rail scrolling, keyboard focus and divider resizing.
