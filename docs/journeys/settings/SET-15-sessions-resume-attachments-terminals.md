# SET-15: Sessions: archiving, checkpoints, usage-limit resume, attachments and terminals

Persona: user tuning session housekeeping; mouse and keyboard.
Goal: set auto-archive, agent state keep, checkpoints, the default usage-limit behaviour, attachment limits and image description, and terminals.
Entry state: Settings -> "Sessions and worktrees" pane open on a connected app with default values (fixture F-DEV).
Preconditions: Several idle sessions; an image attachment; a model that cannot see images. Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Sessions", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control, under the sub-headings "Sessions", "When usage runs out", "Attachments" and "Terminals". Agents may set most keys here except terminal.* and `attachments.describe_with`. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

Effects to confirm

- `sessions.auto_archive_after_days` and `sessions.auto_archive_on_pr_close`: idle sessions move to Archived (SES-07); closing a PR archives its session.
- `sessions.agent_state_keep` and `sessions.checkpoints`: how long state and checkpoints are kept; Review "Rewind" lists them (SES-09).
- `resume.mode`, `resume.at_time`, `resume.retry_every_minutes`, `resume.max_wait_hours`: the default for new sessions of the "When usage runs out" policy (SES-06 step 6).
- `attachments.describe`, `describe_with`, `describe_max_tokens`, `describe_timeout_s`, `describe_max_images`, `describe_max_chars` and `sessions.attachment_max_mib`: attach an image to a text-only model (SES-03) and read the description or the size refusal.
- `terminal.enabled` and `terminal.shell`: whether terminal panes can open and which shell they run (check in the Terminal panel, SHL-10).
- `files.write_enabled`: whether the editor can save (the editor is not built yet in the desktop; record).

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `resume.mode` | When usage runs out | select | wait_for_reset, at_time, retry_every, stop | user only |
| `resume.at_time` | Resume at | text | Local HH:MM time to resume, for at_time. | user only |
| `resume.retry_every_minutes` | Retry every (minutes) | number | Retry interval, for retry_every. | user only |
| `resume.max_wait_hours` | Longest wait (hours) | number | Longest a session waits in one turn. | user only |
| `sessions.auto_archive_after_days` | Archive idle sessions after (days) | number | Archive a session after this many days without activity; 0 never does. Working, waiting, pinned, and project-agent sessions are never archived. | user or agent |
| `sessions.auto_archive_on_pr_close` | Archive when the pull request closes | toggle | Archive a session once the pull request it watches is merged or closed. | user or agent |
| `sessions.agent_state_keep` | Keep agent state | toggle | Keep each agent's conversation, plan, and usage beside the session's files, so finished subagents can be resumed with a follow-up, also after a restart. Deleted with the session. | user or agent |
| `sessions.checkpoints` | Checkpoints | toggle | Before each turn that changes files in a git repository, record the session's files as a commit on a private ref (refs/imperium/checkpoints/<session>/<n>), so the files and the conversation can be rewound. The index, HEAD, and branches are never touched. | user only |
| `attachments.describe` | Describe images | toggle | When the session's model cannot see images, describe an attached image (or the pages of a scanned PDF) with a vision-capable model and give the model the description, marked as machine-generated, in place of the image. Off, or with no such model, the model is told the image could not be seen. | user or agent |
| `attachments.describe_with` | Describing model | text | The model that describes images: a model table id or <endpoint>:<model> spec of a row in the model table, used as given: naming a hosted row sends the image to that provider even when the session's model runs on this machine. Empty: a row tagged vision, picked by routing (on this machine when the session's model runs here; in a hosted session possibly another provider's). | user only |
| `attachments.describe_max_tokens` | Description length (tokens) | number | Most tokens one image's description may take. | user or agent |
| `attachments.describe_timeout_s` | Description timeout (seconds) | number | Seconds one description may take, a local model's loading included, before the image is noted as not described. A message's descriptions take twice this at most; a model that timed out or failed is not asked again for its other images. | user or agent |
| `attachments.describe_max_images` | Images described per message | number | Most images described for one message; the rest are noted as not described. | user or agent |
| `attachments.describe_max_chars` | Description budget (characters) | number | Most characters of image descriptions one message may carry in all. | user or agent |
| `terminal.enabled` | Terminals | toggle | Let the desktop app open terminals in a session's working folder. Off refuses new terminals. Only this file is read for it, never a project's. | user only |
| `terminal.shell` | Terminal shell | list, one per line | The shell terminals run, as the program and its arguments. Empty: your account's login shell on macOS and Linux (when /etc/shells lists it), PowerShell on Windows. A bare name is looked up on PATH, skipping relative folders and the session's own folders. Only this file is read for it, never a project's. | user only |
| `files.write_enabled` | Save files from the editor | toggle | Let the desktop app's editor save files in a session's folders. Off refuses every save and shows files read-only. | user only |
| `sessions.attachment_max_mib` | Largest attachment (MiB) | number | The largest file that can be attached to a message. Files pasted or dropped from outside the session's folders are copied into its attachments folder; uploads from the app travel over the daemon connection, which takes about 12 MiB at most. | user or agent |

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
- 2026-12-22 CLOSE-1: added the `files.write_enabled` row and effect. Not walked.
