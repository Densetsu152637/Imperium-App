# MOD-05: Hosted endpoints and providers: connect, pick models, price, and Imperium Cloud

Persona: user with an OpenRouter-style API key, or an Imperium Cloud account.
Goal: connect a hosted endpoint, see its models in the model table with tier and price, and add Imperium Cloud models.
Entry state: F-DEV with no hosted endpoint; a throwaway or fake endpoint (e2e fake daemon or a local OpenAI-compatible server; never a real key in a recorded walk).
Preconditions: network or the local server; Imperium Cloud account only for steps 8-9 (skip and record when absent).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the Models panel | Panel "Models" | Table with columns including "Tags" and "Favourite or hide"; the "Local models" summary (badge "on" or "off", the count, button "Open Local models"; under the empty state when the table is empty); filter box (aria "Filter models", placeholder "Filter models", tooltip "Matches the id, alias, model, location, tier and tags"); a model's name shows its id and spec in a tooltip on hover, keyboard focus and a tap; buttons "Add an Imperium Cloud model" and "Configure models"; empty state "No model table yet" with the hint "Add one in Settings → Models or from Imperium Cloud" (Imperium Cloud part only when offered) |
| 2 | Connect an endpoint | From New session "Set up a model" -> "Connect" (ONB-02 step 3c), or any "Connect an API endpoint" form | Name, Base URL, API key (stored in the keychain, never shown again), Model (optional) |
| 3 | See the rows | Back in the Models panel | Rows for the endpoint's models: id, location (hosted), tier, tags, price per Mtok, a "set in the model configuration" badge when overridden |
| 4 | Sort and filter | Click a column header; type in the filter | Header `aria-sort` changes; rows narrow; empty result says so |
| 5 | Favourite or hide | Toggle "Favourite <name>" / "Hide <name>" (aria-pressed) | Favourites sort first in every picker; hidden rows go to a collapsed "Hidden (N)" group with a chevron |
| 6 | Price and tier | Configure models -> Model table -> row (MOD-04 step 9) | Fields Tier, Tags, Context window, Input/Output price; the Usage panel's cost uses them |
| 7 | Use a hosted model | New session -> Model select -> choose the row | Session runs on it; Usage shows cost (POL-03) |
| 8 | Imperium Cloud picker | "Add an Imperium Cloud model" | Dialog with "Fetching the catalogue..." then a list with filter "Filter by model, provider or capability" (aria "Filter the catalogue"); each row shows price, context, tier, and badges: "a route trains on your data" (aria "Data policy of <id>"), tier (aria "Tier for <id>") |
| 9 | Add one | Choose a model | It is added to the model table; picker confirms; not signed in shows the sign-in prompt/CLI hint (`imperium cloud login`) |
| 10 | Remove the endpoint | Edit config (`[endpoints.x]`) or `imperium config` flow; app has no delete-endpoint button | Rows disappear after restart; the secret remains until `imperium secret delete <name>` (gap G-2) |

Settings covered here (app settings)
`modelMarks` (favourites and hidden models, by spec).

Success criteria

- The endpoint's key is in the OS keychain and never appears in the UI or config file; rows persist after restart; sessions on the model complete.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Wrong URL / 401 | Error shown in the form; nothing saved or saved with a warning (record) |
| 2 | URL without /v1 | Daemon error message |
| 3 | Row names an endpoint that is not configured | Banner "This row names an endpoint that is not configured." in its form |
| 5 | All models hidden | Group "Hidden (N)" only; pickers say no model (record) |
| 8 | Catalogue fetch fails | Notice; retry on reopen |
| 8 | Signed out | Empty/CTA to sign in; no catalogue |
| 9 | Duplicate add | No second row |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 4 | Sort headers are buttons | "sorted ascending" state via aria-sort | n/a | stays on header |
| 5 | Pressed toggles via Space | "Favourite <name>, pressed" | star/eye icons have text names, 3:1 | stays |
| 8 | List navigable by arrows/Tab; filter labelled | "Data policy of <id>" read | warning badge 4.5:1 | filter autofocus |

Variants

- Table at 560px: horizontal scroll or card layout (record); light/dark.

What changed

- 2027-01-01 PANELS-RESIZE: step 1 no longer lists a Models panel shortcut. Walk not yet done.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked. Gap G-2 recorded (no in-app removal of an endpoint).
- 2026-12-20 UX-REWORK/settings-1 fix-r1: step 1 empty-state hint points to Configure models instead of a config-file table (F-02).
- 2026-12-22 UIX/5: step 1: the filter's placeholder is "Filter models" with the matched fields as its description for a screen reader (no tooltip on the field, which would cover the summary's button); a row's id and spec are a tooltip on its name, which takes keyboard focus (no native title); the panel shows the "Local models" summary with one primary action. The "Connect an API endpoint" form says "Enter a name and a base URL to connect." while Connect is disabled, and the button reads "Connecting…" while it works. Not yet walked.
