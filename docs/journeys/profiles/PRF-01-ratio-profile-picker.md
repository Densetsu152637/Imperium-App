# PRF-01: The Ratio profile picker and the default profile

Persona: advanced user who runs sessions on Ratio profiles (Consul, Emperor, others) instead of the native loop.
Goal: pick the profile for one session, set the default profile for new sessions, and understand why a profile is not offered.
Entry state: Ratio profiles on (`ratio.enabled` true), profiles listed by `harnesses.list`; fake daemon `fakeHarnesses` has Consul and Emperor runnable, Aedile, Apparitor and Quaestor not runnable.
Preconditions: F-DEV. Settings -> Agents and workflow reachable.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the picker | New session view -> select "Profile" | Options: "Native - Imperium's own agent loop, without a Ratio profile" plus each profile that can run a session (every active, compiling package with a `@turn` entry; a package with only a `@task` entry is not listed), alphabetical, each with a description (its profile's, else where the package comes from); the one an untouched picker starts is shown and described "Your default - ...": the environment's own profile when its record names one (ENV-02), else Native in Home; in a custom environment a `harness.select` other than native, else Default (`std:default`) |
| 2 | Pick for one session | Choose "Emperor" and start a session | Footer badge "Emperor profile" (tooltip "The Ratio profile this session runs, chosen when it was started. A new session can run another."); the setting is not changed |
| 3 | Check it stuck | Open the next new session | Picker starts on the environment's default again |
| 4 | Set the default | Settings -> Agents and workflow -> row "Default profile" (key `harness.select`) -> choose "Consul" | Setting saved at once; next new session in a custom environment starts its picker on Consul (Home stays on Native); "reset" link appears |
| 5 | Reset | Click "reset" (aria "Reset the default profile to native") | Back to Native; key removed (a custom environment then starts on Default, Home on Native) |
| 6 | Turn profiles off | Settings -> Agents and workflow -> toggle "Ratio profiles" off | New-session Profile select becomes inert with placeholder "Native" and the note "Off in your settings: Settings -> Agents and workflow -> Ratio profiles." with an "Open Settings" button that jumps to Agents |
| 7 | Default that cannot run | Set `harness.select` to a package without a turn entry (config file) | Settings row lists it as "Cannot start a session: new sessions run native"; New session shows "Your default profile, <name>, cannot run a session; pick one." |
| 8 | Keyboard pick | Focus Profile, arrows, Enter | Same as mouse; still shown after reopening the session |

Success criteria

- The session runs the picked profile; the default setting is unchanged by a per-session pick; the choice shows after reload; the Agents pane rows persist.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Daemon cannot list profiles | No picker is drawn (silent): suspected S-07 (no hint why) |
| 1 | Loading | Select shows "Loading profiles..." and is inert; with no daemon connected the picker is hidden (F-12) |
| 2 | Daemon refuses the profile (-32005, environment says off) | Create fails with the daemon message; draft kept |
| 4 | Profile list not yet loaded | Row select disabled, placeholder "Loading..." or "Profiles unavailable" with the reason in the description |
| 6 | Environment's `.imperium/config.toml` turns ratio off | Create-time refusal naming the environment |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Arrows/Enter/Esc | "Profile" combobox with value and option descriptions | muted descriptions 4.5:1 | returns to the select |
| 6 | "Open Settings" button reachable after the inert select | The note is linked by aria-describedby | note text 4.5:1 | stays near the select |

Variants

- Dark and light screenshots of each picker state are written by `apps/desktop/e2e/profiles.spec.ts` to `test-results/profile-picker/`.
- Width 560.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; the e2e J20 covers the pick-by-keyboard path.
- 2026-12-20 UX-REWORK/shell-1: with no daemon connected the picker is hidden, not "Loading profiles..." for good (F-12).
- 2026-12-22 MODE: the untouched picker follows the environment's default mode (chat in Home, code elsewhere).
- 2026-12-28 UX1/ENV: an environment can name its own mode, profile and code mode; the untouched picker starts on them (not walked).
- 2026-12-27 PV2-JOURNEYS: the step states which packages are listed and that each has a description; not walked again (no behaviour change).
