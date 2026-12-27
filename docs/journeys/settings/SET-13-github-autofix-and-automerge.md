# SET-13: GitHub: auto-fix, auto-merge and gh login

Persona: developer letting an agent fix failing CI on a pull request; mouse and keyboard.
Goal: enable auto-fix with its limits, set push and comment policy, allow auto-merge with a preferred method, and control which environments keep the user's gh login.
Entry state: Settings -> "Web and GitHub" pane open on a connected app with default values (fixture F-DEV).
Preconditions: A scratch GitHub repository with a failing check; never enable auto-merge on a real repository in a walk. GitHub access through `gh` or a token. Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "GitHub", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control, under the sub-headings "Auto-fix", "Auto-merge" and "GitHub". `github.token_source`, `github.watch` and `secrets.*` are file/CLI-only (CLI-03). Server mode refuses turning auto-merge on. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

Effects to confirm

- `github.autofix.enabled` plus `poll_s`, `responders`, `model`, `max_attempts_per_pr`: the PR card (SES-09) shows auto-fix state and a session starts on a failing check.
- `github.autofix.push` ask/auto and `comment` ask/auto with `comment_replies_per_hour`, `budget_usd_per_day`: pushes and replies wait for approval ("ask") or happen alone, within the limits.
- `github.automerge.allowed` and `default_method` (squash, merge, rebase): the PR card toggle and the "Merge method" select follow.
- `github.session_gh`: environments that keep gh's login in sessions (others run `gh` signed out).

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `github.autofix.enabled` | GitHub auto-fix | toggle | Fix your pull requests whose checks fail. | user only |
| `github.autofix.push` | Auto-fix pushes | select | ask, auto | user only |
| `github.autofix.max_attempts_per_pr` | Auto-fix attempts | number | Failing commits per pull request before auto-fix stops. | user only |
| `github.automerge.allowed` | Allow auto-merge | toggle | Whether the desktop app may ask GitHub to auto-merge a pull request when you turn the switch on. Off refuses every request. It never turns auto-merge on by itself, and only this file (not a project's) is read for it. | user only |
| `github.automerge.default_method` | Preferred merge method | select | squash, merge, rebase | user or agent |
| `github.session_gh` | Environments that keep gh's login | list, one per line | Ids of environments whose sessions keep the GitHub CLI's login: their commands keep GH_TOKEN, GITHUB_TOKEN and GH_CONFIG_DIR and the OS sandbox does not hide gh's config folder. Off for every other environment. | user only |
| `github.autofix.poll_s` | Auto-fix polling (seconds) | number | How often pull requests are checked. | user only |
| `github.autofix.responders` | Auto-fix responders | list, one per line | Which kinds of wake exist at all: fix_ci, address_review and resolve_conflicts. A pull request's own auto-fix switch then turns them on for that pull request; a wake needs both. | user only |
| `github.autofix.model` | Auto-fix model | text | Model for fix sessions; empty uses the default model. | user only |
| `github.autofix.comment` | Auto-fix replies | select | ask, auto | user only |
| `github.autofix.comment_replies_per_hour` | Auto-fix replies per hour | number | Replies to review threads per pull request per hour; more are held and not posted. | user only |
| `github.autofix.budget_usd_per_day` | Auto-fix daily budget (USD) | number (decimal) | What auto-fix wakes may spend per day on models with prices; once spent, wakes stop until the next day. 0 is no limit. | user only |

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
