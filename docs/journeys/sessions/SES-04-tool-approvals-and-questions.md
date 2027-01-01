# SES-04: Tool approvals, permission prompts and questions from the agent

Persona: developer supervising an agent that edits files and runs commands. Mouse and keyboard; second pass keyboard-only.
Goal: answer every permission request deliberately (allow once, always, for the session, switch to auto mode, deny with or without a comment) and answer the agent's questions.
Entry state: session in an environment with a git folder; permission mode "Ask by rules" (default); no allow rules; an agent task that writes a file, runs `cargo test`, and calls `ask_user`.
Preconditions: model able to call tools (or the e2e fake daemon `live(sessionId)` scripting a permission request). Notifications on (SHL-02) for the notification branch.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | See a request arrive | Send "Create notes.txt then run cargo test" | Status badge "Needs attention"; in the conversation an approval card, group "Permission request": "Allow **<summary>**?" with buttons Allow, Deny, "Deny with a comment…" and "Always…" (those the request offers); the Approvals panel lists the same request as a card with kind badge, summary, command in a code block, buttons Allow / Deny and "Ways to always allow" |
| 2 | Allow once | Click Allow | Row shows "Allowed"; the tool runs; the Approvals panel card becomes "Allowed once" |
| 3 | Deny | On the next request click Deny | Card "Denied". A main-agent request: the turn stops, with a notice "You declined a call, so the turn stopped..."; the session waits for a message. A subagent's request: the subagent is told and goes on |
| 3a | Deny and say why | On another request click "Deny with a comment…", type "Use pnpm", press Enter (or "Deny and send") | Card "Denied with a comment"; the agent reads the comment and goes on in the same turn |
| 4 | For the session, or auto mode | On a file edit open "Always…" | Choices, each with its effect in a sentence under it: "Always allow <patterns>", "Allow for this session" (every file edit in the working folder), "Allow and switch to auto mode". A command, a web fetch, an MCP tool, a pull request, a media tool or a browser tool offers no "Allow for this session". Choose it; the next edit in the folder does not ask |
| 5 | Add persistent rules | On a request for `cargo test && npm run build` choose "Always allow cargo test, npm run" | Card "Always allowed"; both rules (at most five, one per command that needed approval) appear in the environment's Permissions section (ENV-04) and are used at the next call. An interpreter, shell, wrapper or runner (`python`, `bash`, `timeout`, `npx`) gets no rule |
| 5a | A one-time request | Ask for something the safety floor covers (`rm -rf dist`), or that an ask rule names | The card offers Allow and Deny only |
| 5b | A website | On a browser tool call for a site with no saved answer | The card offers Allow (this call's tab, while it stays on the site), Deny (nothing saved) and, under "Always…", "Always allow <site>" and "Never allow <site>"; no rule or session allowance. Phone or program answers count once only |
| 6 | Answer questions | When the agent asks, group "Questions from the agent" appears with options per question, a recommended answer pre-selected and a free-text field; click "Send answers" | Group shows "Answered"; the agent continues with the answers |
| 6a | Review a plan (`plan.approval = "review"`) | Ask for a file change; the agent submits a plan | Status "Needs attention"; the conversation shows the plan with a comment field and Approve plan, Edit plan, Refuse. Nothing is written before Approve plan; an edited plan replaces the agent's; after Refuse nothing is written. Stop closes the review. `imperium chat` asks the same: y, n, `edit <plan>`, or a comment |
| 7 | Approve from notification | With the window in the background | A system notification "needs approval" (if enabled); activating it focuses the window on the request; title gets a dot prefix if "Mark the window title" is on |
| 8 | Capped session | Open a session started from untrusted review comments | The footer shows a warn badge "capped (review wake)"; its tooltip: "Every call that is not a read asks, whatever the mode or the rules say, and an approval covers one call only..."; the card offers Allow and Deny only |
| 9 | Nothing pending | Open the Approvals panel when idle | Empty state "Nothing to approve - Requests that need your yes or no appear here." |
| 10 | A request is taken back | With code mode on, leave a program's request unanswered past its approval wait (`harness.script_approval_wait_secs`) | The transcript card loses its buttons and reads "Withdrawn: <reason>". For unattended work, the Approvals panel card does the same and offers "Dismiss" and stays until dismissed; the title count, the titlebar attention mark and the palette count drop, the first-run tour is no longer held, and "Go to approvals" in the command palette says there is nothing to approve when no other request waits |
| 11 | A profile with tools of its own | In a session on a Ratio profile that declares tools, leave a request waiting | Above the buttons the card (transcript and Approvals panel) names each declared tool and what it can do, with the permission mode; one that lets a model pick reads "can run any tool the session allows". While the profile is being checked, or if it cannot be, the card says what its tools can do is not known; a subagent's request always says so, whatever the session runs; the line goes once answered |

Success criteria

- Each request is answered exactly once; later identical requests follow the rule chosen; no request stays unanswered after the turn completes.
- After reload each answered request still names its decision: "Denied" (from the denied tool result in the history) and "Allowed" (its tool started); "Allowed for this session" reads "Allowed" after a reload, because the history does not record which allow it was. The rule from step 5 is still in Permissions.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Two requests at once (subagents) | Each is listed separately, with the agent's name badge for non-root agents; answering one leaves the other pending |
| 2 | Daemon drops before the answer | After it is back the card is closed ("Withdrawn: the daemon stopped during this turn"; questions read "Closed: ..."); an answer sent from another window that still shows it is refused with the reason; a new request gets a card of its own |
| 2 | Answer from another client (phone, CLI) first | This client's card becomes answered without a second prompt |
| 4 | Session is read-only or capped | "Always…" and "Deny with a comment…" absent |
| 4, 5 | Imperium Core refuses to save the rule or switch the mode | Failure toast; the request keeps its buttons |
| any | Imperium Core older than the app | The card offers what that version takes: one suggested rule and the session allowance, no comment |
| 5 | Session is in "Unsorted" after a move (SES-07 step 11) | "Always allow <pattern>" absent: there is no project to keep the rule in. Allow it once, or add a global rule in Settings -> Permissions |
| 6 | Free text empty and no recommended answer | "Send answers" still sends the empty answer (check) or is blocked with a hint |
| 6 | Turn stopped meanwhile | Questions remain, answers queue |
| 7 | OS do-not-disturb or "Only when Imperium is in the background" on and window focused | No system notification, in-app indication only |
| 10 | The request was answered as it was taken back | The call stays denied; a notice says so when the answer came too late |
| any | Mode "Full access" | No prompts except deny/safety-floor items |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Tab to Allow/Deny; Enter answers | Group "Permission request" then the summary; new request announced via the live conversation | Deny (danger ghost) 4.5:1 | After answering focus returns to the composer or next request (verify) |
| 3a | Enter opens the line, which takes focus; Enter sends, Esc closes it | "Deny with a comment" form; the field is named "What should the agent do instead?" | label text 4.5:1 | Esc returns focus to "Deny with a comment…" |
| 4 | Enter opens the choices, Tab moves through them | "Always…", expanded or collapsed; list "Ways to always allow" with each effect as text | item text 4.5:1 | stays on "Always…" |
| 6 | Options are buttons (pressed state by colour: check it is also exposed as aria-pressed or similar) | "Questions from the agent" group | selected option distinct beyond colour | first question focused |

Variants

- Widths 560/1440; light/dark; forced colours (Allow vs Deny distinguishable by label and icon).
- Reduced motion: no flashing attention state.

What changed

- 2027-01-01 PANELS-RESIZE: step 10 and the first-use tour find Approvals through the command palette after its panel shortcut was removed. Walk not yet done.
- 2026-12-27 BR/5a-1: step 5b, the site question for browser tools. Not yet walked.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: an answered request names its decision: "Allowed", "Allowed for this session", "Denied", or "Withdrawn: <reason>" when the agent took it back; "Answered" only when the decision is not known (S-17). Steps 2 and 3 changed. In a browser preview the answer goes on the page's own connection (S-01).
- 2026-12-20 UX-REWORK/shell-1/fix-r1: success criterion after reload: decisions come back from the history (deny from the denied tool result, allow from the tool start); once-or-session is not recorded, so it reads "Allowed" (S-17).
- 2026-12-22 PP/4: the prompt is the shared approval card with the answers Imperium Core offers: saved rules per command, the session allowance for edits only, the switch to auto mode, a denial with a comment; a bare Deny stops the main agent's turn; one-time requests offer Allow and Deny only. Steps 1, 3, 4, 5 and 8 changed, 3a and 5a added; not yet walked.
- 2026-12-22 PP/4/fix-r1: step 4: a web fetch and a media tool offer no session allowance either, and a web fetch no "Always allow"; not yet walked.
- 2026-12-22 65/3b: step 10 added (withdrawn requests); not yet walked.
- UX-PROJECTS-MOVE/fix-r1: a session moved to "Unsorted" is not offered "Always allow <pattern>"; edge branch added at step 5.
- 2026-12-22 #709: the branch "Daemon drops before the answer" says what the cards show. Not walked.
- 2026-12-22 HL-AI/S1: step 11 added (what a profile's own tools can do, on the card; not known for a subagent's); not yet walked.

## Harness approval (ratio.authored)

A request to run a harness with the agent's own tools shows its first line after "Allow" and everything else (authority, folders, budget and the whole source) in a code well that scrolls by itself, so Allow and Deny stay on screen; the well takes keyboard focus for scrolling. It is plain text: no markdown, no links, and control or hidden characters show as \u{..}. The CLI prints the same text and asks for the answer below it. The transcript then has a collapsed "Harness <name> v<n> written by the model" entry and a notice for the approval or refusal, and the top of the conversation lists the authored harnesses.

## Labelled conversation

After a turn read secret data the session shows a warning banner above the transcript naming three ways on: a local model, "Declassify…" (installed desktop app only; a native dialog, Cancel or closing it keeps the labels) and "Fork before the first labelled message". After declassifying, the banner goes and stays gone after a restart.

## Harness source and tape replay

A session that runs a Ratio harness has a "Harness source and replay" button. Its dialog lists the package's files as plain text; "Recorded turn" plus "Replay" shows whether the turn went as recorded, where it diverged, the redacted count, and the events one at a time with Previous and Next. An older daemon or a turn with no tape shows a line of text in the dialog, never an error dialog. There is no live position in the source.

- 2026-12-27 INBOX/WAITING: the Approvals panel is now "Waiting on you" and holds every session's open permission requests, questions and plan reviews, besides unattended approvals. Each card can be answered there, names its session and opens it; the title counts what is answerable. A question queued for an agent can only be declined there. Not walked.
