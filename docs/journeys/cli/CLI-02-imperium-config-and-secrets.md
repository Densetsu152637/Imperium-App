# CLI-02: `imperium config` and `imperium secret` (light pass)

Persona: user who edits settings from a terminal or scripts them.
Goal: read where a setting comes from, set and unset it, review and undo what agents changed, and store secrets that settings refer to.
Entry state: connected daemon (or none: `config set` writes the file directly).
Preconditions: a scratch `IMPERIUM_HOME`; no real secrets (use dummy values).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Explain | `imperium config explain daemon.port` | The effective value and the layer that set it (default, user file, app settings `<path>`, environment, project) |
| 2 | Project layers | `imperium config explain permissions.mode --project <dir>` | Includes the project's narrow-only layers |
| 3 | Set | `imperium config set policy.personality luxion` | Written to the user config with comments kept; with a daemon running the change goes through it so settings that apply at once take effect; prints whether a restart is needed |
| 4 | List value | `imperium config set web.search_fallback brave tavily` | Several values make a list setting |
| 5 | Invalid | `imperium config set daemon.port banana` | Refused with the reason; the file is unchanged |
| 6 | Unset | `imperium config unset policy.personality` | The key is removed; the default applies |
| 7 | Environment override | `IMPERIUM_DAEMON__PORT=9999 imperium config explain daemon.port` | Shows source environment; set value in the file still shown as overridden |
| 8 | Agent changes | `imperium config changes`, `imperium config undo <id>` | Same list as Settings -> Data and changes (POL-04) |
| 9 | Secrets | `imperium secret set openrouter` (value from stdin or a no-echo prompt), `imperium secret delete openrouter` | Stored in the keychain (or the encrypted file on Linux without Secret Service); never printed; name rules: 1-64 of lowercase letters, digits, `.`, `_`, `-` |
| 10 | Cross-check | Open Settings and find the same keys | Values and "Reset"/source badges match the CLI; Settings no longer prints the key, so match by label or search by key |

Success criteria

- CLI and Settings window show identical values for every key set from the CLI; invalid input never changes the file; secrets are never echoed.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 3 | User-only key set by an agent's terminal | The daemon refuses (-32013 USER_ONLY_SETTING) and `IMPERIUM_*` variables for user-only keys are ignored with a warning in a daemon started by an agent |
| 3 | Key not in the registry (file-only) | `config set` refuses; edit the file (CLI-03) |
| 9 | Bad secret name | Rejected with the rule |
| 9 | Keychain locked | Clear error; no partial write |
| 1 | Unknown key | Says so, suggests nothing or similar keys (record) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| all | Terminal use; output is plain text; no colour-only meaning; the secret prompt has no echo | n/a | n/a | n/a |

Variants

- 80 and 40 columns; `NO_COLOR=1`; Windows PowerShell and a POSIX shell.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked. Light coverage by design.
- 2026-12-20 UX-REWORK/settings-1: step 10: the Settings rows no longer show the key (S-20).
