# SES-05: Plan mode, permission modes, reasoning effort and switching model mid-session

Persona: developer who wants to plan first, then let the agent edit, and change model or effort during a session.
Goal: use the footer controls to move between plan-only, ask, accept-edits, auto and full access, change reasoning effort, and hot-swap the model.
Entry state: open session with a hosted model and a local model both usable; Ratio profile Native.
Preconditions: README fixture F-DEV. For "Auto" the classifier model must be set (POL-02) else the mode shows an explanation.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the permission mode select | Footer select with aria-label "Permission mode" | Options with descriptions: "Plan only - Agents read and plan; no writes or commands"; "Ask every time - Every write, edit, and command asks, whatever the rules allow"; "Ask by rules - Writes and commands ask unless a rule allows them"; "Auto - A classifier lets routine in-scope calls run; anything unsure asks you"; "Accept edits - File edits run without asking; commands follow the rules"; "Full access - Everything runs except what deny rules or the safety floor stop" |
| 2 | Plan first | Choose "Plan only"; send "Plan a refactor of X" | Agent reads and plans; a plan view appears above the conversation (PlanView); any write attempt is refused with a clear message |
| 3 | Leave plan mode | Choose "Accept edits"; send "Go" | File edits run without prompts; a `run_command` still asks (SES-04) |
| 4 | Try Full access | Choose "Full access" | A confirmation or warning is shown before it takes effect (confirm: walker records whether one exists); then no prompts |
| 5 | Change effort | Footer select "Reasoning effort" | Options: "Low effort - Thinks briefly: fastest and cheapest. Local models: a quarter of the thinking limit", "Medium effort - The usual balance, and the default. Local models: the thinking limit set in Settings", "High effort - Thinks longer on hard problems. Hosted models: costs more. Local models: twice the thinking limit", "Max effort - The most the model's backend allows. Hosted models: costs the most. Local models: four times the thinking limit" (the limit: SET-06); a change applies from the next model call, in chat and code sessions, on local and hosted models; disabled with a reason if the model has no reasoning control; on a local model that does not know the chosen level the select names the one sent, such as "Medium effort (sent as high)" |
| 6 | Switch model while idle | Footer "Model" select -> another model | Session continues on the new model; footer updates; a notice may say what happened to context |
| 7 | Switch while busy | While Working, pick another model | Choice "After this turn" / "Keep the current model" offered; the switch applies after the turn |
| 8 | Switch to a local model that needs loading | Pick a local model not loaded | Message about memory/runtime; links "Open Local models" or "Use anyway" when the model may not fit |
| 9 | Pick a hosted model in a session on a local one that has a message | Footer "Model" select -> a hosted model | Dialog "Hosted: <provider>" lists what would be sent (size, file reads, command outputs, images, memories left out, what is masked, what looks like a secret and is sent); "Stay local" keeps the model, "Use <model>" switches. The footer shows "Local" or "Hosted: <provider>" beside the select |
| 9 | Compare models | Footer "Compare models" button | Drawer "Compare models" (see SES-08) |

Success criteria

- Footer shows the chosen mode, effort and model; the daemon uses them for the next call (verify by a write attempt in Plan only and by the Context drawer's model).
- Reload keeps mode, effort and model for the session.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Session archived | All footer selects disabled |
| 2 | Environment's own config forbids a looser mode (narrow-only) | Mode refuses with the daemon message; select reverts |
| 3 | `permissions.mode` set in Settings (POL-02) | New sessions start on it; per-session choice is for that session only |
| 4 | Capped session (review comments) | Cannot go above ask; tooltip explains |
| 5 | Model lacks reasoning | Effort control disabled with reason text |
| 5 | Local model's chat template does not know the level (Qwen4 and medium) | Select shows "Medium effort (sent as high)", its description says why; the turn runs |
| 6 | Chosen model is off (`Use this model` off) | Not offered, or "Not available" with a link to enable |
| 7 | Daemon error | Notice and the old model stays |
| 8 | Model needs a runtime that is not installed | Link/CTA to Local models runtime card (MOD-03) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1,5,6 | Select opens by Enter/Space; arrows; Esc | "Permission mode, Ask by rules"; option descriptions read | selected state not colour only | returns to the select |
| 4 | Confirmation dialog traps focus | dialog name and consequence read | n/a | confirm default is the safe choice |

Variants

- Width 560: footer wraps onto two lines; selects remain readable.
- Light/dark; 200% interface scale.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: no step changed: the footer's mode names and descriptions now come from the same list as Settings -> Permissions and budgets "Permission mode" (S-18), so the two match by construction.
- 2026-12-27 APP-EFFORT/1: step 5 names the level a local model is really sent when its template does not know the chosen one; not yet walked.
- 2026-12-27 APP-EFFORT/3: step 5: the level applies to code sessions on hosted models and configured servers too, and the options say that higher levels cost more there; not yet walked.
- 2026-12-27 SMOVE/A2b: step 9 and the Local/Hosted label added; not yet walked.
