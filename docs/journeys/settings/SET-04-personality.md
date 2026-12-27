# SET-04: Agent personality

Persona: user choosing how the root agent talks; mouse and keyboard.
Goal: pick a personality, see replies change, and set it to none.
Entry state: Settings -> "Personality" pane open on a connected app with default values (fixture F-DEV).
Preconditions: At least one personality (the default `marcus_aurelius`) and a local file in `<config>/personalities/`. Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Personality", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control. The row is a special select (PersonalityRow), not a text field; it is disabled until the personality list loads ("Loading...") and shows "Could not list personalities: <reason>" on failure. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

Effects to confirm

- Select "Personality": options are each personality by name with "Default" and "Local" / "Local, overrides the pack's" notes, plus "None - Plain replies with no personality". Change at once (no restart): the next reply uses the new voice.
- A value that no longer exists shows as "Not found: <default> is used".
- An agent may change this key (it is agent-settable): a model asked to "change your personality" asks first per the rules.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `policy.personality` | Personality | select (special row: personalities from the daemon, plus None) | The voice the main agent uses with you: a personality from your personalities folder (which wins) or from a workflow pack. None turns it off; one that is not found falls back to the default. Applies to new sessions; subagents never get one. | user or agent |
| `voice.speak.personality_voice` | Personality voice | special row under Personality: override picker, Preview, "Personality voice off" | auto (the personality's profile), off, or a voice id. The row says "Its own voice profile", "No voice profile", the chosen voice or "Off". Preview speaks the fixed sample with the selected personality's profile; While it reads, the button says "Stop preview" (named "Stop preview of the personality voice"); Esc stops it and leaves Settings open. | user only |
| `policy.voice_strength` | Voice strength | select | on, off. on applies the workflow pack's voice-strength rules to the selected personality; off leaves its text alone. Nothing is added when no pack has the rules or the personality is none. Applies to new sessions; subagents never get it. | user only |

Success criteria

- Every row above was changed, observed, reset and re-checked after restart; the daemon file (shown under Settings -> Data and changes "Config file") contains exactly the changed keys while set and none after reset.

Edge and error branches
| Step | Condition (SRP) | Expected result and recovery |
| 2 | Invalid value (text in a number row, out-of-range, bad path or secret name) | The number row ignores non-numbers and reverts; the daemon refuses other invalid values and a danger notice shows its message; the row keeps the typed text until reload (suspected S-02: it should revert) |
| 2 | Empty text/number | Sends null: default returns |
| 2 | Environment variable or project file sets the key | Badge "set by an environment variable" / "set by the project" / "set in the model configuration"; after editing a notice "<key> is set by an environment variable, a project file, or the model configuration, which wins." |
| 2 | Daemon not connected | Pane shows "Connect to imperium-core to change these settings." and rows are disabled |
| 2 | Agent-settable key changed by an agent | Appears in Settings -> Data and changes when logged (POL-04); the row updates on reload |
| 5 | Browser preview | User-only keys fail with an error from the app bridge (S-01) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-4 | Tab through rows; Space toggles; select opens with Enter; text commits on Enter/blur; list fields commit on blur | Each control has the row label as its accessible name; switches announce on/off; enum selects announce value | muted descriptions 4.5:1; "set by..." badges 4.5:1 | stays on the edited control; the "reset" link is reachable next in order |

Variants

- Viewports 1440x900, 1024x700, 560x800 (rows stack, controls full width); light, dark, reduced transparency, forced colours; Interface scale 200%.

What changed

- 2026-12-27 VOICE/A11Y.s: a voice preview is announced as "Reading aloud"; with no personality the row says why Preview is disabled; not yet walked.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 1: descriptions no longer end in the key (S-20) and rows that apply after a restart carry a "Needs restart" badge (F-03); step 2 notice is "Restart to apply" and Esc saves a typed value; step 4 button reads "Reset"; the config file row is "Config file". Not walked.
- 2026-12-20 UX-REWORK/settings-1 (copy): the quoted setting descriptions follow the plain-language rewrite in the registry (no raw keys, environment variables or method names; F-02).
- 2026-12-22 TRAIN-SYNC: added the Voice strength row (`policy.voice_strength`) to the settings table. Not walked.
- 2026-12-27 VOICE/P-SHIPPED.s: added the personality voice row (profile state, preview, override, off). Checked by desktop journey J22 (preview, Esc, next reply read aloud). Not walked.
- 2026-12-28 APP-ALL/tests-fix-r4: while reading, the preview button's accessible name follows its visible "Stop preview" text. Checked by voice-a11y; not walked.
