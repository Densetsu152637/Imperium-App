# POL-03: Budgets, alerts and the Usage panel

Persona: cost-conscious user capping spend and tokens.
Goal: create budgets per scope and window, choose what happens when used up, get alerts, and read usage.
Entry state: some usage recorded (run a few turns on a hosted model with prices); no budgets.
Preconditions: F-DEV; a hosted model with prices (MOD-05); "Notify about budgets and usage" on (SHL-02) for the alert step.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> "Budgets" | Rows "Week starts on", "Month resets on day" (1 to 28), "Alert at" (default thresholds, placeholder "50, 80, 100"); section "Budgets" with "Add budget"; "No budgets yet."; Revert and Save |
| 2 | Add a global budget | "Add budget" | Row: "Name (optional)", Scope "All usage", Window Daily/Weekly/Monthly, fields "Tokens" ("no token limit") and "US$" ("no cost limit"), "When used up" (Warn only - Alert, and let turns go on; Ask first - Ask before each new turn in this scope; Block - Refuse new turns in this scope until the window resets), "Alert thresholds for this budget" |
| 3 | Other scopes | Scope select: "Environment" (then "Choose an environment"), "Endpoint" (placeholder "endpoint, e.g. openrouter"), "Model" (placeholder "endpoint:model"), "API calls" | Matching target control appears; suggestions from datalists |
| 4 | Save | Save | Notice "Saved. Budgets apply at once; usage already recorded in the current windows counts."; the row shows status (used, percentage) |
| 5 | Remove | "Remove budget <name or n>" (title "Remove this budget") | Row removed; saved on Save |
| 6 | Reach a limit | Set a tiny token budget with "Ask first", send a message | The agent pauses with a permission request about the budget (once per budget, session and window); decline fails the turn; "Block" refuses the turn with the budget message |
| 7 | Alert | Cross a threshold | System notification "budget alert" and an in-app notice; badge in the session footer (budget mark, role=status, tooltip lines) |
| 8 | Usage panel | Panel "Usage" | "Budgets" list with bars; "History" with "Measure" tabs (tokens/cost) and "Usage per day"; "Top environments", "Top endpoints", "Top models"; buttons titled "Show the history of <budget>; <action>"; empty "Nothing used in these days" / "No budgets - Add them in Settings -> Budgets." |
| 8b | Leave with a draft | Change "Month resets on day", open another pane and come back; then press Esc | The edit is kept and "Budgets" shows an "Unsaved" badge; Esc asks "Save changes?" ("Budgets has changes that are not saved.") with Keep editing, Discard, Save and close (POL-01 step 12) |
| 9 | Cap API calls | Scope "API calls" budget | Used-up budget refuses OpenAI-compatible API calls with a 429 error (REM-03) |

Success criteria

- Budgets persist after reload; a budget with action Block stops new turns; thresholds notify once per window; Usage panel numbers equal the session totals.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 4 | No tokens and no cost | Save refused: each budget needs at least one limit |
| 4 | Month day 31 | Rejected (1 to 28) |
| 4 | Invalid thresholds text | Rejected with a message |
| 6 | Local model | Counts tokens only (no price) |
| 6 | Window resets | Status returns to zero at midnight local time |
| 6 | Daemon restart | The "Ask first" approval is asked again (held in memory) |
| 8 | Not connected | "Not connected - Usage appears once imperium-core is connected." |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2 | All fields labelled (Name, Scope, Window, Tokens, US$, When used up) | read | status bars have text values; level not colour-only | new row's first field focused (verify) |
| 8 | Chart "Usage per day" has a table or text alternative | read | series distinguishable without hue | n/a |

Variants

- 560px: budget rows wrap into stacked fields; light/dark; forced colours for bars.

What changed

- 2027-01-01 PANELS-RESIZE: step 8 no longer lists a panel shortcut. Walk not yet done.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 8b added: budget drafts survive a change of pane and closing asks first (S-06). Walked on the fake daemon by e2e/settings.spec.ts.
- 2026-12-22 UIX/5: a budget row's detail wraps, so what it does when used up is never cut off; its tooltip says what a press does. A top-list name whose key differs shows the key in a tooltip on hover, keyboard focus or a tap. Not yet walked.
- 2026-12-22 UIX/5/walk-fix-r3: with no budgets the Usage panel shows a compact empty state ("No budgets yet" and "Add them in Settings → Budgets.") with no heading over it; at 860 px the one line ended at "Settings →". Walked in chromium at 860 px on the two nodes merged.
