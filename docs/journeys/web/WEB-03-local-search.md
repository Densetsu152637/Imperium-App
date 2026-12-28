# WEB-03: Local search on this computer (Settings -> Web and GitHub, Local search)

Persona: user who wants agents to search without an account or a search service.
Goal: see what local search is and downloads, install it, know when an engine is paused, and update or remove it.
Entry state: defaults (`web.search` is local), nothing installed.
Preconditions: F-DEV; desktop dev build (installing, updating, trying again and removing are user only); internet access; about 300 MiB of disk space.
Replaces: none.

Steps

| # | Intent | Action | Expected visible result |
| --- | --- | --- | --- |
| 1 | Open | Settings -> "Web and GitHub" | The card "Local search" with the badge "not installed", where searches go and what the engines see, and "Installing it downloads SearXNG ...": the licence, the source, each download with its source and size, and its SHA-256 where it has one |
| 2 | Look only | Close Settings and open it again | Nothing was downloaded; the card is the same |
| 3 | Install | "Download and install" | The badge says "installing", a progress bar and the step it is at; the download list is gone |
| 4 | Wait | Until it ends | The badge says "ready"; SearXNG's commit, the licence and the engines that are on |
| 5 | Search | In a new session ask the agent to search the web | Results with links; back in Settings the badge says "running" |
| 6 | Turn an engine off | Remove a line from "Local search engines" | The card's engines follow at once; the next search uses them |
| 7 | Remove | "Remove local search", then "Remove" in the question | The badge says "not installed"; "Web search provider" is still Local |

Success criteria

- Nothing is downloaded before step 3. After closing and opening Settings the card shows the same state.

Edge and error branches

| Step | Condition | Expected result and recovery |
| --- | --- | --- |
| 1 | Another provider or none is chosen | The badge says "not used", the card says how to choose local, and there is no download button |
| 3 | The install fails (offline, another digest) | "Installing local search failed" with the reason and the end of its output; "Download and install" is there to try again. A failed unpack also says to choose another provider and where to report it if it fails again |
| 5 | An engine asks for a CAPTCHA or limits searches | The badge says "engine paused"; the card names the engine, why, and until when; the other engines answer |
| 5 | The server fails three times | The badge says "failed"; the end of its log and "Try again" |
| 6 | An engine that needs a challenge solved, or an unknown name | The daemon refuses it with the reason; the row reverts |
| any | Imperium pins a newer SearXNG | "An update is available" with its downloads and "Download and update"; the one in use is kept to go back to |
| any | Browser preview | The card shows the state; its buttons say to open the desktop app |

Accessibility per step

| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| --- | --- | --- | --- | --- |
| 1-7 | Every button is reached with Tab; the output boxes scroll with the arrow keys | The step while it installs, and failures as alerts | Badges have words, not colour alone | Stays in Settings; the question takes it and gives it back |

Variants

- 560px, light and dark, 200% scale: digests wrap inside the card.

What changed

- 2026-12-22 node 70/4: journey created; not yet walked.
