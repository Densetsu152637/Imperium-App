# SES-02: Composer: send, queue, steer, slash commands and file mentions

Persona: developer mid-task who types ahead while the agent works. Keyboard-centred.
Goal: send messages, queue and steer while a turn runs, run built-in slash commands, and mention files.
Entry state: an open session (model set), idle; then busy. Settings -> General "Send with" = Enter.
Preconditions: a model that replies slowly enough to catch a running turn (or the e2e fake daemon `live(sessionId)`).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Send a message | Type in "Message", press Enter | Message appears right-aligned (pending style until acknowledged); box clears; send button ("Send") turns busy; status badge "Working"; "Working..." line or WaitLine appears |
| 2 | Insert a newline | Shift+Enter | New line in the box, nothing sent |
| 3 | Queue while busy | While Working, type and press Enter | Button label is "Queue" (tooltip "Queue for after this turn (Enter)", or "(Ctrl+Enter)" when Settings -> General "Send with" is Ctrl+Enter); panel "Queued messages" lists it; it runs after the turn |
| 4 | Steer | In the queue row click the steer button (aria "Steer the running turn with this message"; title "Steer: interrupt the current model request and show this in the conversation") or press Ctrl+Shift+Enter in the box | The message appears in the conversation immediately as pending steering and leaves the separate queue list. Once delivered, it becomes one entry marked "Steered: joined the running turn here". Any partial assistant reply remains once in history with "Interrupted by steering"; the next request reads the steering and ordinary queue order stays intact. |
| 5 | Edit or remove queued | Queue row: "Edit queued message" / "Remove queued message" | Text becomes editable / row disappears |
| 6 | Slash commands | Type "/" | Listbox "Commands, skills and MCP prompts" with /init, /code-review, /security-review (each with its description), then skills and MCP prompts (kinds shown as Skill, MCP prompt); Up/Down move; Tab or Enter completes; Esc dismisses |
| 7 | Run one | Choose /code-review, add "main", Enter | The command runs as a built-in review turn; conversation shows it; no raw "/code-review" sent as plain text |
| 8 | Mention a file | Type "@src" | Picker lists matching files, "Keep typing to narrow the list" when truncated; Enter/Tab picks; chip appears; mentioned directory is named, not uploaded |
| 9 | Comment on a reply | Select text in an assistant reply, open **Comment**, type in the focused input, and press Enter | The button and input fit within the visible window. The comment appears above the composer with the selected excerpt and goes with the next message |
| 10 | Jump to latest | Scroll up during output | "Jump to latest" button (title "Jump to latest and follow new output") appears, also after a short drag of the scroll bar; a wheel turn that cannot move the transcript changes nothing; click returns and re-follows |

Success criteria

- Queued messages run in order after the turn; pending steering appears once in the conversation, including after reconnect, then becomes one delivered entry; a failed send keeps the draft and its chips available in their session.
- Slash/mention pickers close on Esc and never swallow a plain Enter when no option is highlighted.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Offline | Send is disabled with the tooltip "Imperium Core is not connected". The draft remains available for manual sending after reconnect |
| 1, 7 | Send fails with an empty composer | The failure toast appears and the draft returns with its attachment chips |
| 1, 7 | Send fails while a newer draft is in the composer | The failure toast and "Failed draft saved" notice appear. The newer text and chips stay. Finish or clear that draft, then activate "Restore failed draft". Focus returns to "Message" with the first failed draft and chips. Activate Send to retry |
| 1-8 | Another session is shown before sending | The unsent message and chips stay with their session and are there on return |
| 1 | Settings "Send with" = Ctrl+Enter | Enter inserts newline; Ctrl+Enter sends; placeholder follows (suspected S-03: send button tooltip still says "(Enter)") |
| 3 | Session stopped | Message waits in the queue; banner "Stopped..." |
| 3 | Session archived | Composer hidden; note "This session is archived" with Unarchive |
| 6 | No skills/prompts | Only the three built-ins listed |
| 8 | No matches | Empty list / no picker |
| 9 | Keep a selection while scrolling it out of view, or select another reply near an edge with a pending comment already listed | **Comment** stays reachable at the visible edge; its input fits and Escape cancels |
| 9 | Open **Edit layout** while typing a comment, or open another pane's sheet | The comment input disappears while Session is unavailable. On return it shows the draft in the same session and waits for you to focus it |
| 10 | "Follow new output" setting off | Output does not auto-scroll at all; button still appears |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Whole flow keyboard-only | Textarea "Message"; new messages in `aria-live=polite` conversation | placeholder 4.5:1 | stays in box after send |
| 6, 8 | Arrow keys, Tab/Enter, Esc | Box becomes `combobox` with aria-activedescendant; options announced by name and kind | selected option highlight not colour-only | stays in textarea |
| 4 | Steer button reachable by Tab | Name announced as above | icon 3:1 | stays on row |
| 9 | Tab to **Comment**, then Enter | Button and input both named "Comment" | visible focus indicator | Input takes focus on open |

Variants

- Width 560 and 1440; Message text 50%-300%; Line length 50-200ch; Message font Serif/Mono.
- Light/dark; reduced motion (no smooth scroll).

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: the Send and Queue tooltips name the key chosen in Settings -> General (S-03); step 3 and the Offline branch changed.
- 2026-12-23 BUG-730: step 10: a short scroll bar drag leaves the end; a wheel turn that cannot move the transcript, and content growing above the view, do not change following (#730).
- 2026-12-26 APP-638 covers recovery in steps 1 and 7 when the composer already holds a newer draft.
- 2026-12-26 APP-STAGE/COMMENT keeps the selection button and input within the window at step 9 and suspends them while Session is unavailable.
- 2026-12-27 WF-ENG/TRIGGER: a sent (not steered) message such as "swarm the tests" offers a
  workflow run for that turn; a doubtful one ("a swarm of bees") first shows a question card with
  Yes and No (No recommended, no answer means no run). Quoted, code and negated words do nothing.
  Not yet walked.
- 2027-01-01 STEERING-INTERRUPT: pending steering appears in the transcript while it waits and is removed from the separate queue list; delivery replaces that projection with one durable steered entry. Hosted journey still pending.
