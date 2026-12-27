# SET-07: Hardware overrides and GPU compute profiles

Persona: user with a GPU tool such as MSI Afterburner, or a machine whose memory is misreported; mouse and keyboard.
Goal: override detected VRAM/RAM, and set the GPU compute profile switching (Afterburner path, profile numbers, clock warning).
Entry state: Settings -> "Models" pane open on a connected app with default values (fixture F-DEV).
Preconditions: MSI Afterburner installed (Windows) for the GPU rows; otherwise record "not walked". Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Models", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control, under the sub-headings "Hardware" and "GPU profile". Rows live in the Models pane. See docs/plans/gpu-clock-profiles.md for the design. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

Effects to confirm

- `hardware.vram_mb` and `hardware.ram_mb`: set smaller values; the Resources panel and every fit estimate (MOD-01, MOD-04) use them.
- `gpu.enabled`, `gpu.backend` (afterburner), `gpu.afterburner_path`, `gpu.compute_profile`, `gpu.restore_profile`, `gpu.max_clock_mhz`: with it on, loading a model switches the GPU to the compute profile and restores yours afterwards; the clock warning appears above the limit.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `hardware.vram_mb` | VRAM override (MB) | number | Overrides the probed GPU memory; empty uses the probe. | user only |
| `hardware.ram_mb` | RAM override (MB) | number | Overrides the probed system memory; empty uses the probe. | user only |
| `gpu.enabled` | GPU compute profile | toggle | While a local model, training run or media job uses the GPU, select the saved compute profile; select your own again when the last stops. Imperium only selects saved profiles; it never changes clocks. If Afterburner is not running, the first job can wait up to 10 seconds for the switch. | user only |
| `gpu.backend` | GPU profile backend | select | afterburner | user only |
| `gpu.afterburner_path` | Afterburner executable | text (typed path, no picker) | MSIAfterburner.exe, started with -ProfileN. | user only |
| `gpu.compute_profile` | Compute profile (1-5) | number | The saved profile to use while the GPU computes, such as one at stock clocks. Unset keeps switching off. | user only |
| `gpu.restore_profile` | Your profile (1-5) | number | The saved profile to select when the last GPU job stops. Unset keeps switching off. | user only |
| `gpu.max_clock_mhz` | Clock warning (MHz) | number | Warn when the GPU's graphics clock is above this as a job starts. Empty never warns. | user only |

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

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 1: descriptions no longer end in the key (S-20) and rows that apply after a restart carry a "Needs restart" badge (F-03); step 2 notice is "Restart to apply" and Esc saves a typed value; step 4 button reads "Reset"; the config file row is "Config file". Rows now sit under sub-headings (S-19). Not walked.
