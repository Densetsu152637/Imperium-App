# POL-02: Permission defaults, auto mode and the other Permissions settings

Persona: user setting the default posture for all sessions and trying auto mode.
Goal: set the default permission mode, auto-mode classifier and its fallbacks, redirect/read-only/accept-edits behaviours and subagent push policy, and see each in a session.
Entry state: defaults; a usable model for the auto-mode classifier.
Preconditions: F-DEV; desktop dev build (all these keys are user-only).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> Permissions and budgets, scroll below the rules editor | Rows from the table below (the daemon pane `permissions`) |
| 2 | Default mode | Select "Permission mode" (options, each with its description: Plan only, Ask every time, Ask by rules (marked Default), Auto, Accept edits, Full access: the same names, order and descriptions as the session footer, SES-05) | A new session's footer "Permission mode" starts on the same label. Existing sessions keep theirs |
| 3 | Auto mode | Choose "Auto"; set "Auto-mode classifier" (a model spec), "Auto-mode timeout (seconds)", "Auto-mode fallbacks before resting", "Auto-mode rest (seconds)" | New session on Auto: routine in-scope calls run; unsure ones ask. After the fallback count the mode rests (asks) for the rest time, with a notice in the session |
| 3b | Auto mode, version 2 | Set "Auto-mode version" to v2 | New session on Auto: a notice says "Auto mode version 2 is on". Edits in the folders run; a call the classifier blocks shows "Auto mode blocked ..." with the rule and the reason, no card appears, and the agent goes on. After three blocks in a row "Auto mode is paused" and the next call shows a card; Allow there brings "Auto mode carries on" |
| 3c | Recently blocked | After a version 2 block, type `/blocked` in `imperium chat`, then `/blocked approve 1` and ask the agent to run that call again | The call is listed with its reason (secrets redacted); after the approval exactly that call runs once, and a changed call is judged as before |
| 4 | Read-only commands | Toggle "Read-only commands without asking" | With it off even `ls`/`git status` ask |
| 5 | Redirect targets | Toggle "Allow rules may cover redirects" | With it on, an allowed command that redirects into a file is checked against file rules |
| 6 | Accept-edits commands | Toggle "Accept edits runs file commands" (off by default), then in a new Accept edits session let the agent run `mkdir out` | With it off the command asks. With it on, a plain file command inside the working folders runs without asking; one outside them still asks (on Windows all of them ask) |
| 7 | Subagent pushes | Select "Subagent pushes" (Deny, Ask) | A subagent's git push is denied or asked |
| 8 | Restart notice | After a change to a row marked "Needs restart" | Warn notice "Restart to apply" with "Restart now" in the desktop app (where it runs imperium-core); elsewhere the notice says to restart it from the desktop app or where it runs. The rows above apply at once (no badge) |

Success criteria

- Setting values persist after restart (source badge empty, "Reset" button present); new sessions behave per the chosen defaults; the effective mode appears in the session footer.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 3 | Classifier model missing/off | Session refuses Auto with a message or falls back to asking (record) |
| 3 | The classifier's refusals were removed (abliterated, uncensored and the like) | A notice names it and why, and the model that decides instead; with no other model every call asks. Nothing in Settings changes this alone |
| 3 | That model is named in "Auto-mode classifier without refusals" | The first call that needs a decision shows a permission card starting "Warning: your settings let <model> decide auto-mode permissions", with Allow and Deny only. Allow: it decides for the rest of the session and a "Safety override" notice records it. Deny: the next eligible model decides. An unattended session is not asked and never uses it |
| 3b | The classifier gives no verdict, or the call is one auto mode never allows (a push, a path outside the folders) | A card asks, with the reason. In an unattended session the call is refused and a notice says why |
| 3b | A saved broad allow rule (such as every python command) | It does not apply while the session is on Auto; its calls are judged. On any other mode it applies again |
| 3 | Classifier times out | Falls back to asking; counts toward "fallbacks before resting" |
| 2 | Environment narrows the mode | The stricter one wins; the daemon explains with the "overridden" notice |
| 2 | Env var `IMPERIUM_PERMISSIONS__MODE` set | Badge "set by an environment variable"; edit shows the notice "...which wins." |
| any | Browser preview | Save fails: S-01 |

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `permissions.mode` | Permission mode | select | Plan only, Ask every time, Ask by rules (default), Auto, Accept edits, Full access (stored as plan, ask, default, auto, accept_edits, full) | user only |
| `permissions.subagent_push` | Subagent pushes | select | deny, ask | user only |
| `permissions.read_only_commands` | Read-only commands without asking | toggle | Off by default. On, commands that only read or print (ls, cat, head, tail, grep, find, wc, diff, stat, du, cd, pwd, echo, which, read-only git, and dir, type, findstr and where on Windows) run without a rule in every mode but ask. Every path they name is still checked: a secret file (.env, keys) or a credential folder (~/.ssh, ~/.aws, ...) asks, and a Read deny rule refuses. Interpreters (python -c, node -e) are never covered. Only you can turn it on. Applies to sessions started afterwards. | user only |
| `permissions.check_redirect_targets` | Allow rules may cover redirects | toggle | Off by default: any redirect to or from a file keeps an allow rule from matching the command. On, the command may match an allow rule once every redirect target is plainly named, lies in the working directory, is not a protected or secret file and no ask rule names it. Only you can turn it on. Applies to sessions started afterwards. | user only |
| `permissions.accept_edits_commands` | Accept edits runs file commands | toggle | Lets the Accept edits mode also run mkdir, touch, mv, cp, rm, rmdir and sed -i substitutions without asking: one plain command (no quoting, glob, redirect, chain or recursion) on paths inside the working folders. Local folders only; on Windows these still ask. Off by default; only you can turn it on. | user only |
| `permissions.auto.classifier` | Auto-mode version | select | v1 (default): a call runs or asks you. v2: a call runs or is refused without asking, and the agent is told why | user only |
| `permissions.auto.classify_all_shell` | Auto-mode judges every command | toggle | Off by default; v2 only. On, no allow rule lets a command run without the classifier on Auto | user only |
| `permissions.auto.model` | Auto-mode classifier | text | The model that classifies calls in the auto permission mode: a model table id or <endpoint>:<model> spec of a row in the model table. Empty: routing picks the cheapest basic-tier model, on this machine when the session's model runs here. A hosted row is refused for a local session (the call would leave the machine) and the call asks you instead. | user only |
| `permissions.auto.flagged_model` | Auto-mode classifier without refusals | text | Risky. A model whose name or details say its refusals were removed (abliterated, uncensored and the like) never decides auto-mode permissions, because it may allow harmful calls. Name one here, by its model table id or <endpoint>:<model>, to be asked in each session whether it may; nothing changes until you say yes there. Only you can set it. Empty: such a model is always passed over for the next one that can decide. Applies to sessions started afterwards. | user only |
| `permissions.auto.timeout_s` | Auto-mode timeout (seconds) | number | Seconds one classification may take, a local model's loading included; a late answer asks you. | user only |
| `permissions.auto.max_fallbacks` | Auto-mode fallbacks before resting | number | Consecutive classifications that ended in an ask or an error after which the classifier rests and every call asks you; 0 never rests. | user only |
| `permissions.auto.cooldown_s` | Auto-mode rest (seconds) | number | Seconds the classifier rests after the fallbacks in a row above. | user only |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2-7 | Rows follow the Settings row protocol (README SRP) | Each control named by its row label | as SRP | as SRP |

Variants

- As SRP (README): 560px, light/dark, 200% scale.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 2: the mode select uses the footer's names, order and descriptions (S-18); step 6: the no-op "accept_edits runs file commands" row is gone (F-02); step 8: the restart notice is "Restart to apply" and only rows marked "Needs restart" raise it (F-03).
- 2026-12-20 UX-REWORK/settings-1 (copy): the quoted setting descriptions follow the plain-language rewrite in the registry (no raw keys, environment variables or method names; F-02).
- 2026-12-22 AUTO-NOABLIT: step 3: a classifier whose refusals were removed is passed over; the new setting and the session's warning are the only way to use one. Not yet walked.
- 2026-12-27 classifier version 2: step 3b and its edge cases, and the rows "Auto-mode version" and "Auto-mode judges every command". Not yet walked.

## Modes that never ask or are turned off

- A session in `dont_ask` raises no permission question: what would ask is refused and the agent is told why.
- With `permissions.disable_bypass_mode` or `disable_auto_mode` on, choosing that mode is refused with the setting named.
- Type `/add-dir <folder>` in a session, or use Add folder in its footer: the file tools reach that folder from the next call, in that session only. A folder that does not exist, or a whole disk, is refused with the reason.
- 2026-12-27 PP/8b: the auto-mode settings are on Settings, Permissions, Auto mode tab. There: choose a session under Recently blocked, read each refused call and its reason, press Approve once (the button then reads "Approved for one retry" and is disabled; "No longer waiting" if the daemon no longer holds it). Refresh reloads. Not yet walked.
- 2026-12-27 PP/9: with no permission mode set, a confined, attended session on a measured model starts in Auto and says so once; it moves to Default with a notice if the model or the sandbox no longer qualifies. Inert while the list of measured models is empty. Not yet walked.
