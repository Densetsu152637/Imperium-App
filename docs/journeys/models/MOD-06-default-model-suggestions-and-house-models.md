# MOD-06: Default model, download suggestions and the house-model card

Persona: user who wants the right model picked for new sessions and who decides about suggestions.
Goal: set and change the default model, handle a "download this model" suggestion inside a session, and dismiss the house-model card.
Entry state: two usable models; `models.suggest_downloads` on (default); a session whose model is a poor fit (to trigger a suggestion; the fake daemon can emit one).
Preconditions: F-DEV.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Set the default | Settings -> Models -> "Default model" (`models.default`) pick a spec, or Local models row "Make default" | New sessions start on it; "default" badge in Local models; applies without restart |
| 2 | Clear it | "reset" on the row | New sessions show Model select with "No model - Pick one later; messages wait until then" |
| 3 | Default turned off | Switch the default model off in Local models | New session shows "Your default model is off; pick one." |
| 4 | Suggestion card | In a session an entry "Model download suggestion" appears with a table Model, Quant, Size, Fit, a progress area and buttons "Download", "Not now", "Don't ask again" | "Download" starts a job (progress "<label> progress"), then the card offers to switch the session; "Not now" hides this one ("Not now."); "Don't ask again" turns the setting off |
| 5 | Suggestions off | After "Don't ask again" | Card text "Suggestions are off; turn them on again in Settings (Suggest model downloads)." where the card still shows; Settings -> Models "Suggest model downloads" is off |
| 6 | House-model card, nothing offered (as shipped) | New session with nothing set up: card "Imperium's own models" | "Imperium's own model is still in training; choose another model to start." with no download button; the model setup follows; "Dismiss the model suggestion" removes it (stored as `houseModelsDismissed`) |
| 6a | Offered model (test catalogue) | New session, then "Download" | Name, "N GiB download.", one sentence why this version fits; while running "Downloading: N of M GiB." with a progress bar |
| 6b | Failed download | Stop the server, then "Resume" | The failure is shown and the button reads "Resume"; it continues from where it stopped |
| 6c | Installed | "Make default" | Text "As the default model, the Emperor and Consul profiles use it too."; only the press changes the default |
| 6d | After dismissal | Open the Local models page | The same card, with "Suggest again on new sessions" |
| 7 | Model list for agents | Settings -> Models "Model list for agents" (root, all, off) | Controls how much of the model table agents can see |
| 8 | Effort default | Settings -> Models "Reasoning effort" (low, medium, high, max) | New sessions start at that effort (SES-05) |

Settings covered here (app settings)
`houseModelsDismissed`.

A model the installed llama.cpp is too old for shows "cannot run here", with the build it needs and the update command below its row; "Make default" and "Test" are unavailable. After an update the row is usable again. When such a model was the default, a warning above the model folders says that it no longer is, and why. A model with experts in RAM shows "experts of N layers in RAM" in its fit.

Success criteria

- The default survives restart and drives New session; dismissed cards stay dismissed; suggestion setting persists.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Chosen model has a problem (no runtime) | "Make default" unavailable with the reason |
| 4 | Download fails | Card shows the failure with Retry via Download; session continues |
| 4 | Disk space insufficient | Fit column says so; Download still allowed or disabled (record) |
| 6 | Once another model exists | The new-session card does not show |
| 6b | Local models off | The new-session card does not show; the Local models page says "Local models are off." |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 4 | Buttons in tab order | Card is a labelled group "Model download suggestion"; progress named | muted "Not yet available" 4.5:1 | stays on the card |
| 6 | Dismiss button labelled | "Dismiss the model suggestion" | icon 3:1 | focus moves to the form |

Princeps card (local models view)

- Shown only when the daemon offers an approved package with a source; none is shipped yet, so the view is unchanged.
- It names the package and its download size, lists each unmet requirement (memory, GPU, cursus-server release, context), and offers Download only when none is left. Download is the user's own call; no default model changes.

Test catalogue: `house_models.json` with packages served as `princeps` whose addresses a local build can reach; the shipped file is empty.

Variants

- 560px; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-28 FU-j/44: one house-model card in both views, with resume and Make default; the two-model table is gone (S-11 resolved). Not walked.
- 2026-12-27 P-3: the Princeps card (hidden until a package is approved). Not walked.
- 2026-12-23 LAND-547: "Use" is "Make default"; models the runtime is too old for. Not walked.
