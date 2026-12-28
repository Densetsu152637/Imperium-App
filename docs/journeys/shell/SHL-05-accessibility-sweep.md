# SHL-05: Accessibility sweep: keyboard-only, screen reader, forced colours, scale and motion

Persona: keyboard-only user with a screen reader (NVDA/VoiceOver) and, separately, a low-vision user at 200-300% scale with Windows contrast themes.
Goal: complete the core loop (start session, send, approve, stop, open Settings, change a setting, close) without a mouse and without losing orientation.
Entry state: F-DEV with a model; default settings.
Preconditions: README "Launching for a walk"; the e2e axe suite (`apps/desktop/e2e/a11y.spec.ts`) can supply the automated pass; this journey is the manual one.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Start | Launch; press Tab once | A visible focus ring lands on the first control; a "skip to content" or equivalent exists (record); the window title reads "Imperium" |
| 2 | Landmarks | Screen reader landmark list | Regions: titlebar, Projects, session conversation (live region polite), composer, footer "Session status" |
| 3 | Core loop | Ctrl+K "New session"; type; Enter; answer an approval with Tab+Enter; Ctrl+. stop; Ctrl+, open Settings; search "wrap"; toggle; Esc | Every step reachable and announced; focus is never lost to the body |
| 4 | Dialog behaviour | Open Settings, the environment window, a confirm dialog, the tour | Focus moves in, is trapped, Esc closes (or dismisses a question), focus returns to the opener |
| 5 | Menus and selects | Every Menu/Select | Enter/Space opens, arrows move, Esc closes, type-ahead where listed; selected value announced |
| 6 | Status without colour | Status badges, budget bars, diff colours, model "fit" | Each has text or icon beyond colour |
| 7 | Forced colours | Windows contrast theme (or Chromium emulation) | Every control keeps a visible boundary; switches show state by position; selected tiles show an outline; glass becomes opaque |
| 8 | Scale | Interface scale 200% and 300%, Message text 300% | No clipped text, no horizontal scroll on the page body, panels fold to sheets; Settings still usable |
| 9 | Reduced motion | "Reduce motion" on, and OS preference on | No transitions or auto-animations; tour and toasts still readable |
| 10 | Live messages | Trigger toasts and failures | `role=status`/`alert` messages announced once; failures not auto-dismissed before they can be read (check timing) |
| 11 | Zoom | Browser zoom 400% at 1280 wide | Reflows at the narrow layout |

Success criteria

- No keyboard trap; every interactive control has an accessible name; automated axe run reports no new serious or critical violations beyond the listed known ones (`KNOWN_VIOLATIONS` in `e2e/a11y.ts`).

Edge and error branches
| Step | Condition | Expected result and recovery |
| 3 | A hover-only action (message "Branch from here", copy buttons) | Must also appear on focus; record any that do not (finding) |
| 4 | Nested dialogs (Settings over environment window) | Focus returns to the right opener |
| 6 | Colour-blind simulation | Distinct states remain distinct |
| 7 | Mica/blur backdrop | Text remains opaque-backed |
| 8 | Fixed pixel panel widths | Min widths respected; no overlap |
| 10 | Toast with action button | Reachable by keyboard before it disappears |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| all | This journey is the accessibility check itself: record per step the keys used, the announcement heard, contrast measured (4.5:1 text, 3:1 UI) and where focus went | | | |

Variants

- Dark, light, forced colours, reduced transparency; 560px and 1440px; Chromium and WebKit (e2e runs both).

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: a panel body that clips its content is a Tab stop named by its panel (role group, e.g. "Agents"); arrow keys and Page Up/Down scroll it; a body that fits adds no stop. axe scrollable-region-focusable no longer fires (F-01). Off model rows read muted, not faded (F-05).
- 2026-12-20 UX-REWORK/shell-1/fix-r1: at 1440x900 in the default arrangement, the empty-state hints of Agents, Models, Usage and Worktrees show whole: shorter hints and tighter compact empty states. Content beyond a panel's height scrolls by keyboard.
- 2026-12-28 UX1/END-1: `apps/desktop/e2e/settings-sweep.spec.ts` walks every settings page, the environment window, Local models, the account dialog and a session at each output level by keyboard at 1280, 600 and 400 px in dark and light; the settings under forced colours, reduced motion and scale 1.5; and photographs every background. It does not replace this manual walk (screen reader, Windows contrast themes).

## The UX1 requests, q116 to q138

Each was walked once on 2026-12-28 against the build records and the sources, not in a running app.

| Request | Nodes | Result |
| --- | --- | --- |
| q116 | REQ-1 to REQ-3 | Request queue built. Open: changes by the user are refused in a local session that reaches further |
| q117 | MOD-2 | Built |
| q118 | BASE-2, END-1 | Compact rows built |
| q119, q120, q123 to q126, q133, q134 | BASE-1 | Built |
| q121, q122 | COL-1, COL-2 | Built. Open: the Background and Accent rows found by Settings search are not the colour rows |
| q127 | BASE-1, RUN-1 | Built. Open: the Princeps card shows no installed version |
| q128 | none in UX1 | Local web search, fixed in 0.2.562 |
| q129 | WEB-1 | Built |
| q130 | DEV-1, DEV-2 | Built. Open: check 6 of DEV-2 (no address, port or listener on Devices) is not met |
| q131 | ACC-1 to ACC-3 | Built. Open: a text still sends people to a command line or to Connectors |
| q132 | ACC-1, DEV-2 | Built, with the two open points of q130 and q131 |
| q135 | COL-3 | Built |
| q136 | MOD-1 | Built |
| q137 | ENV-1, ENV-2 | Built. Open: Sessions is a heading under General in the environment window; the button from a refused Ratio profile and the CLI help snapshot are missing |
| q138 | VIEW-1 to VIEW-3 | Built |

