# REM-03: Serve local models to other tools (Settings -> Phone, servers and API)

Persona: user pointing an editor or script at Imperium's models.
Goal: turn the OpenAI-compatible API on, copy its base URL and key, choose which hosted models are exposed, change the port, optionally allow the network, rotate the token, and cap it with a budget.
Entry state: API off (`api.openai_compatible.enabled` false); one local model, one hosted row in the model table.
Preconditions: F-DEV; desktop dev build (all of this uses the app's own connection); `curl` for the proof step.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> "Phone, servers and API" | Switch "OpenAI-compatible API" (off); rows Port, "Allow other computers"; sections "Models served" and "Hosted models" |
| 2 | Turn on | Switch on | Rows appear: "Base URL" (code, with "Copy"), "API key" (button "Show token", button "Rotate"); a port is chosen for you from 11500 up and kept |
| 3 | Copy and show | "Copy" -> "Copied"; "Show token" | Token shown in code with "Copy" and "Hide"; the clipboard holds it |
| 4 | Prove it | `curl <base>/models -H "Authorization: Bearer <token>"` | JSON list includes the local model ids |
| 5 | Change port | Field "API port" (1-65535), "Apply" | The API restarts on the new port; "Base URL" updates. A port (or address) typed and not applied counts as an unsaved draft: "API" shows "Unsaved" in the sidebar and closing Settings asks "Save changes?" (Save and close applies it) |
| 6 | Hosted models | Section "Hosted models": switch "Serve <name>" | Off by default with the warning text about spending your keys; turning on exposes it |
| 7 | Rotate | "Rotate" -> dialog "Rotate the API token?" ("Tools using the old token stop working until you give them the new one.") -> "Rotate token" | New token; the old one fails |
| 8 | Allow network | Switch "Allow other computers" on | Row "Address" appears with field "API address" and Apply (e.g. 0.0.0.0); text warns it is plain HTTP and risky |
| 9 | Cap use | Settings -> Permissions and budgets scope "API calls" (POL-03) | Used-up budget returns 429 to the tool |
| 10 | Concurrency | `api.openai_compatible.max_concurrent` | No control in the pane (gap G-4); set it with `imperium config set api.openai_compatible.max_concurrent 2` and confirm a 3rd concurrent call gets 429 `rate_limit_exceeded` |

Settings in this journey

| Key | Row label in the UI | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `api.openai_compatible.enabled` | OpenAI-compatible API | toggle | Serve local models (and exposed hosted ones) to other tools; starts and stops at once | user only |
| `api.openai_compatible.port` | Port (aria "API port") + Apply | number 1-65535 | 0 means none chosen yet: first enable picks a free port from 11500 up and keeps it; Apply disabled unless a positive integer | user only |
| `api.openai_compatible.bind` | Address (aria "API address") + Apply; shown only while "Allow other computers" is on | text | Loopback unless allow_lan; e.g. 0.0.0.0; non-loopback refused when allow_lan is off | user only |
| `api.openai_compatible.allow_lan` | Allow other computers | toggle | Plain HTTP on the network: risky | user only |
| `api.openai_compatible.max_concurrent` | no row in the pane (gap G-4) | number | Most calls in flight at once (default 4); one more gets 429 `rate_limit_exceeded` | user only |
| `api.openai_compatible.expose` | "Hosted models" section: one switch "Serve <name>" per hosted model-table row | switches | Hosted models other tools may use, spending your keys | user only |

Success criteria

- Calls with the token succeed and appear in Usage under source "api"; without the token they fail 401; after restart the API state, port and exposure persist.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Port in use | Notice "The API is not running: <reason>" (danger) |
| 2 | Not connected | "Connect to imperium-core to manage the API." |
| 5 | Port invalid | Apply disabled |
| 8 | Bind not loopback while "Allow other computers" off | Refused by the daemon; error shown |
| 3 | Clipboard blocked | "Could not copy: <reason>" |
| 6 | No hosted rows | "No hosted models in the model table." |
| any | Browser preview | Every change fails (S-01) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2-8 | Switches and buttons reachable; port field has aria "API port" | "Serve <name>" switches | warning text 4.5:1 | after Rotate dialog focus returns to the Rotate button |

Variants

- 560px; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked. Gap G-4 recorded (no UI for `max_concurrent`).
- 2026-12-20 UX-REWORK/settings-1: step 5: an unapplied port or address is guarded like the other Settings drafts (S-06).
