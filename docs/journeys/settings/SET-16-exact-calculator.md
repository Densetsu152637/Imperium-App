# SET-16: Consent to, check and remove the exact calculator

Persona: user whose agents should compute exact results.
Goal: decide whether the calculator is set up, see why it is missing, and remove it.
Entry state: desktop app connected to its own imperium-core, the calculator never set up or answered.
Preconditions: a network connection; the pinned `uv` digests filled in (until then the state is "Unavailable").

Steps
| # | Intent | Action | Expected visible result |
| 1 | Be asked once | Start a session on a local folder | One `builtin.setup` approval naming size, source and folder; nothing is downloaded |
| 2 | Agree | Approve it | Settings -> Agents shows "Setting up", then "Ready"; new sessions have the tool, running ones keep theirs |
| 3 | See where it stands | Settings -> Agents, Exact calculator | State badge, the reason when it is not ready, size, source and folder |
| 4 | Set it up later | "Set up" | Same as step 2; a waiting question is withdrawn |
| 5 | Remove it | "Remove", confirm | "Not set up"; the earlier answer is forgotten, so a later session asks again |
| 6 | Turn it off | Settings -> Agents, "Maths tool" off | "Unavailable: turned off"; no tool and no question |

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Headless, scheduled, background, phone or server session | No question |
| 2 | Declined | Not asked again; "Set up" still works |
| 2 | Setup fails or is interrupted | "Failed" with the reason; "Try again" |
| 2 | Another process holds the setup lock | The daemon waits for it |
| 2 | A later version changes the environment | Rebuilt in the background when a session starts, with a notice |
| 3 | Phone tries to answer the question | Refused; answer it on the computer |
