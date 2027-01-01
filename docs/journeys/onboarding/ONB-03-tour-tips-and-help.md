# ONB-03: The first-run tour, first-use tips and the Help menu

Persona: new user who reads prompts, mouse then keyboard.
Goal: learn the main areas from the tour, dismiss tips, and be able to retake the tour.
Entry state: F-FRESH connected; `tour` null in app settings (the e2e seed marks it skipped, so use a real fresh store).
Preconditions: none beyond ONB-01.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Start the tour | Wait for first launch or Help -> "Take the tour" | Dialog "Welcome to Imperium": "A short tour of the main areas. Use the arrow keys or Next and Back to move, and Esc to skip it..." Buttons Next, Skip tour |
| 2 | Walk every step | Click Next (or Right arrow) repeatedly | Steps in order: in a first run that started by itself, signed out and with Imperium Cloud open, "An account, if you want one" ("Create account", "Sign in", and "Use Imperium without an account" passes it in one press; after signing in from it the tour goes on to the next step; a retaken tour has no such step); Environments and Home; Sessions; The composer; Panels and layouts; The command palette; Permissions and approvals; Memory; Models on this computer; Reference packs; Settings. Each highlights the area it describes; Back (Left arrow) returns |
| 2a | See the reference packs | The "Reference packs" step | Each pack with version, size, licence and attribution, and "Install the core packs" (disabled while none is published). Pressing it installs the core set with no further question; Next works whether it succeeds, fails or is not pressed |
| 3 | Finish | Next on the last step | Tour closes; `tour` records it ended |
| 4 | Skip another time | Retake the tour, press Esc | Tour closes at once; not shown again at next launch |
| 5 | See contextual tips | Open a session / Review / Agents / Browser / Preview for the first time | A tip card appears once, titles: "Writing to an agent", "An agent is asking first", "Reviewing changes", "Agents", "The browser panel", "Preview". Footer "Esc dismisses this tip"; button "Dismiss tip: <title>" |
| 6 | Open the Help menu | Titlebar "Help" | Menu: "Take the tour", "Keyboard shortcuts" (opens Settings -> Keyboard), "About Imperium" (Settings -> Updates and about). In a window under 600 px the account's entries follow (title bar account button, ONB-01) |
| 7 | Retake from About | Settings -> Updates and about -> "Take the tour" | Settings closes and the tour starts again |
| 8 | Palette route | Ctrl+K, type "tour" | Command "Take the tour" runs it |

Settings covered here (app settings)
`tour` (how the tour last ended) and `tipsSeen` (the tips already shown).

Success criteria

- Tour not shown again at next launch after finishing or skipping; each tip appears once (`tipsSeen` persists) and does not return after reload.
- Settings -> Data and changes "Reset app settings" keeps `tour` and `tipsSeen` (they are excluded from reset).

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Target panel closed or hidden (user closed Environments) | Step still shows its text (confirm it does not anchor to nothing or hide) |
| 2 | Window narrow (panels in sheets) | Tour step text readable; the highlighted target may be off-screen: walker records |
| 5 | Tip target not mounted | Tip waits until the panel appears |
| 5 | Tour open at the same time as a tip | Only one overlay shows |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-3 | Arrows, Enter on Next, Esc skips | Dialog title announced; step counter if any | Dialog text 4.5:1 over highlight | Focus trapped in the dialog; returns to the page on close |
| 5 | Esc dismisses; Tab reaches the dismiss button | Tip announced as a status, not stealing focus | Tip text 4.5:1 | Focus unchanged |

Variants

- Viewports 1440x900 and 560x800. Light/dark. Reduced motion: no animated spotlight transition (check `reduceMotion`). Text scale 200%.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: tour copy: approvals "appear in an Approvals panel while a request waits (Ctrl+Shift+A goes to it)"; memory points to the environment window (F-16). The composer tip names Settings -> General (S-16) and waits for a connection (F-13).
- 2027-01-01 PANELS-RESIZE: panel shortcuts were removed, so open Approvals with Ctrl+K and search "Go to approvals". Walk not yet done.
