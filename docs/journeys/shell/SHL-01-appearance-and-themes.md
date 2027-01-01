# SHL-01: Appearance: themes, colours, transparency, scale, density and fonts

Persona: user personalising the look; one user with low vision and one on a bright-desktop laptop.
Goal: change every Appearance setting, see each applied live, keep readable contrast, and make the window solid when needed.
Entry state: defaults (System theme, Blue background, White accent, transparency System, window 10%, glass 80%, Interface scale 100%, Message text 95%, Code text 95%, line 90 ch, Comfortable, Sans-serif, motion on).
Preconditions: F-DEV; a session with text, code and a table open behind Settings (use the browser preview or the app); a busy or bright desktop wallpaper for window transparency.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> "Appearance" | The 15 rows in the table below, with the same live preview of the window glass (small picture in the "Glass transparency" row) |
| 2 | Theme | Select "Theme": System, Light, Dark | The whole app switches at once, without a flash; System follows the OS (switch the OS theme to check) |
| 3 | Background | Swatches "Background": White, Silver, Cyan, Teal, Green, Lime, Amber, Orange, Rose, Magenta, Violet, Indigo, Blue (default), Sky, Red, each drawn as the theme in effect shows it, the chosen name beside the row | The backdrop glow and surfaces change; Red is distinct from Rose; the same colour is ringed and shown in its other look after a theme switch; each swatch is a radio; applies at once and is painted first at the next start |
| 4 | Accent | Swatches "Accent": the same 15 colours in the same order, White the default | Primary buttons, highlights and the connection light change; on the light themes White draws as the background's ink; check Red and Rose in light and dark for contrast |
| 5 | Transparency mode | Select "Transparency": System, Glass, Reduced | Reduced: every surface opaque, window solid, blur off whatever the sliders say; System follows the OS reduced-transparency/contrast settings; forced colours always reduce |
| 6 | Window transparency | Slider "Window transparency" 0-100% step 5 | At 0% the window is solid; a mark at 15% on the track; above it a warning "Above 15%, some text may be hard to read over bright or busy desktops."; needs Windows 11 or macOS (elsewhere stays solid) |
| 7 | Glass transparency | Slider "Glass transparency" | Panes more or less see-through; 0% solid; the preview picture updates |
| 8 | Scale | Sliders "Interface scale" (50-300%), "Message text", "Code text" | Interface scale resizes everything outside messages and code; Message text/Code text only those |
| 9 | Line length | Slider "Line length" 50-200 ch | The widest line of message text changes |
| 10 | Density | Select "Density": Compact, Comfortable, Spacious | Spacing between and inside panels changes |
| 11 | Message font | Select "Message font": Sans-serif, Serif, Monospace | Conversation text face changes (code stays monospace) |
| 12 | Reduce motion | Toggle "Reduce motion" | Animations and transitions stop (spinners become static, panel slides instant); the OS setting also counts |
| 13 | Window frame | Select "Window frame": System (default) or Imperium, then restart Imperium; on Linux only System is offered and the description says why | The choice says it applies at the next start. With Imperium after a restart, Windows: no system title bar, and the app's bar ends in Minimise, Maximise (Restore when maximised) and Close, the latter asking about unsaved files; macOS: traffic lights over the app's bar, which leaves room for them. The bar's empty parts drag the window; double-click maximises. Detached panel windows keep the system frame |
| 14 | Reset | "Reset" next to each changed row; or Settings -> Data and changes "Reset app settings" (asks first, then offers Undo: SHL-06 step 8) | Defaults return |

Settings covered here (app settings in the local settings document; none are daemon settings)
`theme`, `darkPalette`, `lightPalette`, `accent`, `transparency`, `windowTransparency`, `glassTransparency`, `uiScale`, `proseScale`, `codeScale`, `maxProseCh`, `density`, `proseFont`, `reduceMotion`, `windowFrame`.

Success criteria

- Select Red in Background, switch between light and dark and restart; both themes retain Red, which stays visibly distinct from Rose.

- Every change is visible within a frame, readable (text 4.5:1, UI 3:1) in all background and accent combinations, and persists across restart and in other open windows.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | OS in high-contrast/forced colours | Colours forced; selected states still distinguishable; transparency forced reduced |
| 4 | Accent = same hue as the backdrop | Focus ring and primary button still contrast (record failures) |
| 6 | Linux (no effect) | The slider still moves but nothing changes; description says so |
| 8 | Interface scale 300% at 560px | Layout stays usable; no clipped controls; panels may collapse to sheets |
| 8 | Message text 50% | Still selectable and readable by zoom; no overlap |
| 12 | Motion triggered from script (palette, tour) | Respects `reduceMotion` and the OS preference |
| 13 | Settings file holds an unknown frame value | The system frame |
| 13 | Imperium frame on Windows: resize at each edge, drag-to-edge snap, Win+Arrow, Win+Z, Alt+F4; also with window transparency | Behaves as native; the snap flyout on the maximise button is not offered |
| 13 | Imperium frame: open Settings, a confirm, the command palette or the model editor, then use the window buttons and drag the title bar; on Windows, also during the tour | The dialog's scrim starts below the title bar: minimise, maximise or restore and close work and the bar drags, its other buttons stay behind the dialog. During the tour the window buttons work |
| 14 | Reset app settings | Keeps the tour and tips seen, mods turned on or off, and favourite and hidden models; shows the count of changed settings in its description |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 3-4 | Tab enters each row at the chosen colour; arrows move and choose, Home and End go to the ends | Group named "Background"/"Accent"; each radio by colour name; checked state | swatch ring and the name beside the row: selection not colour only; system-coloured ring in forced colours | roving focus; at 320 px the swatches wrap without a sideways scroll |
| 6-9 | Sliders are keyboard adjustable (arrows, Home/End) | value announced with units (%, ch) | track and thumb 3:1; safe-limit mark visible without colour | stays on the slider |

Variants

- Viewports 1440x900, 1024x700, 560x800. Light, dark, System; reduced transparency; forced colours (Windows contrast themes); text scale 200% and 300%.

What changed

- 2027-01-01 SESSION-TEXT: default Message text and Code text move from 100% to 95% in one step; Interface scale remains 100%, and saved custom sizes still apply. Reset returns each reading slider to 95%; walk not yet done.
- 2026-12-28 UX1/COL: steps 3 and 4: one background of 14 colours for both themes replaces the dark and light palettes; Accent offers the same colours; blue is the default. A saved pair of palettes moves to one colour (not yet walked).
- 2026-12-28 UIX/9: new step 13, "Window frame" (not yet walked); Reset is step 14.
- 2026-12-28 UIX/9 repair: with Imperium's frame the window buttons stay usable while a dialog or the tour is open; macOS keeps the traffic lights' room in a narrow window (not yet walked).
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 13: the row button reads "Reset"; Reset app settings asks first and can be undone (S-08).
- 2026-12-20 UX-REWORK/shell-1: new accent "Sky": sky blue with white ink on the light themes (#0273ae), a lighter sky with dark ink on dark (#38bdf8). The default stays White, which the light palettes draw as their own ink. Step 4 changed (owner request).
- 2026-12-20 UX-REWORK/shell-1/fix-r1: Sky is now light sky #38bdf8 with navy ink #082f49 on the light themes, and is clearly unlike Blue. Checked controls, selected bars, meters and dots use a deeper sky (#0277b5, --accent-strong) to keep 3:1. The focus ring is #0369a1 and accent text #075985.
