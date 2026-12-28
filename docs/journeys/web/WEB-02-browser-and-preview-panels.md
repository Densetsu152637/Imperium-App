# WEB-02: The Browser panel (take over, hand back) and the Preview panel

Persona: user watching and sometimes driving the agent's browser; checking a running app.
Goal: see pages the agent opens, take over to sign in, hand control back, use tabs; show a local dev server in Preview.
Entry state: a session whose agent has opened a page (or the fake daemon scripting `browser` tool results); Browser tools on (WEB-01).
Preconditions: F-DEV; Chrome available; a local web app on a port for Preview.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the panel | Panel "Browser" | Before any page: "No browser yet - The browser appears here when an agent opens a page."; after: the agent's active tab (aria "the agent's active tab") with address bar (aria "Browser address"), buttons Back, Forward, Reload |
| 2 | Tabs | Tab strip "Browser tabs" | One tab per page; "Close <title>" and "New tab"; the agent's active tab marked |
| 3 | Take over | "Take over", or a click on the page ("Click to take over"; that click is not passed to the page) | Banner "You are driving. The agent's browser tools are unavailable until you give the browser back."; you can click and type in the page |
| 4 | Sign in myself | Enter credentials on the site as the user (the walk uses a test site only) | The agent never sees the values |
| 5 | Navigate | Type an address in "Browser address", Enter | Only http and https are accepted; else "Enter an http or https address." |
| 6 | Give back | "Give back to agent" | The banner goes; the agent resumes using the browser |
| 7 | Preview panel | Panel "Preview" | "No preview yet" with tool name `preview_open`; field "Preview address" (placeholder <http://localhost:5173>) and "Show" are fully visible on one row when the panel is in view, including at 860x700. When you Tab to the address or Show in a crowded rail, the rail moves just enough to show the full row. "Reload the preview" button; "Live preview" title when active |
| 8 | Show a local app | Type the address, "Show" | The page appears inside the panel |
| 9 | Files preview | Open a Markdown or image file in Files (WT/SHL) | Preview of the rendered file; remote images are not loaded ("Remote image not loaded: <name> (<host>)" with "Open in browser"); links ask first (dialog "Open this address?" with Address, Host, Link text; "Open in browser" / Cancel) |
| 10 | Bring a sign-in over | Browser panel "Cookies" -> "Import from another browser…", pick a browser and profile, type a site, "Look", then "Import N cookies" (the walk uses a throwaway source profile and a test site only) | Dialog "Import cookies" lists the profiles; the preview shows site, cookies to import, left out and "Goes to" (the shared profile says every session sees it, with a choice of the session's own); nothing is imported before the button; then "Imported N cookies for <site>." and a session notice |

Success criteria

- Control state is consistent: while taken over the agent's browser tools refuse; after giving back they work; the panel states persist across panel moves.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | No session open | "No session open" empty states |
| 3 | Agent mid-action | Takeover waits or interrupts at the next safe point (record) |
| 5 | Invalid or blocked URL | Inline message; page unchanged |
| 8 | Port closed | Panel shows a load error with Reload |
| 8 | Invalid address in a crowded rail | The address stays visible and focused alongside the wrapped error. For a long error, Tab to its text and scroll to read the rest. |
| 9 | Unsafe HTML in Markdown | Sanitised; no scripts run |
| any | Headless browser on | Page is rendered as screenshots or a remote view (record fidelity) |
| 10 | No supported browser profile | "No Chrome, Chromium, Edge, Brave or Firefox profile with cookies was found on this computer." |
| 10 | The source browser seals its cookies | The dialog names the browser, says how many are left out and to sign in here by hand; with all of them sealed there is no import button |
| 10 | Cookies are off for the session, or the preview is old or used | A message in the dialog; look again |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-6 | Toolbar buttons labelled Back/Forward/Reload; address field labelled | read | n/a | after Take over, focus enters the page; Esc/Tab out documented (verify) |
| 3 | Banner is a status | read | warn text 4.5:1 | n/a |
| 10 | Menu, radios, site field, Look (Enter), checkbox and Import by keyboard | dialog "Import cookies"; the preview is a status | warn text 4.5:1 | stays in the dialog; returns to the menu on close |

Variants

- Panel docked, detached ("<title> options" -> detach) and in a sheet at 560px; light/dark.

What changed

- 2026-12-28 BR/11.s/b: step 10, importing one site's cookies from another browser. Scenario `browser-takeover` (cookie-import). Not yet walked.
- 2026-12-27 BR/7: while the panel is on screen the active tab moves live (no interaction needed); a hidden window or closed panel stops it. Scenario `browser-takeover`. Not yet walked.
- 2026-12-27 BR/5a-1: Settings -> Web and browser lists saved browser sites, each with Remove (the site asks again). Not yet walked.
- 2026-12-27 BR/8: the panel's "Cookies" menu lists the sites that have a cookie (names only, after the user takes over or acts), opts the session out of saved sign-ins, and clears browsing data after a confirmation. Scenario `browser-shared-indicator` not yet written; not yet walked.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-22 UIX/5: "Take over" and "Give back to agent" read "Taking over…" and "Giving back…" while they work; a titled tab gives its address in a tooltip; the page's title and address wrap under the tabs instead of being cut short. Step 7: "Reload the preview" is absent until a page is shown, not disabled. Not yet walked.
- 2026-12-22 UIX/5/walk-fix-r1: the address fields of Preview and Browser are the app's field (they were the engine's own grey box), and both panels' text and buttons are the size of the other panels'. Walked in chromium at 1440 px (Preview; Browser's field shows only while the user drives).
- 2026-12-22 UIX/5/walk-fix-r3: Preview's address bar stays on one row at every width (the field gives way), so its stacked panel is not blank at 860 px. Walked in chromium at 860 px on the two nodes merged.
- 2026-12-26 APP-752: step 7 covers the complete Preview address field and Show button in a short window, with keyboard focus bringing the row into view.
