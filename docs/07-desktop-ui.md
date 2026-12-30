# 07 — Desktop interface

This document describes the desktop interface as built. The rules a new or changed view must
follow (surface tiers, tokens, states, accessibility, copy), with the checklist for briefs and
reviews, are in [22, UI design principles](22-ui-design-principles.md).

## Implemented in phase 2

- The Tauri 2 shell (`apps/desktop`) reads the daemon's endpoint file through a native command
  and the React interface connects over the WebSocket with the subprotocol token. In a plain
  browser (development preview) it asks for the URL and token instead.
- The default view below, built from columns of spanning or stacked panels with draggable
  dividers; sizes are remembered, and stacked panels fold to their header
  ([folding](#columns-spanning-and-stacking)). The [panel editor](#panel-editor-implemented)
  moves panels between columns and adds or removes columns.
- Session panel: the title and status at the top, conversation with assistant replies rendered
  as Markdown (GitHub-flavoured, raw HTML disabled; an option shows the raw text), inline
  permission prompts (allow, always, deny, deny with a comment; see
  [permissions](#permissions-implemented)), a floating composer, and under it a
  footer with the model selector and the context meter
  ([session footer](#environments-and-sessions-implemented)).
- Telemetry panel: a live table of the models in use right now across every session and
  subagent, one row per model, updated in place as calls finish (not a history). It is a
  GitHub-flavoured Markdown table drawn with the shared compact table: the figures stay on one
  line and align right, and the model column takes the rest of the width and ends in an
  ellipsis (its full name is on hover; a keyboard user cannot reach that hover, a known limit).
  Under 22 rem the `in` and `out` columns give way to a muted second line under the model:

  | Model | tok/s | in | out | cost |
  |---|---|---|---|---|
  | Qwen 3 (4B) | 120.0 | 1.00M | 1.60k | — |
  | Claude (Sonnet) | 60.0 | 54.00k | 2.00k | $1.60 |

  A model is active while an agent using it works: a session's root agent during a turn
  (`turn_started` to `turn_completed` / `turn_failed`, unless the session is stopped) or a
  subagent whose task is running. `in` and `out` add up the prompt and completion tokens of
  that work only (the root's calls since its turn started, each running task's calls since it
  was spawned or resumed), across agents sharing the model. `tok/s` is the latest call's
  generation speed (`tokens_per_sec`), one decimal. Counts under a thousand are plain, larger
  ones two decimals with `k` or `M`. `cost` is dollars with two decimals from the calls'
  `cost_usd`, and an em dash for local models (a local runtime's spec or a table row marked
  local) or when no cost was reported. The model shows its model-table id, else the spec
  without its endpoint (`modelLabel` in `models/telemetry.ts`, the one place to switch to aliases).
  A row the window saw go idle stays for a minute with its last values, then drops off.
  Session totals and per-turn usage stay in the session panel.
- Display settings: UI scale, prose and code text scale, density, and line length. They are
  stored per viewer in local storage for now and move into the daemon's configuration with
  the settings UI.
- Light and dark themes follow the system: glass panes over the app's own backdrop, in a
  background colour chosen once for both themes (Blue by default), quiet hairline borders and
  one accent (white by default), with the chrome finish kept to the wordmark.
  Side columns are plain panels; the conversation is a centred column with the user's turns
  as pills on the right.

- Detachable panels: every panel, built-in or from a mod, has *Open in its own window* in its
  header's ⋯ menu, which moves it to a window of its own. A detached window shows only that
  panel under a slim header with the panel's primary action, its ⋯ menu when it has secondary
  actions, and two icon buttons: Pin (always on top) and Dock. Many can be open at once; each keeps
  its position, size, and pin in the saved layout, and all reopen at the next start (moved onto
  a visible monitor if theirs is gone). Closing one with the OS button docks it; quitting from
  the main window leaves them detached. Only the main window writes the layout, so detached
  windows report pinning, moving, and docking to it; documents are synced between windows, and a
  detached window follows the main window's selected project and session. In a plain browser
  the window is a popup and cannot be pinned.

### Agents panel (implemented)

The Agents panel is a compact list of the selected session's subagents, one line each: a status
dot (`running` pulses, `paused`, `finished`, `failed`), the subagent's title, and how long its
current run has taken (counting up while it runs, from the `at_ms` times on its task events;
older journals show none). Hovering a line shows its task id, model, and cost. Titles are the
3-to-6-word names the root agent gives `spawn_agent` (or ones derived from the brief,
[03](03-agent-engine.md#subagent-titles)); task ids such as `t1` are secondary everywhere: the
transcript's delegation line (*→ Audit the auth flow · t1 · model*), permission requests from a
subagent, the context breakdown's agent list, and "Continued <title> on …" notices all name the
title. With no subagents the panel shows the shared empty state. While the session is stopped,
running subagents show as `paused`. A paused subagent's ⋯ menu also has **Resume** and **Cancel**
(`session.agent_cancel`); archived sessions offer neither.

A subagent kept as a [knowledge agent](21-knowledge-agents.md) shows a **Knowledge** badge after its
title (its topic and status on hover), and its ⋯ menu has **Retire knowledge agent**; a finished one
that is not kept has **Keep as knowledge…**, which opens its view. In the view
(`panels/KnowledgeSection.tsx`) a finished subagent offers **Keep as knowledge**, which asks what it
knows about and then keeps it (the daemon refuses writers, single-call and chunk agents and
conversations that leave no room for answers, and the reason is shown). A kept agent's view lists
its card (topic, model, what it read with the changed files marked, the share of its files that
changed, its context, what one question costs, how much of the last one was cached, and any web
pages or tool results in its context), its questions newest first with who asked, how each ended,
what it cost and the answer (marked when degraded or possibly holding outside material; while it is
written, the text so far, labelled unverified), an
**Ask** box that asks it as you (`session.agent_ask`; the question and answer appear in the list),
and **Retire**. The cards and questions come from the session's events (`packages/client/src/sessions/knowledge.ts`).

Choosing a line (or the subagent's title in the transcript) opens its log in the main session
panel in place of the root's transcript; choosing it again, the breadcrumb's **←
<session title>**, or Escape outside a text field goes back (`panels/AgentView.tsx`). The log is
the subagent's transcript drawn exactly as the root's (its brief and follow-ups as messages,
steering, replies, tool calls and their [folded groups](#tool-calls-implemented)), its plan,
permission requests it waits on, the [waiting status line](#waiting-status-line-implemented)
before its first output, and its failure or pause. The footer shows its task id, model, run
time, and cost.

The view's composer messages the subagent directly, as the root composer does the root:

- While it runs, Enter queues the message for its next turn (`session.send` with its
  `agent_id`); its queue shows above the composer with **Edit**, **Steer**, and **Remove**
  (`session.queue` with its `agent_id`), and **Steer** (or Ctrl+Shift+Enter) joins its running
  turn at its next safe point. Steering a subagent pauses nothing; it reads the message as
  steering, as the root does ([03](03-agent-engine.md#queueing-and-steering)).
- A finished or failed subagent takes the message as a follow-up (`session.agent_resume`): it
  continues with its earlier conversation, its line goes back to `running`, and its cost adds
  up across runs. A subagent a daemon restart cut off is shown as failed and is continued the
  same way. Files attached to a follow-up are named in its text, since follow-ups carry none.
- A paused subagent (stopped for a steering message to the root) shows **Resume** (continues
  from its saved conversation) in the view's header, with **Cancel** in the ⋯ menu beside it; a
  message re-briefs it.
- A message sent just as the subagent finished is sent again as a follow-up.

### Session column (implemented)

The session panel, a subagent's log and the new-session view share one column (`styles/session.css`).
Everything under the header sits in it: the transcript, the plan, banners, the queue, the footer
drawer, the composer and the footer share one reading width and one side gutter
(`--session-gutter`: 16 px, 12 px when the panel is narrower than 36 rem) and are separated by
`--sp-2`, so no component touches the prompt box's side padding and the footer's controls sit
under the well's own padding. The width is the *Max prose width* setting times the prose scale,
resolved once on `.session` (`--col-max`, a registered length) so a rule's own font size never changes it.

- **Transcript:** the user's turn is a soft `--surface-active` bubble at `--radius` on the right of
  the column; the assistant's turn is unboxed prose at `--fs-base` and `--lh-prose` (times the
  prose scale); headings, lists, block quotes, tables and code use the type scale. Tables and code
  blocks scroll inside themselves, so a narrow column never scrolls sideways. Failures and
  notes in the transcript are `Notice`s (*Turn failed* with the daemon's reason); the error paragraph
  elsewhere keeps `.error`.
- **Tool calls:** one quiet row each, 24 px tall: a chevron, the state, the tool's name in the code
  face, the summary (which ellipsizes), and the run time. Opened, the arguments and result hang off a
  hairline under the chevron.
- **Composer:** one `--radius-lg` well on `--surface-sunken` with a `--border-control` edge, holding
  the attach and microphone buttons (`IconButton`), the message field, and a `--control-h-lg` send
  button. Typing in it draws the one 2 px `--focus` ring on the well's edge. Attachment chips and the
  push-to-talk status sit above it; queued messages stack above them. The footer under it (model,
  effort, approval mode, cost, options, context meter) is `--fs-sm` and muted; the effort control
  stays, greyed out, for a model that cannot reason.
- **Waiting:** the *Working…* line, the core's wait line (spinner, text, elapsed time and one action)
  and steering marks use the same type scale; the spinner and dots stop under reduced motion.

### Thinking (implemented)

A model's reasoning (`thinking_delta` and `thinking_finished`,
[03](03-agent-engine.md#thinking-display-only-implemented)) is one quiet row in the transcript, and
in a subagent's log, collapsed by default and never showing its text until it is opened. While
the model thinks the row reads *Thinking…* with a small pulsing dot and the time so far; once
the run ends it reads *Thought for 10 seconds* (*less than a second*, *1 second*, *1 minute*,
*2 minutes 5 seconds*; the same wording as `imperium chat`). The row is a button with
`aria-expanded`, so Enter and Space open and close it as a click does, and a screen reader
announces *Thinking* or *Thought for 10 seconds*, not the ticking time. Opening it shows the
full text, still streaming while the run goes on, under a hairline like a tool call's
arguments; opening it again hides the text. Each block opens on its own, a block starts closed
whenever it is drawn, and nothing is remembered between sessions. The text is built into the page
only while open, so it is in no tooltip, preview, session title or notification, and a turn's
several runs (around tool calls) are separate rows. A run whose `thinking_finished` never came
(the daemon died) is closed when its turn ends, fails or pauses, or the next turn starts: it reads
*Thought for N seconds* from the fragments' own timestamps (`at_ms`, so a replayed session and the
time shown after reopening do not use this window's clock), or plainly *Thought* when it has none
(`packages/client/src/sessions/thinking.ts`, `packages/ui/src/components/ThinkingBlock.tsx`).

### Tool calls (implemented)

Every tool call, the session's own in the transcript and each subagent's in its log
([above](#agents-panel-implemented)), is one quiet line, collapsed by default: a spinner, check, or cross, the tool's name, a
short summary of what it does (`write src/main.rs`), and how long it ran. Opening the line
shows the arguments (JSON, indented) and the result; text over about 1,200 characters or 16
lines folds behind **Show more**. A call denied or blocked before it ran shows its reason on
the line and opens only when the reason runs past one line. The body is built only while open,
so long transcripts stay light. The daemon sends the arguments on `tool_started` and the tool
name and run time on `tool_finished`, each cut to 8,000 characters for display; the model
always receives the full result ([03](03-agent-engine.md#agent-loop)).

Consecutive calls, with no other entry (assistant text, a message, an approval) between them,
fold into one line so a busy turn does not flood the transcript: what they did by kind, in the
order each kind first ran (*Read 3 files, ran 2 commands, searched 1 time*; tools without a
kind count as *used 2 other tools*, or *Used 4 tools* when none has one). While any of them
runs the line shows a spinner and the latest running call's summary; once all have ended it
shows a cross when any failed, otherwise a check. Opening it lists the calls as the rows above,
each still opening on its own. A lone call stays its own row. A subagent's log folds its calls the same way, and a session search hit on a folded call lands on its group's
line (`packages/client/src/sessions/toolCalls.ts`, `packages/ui/src/components/ToolGroup.tsx`).

**Program card.** A `run_script` call is one card: the program, a row for each call it makes (added as
they start), what it printed and a line of counts. It is open while the program runs and closed after,
until clicked. A resumed session draws the same card.

### Free scroll while streaming (implemented)

The session transcript and a subagent's log follow the newest output as the agent writes, while
*Follow new output* (Settings → General) is on. Scrolling up by wheel, keyboard (Up, Page Up, Home,
Shift+Space), touch, or the scroll bar stops following at once, even mid-stream, and from then
on new text, tool groups opening or closing, and Markdown re-rendering leave the reader's place
alone (the browser's scroll anchoring keeps what is on screen still). A drag of the scroll bar
counts however short it is. A wheel turn, key or touch drag that cannot move the transcript (it
is not long enough to scroll, or a scrolling area inside it takes the gesture) changes nothing. A quiet **Jump to latest**
pill with a down arrow floats over the bottom of the transcript while it is not at the end; it
shows how many items arrived since following stopped, or a dot when only streamed text did.
Choosing it, scrolling back down to within 32 px of the bottom (content that grows above the view
does not count), sending a message, or opening another
session or subagent follows again. A session search hit stops following so the hit stays in view.
The rules are pure functions in `packages/client/src/sessions/follow.ts` (tested in `packages/client/test/follow.test.ts`);
`sessions/useFollowScroll.ts` wires them to the transcript for both views, and
`components/JumpToLatest.tsx` draws the pill.

### Waiting status line (implemented)

After a message is sent, and before the agent's first output (a streamed token, a tool call,
or the end of its turn), the core may be busy with work that holds the turn up. A status line
under the sent message says what, with an elapsed timer and the action that ends or answers the
wait; it clears on the first output. A message this window sent shows at once, dimmed, until
its `turn_started` adds it to the transcript (or `message_queued` puts it in the queue, or the
session turns out to need a model). The line reads, from the session's events
(`packages/client/src/sessions/waits.ts`):

- `local_model_waiting` by reason, one sentence naming the model by its alias: *Loading
  Qwen 3…*, *Growing Qwen 3's context pool…*, *Waiting for room in Qwen 3's context cache…*,
  *Waiting for a context slot on Qwen 3: 3 in use…* (queued behind other agents' calls on the
  model; the count is the event's `slots_in_use`, which follows it while the call waits, and
  without one the line reads *Waiting for a free slot on Qwen 3…*),
  *Waiting for another model before Qwen 3…*, *Making room on the GPU for Qwen 3…*, *Saving
  other agents' context to make room for Qwen 3…*, *Restoring this agent's context on Qwen 3…*;
  a reason a newer daemon adds is worded from its name. While a model waits to load and
  llama.cpp is being installed (`runtime.install_progress`) it reads *Installing llama.cpp
  (42%)…*. These offer **Stop** (`session.control` `stop`).
- A `model.residency` move made for the waited-on model since the wait began (on the model
  itself, or an eviction whose `detail` says it made room for it) replaces that sentence with
  why memory is moving, one sentence per reason: `crashed` *Restoring Qwen 3 after a crash…*,
  `room` *Swapping out Gemma to make room for Qwen 3…*, `more_gpu` *Swapping out Gemma so Qwen
  3 fits on the GPU…*, `swap_gain` *Swapping out Gemma to give Qwen 3 more of the GPU…*,
  `gpu_rule` *Making room on the GPU for Qwen 3…*, `critic` *Giving the GPU to Qwen 3 while
  its review runs…*, `aged` *Swapping out Gemma, loaded longest, for Qwen 3…*, `grow`
  *Restarting Qwen 3 with a larger context pool…*, `shrink` *Restarting Qwen 3 with a smaller
  context pool…*, `promote` *Moving Qwen 3 onto the GPU…*,
  `config` *Restarting Qwen 3 with its new settings…*, `resume` *Bringing Qwen 3 back for this
  agent…*, `yield` *Saving a waiting agent's context on Qwen 3…*, `stopped` *Saving a stopped
  session's context on Qwen 3…*, `idle` and `request` *Reloading Qwen 3 after it was unloaded
  …*. The call's own load or restore (`call`), the budget, and failed moves keep the
  `local_model_waiting` sentence; a reason a newer daemon adds is worded from its name.
- `compaction_started` until `context_compacted` (or a notice or the turn's failure):
  *Compacting conversation…*, with **Stop**.
- An unanswered approval or questions: *Waiting for your approval…* / *Waiting for your
  answers…* (the card above has the actions).
- A pause: *Usage limit reached; waiting until 14:00*, *Paused while the machine is busy…*, or
  *Waiting for a quiet machine…*, with **Resume now**. A stopped session has its own banner.
- A used-up budget that asks first (`-32008` with `ask`): *A budget is used up: …* with **Send
  anyway** (sends again with `confirm_budget`) and **Don't send**, in place of the native
  confirmation dialog this used before.
- Sent, with nothing reported yet: *Starting…*. Once the turn runs with no known wait, the line
  is the usual *Working…*.

A message sent while the agent is busy waits in the queue, which already shows it.

### Review panel (implemented)

The Review panel (beside Agents; closable and detachable like the others) shows what the open
session changed and puts it back or commits it:

- **Since:** the shared Select of the session's checkpoints, the first (*session start*) by
  default, each named by the message it came before; the list follows new checkpoints
  (`session.checkpoint`) and is read again whenever a turn ends. Under 22 rem the *Since* label
  sits over the picker.
- **Files:** one line per changed file (status letter, path, `+added −removed`), open to its
  unified diff, added and removed lines tinted. Each hunk header, and each file line, has
  *Accept* (keep it; it stops being shown) and *Reject* (revert it in the working tree) as row
  tools that appear on hover or focus. Binary and large files are accepted or rejected whole.
- **Commit:** a message box prefilled with the session's title and its files, *Commit*, and
  *Open pull request* (the message's first line is the title, the rest the body). Both ask
  first, inline, unless a permission rule allows them (`git_commit`, `open_pull_request`);
  without `gh` the pull request's commands are shown to copy. A pull request that opens is
  bound to the session at once (it shows as *watching*, and the link is the session's
  `pull_request_url`), see [14](14-projects-and-automation.md#github-auto-fix). A repository picker appears when
  the session has several (the same Select). Failures, successes and the missing-`gh` hint are
  shared Notices; an empty review, a binary file and a session with nothing to review use the
  shared compact empty state, and the first read shows the delayed loading state. Rows wrap
  instead of scrolling sideways, diff lines included.

  *Evidence for the pull request* lists the session's test, lint and build commands with their exit status (stale when files changed after, not run when denied or never run), a reading order of the changed files (permission, secret, auth, sandbox, migration and CI paths first, tests, docs and generated files last) and, for UI changes, the first and last browser screenshot. Its text is added to the pull request body unless switched off; screenshots are never attached. The daemon masks keys in the body.
- **Rewind:** the history menu beside the picker rewinds to a checkpoint: the files, the files
  and the conversation, or only the conversation; a conversation rewind opens the new session it
  makes. Everything is disabled while a turn runs.

It uses `session.review`, `session.review_hunk`, `session.review_commit`,
`session.review_pull_request`, and `session.rewind`
([review pane](14-projects-and-automation.md#review-pane-implemented)). Sessions outside git say
why there is nothing to review.

<a id="git-commit-coauthors"></a>
**Git commit coauthors**

In **Settings → Agents and workflow → Git commits**, choose **Models used** (default),
**Imperium** or **Off**. Settings saves your choice immediately and shows **Restart to apply**.
Use **Restart now** if available, or restart the `imperium-core` daemon where it runs.
Then start a new session before making edits. Follow the same steps after resetting the choice.
If an environment variable overrides your choice, the picker shows the effective value.
Remove the override before restarting to use the saved choice.

Review, writer (including recovery) and auto-fix commits keep your Git author, message and
existing trailers. Each identified model gets one public trailer such as
`Co-authored-by: Qwen 4 <qwen-4@imperium.invalid>`. The addresses are placeholders.
Imperium adds only `Co-authored-by: Imperium <imperium@imperium.invalid>` in application mode.
Off adds nothing. Internal checkpoints are unchanged.

The daemon matches staged paths to successful local `write_file` and `edit_file` calls in
that session. It checks that the file still has the recorded content. A whole-file replacement
starts a new attribution record. A later manual change, including a partial revert, can leave
a file without credit. Unknown model IDs and private paths are omitted in model mode. The
daemon cannot infer authors from shell-only changes, moves or remote work without local
edit records. For direct shell commits, Imperium gives the agent guidance. It leaves shell
commands unchanged, so the resulting trailers can differ from those on daemon commits.

A file a reply names with its line (`src/lib.rs:12`, also with a column or a range, in prose,
inline code or a Markdown link) opens in the Files panel at that line. Imperium Core resolves the
path first and judges where it leads: one outside the session's folders does not open, and its
tooltip says why. A name with no such file stays text. *Open file* on a Review row opens the file at
its first changed line. A file the session changed says *Changed in this session* in the Files
panel, and *Show diff* opens the Review panel at it, counted from the session's start. The window's
`files.*` calls go through the app's own connection (`runtime_user_call`); a window attached to
another daemon makes them on its own connection, and that daemon decides.

### Preview and Browser panels (implemented)

Two panels show pages beside the chat. Both are closable and detachable like
the others and follow the open session.

- **Preview** shows the page the session's project serves. An agent opens it with
  `preview_open` ([05](05-tools-and-isolation.md#live-preview-implemented)); a `preview_changed`
  event (`url`, and the `command` that serves it) fills the panel, and the panel says which
  command it started and that it stops with the session. The page is an iframe, so the dev
  server's own hot reload keeps it current; *Reload* fetches it again. The address bar also
  takes an address the user types, which wins until the agent opens a different page. Only
  `localhost` and `127.0.0.1` (http or https, no user name or password; not `[::1]`, which the
  window's content security policy cannot name) are shown: the page runs scripts inside the
  app window, so `previewUrl` (`packages/client/src/sessions/preview.ts`) refuses anything else with the reason (and
  checks every page it frames, including the one an agent opened), the daemon applies the same
  rule to agents' URLs, and the window's content security policy allows frames from those
  origins only, so a redirect cannot load a remote site either. A development build is served
  from localhost itself, so the app's own origin is refused too. The iframe is sandboxed to
  scripts, forms, and modals, with `allow-same-origin` so the project's page keeps its own
  origin (cookies, storage, hot-reload socket); that is safe because its origin is never the
  app's. No popups or top navigation, and no referrer is sent. The daemon's `preview_open` asks
  for a URL unless it is the port the session's own preview command started.
- **Browser** mirrors the agent's browser (`browser_view`) and lets the user take it over.
  *Take over* (`session.browser_control`, `user: true`) starts the browser if needed, shows its
  page, and replaces the bar with Back, Forward, Reload, an address field, and *Give back to
  agent*. While the user drives, a click on the screenshot clicks that spot, typed characters
  and keys (Enter, Backspace, arrows, and the like) go to the focused element, and the wheel
  scrolls the page, each through `session.browser_act`, which answers with a fresh screenshot.
  While the panel is on screen the active tab also streams to it: the app asks for one frame at
  a time (`session.browser_pane`, JPEG up to 1280x900, about ten a second), so a slow window
  drops frames, and a hidden or closed panel stops the stream. Tab and Escape stay with the app so the
  keyboard is never trapped. The agent's `browser_*` tools are refused with a message saying the
  user is driving until *Give back to agent*; `browser_control` events keep every client's
  panel in step. Open tabs show in the shared Tabs above the page (arrow keys, Home and End move
  between them), each with its own latest screenshot (the `browser_view` event names its tab and
  lists them all); the agent's active tab carries a dot. Anyone can look at another tab; while
  the user drives, choosing a tab switches to it, the close button beside the strip closes the
  tab on screen and the plus button opens a new one (`switch_tab`, `close_tab`, `new_tab` in
  `session.browser_act`). The strip wraps onto more rows and long titles end in an ellipsis, so
  the panel never scrolls sideways. Downloads are not shown here: the browser refuses them and the agent's
  `browser_download` result tells the transcript what was saved. All these calls go through the app's
  own `browser_control`, `browser_act` and `browser_pane` commands, not the webview's daemon connection: the
  daemon answers them only to the desktop app's process on its local socket, so a mod's page
  cannot drive the signed-in browser
  ([05](05-tools-and-isolation.md#the-browsers-debugger-pipe-and-profile-implemented)). Outside
  the desktop app (the web build) the takeover is refused.
  The panel's Cookies menu also has *Import from another browser…*: the user picks a browser profile,
  looks at a site, sees the count, what is left out and the target profile, and confirms.

Both panels use the shared states: the "You are driving", preview-command and error messages
are Notices, and an empty panel is the compact empty state. Their toolbars wrap, and under 22 rem
the address field takes a row of its own. The preview frame keeps a white canvas in either theme
(`Canvas` under `color-scheme: light`), so its page is not tinted by the app's theme.

### Resources panel (implemented)

The Resources panel (in Settings → Panels, closable and detachable like the others) shows what
the machine and the sessions are using: CPU, RAM, and per GPU its utilisation and VRAM as bars
with a two-minute sparkline each (hover a bar for per-core figures or swap), a table of the
local models loaded, in use or idle, with placement (or the CPU lane), the most context one agent may use
and the KV pool's reserved and total tokens, memory, busy slots and queued calls (or "held by a
turn" while an agent is mid-turn on it) or the idle-unload countdown, the sessions on each, and
an Unload button for idle ones, and a table of the hosted
endpoints sessions use with requests, tokens, latency, and errors over the last 15 minutes.
Both tables use the shared compact table, a long model name ends in an ellipsis, and the
panel's own width decides the columns: State and Sessions (or Tokens and Latency) drop below
38 rem, Placement (or Sessions) and the sparklines below 22 rem, so the panel never scrolls
sideways. Each dropped value moves to a muted second line under the model, so none is lost.
Before the first reading it shows the shared loading state, a failed read the shared notice,
and a table with no rows the shared empty state.
The panel subscribes to `system.resources_changed` only while it is open and its window is
visible, so the daemon samples nothing otherwise
([04](04-models-and-routing.md#active-models-and-resource-monitor)).

**Model download suggestions (implemented):** a `model_suggestion` event shows as a card in the
conversation, a `.card` with its title (*Download* and the repository) at `--fs-lg` and a one-row
`.table` of the model, quantisation, size and how it fits this machine (on the GPU, split with
system memory, or on the CPU), then why it is suggested, with the primary **Download**, a ghost
**Don't ask again** (which turns off *Suggest model downloads* in Settings) and a ghost × icon
button for **Not now**. Downloading shows a progress bar from `models.download_progress`;
when it is done the card offers **Switch to it** (`session.control` `set_model`). Nothing is
downloaded until Download is clicked. The answers go through `session.suggestion_respond`
([04](04-models-and-routing.md#model-download-suggestions)).

Not yet: themes beyond light and dark.

### Files panel (implemented)

The **Files** panel reads one file of the open session at a time, read-only. It is closed by
default (a layout saved before it existed has it closed once, then keeps the user's choice) and
opens from Settings → Panels, the command palette (*Open Files*) and **Toggle files** (Ctrl+Shift+F,
rebindable). It follows the open session: switching away and back returns to the file that session
had open. Nothing is read while it is closed or the daemon is away; the content on screen stays and
is read again when the connection returns.

- **Open.** A search box over the session's files (`session.files`, which hides what agents may not
  touch, as `@` mentions do) opens a file; `name:12` or `name:12:3` opens it at that line and
  column. `openAt(root, path, line, column)` (`src/files/openAt.ts`) is the entry point the file
  tree, transcript links and Review rows call: it shows the panel if it is closed, then the
  panel takes the request. `root` is an index from `files.roots`.
- **Tree.** The session's folders (`files.roots`) are a tree above the viewer, the first root
  open. A folder is listed with `files.list` when it is first expanded (folders first, then by
  name; at most 2,000 entries, and a cut listing says so and points to the search). Names (the roots' too) are text,
  with direction and zero-width characters written out as `‹U+XXXX›` and the row marked *name has
  hidden characters*. Marks are words beside the name: *ignored*, *link*, *link to outside the
  folder* (never followed or opened) and *special file* (not opened). *Show ignored files* in the
  ⋯ menu lists what `.gitignore` files hide (and `.git`), marked *ignored*. A listing that is being
  read, empty or failed is a row; Enter or a click on a failed one tries again. Listings are read
  again on *Refresh* and for the folder of a file a finished `write_file` or `edit_file` names. The
  tree is the WAI-ARIA tree pattern: Up and Down move, Right expands or moves into a folder, Left
  collapses or moves to the parent, Home and End, Enter opens a file and moves the keyboard to the
  viewer, Space opens it and stays in the tree; Escape in the viewer's text returns to the tree. A relist that removes the row the keyboard is on moves it to the nearest row before it. The
  open file's row is drawn selected.
- **Editing and saving.** A file Imperium Core marks `writable` is edited in place (undo, find
  and replace, Tab indents; F6, or Esc then Tab, leaves the editor). *Save file* (Ctrl+S,
  rebindable) saves through the app's save relay with the hash that was loaded, keeping LF or CRLF
  endings (a mixed file takes its majority); text over 4 MiB is not sent. A file that holds secrets
  asks once while it stays open; a file that configures the agent asks on every save and shows the
  change since the earlier version (`files.baseline`). A conflict says *Changed on disk* with
  *Reload*; a refused save keeps the text and says why. A server's files, a capped view and a file
  Core refuses are read-only, with the reason. Unsaved text lives in memory only.
- **Tabs and editor settings.** Up to 20 tabs per session; over that the oldest saved one closes.
  Only their places are kept (app-store document `editor`), never text. Closing an unsaved tab,
  switching session or restarting asks *Save*, *Don't save* or *Cancel*; a window reload asks the
  browser's own question. *New file* creates an empty file and refuses an existing name. Settings ->
  Editor has auto save (off by default; a file that asks for a confirmation waits), line wrap and
  tab width.
- **Editor themes.** *Follow app*, or a VS Code theme imported from a file (at most 20, 1 MiB
  each). Only hex colours for the background, text, four syntax groups and two diagnostics are
  taken, set on the viewer alone; *Adjust for contrast* lifts failing colours to 4.5:1. No theme
  ships yet.
- **Changes from outside.** Tool results, window focus and a 2 s `files.stat` of the file on
  screen (only while the window has focus) find them. Saved text is replaced, keeping the cursor,
  with *Restore my save* when it overwrote one. Unsaved text is never touched: *Merge* (three-way by
  lines), *Compare*, *Use file* or *Keep mine*. A busy file is retried once; a deleted one is
  created again by *Save*.
- **Reveal in folder.** In the ⋯ menu, for the open file, in the desktop app only. The webview
  names the session, the root index and the relative path; the app's own `reveal_file` command
  (`src-tauri/src/reveal.rs`, callable only from the app's own page in its own windows) refuses
  while the app's environment holds a loader or WebView2 override (the same guard as plugin
  approvals; start Imperium without it), and refuses a path with `..`, `.`, an empty part, a drive
  or stream, or a control character, a root the daemon did not return for the session
  (`files.roots`, asked on the app's local socket), a missing file, and a path a link takes outside
  the root, and asks the daemon to place the path (`files.locate`) before anything is shown. The
  path the daemon and the opener get is the resolved one that was checked, not the joined one, so
  a folder swapped for a link along the way cannot redirect them; the openers take paths, so a
  swap of the resolved path itself in the moment before it is shown remains possible (it only
  shows a folder). Then: Windows `SHOpenFolderAndSelectItems` (`imperium_ipc::reveal`), else
  `explorer.exe /select,"<path>"`; macOS `open -R`; Linux the FileManager1 `ShowItems` D-Bus call
  through `dbus-send`, else the parent folder with `xdg-open`. No file is handed to an opener to
  open and nothing goes through a shell; a refusal is said beside the file name.
- **Viewer.** CodeMirror 6, read-only (`EditorState.readOnly` and `EditorView.editable` false), with
  line numbers, search (Ctrl+F, or *Find in file*), go to line (*Go to line*), selection and a
  language loaded on demand from `@codemirror/language-data`. The text is a document of text
  nodes: a file that holds markup or script shows as source and runs nothing. The line a request
  named is marked with an edge as well as a wash. Syntax colours use the text, accent and warn tokens (checked in tokenContrast.test.ts).
- **States.** No session (*New session*), nothing open (*Find a file*, or pick one in the tree), reading (the shared loading
  state), a read that failed (a `danger` Notice with *Try again*), and the daemon away (a Notice
  that the last content is shown; the search is disabled). A text file shows its line count, size
  and encoding (UTF-8, UTF-16 LE or BE) and the daemon's note (invalid bytes shown as U+FFFD). A
  binary file is a card with the daemon's reason. An image the daemon sniffs (PNG, JPEG, GIF, WebP,
  BMP, ICO) is drawn from a `data:` URL; one over 10 MiB, or in any other format, is a card.
- **Caps.** Up to 4 MiB is loaded: a text file of that size comes in one read, which names no offset or
  length so that the daemon gives the editable one; a larger file is read in 1 MiB pages, shows its
  first 4 MiB read-only and says so.
  Highlighting is off above 1 MiB or for a line over 10,000 characters.
- **Markers.** Bidirectional controls, zero-width characters and control characters are drawn as
  visible `U+XXXX` markers named for assistive technology, and a notice counts the first two kinds
  (the "trojan source" case). File names in the header are written the same way.
- **Re-read.** The open file is read again when a `write_file` or `edit_file` call that names it
  finishes, when the window gains focus, and on *Refresh*; a read whose `etag` is the one on
  screen changes nothing.
- **Menu.** The panel's ⋯ menu holds *Find in file*, *Go to line*, *Refresh* (the open file and
  the listed folders), *Show ignored files* or *Hide ignored files*, *Copy path*, *Copy relative
  path* and *Reveal in folder*; what a copy did is said beside the file name.
- **Markdown preview** (plan 66 stage E5, `src/editor/preview/`). A `.md` or `.markdown` file
  shows its rendered preview beside the source (under it in a narrow panel); the *Preview* toggle
  hides and shows it, and above 1 MiB the source shows alone and says why. The file is parsed in a
  worker (`remark-parse`, `remark-gfm`, `remark-rehype`, pinned exactly) and turned into React
  elements with `hast-util-to-jsx-runtime`, never HTML strings. A parse over 2 s, a tree deeper
  than 200 levels or one of more than 200,000 nodes ends the worker and says *This file is too
  complex to preview*.
  - Raw HTML in the file shows as text. Only an allowlist of elements is drawn (headings,
    paragraphs, emphasis, lists, disabled task boxes, tables, quotes, code, rules, breaks, `del`,
    images, and `section` and `sup` for footnotes); no element keeps a `style` or `on*`
    attribute, and every id (heading anchors, footnotes) starts with the preview's own prefix.
  - Links are buttons, never anchors. An address passes react-markdown's `defaultUrlTransform` and
    the classifier in `src/shared/links.ts`: `#anchor` scrolls the preview, a relative path opens
    that file in the panel when it stays inside the file's root. One that climbs out of the root
    is followed only when, by its spelling alone, it lands inside another of the session's
    folders (`files.roots`), never past its own root's drive or share: `files.locate` then places
    it, and itself refuses by spelling, before any file system call, a path under none of the
    session's folders. Any other relative path (out of every folder, naming a drive or a share,
    or escaped) is text and is never sent to Imperium Core, so a crafted link cannot make it
    reach a network share. `http` and `https` open only after a confirmation that
    shows the full address, the host in punycode and the link's text. Any other address, `mailto`
    included, is text, with the reason in a tooltip: the native opener hands only http and https
    addresses to the system, the narrow choice kept on purpose.
  - Images are local only: a relative path inside the file's root, read with `files.read` and
    shown only when Imperium Core found image magic bytes. They load when within a screen of the
    view, at most 50 per file and 40 MiB in all. A remote image is never fetched (a placeholder
    with its host and *Open in browser* behind the confirmation); SVG is never shown.
  - Code blocks are highlighted into spans with the viewer's languages, up to 200,000 characters of code a file (the rest show plain). The preview is parsed again
    150 ms after the text changes; the source and preview scroll together, and a click on a block
    brings the source to its line.
  - The preview follows the editor's text as it is typed.
  - On Windows, a file or folder whose name ends in a dot or a space (possible on a WSL or Linux
    share such as `\\wsl.localhost\...`) is refused by the Files panel and the preview, because
    Windows would read the name as another one; names made only of dots and spaces are refused
    everywhere.
- **Presenting a Markdown file.** *Present* (or F5) in the Files panel shows the open Markdown file as
  slides over the whole window. Slides are split at top-level `---`, `***` or `___`; a file with none is
  split before each level 1 and 2 heading. Front matter and empty slides are left out. Right, Down, Page
  Down, Space and Enter go forward; Left, Up, Page Up and Backspace go back; Home and End jump to the
  ends; a number then Enter jumps to that slide; F toggles full screen in the desktop app; Esc returns
  to the source at the slide's line. Links and images follow the preview's rules.
- The panel is built in: mods cannot wrap or replace it, and it takes no modules.

## Desktop server connections

Open **Settings → Self-hosting** to add, test, connect to, or remove a saved server profile. **Use local
daemon** returns the workspace to the daemon on this computer. The app remembers the selected
profile name and opens a fresh authenticated connection after restart or Retry.

- For pinned TLS, use the listener's `wss://` address and the key pin printed by
  `imperium server info`. After you add the server, its row shows the
  `imperium secret set remote.desktop.…` command for its bearer. Run it on the desktop computer
  before testing and enter the bearer at its hidden prompt. The secret's name is derived from the
  profile name, address and key pin together, so a bearer is never looked up for another address
  or key: a profile with either changed needs its own. The desktop reads the native store each
  time it connects. A malformed or mismatched pin stops the connection before an authenticated
  upgrade.
- On Unix, **SSH socket** uses a destination from OpenSSH and the absolute host folder that
  contains `endpoint.json` and `daemon.sock`. Set up the known host and SSH agent first.
  The app and CLI use the same server argument builders. The app reads the endpoint and opens
  its own private forward without starting the server. It stores no bearer. On Windows use
  pinned TLS.
- Profile files under the desktop configuration directory contain the name, transport and
  address or folder, with the TLS key pin when applicable. Removing a profile deletes its
  TLS bearer from the native store and then that metadata. If the store refuses, the profile stays
  listed and Settings shows the error.

The native connection holds the bearer and relays RPC and notifications to its window through
an opaque handle. The **Server** badge comes from the authenticated daemon handshake. A server
offers session archiving and turning existing auto-merge off. The desktop omits permanent session
erasure, moves between projects, browser takeover, auto-merge enable and method selection,
plugin and skill approval, mod trust, connector sign-in, and the container isolation tier.
Branch merge previews and confirmations go to the selected server, and so do new sessions,
messages, permission answers with their saved rules, approvals, permission mode changes, and
confirmed commits and pull requests. Environments and their agents, an agent's initiative, model
settings, Permissions, Budgets, the undo of an agent's config change and most daemon settings are
changed on the server too. Folders are typed there, since the system's picker shows this computer.

Some calls a server refuses to every connection, because nobody can be told from a person there.
The app leaves these out and says why: a session's chat or code mode, connectors, agent files, the
Worktrees panel, local search installs, the llama.cpp runtime, tuning, a model's extra arguments,
Imperium Cloud models, and the phone, API, terminal, trusted project and runtime program settings.
Change those on the server.

What needs this computer is left out on a server too, with the reason: the Terminal panel and
*Reveal in folder*.

Attaching works on a server. A pasted image, the paperclip and dropped files are uploaded in
chunks of 512 KiB over the window's connection (`session.upload_start`, `upload_chunk`,
`upload_finish`, `upload_cancel`), with a percentage on the chip; removing the chip cancels. For
the paperclip and drops the app itself opens the dialog and records the paths from its own window
event, reads only those regular files and sends each file's name, never its path. The server checks
`sessions.attachment_max_mib` (asked first by the app, then at the start and on every chunk), finds
the type from the content and treats the file as untrusted input. It keeps the copy under
`attachments/<session>` in its data folder, readable by that session's agents, until the session is
deleted. A cancelled or interrupted upload leaves nothing: partial files go when the connection
ends and at daemon start. A server older than chunked uploads keeps the earlier refusal. The CLI
and the phone app do not upload this way.

Each draft belongs to the daemon it was written for. Switching to another drops an unsaved
environment, model form, setting or mod lookup. An unsent first message is kept per daemon, and an
unsaved Permissions or Budgets draft can only be saved on its own. Losing the connection keeps them.

While a server cannot be reached, the banner offers Retry, **Use local daemon** and **Server
settings**.

In the server package, an agent command in the default isolation tier cannot read
`/run/secrets`, the daemon's data folder, `/run/imperium/endpoint.json` or the credential files
`~/.ssh/id_*`, `~/.config/gh/hosts.yml` and `~/.git-credentials`. The operator mounts secrets
read-only on the server. The Extensions window (Plugins tab) lists the required Docker secret paths and their
availability.

## Shell

Tauri 2 with a React + TypeScript + Vite frontend. The Tauri Rust side is thin: it attaches to a
running `imperium-core` or starts the one installed beside the app (see
[platform bundles](11-ci-cd.md#platform-bundles)), handles native menus, notifications, file dialogs, deep links, and
the updater ([desktop updates](11-ci-cd.md#desktop-updates)). All application logic goes through the daemon protocol, so the web UI could also
be served to a browser for remote use.

### Source layout (implemented)

`apps/desktop/src` holds `App.tsx` (the composition root: it sets the window up with
`app/useAppModel.ts` and draws the main window or one detached panel), `main.tsx`
and `styles/` (the stylesheets, below), and these folders: `app/` (what the root is made of: the
window's state hooks, `connection/` for the daemon connection and its notification handlers,
`sessions/` for the actions on sessions, `panels/` for the panel builders, `layout/` for the
placement, the folded view and the layout presets, `wiring/` for the palette, shortcuts and
notices, and `view/` for the title bar, dialogs and workspace), `sessions/` (the session store hook, sessions, branching,
the queue, waits, tool calls, attachments, the transcript's follow-scroll and voice),
`models/` (model names, options, availability, preferences, settings table and memory, the
model configuration dialog and its forms, telemetry and budgets), `environments/` (the
environment window, icons, the environments hook and the lookup by id), `settings/` (the
Settings window, one file per section, the app settings and the shortcuts), `connectors/` (the
Extensions window (Connectors tab) and its views and forms), `agentFiles/` (the Agents tab of Connectors: the custom agent files and `model.ts` with its rules and daemon calls), `plugins/` (the Extensions window (Plugins tab) and its views, with `model.ts` holding its rules and daemon calls), `tour/` (the first-run tour and its hook), `review/`,
and `shared/` (the connection banner, the daemon cache, the windows hook, notifications, the
store, panel windows and the icon registry), beside `panels/`, `components/`, `layout/`, `mods/`,
`commands/` and `daemon/`. Pure rules live in `.ts` files, tested under `apps/desktop/test/` (for example
`models/spec.ts` by `modelSpec.test.ts`); only those files are loaded by the tests.

**Stylesheets (implemented):** `main.tsx` imports `styles/index.css`, which imports one file per
surface in cascade order (`tokens.css` and `palette.css` live in `packages/ui/src/styles/`, the
shared package, and `index.css` imports them from `@imperium/ui`): `tokens.css` (every custom property set on the root, dark and light),
`base.css` (the page, element defaults, reduced motion and the keyframes), `dialog.css` (the dialog
shell, its navigation, menus and the floating lists of `Select`), `shell.css` (title bar, columns,
panel headers, sheets, the panel editor, the connect screen), `sidebar.css`, `palette.css`,
`session.css` (the session column, including the model picker in its footer), `settings.css`,
`connectors.css`, `models.css`, `environments.css`, `panels.css` (the side panels; an import list of the parts in `styles/panels/`), `tour.css`,
`house-models.css`, `mods.css`, `primitives.css` (an import list of the parts in `styles/primitives/`: the shared components: small and icon-only
buttons, fields, the select trigger, switches, checkboxes, tabs, badges, chips, notices, empty and
loading states, status dots) and `forced-colors.css`. The order matters: rules of equal specificity
are decided by it, so `primitives.css` and `forced-colors.css` stay last, and a rule that must
beat or lose to one in another file is placed to keep that order. Three of these are only ordered lists of their parts, so that no stylesheet is long and a rule has
one obvious home: `tokens.css` (`packages/ui/src/styles/tokens/`: `base`, `palettes-dark`,
`palettes-light`, `transparency`, `accents-dark`, `accents-light`), `shell.css` (`styles/shell/`:
`titlebar`, `columns`, `connection`, `panel-window`, `editor`, `sheets`) and `session.css`
(`styles/session/`: `frame`, `transcript`, `tools`, `waiting`, `composer`, `drawer`, `agents`,
`header`, `prose`, `push-to-talk`, `attachments`, `mentions`, `branches`, `comments`). The order
inside each list is the cascade order and is kept; a new rule goes in the part it belongs to.
Only `tokens.css` (with its parts) sets custom
properties on the root; a rule may still set its own local ones (`--tile` on a project icon,
`--ctx-color` on a context segment, `--switch-pad` on a switch). `models/modelConfig.css` belongs to
the model configuration dialog, which imports it before `styles/index.css` loads.
`test/styleTokens.test.ts` holds every stylesheet (the package's included) except `tokens.css` to zero literal colours,
font sizes, font weights, radii, shadows, durations and z-indexes, fails on a custom property set
on the root outside `tokens.css`, on a `var(--name)` that nothing defines, and on a native
`<select>` in a component.

### The app shares the daemon (implemented)

The app attaches to whichever `imperium-core` is running, one an `imperium` command started,
one left by an earlier run, or one started by hand, and starts the bundled one only when none
answers. The one it starts is its own child process, so Windows Task Manager shows it under
Imperium. Only the previous version's `imperiumd` found beside the app is stopped and replaced.

**Lifetime:** the app is one client among others ([02](02-architecture.md#shared-daemon-lifetime-implemented)).
From its native process (not the window's WebSocket, whose process is the web view) it holds a
lease on the daemon for as long as it runs, and takes it again when the daemon restarts. The
daemon the app starts is `imperium-core --exit-when-idle`: it exits once the app and every
other program using it (an `imperium chat` in a terminal, an MCP bridge) are gone and it has
no work (a running turn, an enabled schedule, an agent with initiative, auto-fix, a download or other long job; it does not stay up for the phone app or the OpenAI-compatible API, which need Keep running), so closing
the app never ends a daemon a terminal or a schedule still needs, and nothing is left behind
when the app was the last user. The app no longer stops the daemon as it quits, and there is no
Windows job object: the lease ends with the app's process, a crash included. Sessions are saved
as they go and resume when a daemon starts again. With **Settings → Daemon → Keep running after
Imperium closes** on, the daemon is started persistent (and made so at once if it is running,
by `system.lifetime`): it outlives everything and then shows as its own process. Turning it off
makes this install's own daemon shared again; a daemon started outside the app keeps the
choice its owner made. Settings → Daemon says whether the running daemon was started by
Imperium, left from an earlier run, or started outside the app. **Stop** and **Restart** still
act at once whatever holds the daemon.

### Plugin approval (implemented)

The app's Rust side, not its window, approves a plugin
([who may approve](06-extensibility.md#plugin-marketplaces)). The Tauri command
`plugin_approve { name, action: install | update | approve, environment? }`
(`apps/desktop/src-tauri/src/plugin_approval.rs`) is only a trigger the interface may call; the
challenge, the dialog and `plugins.approve` never pass through the web view, and the interface
has no code that names `plugins.approve` or `plugins.approval_challenge` (a test scans `src/`).

- **Who may call it.** Only the main window and the detached `panel-*` windows. The app lists
  every command it registers in `build.rs` (`AppManifest::commands`), so each needs a permission
  in a capability; `capabilities/default.json` gives all of them, `plugin_approve` included, to
  `["main", "panel-*"]` and to nothing remote. A mod frame, which has an opaque origin and no
  window of its own, matches no capability. The command also refuses any other window label. A test
  keeps `build.rs`, `generate_handler!` and the capability equal, so a command added to one but not
  the others fails in CI.
- **The flow.** The app connects to the daemon on its **local socket only** (`daemon.socket`;
  with it off, or an endpoint that offers no socket, the approval is refused, never sent over
  loopback TCP), asks `plugins.inspect` for the plugin's preview (`plugins.inspect_folder`, with the folder's name,
  for a folder that did not come from a marketplace), and shows a native dialog
  (`tauri-plugin-dialog`, a warning, buttons *Approve* and *Cancel*) built only from that
  preview: the plugin id, its source and commit, the content hash, every hook and server command
  line with flagged launchers, each server's environment, header and `${VAR}` names (never values), and the daemon's notes. The plugin's own description is not shown.
  Control and direction-changing characters in a command are written out (`\n`, `\u{202e}`), and a real backslash is doubled (`\\`) so plugin text cannot pass for an escape. Lines over
  100 characters are broken, each continuation marked `↳` (never inside an escape the app wrote: `\\`, `\n`, `\r`, `\t` or `\u{` with one to six hex digits and `}`), and the summary is shown
  as pages of at most 40 lines titled "page i of n", each repeating the plugin id and the hash, because
  Windows and GTK message boxes do not scroll. Every page but the last offers *Next* and *Cancel*; the last
  offers *Approve* and *Cancel*, and *Cancel* on any page ends the flow with nothing installed or sent. A
  summary of more than 10 pages is refused, with a pointer to `imperium plugin inspect`, rather than shown
  cut short. On *Approve* the app installs or updates the plugin when `action` says so (the daemon
  refuses a hash other than the previewed one), then asks for a challenge for the previewed hash
  and run-summary digest and answers it, on the one connection. The challenge is requested after
  the click so a slow reader does not run out its two minutes; the daemon refuses it unless the
  folder has the previewed content. Cancelling installs and records nothing.
- **What each action accepts.** *install*: `name@marketplace`, not installed yet. *update*: the
  plugin is installed and the marketplace's content differs. *approve*: the installed copy equals
  what the marketplace offers now (otherwise update first). A plugin with no hook or server has
  nothing to approve. A plugin that did not come from a marketplace is named by its folder's
  name: the app lists it from the daemon's `plugins.list` and asks `plugins.inspect_folder`, and only
  *approve* is accepted for it (the folder is the content, so there is nothing to install or update).
- **Environment.** At start the app reads its own environment. If it sets any `WEBVIEW2_*`,
  `DYLD_*`, `LD_PRELOAD`, `LD_LIBRARY_PATH` or `LD_AUDIT` (the daemon's own list,
  `imperium_ipc::refused_variable`, the same function the daemon uses on a peer), `plugin_approve`
  answers `approved: false` with the variable's name and sends nothing. The daemon reads no peer
  environment on Windows, so this is the check there.
- **The answer** is `{ approved, kind, reason, cancelled, installed }`: `installed` says this call
  put the plugin's folder in place even when the approval then failed. After the dialog the
  daemon raises the OS presence check itself (polkit, Touch ID or the password, Windows Hello),
  so the call can wait minutes for the user; the app waits up to five. A release daemon then
  answers `counted` (the check passed), `dialog-only` (the OS offers no check here) or a refusal
  that records nothing (the check was refused, cancelled or timed out); a debug daemon records
  `dev` without a presence check ([06](06-extensibility.md#plugin-marketplaces)).
- **macOS entitlements.** `apps/desktop/src-tauri/entitlements.plist` (named by
  `bundle.macOS.entitlements`) asks for none. The Build workflow runs
  `scripts/ci/check-entitlements.py` on it and fails the macOS job if it carries
  `com.apple.security.cs.allow-dyld-environment-variables`,
  `com.apple.security.cs.disable-library-validation`, `com.apple.security.get-task-allow` (what
  attaching WebKit's inspector needs) or `com.apple.security.cs.debugger`. It also runs the check
  on a deliberately bad fixture (`scripts/ci/fixtures/bad-entitlements.plist`) and fails if the
  check accepts it or does not name the first three.
- **DLL search (Windows).** First thing in `main` the app calls `imperium_ipc::harden_dll_search()`, which
  runs `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)` (the one `unsafe` call, in
  `imperium-ipc`'s Windows module that already allows it), so a DLL planted in the current directory or on
  `PATH` is not loaded by name. A failure is printed and the app carries on.

### Terminal panel (implemented)

**Terminal** (closed by default; Settings → Panels, the command palette, or Ctrl+Backquote). The open
session's shells, one tab each, with *New terminal*, *Close terminal* and, for an exited shell, its
exit code and *Restart*. Shells belong to Imperium Core: a reload re-attaches and replays their
output, and they end about 10 seconds after the app closes unless Imperium Core is kept running.
While a terminal has the keyboard every key goes to the shell except copy and paste (Ctrl+Shift+C and
V; Cmd+C and V on macOS) and *Leave terminal* (F6, rebindable). Shell output cannot write the
clipboard or show images, and no window report is typed back. Links open only after a confirmation
that shows the whole address: `http`, `https`, or a `file:` inside the session's folders (opened in
the Files panel). A paste is stripped of escape characters, and several lines into a shell without
bracketed paste are confirmed first. Nothing from a terminal is written to the app's storage.

### Terminal relay (implemented)

The webview never holds a terminal connection. The daemon answers `terminal.*` only to the
installed desktop app on its local socket, and the webview's own connection is the loopback
socket with a token any mod's page could also open, so the app's native side
(`src-tauri/src/terminal.rs`) holds one connection of its own and relays.

- **Commands.** `terminal_open`, `terminal_attach`, `terminal_detach`, `terminal_input`,
  `terminal_resize`, `terminal_close` and `terminal_list`, permitted in `capabilities/default.json`
  to `main` and `panel-*` and to the app's own origin only. Each takes `url`, the URL the window is
  connected to, and is refused unless it is the one `daemon.json` records: a window connected to a
  remote daemon is told terminals are local only. `terminal_open` and `terminal_attach` take a
  Tauri `Channel`, which receives `output` (`terminal_id`, `seq`, base64 `data`), `lagged`,
  `changed`, `closed`, `disconnected` and `refused` events; a window that closes detaches. A chunk
  that skips ahead of the sequence number a window expects is reported as `lagged`, and the window
  attaches again with `since`.
  The access control list treats a page on the app's own `imperium-mod` protocol as local to the window
  that holds it, so each command also requires the window's recorded address (not anything the page
  says) to be the app's own, and refuses a request whose `Origin` differs from it, so a window that holds a mod's page (the
  `imperium-mod` protocol or any other non-app address) is refused. The `url` match is a usability guard that tells a user their window is attached to
  another daemon; it is not the boundary, which is the daemon's own identity check.
- **Connection.** One, opened on first use over the daemon's local socket (never loopback TCP; with
  no local socket the commands say so) and opened again after a daemon restart. It takes no lease:
  the app's own already holds the daemon. The start-up environment check of
  [Plugin approval](#plugin-approval-implemented) applies, and the relay also refuses `WEBKIT_INSPECTOR_SERVER` and
  `WEBKIT_INSPECTOR_HTTP_SERVER` (WebKitGTK's remote inspector, which would let another process drive
  the window that types into terminals) on its own, not through the shared list; `GTK_MODULES` is not
  refused. The relay logs terminal ids and sizes, never bytes.
- **Main-context mods.** A trusted mod that runs in the app's own window could type into a terminal,
  so the relay calls `mods.list` on its own connection and refuses while any installed mod has
  `main_context` and `trusted` and is not `modified`, deciding from that install state alone and
  never from the `enabledMods` setting the window can write. It asks before every open and attach
  and at most every 5 s otherwise; an answer that names such a mod is latched until the app restarts
  (turning the mod off or removing it does not lift it, since it may already have run), and every
  attachment is dropped.

### File save relay

`files.write` is answered only to the installed desktop app, so the webview saves through the
`files_write` command (`src-tauri/src/file_write.rs`, used by `src/files/bridge.ts` alone). It
refuses, sending nothing, unless the call comes from the app's own page in one of its own windows,
the app's environment holds no loader, WebView2 or inspector override, and the daemon token the
window names is the local socket daemon's (never a remote server's window). It asks `mods.list`
before every save. A daemon refusal reaches the webview as `{code, message, data}`; the app's own
refusals have `code: null`.

Saving and terminals share one latch (`src-tauri/src/mod_latch.rs`): a trusted main-context mod
seen by either refuses both until the app restarts. On Windows both are also refused while
`HKCU\Software\Policies\Microsoft\Edge\WebView2` sets `AdditionalBrowserArguments`,
`BrowserExecutableFolder`, `ReleaseChannelPreference` or `ChannelSearchKind` for
`imperium-desktop.exe` or `*`. macOS and Linux have no such policy check.

### Project trust

`mcp.trusted_projects` lists trusted folders. A folder is trusted when it is one of them (not a folder inside one), compared by file system identity, or a git worktree the trusted repository itself records. `projects.trust` and `projects.untrust` are the user's own calls: the app sends them through `projects_trust` and `projects_untrust`, gated like the file save relay. `projects.trust` also records the folder's identity and the time in `<data>/project-trust.json`, so another folder put at that path later is not trusted. An entry written by hand is trusted by path until recorded, and gives no consent for language services.

A text file of a project without that consent shows *Trust this project?* with *Trust project* and *Not now*. *Not now* lasts until the window closes.

## Panels

The whole interface is made of **panels**. There is no fixed main screen: the window is a
layout of panels, and every panel — including the built-in ones — is customisable by mods.

- **Built-in panels use the public mod SDK.** Sessions, conversation, agent tree, plan, task
  inspector, files, diff, terminal, browser, worktrees, models and hardware, telemetry,
  schedules, pets, gallery, and settings are all ordinary panel packages. Anything they can do,
  a third-party panel can do.
- **Panel contract.** Each panel declares an id, a settings schema (rendered automatically in
  its settings sheet), commands, the data it subscribes to, and **extension slots** — named
  places inside it (toolbar, header, item row, footer, context menu, message renderer) that
  other mods can fill.
- **Customisation levels**, from lightest to heaviest:
  1. *Settings* — per-panel options (columns, density, filters, font overrides).
  2. *Theme* — per-panel design-token overrides.
  3. *Extend* — add content to a panel's extension slots (a cost badge on each agent row, an
     extra toolbar button, a renderer for a new message type).
  4. *Wrap* — decorate a panel with a higher-order component (for example, add a header strip).
  5. *Replace* — provide a different implementation for a panel id; the original remains
     available to fall back to.
- **Instances.** A panel type can be opened many times with different settings (for example,
  two telemetry panels, one per GPU; or conversations from two sessions side by side).
- **Failure isolation.** Each panel renders inside an error boundary; a crashing mod panel shows
  a recoverable error and a "reset to built-in" action without affecting other panels.

## Layout

### Default view

```text
┌────────────────────┬──────────────────────────────────────────────────────┐
│ Environments       │ <icon> Session title                        <status> │
│ (and folders)      │ ┌──────────────────────────────────────────────────┐ │
│                    │ │ Conversation and plan                            │ │
│ stackable          │ │                                                  │ │
├────────────────────┤ ├──────────────────────────────────────────────────┤ │
│ Sessions           │ │ (opened from the footer: context breakdown,      │ │
│ (of the selected   │ │  totals, outputs — or options)                   │ │
│  environment)      │ ├──────────────────────────────────────────────────┤ │
│                    │ │ Composer                                         │ │
│ stackable          │ └──────────────────────────────────────────────────┘ │
│                    │  model ▾                     $cost  ⚙  ▬▬▭ 12k/32k   │
└────────────────────┴──────────────────────────────────────────────────────┘
```

- **Projects panel** (left): one panel lists each environment as a collapsible project with its
  sessions under it, one line each: status dot, title, and time since activity, with the rest on
  hover. Sessions with no environment are under Unsorted.
- **Main session panel** (middle, full height): the selected session, or the
  [new-session composer](#environments-and-sessions-implemented) when none is open. It is built
  from sections — title bar, conversation and plan, composer and its footer (model, cost,
  options, context meter), context breakdown (tokens by system
  prompt, tools, workflow context, memories, and conversation against the window size; see
  [context breakdown](#environments-and-sessions-implemented)), outputs, and worktrees —
  each of which is itself a movable, replaceable module.

Wide screens add further columns (agent tree, telemetry, terminal, browser) through layout
presets; see [scaling and wide displays](#scaling-and-wide-displays).

### Columns, spanning, and stacking

- The window is a row of **columns**; each column holds either one **spanning** panel or a
  **stack** of panels.
- A panel declares its height behaviour:
  - `span` — always takes the full height of its column (default for the main session panel).
    Other panels share its column only when the panel editor puts them there; it never folds.
  - `stack` — shares its column with other stackable panels, split by draggable dividers,
    collapsible to a title bar, and tabbable when space is short (default for projects and
    sessions).
  The user can override a panel's default in its settings.
- Columns and stack dividers are resizable; sizes are stored as proportions so layouts adapt
  across monitors.
- **Folding (implemented):** each stacked panel has a chevron before its title that folds it to
  its header (double-clicking the header's title or empty space does the same); the open panels
  in its column take the room it gives back, and a divider between two open panels still
  resizes them across folded ones. The first header of a column also has *Collapse all* /
  *Expand all in this column* in its ⋯ menu (see [Quiet interface](#quiet-interface-implemented)). The
  chevron is a button with `aria-expanded` naming its panel, so folding works from the keyboard.
  The fold animates briefly and not at all under the system's or the app's *Reduce motion*.
  Folded panels stay mounted (a mod's frame keeps its state) and are kept in the local layout
  with sizes and closed panels; Settings → *Reset layout* opens them again.

### Modules inside panels

- **Mods live in panels.** A UI mod contributes **modules** (self-contained views such as a
  telemetry chart, a pet, or a cost meter) that can be placed into a panel's section areas or
  slots, or opened as panels of their own.
- Built-in sections (environment header, context breakdown, outputs, worktrees, ...) are
  modules too, so users can reorder, remove, or swap them with mod-provided modules.

### Panel editor (implemented)

- The toggle at the top right of the main window, beside **Settings**, uses the icon of
  Settings → Panels and turns the panel editor on and off (`aria-pressed`). Outside the editor
  panels cannot be moved: there are no handles or drop zones, only the panels' own buttons and
  the resize dividers.
- In the editor a slim bar under the title bar says what to do and has **+ Column** (an empty
  column at the right) and **Done**; Esc leaves the editor too (when no dialog is open). Panel
  bodies are dimmed and inert, and each header becomes a handle with a grip, the panel's buttons
  hidden. The session panel shows its header there as well.
- Drag a panel by its header (it starts after a few pixels): a ghost with its title follows the
  pointer, and an accent line shows where it lands — above another panel, at the end of a
  column, or at a column's left or right edge, which makes a new column there with that panel.
  Esc during a drag cancels it. An empty column reads *Drop a panel here* and offers
  **Remove column**; panels it still lists (closed, detached, or a mod not loaded) move to the
  column beside it. Outside the editor empty columns are not drawn.
- The session spans its column when it is alone there; stacked with other panels it does not
  fold. Columns left of the session's are drawn as left rails, the others as right rails.
- The arrangement (each column's id and its panels' ids, in order) is saved as `arrangement` in
  the local `layout` document with the sizes and closed panels ([persistence](#settings-and-persistence-implemented));
  until the editor changes it, it is `null` and the default applies. Panels the saved
  arrangement does not list (new built-ins, newly enabled mods) join their default column.
  Column widths are kept per set of columns, and a new set gives the session's column the most
  room. Settings → *Reset layout* restores the default arrangement. The rules are pure
  functions (`layout/arrangement.ts`) with tests (`test/arrangement.test.ts`).

### Moving panels and modules (implemented)

The [panel editor](#panel-editor-implemented) moves panels between and into columns and locks the
layout outside it. It also adds, on the same pure rules (`layout/placement.ts`,
`layout/moves.ts`, `layout/shapes.ts`, `layout/presets.ts`, each with node tests):

- **Out into a window, and back.** In the editor, dragging a panel past the window's edge (the
  pointer is captured, so it keeps reporting there) or onto the *Drop a panel here… to open it in
  its own window* zone under the editor bar opens it in its own window, the same detached window
  as *Open in its own window*. Panels already in windows appear as chips
  in that strip: drag one into a column to dock it there (its window closes), or press it to dock
  it where it was.
- **Modules between panels.** A mod's panel is a *module*: dragged onto the middle of another
  panel it is shown inside that panel as a titled section below the panel's own content, with
  its own ⋯ menu; the host's editor header lists its modules as chips to drag back out. Built-in
  panels host modules but are not modules, and a module never hosts another. The arrangement
  keeps listing a hosted module in its column, so taking it out puts it back where it was; if
  its host is closed or in a window it shows in that column place meanwhile. Placement is saved
  as `modules` (host → module ids) in the local `layout` document. The built-in sections inside
  panels are not yet modules of their own; only panels that mods contribute move this way.
- **Keyboard alternatives.** Every drag has a menu entry in the panel's ⋯ menu, which works with
  the editor on or off: *Move up*, *Move down*, *Move to column N*, *Move to a new column at the
  left / right*, *Move into <panel>* (module panels), and *Open in its own window*; a hosted
  module's *Move to column N* takes it out. Entries list only panels and columns that are on
  screen. A menu choice and the matching drag land the same way, since both go through
  `dropPanel`.
- **Project layouts.** The layout is global until the user chooses *Save as project layout*
  (Settings → Panels, or the editor bar) for the selected environment, which copies what it
  shows; from then on that environment's panel edits (arrangement, closed panels, modules) go to
  its own copy and other environments are untouched. While one is active the title bar shows a
  *Project layout* marker, and *Use global layout* removes it. Overrides are stored in the local
  `layout` document as `overrides`, keyed by environment id; an environment without one, or
  whose id is gone, uses the global layout. Sizes, folded panels and detached windows are about
  the screen and stay global. Settings → *Reset layout* resets the layout that applies.
- **Repository layout file.** A repository may carry `.imperium/layout.json`, a layout preset in
  the same format as an export (below: version 1, strict, at most 65,536 characters, the limit of an import), so everyone who opens
  the project gets the same arrangement. The desktop reads it through `files.read` from the first
  folder of a session of the environment (the open session when it belongs to the environment,
  else its latest), when the connection, the environment or that session changes; it is not
  watched, and nothing is written to it. A layout applies in this order: the environment's own
  project layout, then the repository's file, then the global layout. While the file is in use
  the title bar shows a *Repo layout* marker; changing the panels then makes a project layout of
  your own from the file's (which then wins), and *Use global layout* removes it. A file that is
  missing, unreadable or from a session-less environment changes nothing, and the file does
  not apply while the app is attached to a remote daemon (the repository layout is cleared);
  a repository cannot close the *Approvals* panel, so that entry in its list is dropped; one that
  is not a valid preset is ignored, with a *Repo layout ignored* marker whose tooltip gives the reason. Panels
  of mods that are not installed stay out of sight, as for an import, and nothing is installed or
  run (`layout/projectFile.ts`, `layout/useRepoLayout.ts`, tested in `test/projectLayoutFile.test.ts`).
- **Layout presets.** Settings → Panels has *Export…* (the layout that applies now, saved as
  `imperium-layout-<name>.json` through the save dialog) and *Import…* (a file picker). A preset
  is data only:
  `{ format: "imperium-layout-preset", version: 1, name, arrangement, hidden, modules, mods }`,
  where `mods` lists the mods whose panels it places. Import is strict and applies nothing on any
  failure, showing the reason: invalid JSON, a file over 64 KiB, another format, a version other
  than 1 (a newer one says to update), fields beyond these, or a malformed arrangement (distinct
  panels, each in one column), closed list, or modules (only a mod's panel can be a module, and
  never in the session). Panel and mod ids are whatever mods choose: only a length limit,
  control characters and prototype-like names are refused. Importing never installs or runs
  anything: panels of a mod that is not installed stay out of sight until it is. A valid file
  first asks *Replace the current layout with <name>?* (naming the layout it replaces and any
  missing mods), and only *Replace* applies it, to the layout that applies (the environment's
  own when it has one). Saved layouts with modules that cannot be hosted lose just those
  entries.
- Mods contribute new panels, modules, and slot content through [UI mods](06-extensibility.md#ui-mods).
- **Agent tree** shows every agent with its model, status, tokens, cost, and budget; selecting
  one opens its transcript.
- **Command palette** reaches every action; all actions are keyboard-bindable.

## Scaling and wide displays

Three independent controls, each per window and per monitor:

| Control         | Affects                                         | Range           |
| --------------- | ----------------------------------------------- | --------------- |
| UI scale        | Everything (zoom)                               | 50–300%         |
| Font scale      | Text only, separately for prose and code        | 50–300%         |
| Density         | Padding, row heights, icon sizes                | Compact / Comfortable / Spacious |

- **Readable measure:** prose is capped at a configurable line length (default ~90
  characters) and centred within its pane; code blocks and tables may use the full width.
- **Ultrawide presets:** three- and four-column layouts (for example sessions · conversation ·
  agent tree · telemetry) that auto-apply above a configurable aspect ratio.
- Layout uses CSS container queries, so panes adapt to their own width, not the window's.
- Per-monitor DPI changes are handled live when windows move between displays.

### Narrow windows and column minimums (implemented)

Every column has a minimum width, in layout pixels (window pixels over the UI scale, so a column
keeps its size on screen at every scale): the sidebar (the columns left of the session's) 220, the
session 360, and the side columns (right of it) 280. They are `--col-min-sidebar`, `--col-min-session`
and `--col-min-side` in `styles/shell.css` and `COLUMN_MIN` in `layout/fold.ts`; a test fails when
the two drift apart. A column never draws narrower than its minimum, whatever proportion was saved.

- **Folding.** When the window cannot fit every column at its minimum, the rightmost side
  columns fold away until the rest fit (a width equal to the total fits). The session's column never
  folds. A folded column keeps its share of the saved proportions, so widening the window brings it back as it was; nothing
  about folding is written to the layout document. A folded column stays mounted, hidden, so its panels keep their state (a
  browser tab, scroll, typed text, a mod's frame) across a resize. The title bar's *More panels* menu lists the panels of
  the folded columns; choosing one opens it in a sheet from the right, 340 px wide over a dimmed workspace. The sheet is the
  folded column's own cell moved to the window's edge (`layout/Sheet.tsx`, `.sheet-cell` in `styles/shell.css`), so the panel is the
  same instance, not a copy.
- **Dragging a divider** never takes a column below its minimum: the drag stops there, and dragging back answers at once
  (`dragShares` in `layout/fold.ts`).
- **Below 600 px** the window shows one column at a time. The session fills the window; the
  sidebar's panels (the first column left of the session: Environments, Sessions, Approvals) open from a button at the left of the title bar
  as a sheet from the left that leaves a strip of scrim to tap, and the other panels open from *More
  panels* as a sheet that fills the window. The title bar drops the connection text and the project-layout badge, and the
  sidebar button carries a dot while approvals are waiting. A sheet closes on Esc, a click on the scrim or its close button (and
  the sidebar sheet when a session is chosen; choosing an environment only filters the sessions beside it). The sheet is not
  modal: every other column is inert while it is open, so focus cannot reach the dimmed workspace, but the title bar stays in reach
  (the button that opened the sheet closes it). Focus moves in when it opens and goes back to the button that opened it; when
  that button is gone (the window widened past 600 px with the sheet open, which closes it) focus goes to the app root. A menu or dialog opened from inside
  the sheet takes Esc first.
- **The panel editor is off below 600 px** (its button is disabled with a tooltip, and a window
  narrowed while editing leaves the editor). In the editor, wider than that, no column folds and the
  minimums are not applied, so every column can be a drop target.
- The rule is the pure function `foldColumns` (`layout/fold.ts`, tested in `test/fold.test.ts`);
  `app/layout/useFoldState.ts` measures the window (`layout/useWidth.ts`; a reading of 0, a minimised window, keeps the last width) and `layout/Columns.tsx` draws what it returns.

## Theming

The rules for using these tokens and components, and the values the UI touch-up moves them to, are
in [22, UI design principles](22-ui-design-principles.md#colour-and-tokens).

Design tokens (colour, type, spacing, radius, motion) are CSS custom properties. Themes are
token sets; light, dark, and high-contrast ship by default. Fonts are user-selectable,
including ligatures for code.

**Icons (implemented):** every icon is a [Lucide](https://lucide.dev) line icon from
`lucide-react` (pinned in `apps/desktop/package.json`), the same thin, rounded style as
ChatGPT's and Claude's apps. One stroke width is set for all of them in `main.tsx`
(`LucideProvider`), and their size follows the text around them (`.lucide` in `styles/primitives.css`),
so they scale with the interface. Icons beside a label are hidden from screen readers; a
button with only an icon (`.icon-only`, such as a panel's close button) carries an
`aria-label` and a tooltip. Project glyphs, the send button, tool-call states (spinner, check,
cross), panel and title-bar actions, Settings sections, and daemon and update controls all use
them; there are no text symbols or hand-drawn SVGs left for controls.

**Selects (implemented):** `components/Select.tsx` replaces native `<select>` elements, which
cannot be themed: a raised button showing the choice and a floating list (rendered above
dialogs so nothing clips it) with a check by the selected option and optional descriptions.
It follows the WAI-ARIA select-only combobox pattern: arrow keys, Home/End, and Page Up/Down
move; typing jumps to a matching option (also on the closed control, like a native select);
Enter or Space chooses; Escape or a click outside closes without closing the dialog around
it. Settings, the context breakdown's agent picker, and the Hugging Face quantisation picker
use it.

**Theme (implemented):** Settings → Appearance → Theme picks System (the default, following the
operating system and its changes), Light, or Dark. `settings/settings.ts` sets `data-theme` on the root
element and `packages/ui/src/styles/tokens.css` keys the light tokens on `:root[data-theme="light"]`; the command
palette's *Switch to light/dark theme* flips it. Mod panels pick up the tokens when they open.

**Mod frames (implemented):** a mod panel's sandboxed frame is built with the tokens and the theme
the app has at that moment (`mods/ModFrame.tsx`); those tokens are opaque in every theme and
transparency mode (the frame's body is transparent, so it shows the pane it sits on): `color-scheme` is `dark` or `light`, the app's
resolved theme (never `light dark`), so a mod's native controls (selects, checkboxes, scrollbars)
match the app instead of the operating system, and the frame body's padding is `--space`. A frame
opened before a theme switch keeps its old scheme and tokens until it is reopened. A frame's requests to the daemon (pets) made before the app has connected wait for the connection (up to 30 s) instead of failing. The contract is
unchanged: the same tokens (`THEME_TOKENS`) and bridge messages. The bundled Imperium Nursery
fills its frame with one scroll owner (its own panel; the frame document and the room do not
scroll), wraps its controls bar into one column under 220 px, styles its selects with the
tokens, and draws pets smaller only when their whole boxes (sprite plus label) would not fit the
room (labels keep at least 72 px while they can, and sprites never go below 30 %); the room is
made taller for two to eight pets so that they, and a spare box to walk into, fit at 70 % (50 %
from five pets), so a fifth pet does not halve the others; the panel scrolls instead. When the room
has space at that minimum size, new and wandering pets are placed where their boxes stay clear of
the others; a very crowded room cannot guarantee it, and pets that walk past each other may
overlap briefly.

**Tokens (implemented):** every colour, size, radius, shadow, duration and layer in the app's CSS
comes from `packages/ui/src/styles/tokens.css`; components never use a raw value. Lengths derive from one unit,
`--px` (one CSS pixel at 100 % UI scale, because `html` is `15px * --ui-scale`), so Settings →
Appearance → UI scale zooms everything. Spacing, row and control heights also multiply by
`--space-scale` (density). Values below are at 100 % and comfortable density.

| Group | Tokens |
| --- | --- |
| Type | `--font-ui` (Inter Variable, bundled with `@fontsource-variable/inter`), `--font-code`; six sizes `--fs-xs` 11, `--fs-sm` 12, `--fs-md` 13 (controls, rows, labels), `--fs-base` 15 (prose), `--fs-lg` 17, `--fs-xl` 22 px, plus `--fs-prose` and `--fs-code` (the prose and code sizes times the user's scales); `--fw-regular`, `--fw-medium`, `--fw-semibold`; `--lh-tight`, `--lh-ui`, `--lh-prose`; `--tracking-caps` |
| Spacing | `--sp-1` to `--sp-8` on 4 px steps (4, 8, 12, 16, 24, 32, 48); `--space` is `--sp-2` |
| Sizes | `--control-h-sm` (24 px at every density), `--control-h` (32 px, floor 24, and 44 through `--touch-min` under a coarse pointer), `--control-h-lg` (40 px), `--row-h` (a row, menu or navigation item is a control tall), `--icon-sm`, `--icon`, `--icon-lg`, `--panel-header-h`, `--dialog-gutter`, the column minimums `--col-min-*` and `--sheet-w` |
| Radii | `--radius-xs` 6 (badges, keys), `--radius-sm` 8 (inputs, menu items), `--radius` 12 (cards, rows, menus), `--radius-lg` 16 (dialogs, panes), `--radius-xl` 22 (the composer, sheets), `--radius-full`; radii follow the UI scale, not density |
| Elevation | `--elev-1` to `--elev-3`, used only by floating things (menus, popovers, dialogs, sheets), `--scrim`, and `--surface-overlay` (floating surfaces are one step lighter in dark mode, where a shadow barely shows) |
| Motion | `--dur-fast` 120 ms (hover, press, colour), `--dur-base` 200 ms (menus, popovers, sheets, folding a panel), `--dur-slow` 300 ms (dialogs), `--ease-standard`, `--ease-exit`, `--ease-enter` (emphasized decelerate, for dialogs and sheets arriving); `--dur-pulse`, `--dur-spin` and `--dur-spin-fast` for the looping dots and spinners |
| Layers | `--z-raised`, `--z-sticky`, `--z-overlay`, `--z-popover`, `--z-tour`, and the workspace's own `--z-divider`, `--z-drop`, `--z-edge`, `--z-sheet` |
| Colour | `--bg`, `--surface`, `--surface-raised`, `--surface-sunken`, `--surface-hover`, `--surface-active`; `--border` and `--border-strong` (decorative) and `--border-control` (3:1 or more, for the edges of inputs, selects, checkboxes and switches); `--text`, `--text-muted`, `--text-subtle`; `--accent`, `--accent-hover`, `--accent-soft`, `--accent-ink`, `--accent-text`, `--focus`; `--danger`, `--ok`, `--warn` with `-soft` washes; the context chart's `--ctx-*` set (data colours, exempt from the one-accent rule) |

`--panel`, `--fg`, `--muted`, `--space` and `--radius` are the names UI mods read
([06](06-extensibility.md#ui-mods)); they keep their meaning for good. No other alias remains.
The title-bar wordmark is the one gradient on a component (`--wordmark`). `--bg` is `#040813`
(dark, Blue) and `#e7f0fc` (light, Blue), and each other colour has its own (`settings/colours.ts`);
the loading screen (`boot.css`), `main.rs` and, for the default dark one, `tauri.conf.json` repeat
them (`test/boot.test.ts`). The surface tokens (`--bg`, `--surface`,
`--surface-raised`, `--surface-sunken`, `--surface-overlay`, `--code-bg`) are opaque, because mod
frames, the native window and every `color-mix` read them.

**Palettes (implemented):** fourteen colours (`settings/colours.ts`), each with a dark and a
light palette. Settings → Appearance has two rows of the same swatches, *Background* and *Accent*,
painted for the theme in use; one background serves both themes, and Blue is the default for people
who never chose one. A palette is one token set in `tokens.css`:
the opaque surfaces, the backdrop with its glows, the glass tints, the link, the wordmark and, in
light, the text, borders, state layers and the ink the white accent inverts to. The default of each
theme is the theme's own block; the others are `:root:where([data-dark="…"])` and
`:root[data-theme="light"]:where([data-light="…"])`, so they weigh what the theme does and reduced
transparency and the coloured accents still win. `settings.ts` sets `data-dark` and `data-light`
on the root (both, always) from the settings `darkPalette` and `lightPalette`; a document without
them, or naming a palette this version does not have, gets the defaults (`palettesOf`). The choice
applies at once. For the next start it is remembered beside the theme (`imperium.palette.dark` and
`imperium.palette.light` in local storage): `boot.js` sets the two attributes before the first
paint, `boot.css` has each palette's `--bg`, and `main.rs` reads the saved palette for the native
window's background, so no other colour shows first. The picker's swatches are pictures of each
palette's glow over its ground (`palettePreview`). The names, labels and `--bg` values are in
`settings/palettes.ts`; `test/tokenContrast.test.ts` runs every contrast check on every palette, and
`test/boot.test.ts` holds the copies together.

**Colours and state (implemented):** A row
under the pointer, with keyboard focus, or pressed paints a state layer, `--state-hover`,
`--state-focus` or `--state-press` (8, 10 and 12 % of white in dark; 6, 8 and 10 % of navy in
light); `--surface-hover` and `--surface-active` are the hover and press layers under their old
names. A selected row paints the wash `--accent-soft`. `--selected-hover` and `--selected-press`
are defined to replace the wash under the pointer and on press, so that a state layer is never
stacked on it, and `--state-focus` for an unselected row with keyboard focus; these three are
defined and contrast-checked but not applied yet (see *Defined, not yet applied* below). Links
read `--link`.
The other values a stylesheet may not spell out are `--opacity-faint`, `--opacity-disabled` and
`--opacity-rest` (the only opacities besides 0 and 1), `--tracking-caps` and `--tracking-brand`
(the only letter-spacings) and `--stroke-bold`; `test/styleTokens.test.ts` fails on a literal
opacity, letter-spacing or blur radius as it does on a literal colour.

**Accents (implemented):** thirteen. White is the default: a white fill with navy ink in dark, a
navy fill with white ink in light. Because white cannot say "link" or "selected" by hue, links use
`--link`; a selected row is today the wash alone (10 % of white in dark), and gains a 2 px accent
bar and medium weight with the rails. The twelve colours keep their fills;
their text and focus values were re-tuned for the navy and ice surfaces. Each accent has a dark and a light
value (fill, hover, wash, the two selected layers, ink, accent text, focus) under
`:root[data-accent="…"]` and `:root[data-theme="light"][data-accent="…"]`; `settings.ts` sets
`data-accent` rather than writing colours inline, so the light theme's values win. A settings
document from before white was the default has its saved cyan moved to white once
(`settings/appearance.ts`, `migrateAccent`; settings are saved whole, so a saved cyan cannot be told
from the old default); cyan stays a choice, and any other saved accent is kept.

**Glass (implemented):** the app paints its own backdrop on `.app` (`--backdrop`: soft lights over
a gradient, every stop between `--backdrop-lo` and `--backdrop-hi`), and its chrome is a tint over
it. `packages/ui/src/styles/glass.css` is the whole list of what is glass, in four tiers; a
surface it does not name stays on its opaque token.

**The backdrop is painted as one picture.** WebKit, the engine on macOS and Linux, draws every
layer of a gradient stack again on the processor whenever a translucent pane over it repaints.
With the nine layers of a palette that took 59 to 65 ms a frame at two device pixels per pixel
while a Markdown preview scrolled and loaded its images, against 17 ms with a flat backdrop. So
the desktop (`apps/desktop/src/app/backdrop`) draws the same stack once and gives `.app` the
result as a single inline `background-image`. Chromium takes 17 ms either way.

- **What is drawn.** The computed `background-image: var(--backdrop)`, so the theme, the palette
  and the thinned ground of native glass are all in it. A picture is a PNG `data:` URL: the
  content security policy allows no `blob:` image.
- **Two pictures.** First a small one: the window's shape, at most 640 × 360 pixels, stretched
  by `background-size: 100% 100%`. It is drawn on the window's own thread, where WebKit also
  encodes and decodes it: about 26 ms, where a picture of the window's own size stalled the
  window for 110 ms (1440 × 900) to 265 ms (2560 × 1440). Then the full one: a pixel for every
  device pixel of the window, whatever its size and the screen's density, with no cap. A worker
  draws and encodes it on an `OffscreenCanvas` and it replaces the small one when it is ready.
- **Where there is no full picture.** An engine without `OffscreenCanvas` in a worker keeps the
  small picture; Playwright's WebKit on Windows is one, so there the full picture is not tested
  and WebKit's figures are the small picture's. A size the canvas refuses also keeps it.
- **Cost of the full picture** (Chromium, Windows). It is drawn, encoded and decoded off the
  window's thread, so the time to the swap is a wait with the small picture up. The swap itself
  is on the window's thread: the frame that first paints a large picture is long, as the last
  column shows. Only the latest request is drawn: a newer one ends the worker drawing an older
  one, so repeated resizes do not queue pictures.

  | Window, device pixels | Time to swap | `data:` URL | Longest frame at the swap |
  | --- | --- | --- | --- |
  | 1440 × 900 | 57 to 76 ms | 1.8 MB | 17 ms |
  | 2560 × 1440 | 150 to 200 ms | 4.9 MB | 33 to 67 ms |
  | 2880 × 1800 (1440 × 900 at 2) | 200 to 270 ms | 6.7 MB | 33 to 50 ms |
  | 3840 × 2160 | 320 to 420 ms | 10.3 MB | 50 ms |
  | 5120 × 2880 (2560 × 1440 at 2) | 560 to 740 ms | 17.5 MB | 120 to 220 ms, where a frame of that page took 83 ms |
  | 7680 × 4320 (3840 × 2160 at 2) | 1.4 to 1.8 s | 36 MB | 180 to 220 ms, where a frame took 183 ms |

  Chromium's PNG encoder is fast and loose: WebKit's makes a 2560 × 1440 picture 0.85 MB.
  Lossless WebP (`convertToBlob({ type: "image/webp", quality: 1 })`) was measured as well: 2.5
  times smaller (13.8 MB at 7680 × 4320) and 2.3 times slower, identical when opaque, but over
  native glass its mean step rose from 0.73 to 1.23, so the picture stays a PNG.
- **When.** 150 ms after the stack and the window's size last changed. A change of the stack
  (theme, palette, window transparency) drops the picture at once, so the stylesheet's gradients
  show the new look until the next picture is ready; a resize keeps the picture, stretched, until
  the size settles. A move to a screen of another density draws the full picture again
  (a `resolution` media query, asked again after each change). `.app` has `data-backdrop="small"`
  or `"full"` while that picture alone is what it paints, and each picture leaves a
  `performance.measure` entry (`backdrop-picture`, `backdrop-picture-full`) with its size.
- **The swap.** Over an opaque backdrop a new picture is painted over what was there (the old
  picture, else the gradients) for two frames before it is painted alone, so no frame is without
  a backdrop. Over native glass it is never layered: two see-through layers are denser than one
  (a ground of 0.5 becomes 0.75), which would itself be a flash. It is set alone, already decoded.
- **The gradients stay the rule.** They paint until the first picture is ready, with a flat
  backdrop (reduced transparency, forced colours: there is no picture), in the preview in
  Settings → Appearance, and for any stack the reader refuses or the canvas fails to draw (tried
  again when the look or the size changes). The reader takes what the palettes use: an ellipse
  sized in percentages or `closest-side` and placed in percentages, a line at an angle in
  degrees, and stops in percentages whose neighbours a canvas mixes as CSS does.
  `test/backdropPicture.test.ts` holds every palette's stack to that.
- **Parity.** `e2e/backdrop.spec.ts` compares the window painted both ways in every palette of
  both themes at 1, 1.5 and 2 device pixels per pixel, and over native glass with the ground
  thinned by half and wholly, for each picture. Per pixel it takes the largest step of any
  colour channel, of 255, and holds the largest of all pixels and their mean.

  | Picture | Allowed, opaque | Measured, opaque | Allowed, native glass | Measured, native glass |
  | --- | --- | --- | --- | --- |
  | Full (Chromium) | 6, mean 0.75 | 4, mean 0.35 | 6, mean 1.5 | 4, mean 0.73 |
  | Small (Chromium) | 8, mean 1.25 | 5, mean 0.94 | 8, mean 1.75 | 6, mean 1.21 |
  | Small (WebKit) | 8, mean 1.25 | 4, mean 0.51 | 8, mean 1.75 | 5, mean 1.05 |

  Neither the gradients nor a picture is dithered, and the stretch only softens the bands.
- **Frames while a preview scrolls** (WebKit, the small picture, at two device pixels per
  pixel): 19 ms, against 59 to 65 ms with the gradients and 17 ms flat; at one device pixel per
  pixel 14 ms, as flat.

| Tier | Token | Used by | May sit over | Blur |
| --- | --- | --- | --- | --- |
| 0 | `--glass-0` | the reading surface: the session column | the backdrop only | none |
| 1 | `--glass-1` | panes: the title bar, the rails, the connection banner, a detached panel's window | the backdrop only | none |
| 2 | `--glass-2` | raised: cards, the plan, the queue, permission and question cards, the session drawer, the docked composer | a pane; it scrolls with its content and nothing scrolls under it | none |
| 3 | `--glass-3` | floating: menus, select lists, tooltips, dialogs, sheets, toasts, pickers, tips, *Jump to latest* | anything | `--glass-blur-3` (36 px) |

The backdrop is five lights and three soft shapes (two rings and a beam, in the lights' colours)
over a near-black (dark) or near-white (light) ground, placed so that every pane has both a light
and ground behind it: the top-left and bottom-left of the left rail, the upper middle of the
session column, and the top-right and bottom-right of the right rail. The pane tints are thin (by
default, dark: 52 % for tier 0, 49 % for tier 1, 60 % for tier 2; light: 56, 54 and 63 %; the
glass slider moves them), so the lights are seen through every pane, the session column included. A raised surface
is lighter than the pane under it wherever the backdrop is (the test asserts it at both ends). How
thin a tint may be is set by the contrast table: in light the status colours and the coloured
accents' text were darkened by about 8 % to make room for the deeper lights.
Tiers 0 to 2 are plain tints, because only a pane or the fixed backdrop is ever behind them; tier
3 may have anything behind it, so it is near-opaque (92 % by default, never under 90 %) and the only tier with
a `backdrop-filter`. The composer is docked (the transcript ends at its top edge), so nothing is
blurred at rest and there is no floating tier 2. `--glass-edge` and `--glass-shine` are the edge
and the top highlight of a glass sheet, and `--pane-gap` the gutter between panes (the shell
adopts both with the pane layout). Text never sits on the backdrop itself.

**Transparency (implemented):** Settings → Appearance → Transparency picks System (the default),
Glass or Reduced. `settings.ts` sets `data-transparency` on the root to `glass` or `reduced`;
System is reduced when the operating system asks for less transparency
(`prefers-reduced-transparency: reduce`) or more contrast (`prefers-contrast: more`), and follows
changes to either. Under forced colours the mode is always reduced, whatever was chosen
(`settings/appearance.ts`, `resolvedTransparency`, and a `forced-colors` rule in the token file,
so it holds before any script runs). Reduced gives every glass token its opaque partner
(`--glass-0` and `--glass-1` are `--surface`, `--glass-2` is `--surface-raised`, `--glass-3` is
`--surface-overlay`), makes the backdrop flat (`--bg`) and turns `backdrop-filter` off everywhere,
so no component branches on the mode and the layout does not move.

**Native glass and the two sliders (implemented):** Settings → Appearance has *Window
transparency* and *Glass transparency*, each 0 to 100 %, saved as the fractions
`windowTransparency` and `glassTransparency` (defaults 0.1 and 0.8; `settings/glass.ts` is the
pure part). `settings.ts` writes the fractions in effect on the root as `--window-t` and
`--glass-t`, and `tokens.css` computes from them the ground's opacity (`--backing-alpha`, which is
1 less the window fraction) and each tier's alpha. The glass slider's factors are its clamps: at
100 % tiers 0 to 3 keep 40, 36, 50 and 90 % (dark) or 45, 43, 54 and 90 % (light). A small
picture of the window under the glass slider (`GlassPreview`) is painted with the same tokens and
follows both.

The window slider has a safe limit, 15 % (`WINDOW_SAFE_LIMIT`), marked by a tick on its track. Up
to it every text keeps its contrast over any desktop and the two sliders do not touch each other.
Past it, by the owner's decision ([22](22-ui-design-principles.md#surfaces-and-elevation)), the
slider goes on to 100 %, where no ground is left; Settings then shows the warning *Above 15%, some
text may be hard to read over bright or busy desktops.* (a `warn` `Notice`), and `--glass-floor`
holds tiers 0 to 2 at no less than twice the amount past the limit, up to 70 %, which keeps body
text at 4.5:1 and secondary text at 3:1 over a white or a black desktop. Past the limit nothing
else is checked.

- *Window transparency* above 0 asks the shell for the native effect: the command `window_glass`
  (`src-tauri/src/window_glass.rs`) applies Acrylic on Windows 11 from build 22523 (where it is
  drawn through the system backdrop, without the resize and drag lag of the older call), Mica on
  builds 22000 to 22522, and vibrancy (`UnderWindowBackground`) on macOS; it clears the window's
  and the webview's background, and answers whether the effect is on. Only then does `settings.ts` set
  `data-native="on"`, which makes the page's own base transparent (`glass.css`) and lets
  `--backing-alpha` thin the backdrop's ground, so the blurred desktop shows through the ground,
  then the lights, then the panes. On Linux, an older Windows, in a browser, in a detached panel's
  window, or after any failure, the answer is no and the window stays solid; at 0 the effect is
  turned off and the window is painted solid again. macOS needs Tauri's `macos-private-api` for a
  transparent window (`tauri.conf.json`, `Cargo.toml`).
- Reduced transparency (the setting, or the operating system's under *System*, or forced colours)
  makes both sliders 0, turns the native effect off and follows changes while the app is open.
- For the next start the main window's `settings.ts` remembers what was in effect
  (`imperium.glass`, `imperium.window`, `imperium.native`); `boot.js` sets the two properties and
  `data-native` before the first paint, accepting only plain fractions. A detached panel's window
  shares that storage and is always solid, so it does not write them.
- The shell answers later than it is asked. `settings.ts` keeps what it knows in one record (the
  shell's last answer, what it was last asked, what is wanted now) and applies each answer to
  what is wanted when it arrives, so a slider moved meanwhile keeps its new value.
- Not verified here: how Acrylic looks over a real desktop (the machine's screen could not be
  captured), and macOS at all.

**Contrast (implemented):** `test/tokenContrast.test.ts` computes, for both themes, all thirteen
accents and both transparency modes, every opaque surface and the worst case of every glass tier
where it may sit: tiers 0 and 1 over the brightest (dark) or darkest (light) stop it parses from
`--backdrop`, tier 2 over those two composites and over tier 3 (a card in a dialog), and tier 3 over
pure white (dark) or pure black (light). On each it requires 4.5:1 for the three text colours bare
and under every layer a row paints (wash, hover, focus, press, selected-hover, selected-press), for
accent text on the selected layers, and for `--danger`, `--ok`, `--warn` and `--link`; 3:1 for the
focus ring and control edges; and 4.5:1 for accent ink on the fill and its hover. It also fails if
a backdrop stop is outside the two bounds, if a glass token is not its opaque partner in reduced
mode, and if a token a mod frame is built with is translucent or reads a glass token. In dark the
context breakdown's data colours stand 3:1 off every surface. `--danger`, `--ok` and `--warn` also
reach 4.5:1 as text on their own soft fills (`--danger-soft`, `--ok-soft`, `--warn-soft`) over every
row. The same checks run at the corners and midpoints of both sliders, the window slider up to its
safe limit, with a pure white and a pure black desktop behind the ground, in every palette. Past
the limit a separate test asserts only what is kept: over ten settings up to 100 %, body text is
never under 6.28:1, and muted and subtle text never under 4.13 and 3.64 (it also fails if subtle
text ever reaches 4.5:1 there, which would mean the limit can rise). Within the safe range, with the white accent the
lowest ratio of a text colour (subtle text on a selected, pressed row) is 4.64 (Mint, the window slider at its safe limit and the glass slider
at 100 %, a black desktop); the lowest of all is accent-coloured text on a selected layer, which
the coloured accents just clear: 4.51 (blue, Navy with solid panes) and 4.54 in light (teal,
Peach).

**Defined, not yet applied:** this stage sets the tokens and the glass tiers; the shapes follow
with the components and panels. No stylesheet reads `--selected-hover`, `--selected-press`,
`--state-focus`, `--code-bg`, `--glass-shine`, `--pane-gap`, `--radius-xl` or `--ease-enter` yet,
and a selected row has no accent bar or heavier weight and keeps the wash when hovered.

**Blur cost (measured 2026-12-13):** frame intervals while a reply streams (a delta every 30 ms)
in headless Edge on an RTX 5080 at 240 Hz: at 1440 × 900 and 3840 × 2160, glass and reduced both
have a median of 4.2 ms and a 95th percentile of 4.3 to 8.3 ms, at rest (nothing is blurred) and
with a dialog open over the streaming transcript (the one blurred layer). The budget is 16.7 ms.
Not measured: an integrated GPU, and WebKitGTK on Linux, where it is also unverified that
`backdrop-filter` renders.

**Shared components (implemented):** plain React and CSS. The components live in `@imperium/ui`
(`packages/ui/src/components`, exported from `packages/ui/src/index.ts`) so the phone can use them;
the desktop's `components/` keeps one-line re-exports so its imports did not change. Their rules
are in `styles/primitives.css` (the dialog, menu, popover and info tip rules in
`styles/dialog.css`). A component takes `className` for layout only, never colour or size, and has
a render test in `packages/ui/test/components.test.ts`.

- **Button:** a native `<button>` styled by element and class: `primary`, `ghost`, `danger`, the
  default (secondary), and `small`. The variants and a plain `<button>` are pills
  (`--radius-full`); the bare ones paint the state layers (`--state-hover`, `--state-focus` on
  keyboard focus, `--state-press`), a raised one lightens its own surface. **IconButton** (`<IconButton icon label tooltip?>`) is the
  only way to draw an icon-only button: `label` is required by its type and becomes the
  `aria-label` and the **Tooltip**, which shows after 400 ms of hover and at once on keyboard focus
  (`role="tooltip"`, `aria-describedby`).
- **Field** wraps an input, textarea or **Select** with a label, a hint and an error; inputs and
  textareas are styled as elements. **Select** and **Switch** follow the WAI-ARIA select-only
  combobox and switch patterns. The checkbox is a drawn native checkbox (a `--border-control`
  edge, an accent fill and a masked check); the chip is a pill toggle (`aria-pressed`).
- **Tabs** follow the WAI-ARIA tabs pattern (arrows, Home and End); **Menu** is a trigger plus
  items with an icon, a label, an explanation drawn under the label, a shortcut, separators and
  danger items, and follows the menu button pattern. `keyNav.ts` in `@imperium/ui` holds the
  roving-focus rules both share. **SegmentedControl** is a small set of exclusive choices drawn as
  one pill (theme, density, transparency) and follows the radio group pattern: one tab stop, the
  arrows move and select.
- **Dialog** (header, body, footer, an optional `DialogNav` column) traps focus, closes on Esc and
  on a click on the scrim, returns focus to its trigger and is a full-screen sheet below 600 px.
  Settings, the environment window, the model configuration dialog, Connectors and the command
  palette use it; the tour keeps its own card because it is not modal. Only the topmost dialog
  closes on Esc. **ConfirmDialog** is the dialog as a WAI-ARIA alert dialog for a question that
  must be answered before an action goes on: a title, the message that describes it, Cancel
  (focused first) and a verb that names the outcome (*Rotate token*, *Save anyway*), a danger
  button for an action that destroys or exposes something. `useConfirm()` gives a handler a
  promise of the answer. The app never uses the browser's `window.alert` or `window.confirm`
  (`test/nativeUi.test.ts` scans for them).
- **ToastHost** is the stack of toasts in the window's bottom-right corner, with the model
  downloads card under it (`shared/FailureToasts.tsx` places it over the composer's send button
  when that would be covered). A failed action with no place of its own (a send, a rename, an
  export, a subagent call) is a danger toast titled with what failed (*Could not send the
  message*) and the error's own words; so are GitHub automation failures. A failure is
  `role="alert"` and stays until dismissed, as the alert it replaces did; any other toast is
  announced by the stack's polite live region, which is in the page before anything arrives, and
  leaves after 15 s, a time that stops while the pointer is on it or focus is in it. Each has
  *Dismiss* and at most one action.
- **InfoTip** is a small ⓘ button that opens a floating note beside it, for an explanation that
  used to live in a native `title`: a disclosure (`aria-expanded`) whose note is a non-modal
  dialog that takes focus, stays until dismissed and closes on Esc or Tab (focus returns to the
  button, so a dialog's focus trap holds) or a press outside. **Meter** is a measurement in a
  range (`role="meter"` with its value text, classes `ui-meter*`): a label and the reading in
  words over a track whose fill takes the warning tone past `high` and the danger tone past
  `danger`.
- **ApprovalCard** is the one card for a decision the user is asked for, in a transcript, the
  Approvals panel and the phone: who asks, what (the exact command or text in a code well), its
  scope, *Details*, then *Allow* and *Deny*, with the "always" choices one step away under
  *Always…*, each with its effect in words. An answered card names the decision (*Allowed once*,
  *Always allowed*, *Denied*). The Approvals panel and the transcript's permission prompt use it.
- **Table** (`.table`, with a compact variant) and **Card** (`.card`, `.card.interactive`) are CSS
  classes. **Badge** has the tones neutral, accent, ok, warn and danger; **EmptyState**,
  **LoadingState** (a spinner shown after 300 ms, so fast loads do not flash) and **Notice**
  (`info`, `ok`, `warn`, `danger`, with an icon; failures are `role="alert"`) replace bare
  paragraphs; **Kbd** draws a key chord. A Badge's `title` is never a native title: it is
  visually hidden text inside the badge (read in browse mode, and part of a button's name when
  the badge sits in one) and a **Tooltip** on hover, keyboard focus and a tap. A badge with one
  joins the Tab order, unless it sits in a control (`focusable={false}`). The waiting status line's
  model and its *Stop* explanation are tooltips too.
- **Names (the copy table, `COPY` in `packages/ui/src/copy.ts`):** the background service is
  *Imperium Core* (not imperium-core, imperiumd or daemon); a permission or approval decision is
  *Allow* / *Deny* (not Approve / Decline); the themes are *Dark* and *Light*; the panel with id
  `projects` is *Environments*. Ids do not change. A view that names one of these reads it from
  the table; views still using an older word change with their stage of the UI plan.
- **Row tools and the ⋯ button:** a row's edit and remove tools (`.row-tool`) are hidden until the
  row is hovered or holds focus. A row's single ⋯ button (`.row-more`) and a panel header's ⋯
  menu rest at `--opacity-rest` instead, so they can be found without hovering. Under a coarse
  pointer every control is always shown.

**Motion (implemented):** menus and popovers enter over `--dur-base` with a fade, and a 3 px rise
when they open downward (one that opens above its trigger only fades); tooltips and scrims fade
over `--dur-fast`; sheets slide in over `--dur-base` and dialogs rise in over `--dur-slow`; folding
a panel and the chevron that turns with it use `--dur-base`; hover and press colour changes use
`--dur-fast` with `--ease-standard`; dialogs, sheets, toasts and info tips enter with `--ease-enter`.
A queued message rises in, as a transcript entry does. An environment or session row fades in only
when it joins a list that is already showing (`shared/joined.ts`, the `joined` class); the rows a
list starts with, and those of a list that mounts again, appear at once.

A change of view is a view transition: `viewTransition` (`@imperium/ui`, `motion.ts`) runs the
state change inside `document.startViewTransition`, and the old picture of the page fades into the
new one over `--dur-base` (`base.css`, `::view-transition-old(root)` and `-new(root)`). It is used
for choosing a session or the new-session view, a dialog's navigation (Settings, the model and
environment windows), `Tabs`, and a dialog or sheet closed with Esc, its close button or its
scrim, which is how those leave without staying mounted. It is only for swaps that keep their
layout: folding a panel moves the panels below it, and a cross-fade would show them twice, so the
fold happens at once and a body the user just unfolded fades in over `--dur-base`
(`.panel.unfolded`). A transition overtaken by a newer one is skipped by the browser, and its
rejected `ready` promise is handled. Only opacity moves; the
state change waits one frame for the browser to take the old picture, the new view is live from
its first frame, and the pictures never take the pointer. Where the web view has no View
Transitions API, the page is hidden or motion is reduced, the change simply happens. Anything
else that unmounts (a menu, a tooltip, a toast, a dialog closed by its own footer button) still
leaves at once. With reduced motion (the operating system's preference, or Settings → Appearance → Reduce
motion, which sets `.reduce-motion` on the root; a mod frame gets the same class on its root,
so the nursery stops roaming for either; the class is applied when the frame is built, like the tokens) `base.css` turns off every animation and
transition and smooth scrolling, so nothing moves and elements settle in their final state at
once; a switch's knob and a chevron jump to their new position.

### Loading screen and no white flash (implemented)

Between launching the app and the first panel render (reading the saved settings and layout
takes a moment) nothing shows white:

- **Loading screen:** `index.html` carries a themed screen with the Imperium mark and a
  spinner, styled by the linked `public/boot.css` (never an inline `<style>`: Tauri would add a
  style nonce to the release CSP and turn off `'unsafe-inline'` for every other inline style). `aria-busy` is set on `<body>` and the
  screen is `role="status"`. `src/shared/boot.ts` fades it out (180 ms) once `App` has mounted and the
  panels have rendered, not merely when the script loads; an 8 s fallback removes it regardless,
  so it can never stick. With reduced motion the spinner is static and the fade is instant.
- **Theme before the daemon (or settings) is read:** `settings/settings.ts` remembers the chosen theme in
  `localStorage` (`imperium.theme`); the linked `public/boot.js` sets `data-theme` from it
  before first paint. When the webview has nothing remembered (first launch after an upgrade,
  cleared data), `main.rs` seeds that key from the saved `settings.json` with an initialization
  script, with both palettes (only names this version knows) and, where nothing is remembered, the
  two transparency sliders (`seed_script`). With "System", `prefers-color-scheme` decides. The
  loading screen uses the palette's accent (`#ffffff` dark; in light, the palette's ink).
- **Native window:** the configuration makes the main window `transparent`, so it can become
  glass later, and gives it no `backgroundColor`: the shell (tauri-runtime-wry) repaints a
  transparent window's surface with its build-time colour on every redraw, under the page, and a
  run-time change never reaches that, so a colour there would tint the glass of every palette.
  The start-up sequence is:
  1. `main.rs` builds the window hidden, with the script that seeds the first-paint keys.
  2. `paint_background` reads the saved theme and palette from `settings.json` (the window's
     system theme under "System") and sets the window's erase colour and an opaque webview
     background to that palette's `--bg`. The window is then shown: the first frame is solid.
  3. `boot.css` and `boot.js` paint the loading screen in the same colour; `boot.js` may already
     set `data-native="on"`, but the webview behind the page is still opaque, so nothing shows.
  4. When the settings have loaded, `settings.ts` asks the shell for native glass
     (`window_glass`, below) if the window slider is above 0 and transparency is not reduced.
  5. The shell applies the material, stops filling the window's background and makes the
     webview's clear, and answers; only then does the page thin its ground.
  Turning glass off runs step 2 again. Neither the operating system's white nor the bare desktop
  appears at any step. Detached panel windows pass the
  current theme's background when created and show the same loading screen, since they load the
  same page. Settings, Connectors, and environments are dialogs inside the main window; mod
  panels are frames that inherit the theme tokens.

### Quiet interface (implemented)

Panels and windows show their content and at most one primary action; everything else is one
click away, never removed.

- **Panel headers:** every header is one height (`--panel-header-h`, a control plus 8 px, following
  density), with the fold chevron, the title (13 px semibold), the primary action, and one ⋯ menu
  (`Menu`, the same menu button session rows use) that stays invisible until the header is
  hovered or holds focus (always shown on touch screens). The menu lists the panel's own
  secondary actions (`PanelSpec.menu`) first, then *Collapse all / Expand all in this column* on
  a stack's first panel, the *Move…* entries (the keyboard alternatives to dragging, see
  [moving panels and modules](#moving-panels-and-modules-implemented)), *Open in its own window*,
  and *Close panel* (`layout/panelMenu.ts`).
  Header actions are small icon-only buttons with an `aria-label` and tooltip: *+* for New
  environment and New session (beside the Sessions sort), the sliders for *Configure models*.
- **Title bar:** a flat strip with the wordmark (the one place the chrome gradient stays), the
  connection state and the version; the [model browser](#model-browser-implemented), *Local models*
  (the [model configuration dialog](#model-configuration-dialog-implemented) on its Local models
  page), Connectors, Plugins, the panel editor toggle and Settings are one group of `IconButton`s, each with a tooltip that also shows on keyboard focus. A project layout is marked
  with an accent `Badge`.
- **Window frame:** *Settings → Appearance → Window frame* is **System** (default) or **Imperium**
  (`windowFrame`), read before the main window is built, so it applies at the next start. On Windows
  the system decorations go (the shadow keeps the resize edges) and the title bar ends in minimise,
  maximise or restore and close; close asks about unsaved files like the system button. On macOS the
  traffic lights stay over an overlay title bar. Linux offers only System, and detached panel windows
  always keep the system frame. The bar's empty parts drag the window and double-click maximises it.
  The snap layout flyout is not offered on the maximise button (Win+Z and drag to an edge remain).
- **Launch focus:** once the panels have rendered, the app asks for document focus and moves it to
  the app's root element (`useLaunchFocus` in `shared/useWindows.ts`) unless a field already has it,
  so Ctrl+, and Ctrl+K do not need a click first. Only the web view's own focus is requested; if
  the web view lacks operating-system focus the shell asks for it: the Tauri shell (`src-tauri/src/main.rs`)
  calls `set_focus` once on each window it builds, right after `show`, so the OS gives the window
  (and its web view) keyboard focus at launch. It is a single call at creation, not repeated on
  events, and the login-time background run builds no window, so it never takes focus.
- **Rows:** a row's secondary actions show on hover or focus: a model row's favourite and hide
  toggles (shown while set), a queued message's *Edit* and *Remove* (*Steer* stays visible), an
  environment folder's remove. Connector rows keep their on/off switch and put *Test
  connection*, *Configure*, and *Remove* in a ⋯ menu.
- **Decisions:** a permission request shows *Allow*, *Deny*, *Deny with a comment…* and *Always…*
  ([permissions](#permissions-implemented)). A paused subagent's view shows *Resume* with *Cancel*
  in a ⋯ menu. The environment window's delete is in its Danger zone section, and
  Settings → Notifications plays its three sounds from one *Play* menu.
- **Tokens:** control heights (`--control-h`, `--control-h-sm`), paddings, icon sizes (`--icon`,
  `--icon-sm`) and type steps (`--fs-xs`, `--fs-sm`, `--fs-md`) are shared custom properties in
  `packages/ui/src/styles/tokens.css`; `.icon-only`, `.small`, `.panel-tool`, and `.row-tool` buttons use them instead
  of one-off sizes.

Every moved action keeps its accessible name: menu buttons follow the WAI-ARIA menu button
pattern (arrows, Home/End, Enter or Space, Escape), and hover-revealed buttons appear when
tabbed to.

## Command palette (implemented)

**Ctrl+K** (Cmd+K on macOS) opens the command palette in the main window and in detached panel
windows; pressing it again closes it. It is the shared `Dialog` (one column, no navigation, near the
top of the window) with one search box over:

- **Actions:** new session, new session in each environment, new environment, Open Settings,
  Open Extensions, Open Extensions, Configure models (the model table), Open Local models, Open model browser,
  switch to the light or dark theme, check for updates, and
  for the open session: compact the conversation, archive or unarchive, pin or unpin. Mods'
  own commands are listed here too, titled `Mod <mod name>: <title>` (the name cleaned to one line of at most
  80 characters) so they cannot pose as the app's own, while the mod is on and one
  of its panels (or the trusted mod itself) is running
  ([palette commands](06-extensibility.md#palette-commands-implemented)).
- **Sessions** by title (with the environment's name), and **Archived sessions** in a group of
  their own; choosing one opens it.
- **Environments:** show one (its sessions and new sessions there), or edit it.
- **Models:** switch the open session's model to any usable model-table row or local model
  (`session.control` `set_model`, as the model selector does); favourites first, hidden models
  left out ([favourite and hidden models](#environments-and-sessions-implemented)).
- **Panels:** open a closed panel, close or detach a docked one, show or dock a detached one
  (the Usage panel among them; mod panels too).
- **Settings:** every section by name (*Settings: Budgets*, *Settings: Keyboard*, …), opened
  directly.

Matching is fuzzy: every typed word must match the title, a subtitle (a session's
environment, a model's details), or a command's keywords, as a substring (best at a word start)
or as letters in order. With nothing typed, the last few commands run lead under **Recent**;
while typing, recently run commands are lifted above equal matches. The last 20 are kept in the
layout document. Arrow keys and Page Up/Down move, Enter runs, Tab and Shift+Tab jump between
groups, Escape (or a click outside, or the close button) closes only the palette (not a window under
it), and the mouse works too. Key hints are `Kbd` chips. Commands with a shortcut
show their current binding (Open Settings: Ctrl+, unless rebound).

**Registry:** `src/commands/registry.ts` holds named command sources; a feature registers one
with `useRegisterCommands(name, build)`, and the palette calls each source when it opens, so
commands always run the feature's current handlers. The app's own commands
(`commands/appCommands.ts`) are built from the handlers the root (`app/wiring/appCommandContext.ts`) already uses for the same
buttons. Ranking and grouping are pure functions in `commands/rank.ts`, tested in
`test/rank.test.ts`. A panel window's palette lists the same commands but sends the chosen one's
id to the main window (a `command` panel-window event), which runs it, records it as recent, and
comes forward; theme changes leave the panel window in front. The shortcuts are listed, and
rebindable, under Settings → Keyboard ([below](#rebindable-shortcuts-implemented)).

## Rebindable shortcuts (implemented)

Settings → Keyboard is a table of the shortcuts: the action, its binding drawn as one `Kbd` chip per
key, and **Change** and **Reset** after a 24 px gap, followed by the fixed shortcuts. **Change** waits for the next key
combination; **Reset** returns one to its default. The rebindable ones are the command palette
(Ctrl+K), Settings (Ctrl+,), stop or resume the session (Ctrl+.), the next and previous session
(Ctrl+PageDown, Ctrl+PageUp; the open sessions in the order the Projects panel lists them, wrapping,
archived ones skipped), and showing or hiding the Environments (Ctrl+Shift+E), Sessions
(Ctrl+Shift+S), Review (Ctrl+Shift+D), Models (Ctrl+Shift+M), Usage (Ctrl+Shift+U) and Files (Ctrl+Shift+F) panels (a
hidden or detached panel is brought forward, a docked one closed); the session and panel
shortcuts work in the main window (not while a dialog is open, and not on a held key), and the palette lists them beside their commands. Every binding here is rebindable; Ctrl+S in the environment and model dialogs saves only without Shift, so Ctrl+Shift+S still reaches the Sessions panel. On macOS Cmd stands for
Ctrl, and a chord is stored as "Mod+Shift+K" so a binding means the same everywhere. Sending
(Enter, Ctrl+Enter), New line, Esc and the palette's own keys are fixed, and the push-to-talk
key keeps its own setting under Chat.

A binding must hold Ctrl (Cmd) or Alt unless it is a function key, so it cannot fire while
typing; Escape, dead and lock keys, and the editing chords (Ctrl+C, V, X, A, Z, Y, Backspace)
cannot be bound. Bindings follow the keyboard layout (they match the character the key types,
not its position), so one made on a layout may sit elsewhere on another. AltGr (Ctrl+Alt on
many Windows layouts) is never read as a shortcut, and Ctrl+Alt with a typed character is
refused, so characters like @ and € keep typing (pressing AltGr while binding says so). Choosing a
push-to-talk key that a shortcut already uses is refused, with a note naming the shortcut. While Change waits for keys, no other shortcut
runs; Esc, leaving the button or switching windows cancels. A combination another action holds, or a fixed use (sending, the
push-to-talk key), is refused with the holder named, so no two shortcuts ever share a key. Only
the bindings the user changed are saved (`shortcuts` in the app settings document), so a later
version's new default reaches everyone who has not rebound that action; on load, saved bindings
for actions that no longer exist, that do not parse, or that now clash are dropped back to the
defaults. The palette shows each command's current binding, and the Settings button's tooltip
follows it.

**Registry:** `src/settings/shortcuts.ts` declares the actions (id, label, description, default) and holds
the pure logic (parsing, matching an event, conflict detection, sanitising what was saved);
`useSettings().shortcuts` is read by the handlers in `app/wiring/useWorkspaceWiring.ts`, `commands/CommandPalette.tsx` and
`panels/SessionPanel.tsx`. A command that has a shortcut names its action (`shortcutAction`) rather
than a fixed key. Tested in `test/shortcuts.test.ts`. Adding a rebindable shortcut is a new entry in
the registry and a handler that asks `triggers(event, settings.shortcuts, id)`.

## New-user tour (implemented)

For a new user, a guided tour walks through the main areas: environments
and Home, the sessions list, the composer, panels and layouts, the command palette, permissions
and approvals, memory, and Settings. Each step is a small card beside a highlighted element
(or centred, for a step about the app as a whole) with Back, Next, and Skip tour. The card is the shared
`.card` floating at `--elev-2`, with a row of step dots (the current step in the accent) above its
title at `--fs-lg`; the highlight is a `--radius` ring in `--focus` and the dimming uses `--scrim`.

- **For new users, once.** How the tour ended (`finished` or `skipped`, and when) is the app
  setting `tour` in the local settings document, so it starts by itself only once. It starts in the
  main window only, once imperium-core is connected and the composer is showing (after eight
  seconds, any panel will do), and never while a dialog or a pending approval is on screen. An install
  whose settings document predates the tour is marked `existing` when loaded, so people updating
  are not shown it (they can still start it). Resetting app settings keeps the setting.
- **Help menu.** The title bar has a *Help* menu (the info icon, before Connectors) with *Take the
  tour*, *Keyboard shortcuts* (Settings → Keyboard) and *About Imperium* (Settings → Updates and about); its
  entries are listed in `tour/helpMenuItems.ts`.
- **Restartable.** *Take the tour* is a command in the palette (keywords: tutorial, help,
  onboarding), an entry of the Help menu and a button in Settings → Updates and about; all close the windows
  over the workspace and start from the first step.
- **Accessible.** The card is a modal dialog named and described by its title and text; focus moves
  to it on each step and stays inside it (Tab and Shift+Tab wrap), Right Arrow (or Enter on the card)
  goes on, Left Arrow goes back, Esc skips, and each step after the first is announced, with its
  text, in a polite live region. Focus returns to where
  it was when the tour closes. It uses no animation.
- **No network and no library.** The tour is `src/tour/Tour.tsx` (the card and highlight, on the
  app's theme tokens) over `src/tour/tourSteps.ts` (the steps and pure logic); it adds no dependency.
- **Declarative steps.** `TOUR_STEPS` in `tour/tourSteps.ts` is a list of `{ id, title, body, target? }`,
  where `target` is a CSS selector (panels have `data-panel`, and the title bar's Model browser,
  Edit layout and Settings buttons `data-tour`). A step whose target is not on screen (no session open for the
  composer, a closed or detached panel) is skipped, in both directions, and the step counter counts
  only the steps that can be shown. Adding a step is adding an entry. The highlight follows its element as the window or any
  container scrolls or the layout changes, and a step whose element goes away is dropped.
- **Never in the way.** While another dialog is open (the palette, Settings, a confirmation) the
  tour hides and leaves keys to that dialog, then returns. If an approval arrives, the tour
  that started by itself hides the same way until none is waiting, then carries on from the same
  step, so the approval is never covered and a first-run user does not lose the tour. A tour the
  user asked for (the palette, Settings → Updates and about) is not hidden by an approval.

Sequencing, skipping missing targets, the persisted outcome, and card placement are pure functions
tested in `test/tourSteps.test.ts`.

**Contextual first-use tips.** The first time a feature is on screen (the composer, the Approvals,
Review, Agents, Browser or Preview panel), a small note appears in the bottom-right corner and says
what it is for. Each tip shows once: it is recorded in the app setting `tipsSeen` as it appears and
kept by *Reset app settings*, like the tour. A tip waits until its feature has been on screen for
a moment, steps aside while a dialog is open, and does not show during the tour or in a panel
window. It never takes focus or blocks input; it is a polite live region (`role="status"`), has a
Dismiss button reachable with Tab, and Esc dismisses it when focus is in the tip or on nothing, so
Esc in the composer or a menu keeps its own meaning. Tips are declarative (`FIRST_USE_TIPS` in
`src/tour/tips.ts`, drawn by `src/tour/FirstUseTips.tsx`) and tested in `test/tips.test.ts`.

## Accessibility (implemented)

- **Keyboard:** every control is reachable with Tab and works with Enter, Space, arrows and Esc
  as its pattern says (menus, selects, tabs, dialogs, sheets, the palette, the tour). A dialog or a
  sheet moves focus in, keeps focus from reaching what is behind it, closes on Esc and returns
  focus to what opened it; switching from one More panels sheet to another moves focus into the
  new one. Shortcuts are rebindable ([Rebindable shortcuts](#rebindable-shortcuts-implemented)).
- **Focus:** one rule for every focusable element, a 2 px `--focus` outline offset 2 px (0 inside
  inputs, whose edge also takes `--focus`). The only `outline: none` rules are on containers that
  take focus from script (the app root, a dialog, a sheet, a menu list, whose active item is the
  indicator) and on things whose wrapper or child draws the ring (the composer, the palette and
  sidebar search, the Browser panel's page image). Outlines, unlike shadows, survive forced colours.
- **Names:** an icon-only button is an `IconButton` and cannot be built without a `label`; a
  field's label, hint and error are tied to it by `Field`; status is never colour alone (badges
  and notices carry words and icons, and a status dot is an image whose label is the status).
- **Contrast:** text and secondary text 4.5:1 on every surface and on the worst case of every glass
  tier, bare and under each state layer; the focus ring and control edges 3:1; in both themes, both
  transparency modes and for all thirteen accents (`test/tokenContrast.test.ts`, see
  [Theming](#theming)); controls are at least 24 px tall at every density, and 44 px under a coarse
  pointer.
- **Reduced transparency:** see [Theming](#theming); the end-to-end journeys check that nothing
  blurs and no glass is translucent in reduced mode and under forced colours.
- **Reduced motion:** see [Theming](#theming).
- **Forced colours:** `styles/forced-colors.css` is the one place for `@media (forced-colors:
  active)`. A state drawn by a soft background (selected, pressed, active) gets a `Highlight`
  border or inset outline; shapes drawn only by a background (dots, a bar's fill, a switch's knob,
  the check in a checkbox, panel-editor handles) take system colours; data colours (context
  categories, the accent and project colour pickers) keep their own. Text, icons and borders need
  nothing. `e2e/forced-colours.spec.ts` (journey J18) runs these rules under Chromium's emulation
  of forced colours and checks that each state differs from its neighbour. An emulation is not a
  Windows contrast theme, so a look under one (Settings → Accessibility → Contrast themes) is still
  worth having after a change to them.

## Connectors (implemented)

The Connectors and Plugins windows are now one **Extensions** window (title bar, the command **Open Extensions**, or Settings -> Connectors), with tabs Connectors, Plugins, Skills, Marketplaces and Trust. Opened from Settings it sits over it, and closing returns there with focus on the button.

**Connectors** (the Extensions button in the title bar, the command palette, or Settings → Connectors) is a tab laid out like Claude's and
ChatGPT's connector directories. The window is the shared `Dialog` (one column, a header, the scrolling body; below
600 px wide it is the full-screen sheet, with no rule of its own for narrow windows), with `Tabs` (*Installed*
with its count, *Browse* and *Agents*) and a search box between the header and the body. Escape steps back from a form,
then closes the window. Failures show as a `Notice`; empty and loading states are the shared `EmptyState` and
`LoadingState`.

- **Installed:** rows one `--row-h` tall (the sidebar's row height) with the detail lines under the name.
  MCP servers, each with its icon, command or URL, and status badge (*Not tested*,
  *Connected · N tools* with the tool names, *Error* with the reason, or *Off*), and buttons
  to test the connection, configure, remove (optionally deleting its saved secrets), and a
  switch to turn it off. Missing keychain secrets are flagged. Below them, plugins (skills,
  commands, hooks, and servers they bring, with an on/off switch) and skills; one an agent
  installed says where it came from (the URL and commit, or the folder).
- **Agents:** the custom agent files ([named agents](06-extensibility.md#named-agents-implemented)): *Your
  agents* (the files in the user's `agents` folder) and, for the selected environment's first folder, *This
  project* (`.claude/agents` and `.imperium/agents`). Each row has the agent's name, its folder and file, badges
  for its model and how many tools it lists, a one-line description, and *Edit* (*View and edit* for a project's
  file) with a menu holding *Delete*. A file that cannot be read as an agent is listed with why, so it can be
  fixed. A project's files come from the repository, so every row says *Not loaded* with the reason until the
  folder is in `mcp.trusted_projects` (the daemon's `loaded`); they may still be edited, and saving a file
  never trusts the folder. *New agent* opens the editor on a template (name, description, `tools`, then the
  instructions) and a file name that defaults to the agent's name; a project's new file goes to
  `.imperium/agents`. The editor is the whole file as text, so keys the app does not know are kept. Save
  checks the text first (a kebab-case name, a description, instructions, a file name of letters, digits,
  `.`, `_` and `-` ending in `.md`) and then asks the daemon, which checks it as a session would read it
  (including a second file of the folder that already defines the name); what either finds is listed under
  the text and nothing is written. *Delete* asks first (the file's path, and that it cannot be undone) and
  removes only that file. Reads use the window's own connection; saves and deletes go through the app's own
  (`agent_files.save`, `agent_files.delete`), because the daemon answers them only to the user's own
  process. Escape closes the editor, not the window. `agentFiles/model.ts` holds the rules and calls,
  tested in `test/agentFiles.test.ts`.
- **Browse:** an even grid of `.card.interactive` cards (the whole card opens *Add*), filtered by category
  chips and search, each card with an icon, publisher, description, category, local or remote, and *Add* (or
  *Added*). *Add* opens a form for the connector's settings: a name, then its fields (folders,
  paths, URLs, tokens). Secret fields are password inputs saved to the system keychain and
  never shown again. A *Custom connector* card adds any server by command (arguments,
  environment, secret variables) or URL (bearer token, headers), with the tools that run
  without asking and a timeout; *Configure* opens the same form for an installed server, where
  saved secrets are kept unless replaced. Forms use `Field`: a hint under each control and a problem (a
  bad name, a missing required value) under the field it belongs to, with focus moved to the first one.

Adding or saving a connector tests it straight away. The window talks to the daemon's `mcp.*`
methods and the directory comes from the daemon; see
[managing MCP servers from the app](05-tools-and-isolation.md#connectors-managing-mcp-servers-from-the-app-implemented).
The Installed view's *Plugins* heading has a *Manage plugins* button that closes Connectors and opens the
Extensions window (Plugins tab).

## Extensions window: plugins (implemented)

**Plugins** (the puzzle icon in the title bar, *Open Extensions* in the command palette, Settings → Connectors →
Plugins, or *Manage plugins* in Connectors) is a separate window from Connectors, whose own Installed and Browse
are for MCP servers. It is the same shared `Dialog` with `Tabs` and a search box, the Connectors cards
(`.card.interactive`), `--row-h` rows, `Badge`, `Notice`, `EmptyState` and `LoadingState`; its few own rules are
in `styles/plugins.css`. Escape steps back from the trust view or a plugin's detail, then closes the window.

- **Browse** (the default): cards for what the enabled marketplaces list (`plugins.browse`), with name,
  marketplace, a three-line description, category, component counts (skills, commands, agents, hooks, servers, when
  the marketplace says), and *Installed* or *Update available*. Chips filter by marketplace (when more than one is
  on) and by category; the search matches name, id, description, category, marketplace, author, keywords and tags. A card
  opens the detail: the facts, the source (an external source is shown as its kind and address), the components, and
  *Install…* (or *Review update…* for one already installed), which opens the trust view. *Installed* comes from `plugins.list` for the selected environment;
  the daemon has no update flag, so *Update available* means the marketplace's commit differs from the one a
  plugin from the marketplace's own repository was installed at, or the last refresh in this window listed it as changed.
- **Suggested by this project:** above the cards, the selected environment's offers (`plugins.suggestions`): marketplaces
  and plugins the project's `.imperium/config.toml` suggests, with the file each came from. *Review* on a marketplace
  offer fills the Marketplaces form and moves there without adding anything; *Find* on a plugin offer searches
  Browse. *Dismiss* (`plugins.dismiss_suggestion` with the offer's key) forgets one offer, and *No suggestions from this
  project* mutes the folder (the muted state shows as a note; there is no un-mute yet). Offer text is the repository's:
  it is drawn as plain text, with control and direction-changing characters removed, never as HTML or markdown, and
  goes nowhere else.
- **Marketplaces:** a form (source, optional revision) and the list: the built-in official marketplace marked *Built in*
  (removing it turns it off, and a turned-off one has *Turn on*, which adds its source again), each marketplace's source, commit, plugin count and last refresh, refresh per row and
  *Refresh all* with a one-line result each (added, removed, changed, or the error), remove with a confirmation, and
  the problems a marketplace reported.
- **Installed:** the plugins on this computer, each row with *Withheld*, *Off*, *Needs secrets* and *Not approved* badges, the
  approval kind (`counted`, `dialog-only`, `carried-over` or `dev`, spelled out in its tooltip), origin, commit and
  the reason a plugin is withheld, and: a switch that turns it on or off *For you* or *In* the selected environment (two
  chips choose which; the list shows that scope's effective state, and says which layer turned a plugin off);
  *Approve* for a withheld plugin that runs code; *Update*; *Secrets*; and *Uninstall* with a confirmation that opens on
  *Cancel* and, for a plugin with secrets, the choice to delete them too. An uninstall leaves a notice with *Undo*
  (`config.undo`). *Approve* on a folder that did not come from a marketplace opens the trust view with what the daemon read from the
  folder itself (`plugins.inspect_folder`), and says the approval holds only while its files stay as they are, apart from the top-level `.git` and `.imperium-source.json`, which
  the hash leaves out (a hook that runs from `.git` is flagged).

### Plugin trust view (implemented)

*Install…*, *Update* and *Approve* open the trust view in place of the list (Back or Esc returns, with focus
moving to Back on the way in). It lists exactly what the daemon's preview says the plugin runs, hooks and servers
first: every hook's event, matcher and full command line (an HTTP hook's address), every server's command and
arguments or address with the names of its environment variables, headers and `${VAR}` references, and a
*LAUNCHER* flag where something fetches more code; then the plugin's source and commit, the marketplace's, the
content hash, the author, homepage and licence labelled as the plugin's own unverified claims, the text components
(commands with shell lines flagged as not run by Imperium) and the daemon's notes. For an update it opens with what
changed in what runs: unchanged (by the run digest) or the added and removed lines, compared as text against the
installed version read at its own commit; if that cannot be read it says so and the whole list is new.

- **Approve** (*Approve and install*, *Approve update*, *Approve*) invokes the app's `plugin_approve` command with a
  name, an action and nothing else. The app then shows its own native dialog and the daemon raises the system check;
  the webview never calls the daemon's approval methods (a test fails if `src/` names them), holds no challenge and
  cannot count an approval itself. It waits for the answer, which can take minutes, and tells the user what was recorded
  (`counted`, `dialog-only`, `dev`), that they cancelled (nothing changed), or why not, noting an install that is now
  withheld.
- **Install without approving** and **Update without approving** call the daemon's install and update and leave a plugin
  with code withheld. A plugin with no hooks, servers or Ratio harnesses has nothing to approve and only offers *Install* or *Update*.
- **Where the platform cannot approve** (Windows before signed releases, or when the answer says no approval counts)
  *Approve* is replaced by the reason, and installing without approving stays.
- **Secrets** are write-only: one password field per variable a plugin's servers need, a *Saved* or *Missing* badge, and
  *Save* and *Delete saved*. A saved value is never shown, echoed or returned to the page, and the field is cleared
  once the daemon has taken it.
- Connectors' Installed view marks a plugin the load-time gate withholds with *Needs approval*.

The rules and the daemon calls live in `plugins/model.ts` and `plugins/trust.ts`, tested by `test/pluginsModel.test.ts` and
`test/pluginsTrust.test.ts` against a mocked client and a mocked command bridge.

## Settings and persistence (implemented)

**Settings** (title bar, or Ctrl+,) opens a window with sections on the left and search across
every setting. The sidebar lists the pages below in six groups; a page holding several sections
shows each under its own sub-heading, and a section named by the command palette opens its page
scrolled to it (`SETTINGS_PAGES` in `src/settings/sections.ts`):

- **App:** General (General, Chat), Appearance, Panels, Notifications, Keyboard, Editor, Speech,
  Pets, Mods.
- **Account:** Imperium Cloud, Devices (Away from home, Machine pool), Team.
- **Agents:** Agents and workflow (Agents, Workflow), Personality, Knowledge and memory, Permissions
  (with Isolation), Budgets, Images and video.
- **Models:** Models, llama.cpp, vLLM, Princeps. A runtime has its page only while it is installed or
  one of its keys is set; Models lists the others with a button that sets them up.
- **Connections:** Connectors, Web and search, GitHub.
- **System:** Sessions, Worktrees, Data and changes (Data and storage, Changes by agents), Daemon,
  Self-hosting (Servers, Phone, API), Updates and about (Updates, About).

A row at its default says "Default: <value>"; a changed row has a labelled **Reset**. The sections:

- **Imperium:** General (reopen where you left off), Appearance
  (theme, accent colour, transparency, interface, message, and code scale, line length, density,
  message font, reduce motion), Chat (send key, Markdown, code wrapping, following new output),
  Notifications (sounds, a title badge, and system notifications; see
  [notifications](#notifications-implemented)), Panels (show or
  hide each panel, reset the layout), Keyboard (the [push-to-talk](#attachments-and-voice-input-implemented) key and the shortcuts, rebindable; see [rebindable shortcuts](#rebindable-shortcuts-implemented)), Daemon (start imperium-core with the app; start, stop,
  restart, log, keep running; and the daemon's own `daemon.*` network settings, so Daemon and
  Network are one section), Updates (installed version with **Check for updates** and **Check and install**,
  channel, how often to check, and checking when the computer starts; see
  [desktop updates](11-ci-cd.md#desktop-updates); choosing the other channel and checking
  offers that channel's latest build even when its version number is lower: the section says
  which build it would install, notes when the number is older, and installs only after
  **Install** is pressed, and a channel with no release says so), and Connectors (opens the Connectors
  window; the `mcp.*` and `extensions.*` settings are here and nowhere else).
- **Accent colours:** the same fourteen as the backgrounds, in the same order: white (the default),
  silver, cyan, teal, green, lime, amber, orange, rose, magenta, violet, indigo, blue and sky; the
  chosen one is ringed.
- **Layout:** every section uses the same rows, and every row starts on one left edge, the
  dialog's gutter (`--dialog-gutter`, the same inset as the title, notices and footer): the
  setting's title and description, then its control under them, flush left (text fields, selects
  and text areas 320 px wide, numbers 144 px, swatches and switches at their own size). Sections
  are separated by space, not lines (a budget in Budgets is set off by a hairline above it, with no box). A setting that depends on the one above it (such as checking
  at startup under the update schedule) sits closer to it on the same edge; status lines and logs
  under a setting use the same edge. Tables (Keyboard, the benchmark) start their first column
  on it. Inline loading, error, empty and warning states in a section use the shared `LoadingState`,
  `Notice` and `EmptyState`, left-aligned on the same edge rather than centred; the benchmark's model picker is a `Select`.
- **Agent and daemon:** every setting the daemon exposes through `config.describe`, each in exactly
  one pane. A key keeps its name and registry section (its first segment); the window maps
  sections to panes, many to one (`SECTION_PANES` in `src/settings/sections.ts`, with per-key
  overrides), and the sidebar, each pane and search all go through that map: Agents (`agents`,
  `harness`, `ratio`, `context`, `limits`), Personality, Models (`models`, `routing`, `runtime`,
  `hardware`), llama.cpp (`runtime.llamacpp.*`), vLLM (`runtime.vllm.*`), Princeps
  (`runtime.cursus.*`), Knowledge (`knowledge`, and `routing.knowledge_model`), Memory, Workflow,
  Web and search (`web`, `browser`), Speech (`media`, `voice`), Images and video, Isolation, GitHub,
  Pets, Phone, Sessions (`sessions`, `resume`, `attachments`, `terminal`) and Worktrees. The
  push-to-talk key and mode show in Keyboard. `daemon.*` shows under Daemon, `mcp.*` and
  `extensions.*` under Connectors, `permissions.*` under Permissions, `api.*` in the API section's
  own controls, and `workspaces.root` under Data and storage. Search matches a key's label,
  description, key and the label of the pane it shows in. The deprecated
  `sessions.worktree_dir` shows in no pane (Settings → Worktrees offers to move it; see
  [worktrees](14-projects-and-automation.md#worktrees)). *Personality* is a select of the personalities `personalities.list`
  returns, by name, with the default marked, local ones labelled, and None. *Default profile*
  (`harness.select`) is a select of the Ratio profiles that can run a session, as the new-session
  picker lists them.
  Under the Workflow rows, *Workflow packs from outside* lists each pack source with its pinned
  version and **Check for update**; a waiting update is reviewed there (loosening findings, notes,
  then each file's diff, all as plain text) and accepted or rejected, see
  [pack updates](08-agent-policy.md#pack-updates).
  Long panes group their rows under sub-headings by key prefix (`src/settings/configGroups.ts`:
  Agents has *Agent loop*, *Context*, *Ratio profiles*, *Small-model aids*, *Escalation* and
  *Resource limits*; Models has *Models*, *Routing*, *llama.cpp*, *vLLM*, *Princeps runtime*,
  *Hardware* and *GPU profile*; Speech, GitHub, Sessions and Permissions likewise); a
  pane of one group has none. A row shows its label and description, never its key (search still
  finds it by key); enum values read as words (*Ask*, *CPU*, *On request*) and an unset select
  reads *Default: value*.
  Changes go to the user config file through `config.set`. A row whose key needs a restart
  (`ConfigEntry.restart`) carries a *Needs restart* badge; after such a change the notice
  *Restart to apply* offers **Restart now** where this app runs imperium-core, and otherwise says
  to restart it from the desktop app or where it runs. A text, number or list field saves on
  Enter, on blur, and when Esc closes Settings.
- **Unsaved drafts:** Permissions, Budgets and the API port and address are drafts with *Save*
  (or *Apply*). A pane with a draft stays mounted when another pane is chosen, so the draft
  survives, and its sidebar entry shows an *Unsaved* badge. Every way of closing then asks
  **Save changes?** in the notice area, naming the panes: Esc, the ×, a click outside, the
  Settings shortcut and the title-bar gear (through `settings/closeGuard.ts`), and the panes'
  buttons that open another window (Open Extensions, Open Extensions, Configure models, Take the
  tour), which go on to that window once answered. Its buttons: *Keep editing* (focused; Esc does
  the same), *Discard* (closes), and *Save and close*, which saves each draft and closes, or, if a
  save fails, stays open on that pane with its error. A second click on × closes, as the
  environment window does (`src/settings/unsavedEdits.tsx`, `pendingEdits.ts`). Dismissing the
  question puts focus back where it was. The draft panes keep the connection they loaded with
  while they hold drafts, so a disconnect or a restart does not lose them (a *Not connected*
  notice says they are kept), and **Restart now** asks *Save changes before restarting?* first.
- **Permissions** (under Agent and daemon): the global path grants and permission rules; see
  [permissions](#permissions-implemented).
- **API** (under Agent and daemon): the OpenAI-compatible local API; see
  [API settings](#api-settings-implemented).
- **Changes by agents** (under Agent and daemon): what agents changed in the app config
  (`config.changes`), newest first: model cards with the card before and after, and mods,
  plugins, and skills installed or removed with their folder and source. Each has **Undo**
  (`config.undo`); undone ones are marked. See
  [agents manage the app config](06-extensibility.md#agents-manage-the-app-config-implemented).
- **Mods** lists each mod's version, panels, commands, permissions and source (an agent's
  install is off until turned on), where a trusted mod runs (in the app's own window, being
  checked, or sandboxed because it was not trusted), why a trusted mod was not loaded, and
  behaviour faults and load problems. **Install a mod…** opens the install dialog
  ([below](#installing-a-mod-implemented)).
- **Data and storage** shows where everything is kept (the app's folder and imperium-core's
  *Config file*) and resets app settings or the layout. *Reset…* asks first in an app dialog that
  counts and names the changed settings (up to three, then a count) and says what is kept: a reset
  does not touch mods' on/off choices, favourite and hidden models, the tour or the tips
  (`src/settings/resetScope.ts`). Once confirmed, a notice offers **Undo**, which restores them
  until another setting changes.

App settings, the layout (panel sizes, closed panels, the selected environment and session),
and the last-known sessions are files in `desktop/` inside Imperium's config folder, beside the
daemon's `config.toml`, so they persist across updates and reinstalls. The workspace is always
shown: while the daemon is away, a bar above it offers to start or reach it and the lists show
the sessions as last seen. Send is disabled with the reason “Imperium Core is not connected.”
The draft stays in the composer and can be sent manually when the connection returns.

### Installing a mod (implemented)

Settings → Mods → **Install a mod…** is the desktop's `imperium mods install`
([06](06-extensibility.md#installing-and-updating-mods-implemented)), shown in place in the
section (not a second dialog over Settings, so Escape still closes Settings as a whole):

1. **Source.** A git URL or a folder on the daemon's machine, with an optional branch, tag or
   commit and a folder inside it. **Inspect** asks the daemon (`mods.inspect`), which fetches it
   into a staging folder and runs nothing.
2. **What it is.** The dialog shows only the daemon's words: the mod's name, id and version; the
   source and the commit fetched; the **staged content hash** in full; the permissions it asks
   for (with `+` and `-` against what was approved, for an update) and what each lets it read;
   the **contribution points** it requests (panels and palette commands); and whether it asks for
   the app's own window. The source fields are locked while it is shown; **Back** changes them.
3. **Install.** **Install** (or **Update**) installs exactly that content (`mods.install` with
   the hash, which the daemon checks again after fetching) through the app's own connection on
   the local socket (`runtime_user_call`), so the click counts as an approval given at a prompt
   and the mod is on. A mod that asks for the app's window gets the trust warning and two
   buttons: **Install sandboxed**, and **Trust and install**, which sends `trusted` on the same
   install. The daemon then raises the **operating system's confirmation** (Windows Hello, Touch
   ID or the device password, polkit) before anything is installed; while it waits the dialog
   says so. A refusal, a cancel, or a system with no such check installs nothing: the dialog
   shows the reason and leaves **Install sandboxed** to the person (it does not fall back by
   itself, as the command does). The result says what the daemon counted (trusted or not, on or
   off, and its notes), and the list of mods is read again.

A trusted mod then runs in the app's own window once the daemon vouches for it again at load
([the loader](06-extensibility.md#trusted-main-context-mods-implemented)): its panels show
"Checking this mod with imperium-core…" until then, and the reason if it was refused (it does
not run then, in the window or a frame). Every other mod keeps its sandboxed frames.

## Permissions (implemented)

Settings → Permissions has two tabs. **Rules** holds the user's `allow`, `ask` and `deny` rules as
Claude Code strings, one per line, saved with `permissions.scoped_set`; a line that cannot be a rule
is refused with the reason, and rules an older config left for review are listed until added to
Allow. **Auto mode** holds the `permissions.auto.*` settings (version and classifier model) and
*Recently blocked*: a session's refused calls, each approvable to run once. The auto-mode lists
(`permissions.auto.allow`, `soft_deny`, `hard_deny`, `environment`) are edited in the configuration
file: no daemon method returns them yet. The environment window also shows that environment's rules
as text (the same draft as the editor, saved with the window) and its repository's rules, read-only,
each with whether it applies or waits for trust.

**Settings → Permissions** edits the global [path grants and rules](05-tools-and-isolation.md#permissions)
(`permissions.get` / `permissions.set`, saved to `[permissions]` in the user config), and the
**environment window** has a *Permissions* section with the same editor for that environment
(saved in the environment with *Create* or *Save*). The editor (`PermissionsEditor`) has two
parts, styled like the environment's folder list:

- **Paths outside the folders:** each grant's path with a *Read-only* / *Read and write* select
  and *×*; *Add folder* (the folder picker) or a typed path (`~` allowed) with its mode; and one
  chip per **preset** for common caches and toolchains (Cargo, rustup, npm, pnpm, Yarn, pip, uv,
  Go modules, Maven, Gradle, NuGet). The daemon resolves the presets for its own operating
  system and environment variables (`CARGO_HOME`, `GOMODCACHE`, `%LOCALAPPDATA%`, …), writes
  paths in the home folder with `~`, marks missing ones *(not found)*, and suggests read and
  write for caches and read-only for toolchains. For a remote runtime, presets are hidden and
  paths are typed as paths inside it.
- **Rules:** each rule's action (*Allow*, *Ask*, *Deny*), tool (suggestions such as
  `run_command`, `write_file`, `*`; wildcards like `mcp__github__*` work), and pattern, whose
  placeholder says what it matches for that tool; *Add rule* and *×*.

Settings saves with *Save* (and *Revert* drops the draft); a draft survives a change of pane and
closing asks first (see [settings and persistence](#settings-and-persistence-implemented)). Rules
reach running sessions at their next tool call; paths reach sessions started afterwards. The
*Permission mode* row (the mode new sessions start in) lists the same names, order and
descriptions as the session footer's picker, from one list (`src/settings/permissionModes.ts`):
Plan only, Ask every time, Ask by rules (the default), Auto, Accept edits, Full access.

A permission prompt in the transcript is the shared `ApprovalCard`: *Allow*, *Deny*, *Deny with a
comment…* and *Always…*, which opens the lasting choices with the effect of each in words. The card
shows only what the request offers. An answer that saves rules or switches the mode is marked answered
once Imperium Core has taken it. On an older Imperium Core the card falls back to its one suggested
rule and the session allowance. A session in no project (Unsorted) is not offered a rule.

**A harness's own tools.** When the session's Ratio profile declares tools, its waiting cards (the
transcript's and the Approvals panel's) say what each can do and the permission mode it runs under
(`src/sessions/useToolEffects.ts`, from `harnesses.check`). A tool that lets a model or the program
pick at run time is shown as able to run any tool the session allows. While the profile is being
checked, or when it cannot be or has changed since the session started, the card says that is not known.
A subagent can run a harness of its own, which is not read: its cards always say its tools are not known, whatever
the session runs (`ApprovalInfo.agent_id` names the agent that asks).

**Withdrawn approvals.** When the daemon takes a request back unanswered, the transcript card and the
Approvals panel card lose their buttons and show the reason; the panel card can be dismissed.

## Notifications (implemented)

Imperium gets your attention in three ways, each switched in Settings → Notifications:

- **Sounds:** a short chime when an agent needs approval (on by default), and one when a session
  finishes (off by default); a failed turn uses the finish setting with a lower chime.
- **Title badge:** a dot before the window title while something needs you and Imperium is in
  the background.
- **System notifications:** the operating system's own (through `tauri-plugin-notification`,
  or the Web Notification API in the browser preview), for an agent waiting for approval or
  asking a question, a session finishing its turn, a turn failing, a budget or usage alert, a
  model download finishing, and an update ready to install. Each kind has its own switch, all
  on by default. **Only when Imperium is in the background** (on by default) holds them back
  while any Imperium window has focus.

The operating system's do-not-disturb or focus mode applies as usual. Where the system asks
for consent (macOS, browsers), Imperium asks the first time it has something to show;
**Try a notification** shows a sample and says when notifications are blocked.

Answering a notification brings the main window forward on the session it was about. In a
browser that is a click on the notification. The desktop plugin reports no clicks on Windows,
macOS, or Linux, so in the desktop app the next time Imperium comes to the front within ten
minutes of a notification sent while it was in the background (by clicking the notification,
where the system does that, or from the taskbar or dock), it opens the latest such notification's
session.

Notifications come from the main window only, so detached panel windows do not repeat them.
Other parts of the app send their own through one internal entry point, `notify(notice,
settings)` in `apps/desktop/src/shared/notify.ts`, which applies these settings; budget alerts use it
([budgets](#budgets-and-usage-implemented)). Which events notify is decided in `apps/desktop/src/shared/attention.ts` and covered by
`apps/desktop/test/attention.test.ts`.

## API settings (implemented)

**Settings → Self-hosting**, under API, manages the [OpenAI-compatible local API](04-models-and-routing.md#openai-compatible-local-api-implemented)
that lets other tools use the local models (`api.get`, `api.set`, `api.token`; the settings are
saved to `[api.openai_compatible]` in the user config and apply at once):

- an **enable switch** (off by default); a failure to start, such as a port in use, is shown
  under it;
- while it runs, the **base URL** to give tools, with *Copy*, and the **API key**: *Show token*
  fetches the token from the daemon (it is not kept anywhere in the app), with *Copy* and
  *Hide*, and *Rotate* (after a confirmation) replaces it, which ends every tool's access until
  it is given the new one;
- the **port** (chosen for the user the first time the API is enabled, then kept; changing it
  restarts the API);
- **Allow other computers**, off, with a warning that it serves plain HTTP to the network and
  that anyone with the token could then use the models and the hosted ones turned on below;
  while on, an address field sets `bind`. Turning it off puts `bind` back on `127.0.0.1`;
- **Models served**: the local models, by alias and spec;
- **Hosted models**: one switch per hosted row of the model table, all off, since each call
  spends the user's key and money; the list is `api.openai_compatible.expose`;
- a note that the API's calls count toward budgets and that a budget with the scope *API calls*
  (Settings → Budgets) caps them alone.

## Local model benchmark (implemented)

**Settings → Models** ends with a **Local model benchmark** section
([04](04-models-and-routing.md#local-model-benchmark-implemented); `models.bench`,
`models.bench_results`, `models.bench_cancel`, followed live through `models.bench_progress`):

- a model list (*All local models*, or one model by alias and id) with **Run benchmark**, which
  becomes **Cancel** while a run is in progress; nothing runs until it is pressed;
- *Keep a loaded model loaded*, which skips the idle unload that lets the load time be measured;
- while it runs, one status line: the model, what it is doing (*loading the model*,
  *waiting while the machine is saturated*, *prompt 2 of 3*), and how many models are done; a model that failed is
  listed with the reason under it;
- a table of the **latest result of each model on this machine**: load time, first token,
  prompt speed, generation speed, peak RAM and VRAM (a dash where the runtime did not report
  it) and the date, headed by the machine's description; results from other machines or older
  runs are in a collapsed *Earlier results and other machines* list.

The section needs the daemon; it follows runs started from the CLI or another window.

## Budgets and usage (implemented)

**Settings → Budgets** edits the daemon's [budgets](10-configuration.md#budgets)
(`budgets.get` / `budgets.set`, saved to `[budgets]` in the user config): when weekly budgets
start, the day monthly ones reset, the default alert thresholds, and one card per budget with an
optional name, its scope (*All usage*, an environment picked from the list, an endpoint, or a
model, the last two with suggestions from the model table, or *API calls*, the calls other tools
make through the [local API](#api-settings-implemented)), its window (daily, weekly, monthly),
a token limit, a cost limit in US dollars (either may be empty), what happens when it is used up
(*Warn only*, *Ask first*, *Block*), and its own alert thresholds (empty: the defaults). Each
saved budget shows where it stands in its current window. *Save* applies the budgets at once.

The **Usage** panel (in Settings → Panels, closable and detachable like the others) is the
dashboard: every budget's current window as a bar with its share, tokens and cost against the
limits, when it resets, and its action; a bar chart of the last 30 days, by tokens or cost, for
all usage or, after clicking a budget, that budget's scope; and the top five environments,
endpoints, and models over the same days. It follows `budgets.changed`, which the daemon sends
after each model call. It uses the same loading, notice and empty states as the Resources
panel; below 22 rem each budget's name sits over its bar, and the *Tokens* / *Cost* chips wrap.

A **budget alert** (`budgets.alert`, once per threshold per window) becomes a *budget* notice
through `notify`, so it follows *Notify about budgets and usage* and the other notification
settings, and answering it opens the session whose call crossed the threshold. Beside the context
meter in the session footer, a small gauge mark shows when a budget over the session (all usage,
its environment, or its model's endpoint or model) is past an alert threshold: amber with the
share, red once used up; its tooltip lists each such budget, its usage, when it resets, and
whether new turns ask or are blocked. Sending a message while a budget that asks is used up opens
an inline confirmation for that message. *Send anyway* resubmits the original message, mode and
attachments with `confirm_budget`. *Don't send* returns the draft for editing. A refused confirmed
send also returns the draft, using *Restore failed draft* if the composer already contains new input.
Each decision belongs to the message that prompted it, even when several messages are waiting.
If the connection changes, return the pending draft to the composer and send it again.
A / command run past such a budget asks in a ConfirmDialog (*Run anyway* or *Don't run*).
A blocked turn says which budget blocks it and when it resets.

## Environments and sessions (implemented)

**Environment configuration and narrowed sessions (implemented).** The environment window's
*Configuration file* section reports what the environment's own `.imperium/config.toml` changes
(`environments.config`): the files read, whether the folder is in `mcp.trusted_projects`, what
was applied, and what was refused. The new-session panel has an *Only this subfolder* field and a
*Read-only* switch for an environment with a folder (both turn *Start in a new worktree* off); a
read-only session is marked `[read-only]` in `imperium session list`
([14](14-projects-and-automation.md#narrowed-sessions-implemented)).

One Projects panel lists each environment as a collapsible project with its sessions under it;
sessions with no environment are under Unsorted. It lists the daemon's
[environments](14-projects-and-automation.md#environments-implemented), one row each: the
environment's icon and name, a pin mark when pinned, and a *⋯* menu that takes the pin mark's place on
hover or focus, with *Edit*,
*Pin*/*Unpin*, and *Delete*. The built-in [Home](14-projects-and-automation.md#home-implemented)
environment (a house icon) is always listed first, then pinned environments, and has no *Delete*
(its environment window has no delete button either). Clicking a row selects the
environment (new sessions start there) and shows its sessions; double-clicking opens it for
editing. Environment and session rows are `--row-h` tall at every density, the selected one on the
accent wash, with the project tile or the session's status dot centred in one 20 px column so titles
share a left edge; a session row's time gives way to its *⋯* menu the same way. The new-session composer starts on Home when no other environment is selected, and
allows it without a folder: its sessions work in their own scratch folders.

*New environment* (the *+* in the Environments header) and *Edit* open the **environment window**,
built on the same shared modal as Settings, Connectors and the model editor (`Dialog`: a
navigation column on the left, a header with the selected section's title and a close button, the
scrolling rows, and a footer; Escape or a click outside closes it, Ctrl+S saves). Its sections use
the shared `Field` (label above the control, hint and error under it) and, for switches and
buttons, the Settings `Row`, all on the dialog's one left edge (`--dialog-gutter`, the same x as the
title) with `--sp-4` between them; text fields and selects are at most 360 px wide
(`--environment-control-w`). An error from a save or a folder change is a `danger` `Notice` between
the header and the rows, and *Discard changes?* a `warn` one. Folder and agent lists are rows at
least `--row-h` tall (`.environment-list`), with a `Badge` for *working directory*, limits and
initiative and `IconButton`s for the row tools; styles are in `styles/environments.css` with its
style budgets at zero. Below the narrow breakpoint the dialog is the shared full-screen sheet and
the navigation stacks above the content like the other dialogs:

- **General:** the name; the icon, picked from a searchable grid of every icon the app uses
  (`shared/icons.ts`, the shared registry — Settings sections, Connectors, the titlebar, and project
  glyphs; older saved names still resolve); the tile colour, from a row of rounded-square swatches;
  and the default *Pet* for the nursery.
- **Folders & runtime:** the folders, the first marked as the working directory, with *Add folder*
  (the native folder picker) and *×* to remove one; then the runtime, its *Test* and the *Project
  worktrees* switch ([Runtime and agents](#environments-and-sessions-implemented)).
- **Agents:** a compact list, one row per agent (name, role, limits, initiative, *not running*) with
  *Edit* and *Delete*; *Add agent* and *Edit* open an edit view that replaces the list (name, role,
  permissions, and for an existing agent its initiative, which applies at once) with *Back to
  agents*; a row shows an *N suggestions* badge while its initiative has suggestions waiting. The
  Agents pane stays mounted when another section is selected, so an open form is kept. While the
  form has unsaved changes the footer *Save* is disabled and Ctrl+S saves the agent; an open
  form with no changes leaves Ctrl+S to the environment, which it saves.
- **Memory & working folder** and **Configuration file** (existing environments only): see
  below.
- **Permissions:** the environment's path grants and rules ([permissions](#permissions-implemented)).
- **Danger zone** (existing environments other than Home): a `danger` `Notice` with one destructive
  button, *Delete…*, which becomes *Delete* and *Keep* after one more question.

A new environment is created with all of it at once (it has no working folder, configuration file,
agents to edit or delete yet); for an existing one, folder changes and agents apply at once and the
rest with *Save*. Closing with unsaved edits (Esc, outside click, ×, Cancel) shows a *Discard changes?* notice;
*Discard* (or clicking × or outside again) drops them, while Esc then only dismisses the notice
(a held Esc is ignored), so a double Esc never loses work. A runtime that cannot be saved (a missing image or host)
jumps to *Folders & runtime* with the error. Home has a fixed runtime and no Danger zone. *Delete environment* asks once more
(folders on disk are untouched); *Delete* in a row's menu opens the window at that question, in the
Danger zone. Icons and colours are stored with the
environment in the daemon. The first time the app connects after environments arrived, every
project folder it knew (opened folders, the selected project, folders of running sessions)
becomes an environment of its own, keeping the icon it had.

**Working folder (implemented):** an existing environment's window has a *Memory & working folder* section showing where its [working folder](14-projects-and-automation.md#environment-working-folders-implemented) is (from `workspaces.where`) with *Open Memory.md* and *Open folder* (`workspaces.open`, which hands the file or folder to the computer's own editor or file manager and creates an empty `Memory.md` first if needed). Settings → *Working folders* holds `workspaces.root` as a path with *Choose folder…*; saving it moves the folders, shows the move's progress (`workspaces.progress`), and keeps the old value with the daemon's reason when the move is refused or fails.

**Runtime and agents (implemented):** the environment window (create and edit) has a
*Runtime* group of rows in its *Folders & runtime* section (`EnvironmentRuntimeFields`): a select for *This machine*, *Docker*, *WSL*,
or *SSH* with that runtime's fields (the image and an optional running container, the
distribution, or the host), *Test*, which calls `environments.test_runtime` for the saved
runtime and shows its answer in green or red (for example *Docker is running but image rust:1
is not present; get it with: docker pull rust:1*), and the *Use the repositories' existing worktrees* switch (on by default, disabled for a remote runtime), which opens the
folders' existing [git worktrees](14-projects-and-automation.md#worktrees) to its sessions and makes none, and the *Worktree folder override* field beside it, where sessions of this environment started in a new worktree, and its writer subagents, put theirs instead of the location in Settings → Worktrees (its placeholder shows that inherited location, from `worktrees.location`; with a remote runtime a notice says the override applies to this machine only, rather than dropping a typed folder). They apply
with *Create* or *Save*. For a remote runtime the folders are paths inside it
([runtimes](14-projects-and-automation.md#runtimes-implemented)), typed in with *Add path*
instead of the folder picker.

Each existing agent's edit view (Agents section) has an *Initiative* select (*Off*, *Suggest*, *Act*; off for a new agent) and a
*Review now* button (`AgentInitiative`). With initiative on, its row shows where it stands (reviewing,
waiting and why, the last review, the `act` allowance), the **suggestions** it made with their
reason, source and prompt and **Start** (opens the new session) and **Dismiss**, the handled ones,
and its latest *Work left* reminder, following `initiative.changed`. A session an agent started
carries a note under its header (*Started by Planner in Work on its own initiative: …*) and in its
tooltip in the list, and `initiative.notice` raises an OS notification (Settings → Notifications →
*Notify about agents' suggestions and sessions*; clicking one for a started session opens it).

The window's *Agents* section (`EnvironmentAgents`) lists the environment's
[persistent agents](14-projects-and-automation.md#persistent-agents-implemented): a new
environment has none, *Add agent* asks for a name and an optional role, and each row has edit
(rename, change the role or the [permissions](14-projects-and-automation.md#agent-permission-profiles-implemented):
a *Local files only* checkbox and an *All / None / Only these* choice, with names, for MCP
servers and for plugins) and delete (with a confirmation: the agent's history is archived). A
limited agent's row shows what it is limited to. Each action applies at once; the list follows
`environments.changed`.

**New session (implemented):** *New session* (the *+* in the Projects panel's header; disabled while
disconnected) opens the new-session composer in the middle panel, which is also what the middle
panel shows whenever no session is open. It is a message box for the first message with the
session's options under it, in the same footer row an open session uses: the *Environment*
(the selected one, else the first, pinned ones leading), the *Model* (the model table and local
models, as in the [session footer](#environments-and-sessions-implemented); it starts on
`models.default`, read with `config.describe`, and offers *No model* when none is configured),
the *Profile* (the Ratio profile the session runs, described below), and *Start in a new worktree* (it creates a new git worktree and branch for this session; `worktrees.mode` in Settings → Worktrees is the default for new sessions), shown only for a local environment with a folder inside a git
repository (`environments.list` and `environments.changed` name those in `git`). Sending (Enter,
or Ctrl+Enter, as set in Settings) creates the session with `session.create` (`environment_id`,
`model`, `worktree`, `harness`) and sends the message to it; the send button alone starts it without one.
An environment with no folders, or none at all, disables sending with the reason beside the
options, and a refused `session.create` shows the daemon's explanation above the box. If the session
opens but the first send fails, its draft is available in that session's composer. A session
started without a model keeps its message queued until one is picked
([worktrees](14-projects-and-automation.md#worktrees)).

**Ratio profile picker (implemented, PROFILE-PICK).** The new-session footer's *Profile* select
lists *Native* (Imperium's own agent loop, no Ratio profile) and every package `harnesses.list`
reports with an `@turn` entry, `active` and no diagnostics, by name (*Consul*, *Emperor*, a user's
own), each with its profile's description; `harness.offered` is not a filter, and Aedile,
Apparitor and Quaestor (no `@turn`) never appear. Nothing is hard-coded: the list is the daemon's.
Untouched, it shows what the environment's [default mode](03-agent-engine.md#session-modes-chat-and-code-implemented)
runs (marked *Your default*): *Native* in Home, or with Ratio off; in a custom environment a
`harness.select` other than native, else `std:default`. A `harness.select` that cannot run a
session falls back to *Native* with a note saying so. A pick is for that session only: the setting
is not changed.
Once the user picks, the session is created with `session.create` `harness` set to that profile.
An untouched picker sends no `harness`: the daemon applies the default itself, so where it
cannot run (an environment's file turned Ratio off, a profile that no longer resolves) the session
still starts, on the native loop with the daemon's notice, instead of being refused. A profile other
than native is the user's own choice, so the desktop sends that create on the app's own connection
(`runtime_user_call`) and the webview subscribes afterwards. A window attached to another computer
sends the profile on its own connection, and that computer decides (`profile.remote`). When the choice is refused because the
connection is not the user's own on the local socket (the daemon's `-32005`, or the window is
attached to another daemon), the session is created on *Native*, named explicitly, and a toast
titled *<Profile> was not used* gives the daemon's words; it never runs another profile. Any other
refusal shows the daemon's error above the message box and creates nothing. With `ratio.enabled`
off (the user's own setting, which `harnesses.list` reports) the select stays in place, disabled,
showing *Native*, with *Off in your settings: Settings → Agents and workflow → Ratio profiles.* and an *Open
Settings* button (Settings on the Agents pane) beside it, and no `harness` is sent; a daemon without `harnesses.list` (before protocol 0.103) shows no
select. The shown profile is in the text colour, as the model is: it decides how the session runs.
An open session's footer shows *<Profile> profile* beside the model, read from
`SessionSummary.harness` (so it survives reopening and restarts); the native loop shows nothing.
Settings → Agents and workflow edits the two settings: *Ratio profiles* (`ratio.enabled`) and *Default profile*
(`harness.select`, a select of the same list; *Native* removes the key). Both apply to new sessions
at once. Code: `src/sessions/profiles.ts`, `src/sessions/createWithProfile.ts`,
`src/panels/ProfileSelect.tsx`, `src/settings/DefaultProfileRow.tsx`.

The Projects panel lists every session under its environment, one line each as in Claude's
app: a status dot (working pulses, needs attention is red, paused or waiting for a model is a
ring, watching and merged are green), the title cut short with an ellipsis, and how long ago it
was active (`5m`, `3h`, `2d`) on the right, which gives way to the *⋯* menu on hover. Everything
else (status in words, environment, model, cost, *Persistent*, worktrees) is in the row's
tooltip. The menu has *Rename*, *Pin*/*Unpin*, *Archive*, and *Show* its environment.

**Session titles (implemented):** after a session's first exchange the core gives it a title of
a few words, written in the background by a model that is cheap to ask at that moment (the
session's own model when it is local and loaded with a free slot, another loaded local model,
or the session's hosted model). It never loads a model for a title and the turn never waits;
without such a model, for background sessions and project agents, and when the model's answer is
not a title (a remark about the request, a refusal, more than one line), the title is the first
message's first words. Double-clicking a title (or *Rename* in its menu) edits it in place:
Enter or leaving the field keeps it, Escape cancels, and an empty title hands it back to
automatic titling. A title the user gives is kept by the daemon (`session.control` `rename`)
across restarts, archived sessions included, and no generated title replaces it; changes are
announced as `session.updated`.

Archived sessions (archived by hand, or on their own once
their pull request closes or after the inactivity set in Settings → Sessions; see
[archiving sessions](14-projects-and-automation.md#archiving-sessions)) leave the list and are
kept in a collapsed *Archived* group pinned to the bottom of the panel, apart from active
sessions, most recently archived first, with *Unarchive* in their menu. Opening one shows its
history with a note that it is archived and an *Unarchive* button in place of the composer. A sort
control in the panel header, beside *New session*, orders it *Recent* (the default: most
recently active first), *By environment* (grouped under environment headings, pinned
environments first), or *By status* (groups *Waiting for approval*, *Active* — working or
watching —, *Paused*, *Idle*, *Merged*); pinned sessions stay on top within each group, and the
choice is kept in the local layout. Pins on sessions and environments are kept by the daemon
(`session.control` `set_pinned`, `environments.update` `pinned`), so every client agrees and
they survive restarts; the daemon announces a changed session as `session.updated`. Clicking an
environment (or *Show* in a session's menu) opens that environment's view, which lists only its
sessions, with *All sessions* to return; clicking the row opens the session and selects its
environment. An environment's persistent agents are listed above everything else in its group,
titled *<environment> · <agent name>* (not renamed) and marked persistent in their tooltip; a session on
worktrees has a tooltip line for each worktree and branch. Every session's ⋯ menu ends with *Delete…* (an environment's persistent agent shows it off: its environment turns it off), in the archived list too. It opens a dialog that names the session and says the delete is
permanent: it removes the transcript and the session's stored data, stops the session first if it is running, and
touches nothing in the project folders. *Delete session* confirms, *Cancel* or Esc keeps it, and a refusal is shown in the dialog.
The app asks through its own `session_erase` command (`src-tauri/src/session_erase.rs`), which sends the daemon's
desktop-only `session.erase` over the app's own local-socket connection (the webview cannot send it, and a server
refuses it, so the item then fails with the daemon's reason). The session leaves every list and any view of it (its
transcript, a subagent's log) closes when the daemon announces `session.deleted`, which a session deleted elsewhere
(`imperium session delete`, `session.delete`) also does. The session's top bar shows only its
icon, title, and status badge (with *Resume now* while paused); everything else about the
session sits in the footer under the composer.

**Session footer (implemented):** a compact row under the composer, as in chat apps: the model
selector at the left (with the effort selector beside it for a model that can reason, then the
permission mode), then the session's cost once it has one, an options button, and the
context meter at the right. The options button opens *Display* (*Render Markdown*, and the
project and isolation tier) and *Usage limits* (how to wait when usage runs out:
`session.control` `set_resume_policy`) above the composer; the context meter opens the
[context breakdown](#environments-and-sessions-implemented), session totals, and recent outputs
there. Only one of them is open at a time; each closes with its button again or the panel's
close button.

**Session mode selector (implemented):** beside the model, a compact list of the session's
[mode](03-agent-engine.md#session-modes-chat-and-code-implemented), *Chat* or *Code*. A switch
takes effect at the next turn, so while a turn runs (or the session is archived) the selector
stays but is greyed out and disabled, with the reason as its tooltip; a refusal from the daemon
(work while Ratio is off) is shown beside it. New sessions start in the environment's default
mode.

**Effort selector (implemented):** beside the model, a compact list of the session's
[reasoning effort](04-models-and-routing.md#reasoning-effort) (*Low*, *Medium*, *High*, *Max
effort*). While the session's model cannot reason (the session summary's `reasoning`, updated when
the model is switched) the selector stays but is greyed out and disabled, with the tooltip *This
model doesn't reason*, and no effort is sent. When a local model's chat template does not know the
chosen level (on a configured server, from the first answered call on), the option names the one sent instead, such as *Medium effort (sent as high)*
(`effort_sent`). Choosing one sends `session.control` `set_effort`, which
applies from the agents' next model call, during a turn too, in chat and code sessions and on local
and hosted models alike (the options say that higher levels cost more on hosted ones), and is kept
across restarts; a
refusal shows its error beside the list. New sessions start at `models.effort`, which the
Settings window lists with the other model settings.

**Permission mode selector (implemented):** after the effort, a list as quiet as the effort
(muted text) of the session's [permission mode](05-tools-and-isolation.md#permission-modes-implemented):
*Plan only*, *Ask every time*, *Ask by rules* (the default), *Auto* (a classifier lets routine
in-scope calls run and asks about the rest; [auto mode](05-tools-and-isolation.md#auto-mode-implemented)),
*Accept edits*, and *Full access*,
each with a one-line description. Choosing one sends `session.control` `set_permission_mode`,
which applies from the agents' next call, during a turn too, and is kept across restarts; a
refusal shows its error beside the list. New sessions start in `permissions.mode`, which the
Settings window lists beside the isolation settings; deny rules and the
[safety floor](05-tools-and-isolation.md#permission-modes-implemented) hold in every mode, and
the floor also holds in unattended sessions (auto-fix, schedules, project agents), whose
floored calls wait in the approval queue with a notification. The floor is a best-effort guard against an agent's mistakes, not a security boundary, so *Full
access* is only as safe as the session's isolation tier.

**Model selector (implemented):** the footer's model is a themed list of the model table
(`models.list`; each row by id, with its spec, location, and tier; rows whose endpoint is not
configured are shown but cannot be chosen) followed by local models found in the model folders
(`models.local`, as `llamacpp:<id>` or `vllm:<id>`, unless the table lists them already); a
model outside both is listed as is, and a session without one reads *No model* in the accent
colour. Choosing one switches the session with `session.control` `set_model`, also for a session
waiting for a model, whose queued messages then run. While a turn runs the choice is held and
marked *After this turn* (with a button to keep the current model), and applied when the turn
ends, since switches apply between turns ([03](03-agent-engine.md#switching-models-and-compaction)).
Choosing never loads the model ([04](04-models-and-routing.md#when-models-load)): the transcript
gets *Switched model from x to y* at once, and when the estimate says the conversation is over the
new model's budget the footer notes that older turns are compacted when you send. The next
message loads the model and, when its context window is smaller than the conversation needs,
compacts it first: the transcript gets a notice naming the target, the token counts, how many
messages were summarised, and by which model. A refused switch (a missing key, a local model
the folders no longer have, a turn that started meanwhile) shows its error beside the list and
leaves the model as it was; a model that cannot load, or a conversation nothing fits, fails that
message's turn with the reason, and another model can be picked.
Breakdowns of a compacted conversation list the summary as its own category, *Conversation
summary*. (Before this, the picker sat among the header pills as a borderless native select
that read like plain text, listed only the table, and fell back to plain text when the table
was empty — so it was easy to miss and absent for local-only setups.) Each local model's option
(and each table row that names a local model) says what it is under its name: quantisation,
the context it was trained for, the most one agent may use (with *(auto)* when it is sized
automatically), the KV cache reserved (now while loaded, or at first) when that is less, and the
daemon's plan for it under its settings: layers on the GPU and the VRAM and RAM it takes (live
values while loaded), such as *Q4_K_M · 256k ctx · up to 128k/agent (auto) · 16k reserved ·
36/36 layers GPU · 3.1 GB VRAM · llama.cpp*, *22/48 layers GPU · 9.8 GB VRAM + 11.2 GB RAM* when
it would split, or *CPU · 6.2 GB RAM* on the CPU lane. The context meter below the input measures
a local model's conversation against that per-agent ceiling, so compaction starts near the
ceiling, not near the current reservation. The Local models page shows the layers on the GPU
(*36/36 layers on GPU*), says when the rest run on the CPU, and when a fixed KV pool was cut to
fit the GPU. A local model that cannot run here (a vLLM folder off Linux, or on Windows before `imperium runtime vllm setup --wsl`) is
listed but cannot be chosen. The new-session composer's model list is the same.

**Imperium Cloud account (implemented):** Settings, Imperium Cloud signs in (after the disclosure, and storing the key only once the account is confirmed) and out, and shows the balance, spend and caps. The session header marks a session on an `imperium:` model **Cloud**.

**Imperium Cloud model picker (implemented):** the Models panel's cloud button opens a picker over the catalogue of Imperium Cloud models. The daemon fetches the catalogue only while signed in (signed out the picker says so and nothing is asked of the cloud), each time the picker opens and otherwise at most once an hour, and keeps it in `<data>/cloud/catalogue.json`; if a refresh fails the last catalogue is shown with the reason. Each model shows its context window, its prices per million tokens in the account's currency with `A$` or `US$` (never a bare `$`; the daemon formats them, the app formats no amount), its capabilities and the data policy of every provider route (whether the provider trains on API data, how long it keeps it, zero data retention, regions). **Add to model table** writes a `[[models.catalog]]` row with `location = "cloud"`, the tier chosen in the picker (suggested from the model's output price), the tags `vision`, `reasoning` and `no-tools` from its capabilities, and its `context_window`; the add is the user's own call (`cloud.add_model`, through the app's own connection). A catalogue model is never routable, offered to agents or used by `prefer = "cloud"` until it has been added; added rows show in the table as *billed by Imperium Cloud*.

**Favourite and hidden models (implemented):** every row of the Models panel (the model table,
hosted and local) and of the Local models page has a star (favourite) and an eye (hide). A
model has one mark at most, so favouriting a hidden model shows it again. Marks are kept by the
spec a session uses (`<runtime>:<id>` for a local model, the row's spec for a table row), so a
local model marked in either place is marked in both; they are app settings, saved in the
`settings` document in `desktop/` ([persistence](#settings-and-persistence-implemented)), and
survive updates and reinstalls. In the model panels favourites come first, then the other
models in the panel's own order, then the hidden ones in a collapsed *Hidden (n)* group at the
end, dimmed, each with its eye to show it again. The model configuration dialog's navigation follows
the same order with *favourite* and *hidden* badges. The session's model selector, the
new-session composer's model list, and the command palette's *Use …* commands list favourites
first (under *Favourites*, the rest under *Models*, when any model is marked) and leave hidden
models out; the session's current model stays listed, dimmed under *Hidden*, while it is
hidden, so the selector still shows what is selected. The main window also keeps the daemon's
`models.hidden` in step with the hidden marks (through `models.set_config`, only when they
differ), so the root agent's `list_models` leaves hidden models out and a hidden local model
outside the model table is not offered for delegation by name
([model awareness](04-models-and-routing.md#model-awareness-and-model-cards-implemented)).
Routing still sees a hidden model that is in the model table.

### Branches and model comparison (implemented)

**Branch from here.** A message in the transcript shows a quiet branch button at its corner on
hover or keyboard focus. On a reply it starts a new session holding the conversation up to that
reply (`session.branch`, `at` the entry's history event) and opens it; on one of the user's own
messages the branch ends just before the message, which comes back in the composer to edit and
send again. The original is kept as it was, and the new session says where it came from under
its title (*Branched from …*, with a link back). Archived sessions offer no branch button.

**Branches in the list.** A branched session is listed directly under the session it was
branched from, one level in (deeper for a branch of a branch), as the same compact one-line row;
its tooltip names its source. A branch whose source is archived, in another group, or deleted
stands on its own.

**Comparing models.** The compare button in the session footer (disabled while a turn runs)
opens a form: tick two to four models (enabled table rows, then local models found in the
folders) and write the message. Starting it calls `session.compare`, adds the branches to the
list at once, and replaces the session panel with the compare view: one column per model with
its alias, tokens in and out, cost, and model time for the turn, and its reply as it streams
(the quickest and cheapest finished columns are tinted). *Keep this one* calls
`session.compare_pick`, which keeps that branch and archives the others (they stay in the
archive); *Pick and merge* (for a branch with a worktree) keeps it and opens the merge dialog;
*Open* shows a column's branch as an ordinary session, whose note links back to the
side-by-side view. A branch with a worktree of its own also has *Merge into source…* in its
note: the merge dialog (`session.merge`, [14](14-projects-and-automation.md#branching-and-comparison))
first shows the daemon's dry run (files that change, conflicts, secret files that stop it), and
*Merge* (with *Archive the branch after merging*) writes it; the wording and when *Merge* is
offered are in `apps/desktop/src/sessions/merge.ts` (tested in `test/merge.test.ts`).

The **Worktrees** panel (`worktrees`, `apps/desktop/src/panels/WorktreesPanel.tsx`; its logic is in
`src/worktrees/model.ts`, tested in `test/worktrees.test.ts`) lists the git worktrees of the
repositories the environments use (`worktrees.list`, [14](14-projects-and-automation.md#worktrees)),
grouped by repository with the main checkout first and filtered to the selected environment: branch,
who made it (a session, a writer, or nothing Imperium recorded), how far ahead of and behind its base
line, *Uncommitted* or *Clean*, and its size (*at least* when the walk stopped at its limit). *Open*
starts a session on the folder; *Sync…* is offered when behind (not for a writer's worktree, whose
branch is merged instead; the daemon refuses a worktree with uncommitted changes, and a sync
writes uncommitted files, so the row stays behind until the user commits); *Merge…* when the worktree holds work
(and never for the main checkout or one Imperium did not make), with the merge dialog's dry run first;
*Remove…* asks first and, for a worktree that holds work, says what is lost and offers *Remove
anyway*. The calls are the user's own, so the panel makes them on the app's own connection.
Archiving a session under `worktrees.cleanup = "on-archive"` removes its worktrees in the background;
those kept because they hold work stay in the list. The column state, standouts and form rules are in
`apps/desktop/src/sessions/branches.ts` (tested in `test/branches.test.ts`).

### Pull-request card (implemented)

A session bound to a pull request (`SessionSummary.pull_request_url`,
[14](14-projects-and-automation.md#github-auto-fix)) shows a card between its header notes and the
plan (`panels/PullRequestCard.tsx`, styles in `styles/pull-request.css`, rules in
`sessions/prCard.ts`, tested in `test/prCard.test.ts`). The card reads `pull_requests.status` once
and then follows the `pull_requests.changed` notifications of its session (an answer that arrives
after a newer notification does not replace it; a null status only clears what is shown, and the
empty state follows the session summary losing its `pull_request_url` through `session.updated`). It never polls and never calls GitHub. `imperium pr status` prints the same data
in a terminal, and `imperium pr automerge status|off SESSION` shows or turns off auto-merge.

- **Collapsed:** a state badge (*Open*, *Draft*, *Merged*, *Closed*, each with its own icon), the
  title, `owner/repo#12`, an *Open* button and a *Details* disclosure; then one line of facts, each
  with words as well as colour: the checks (a `ToolState` icon for running, passed or failed, and
  `N failing`, `N running`, `All N passing` or `No checks`), the review decision, conflicts and
  GitHub's merge state (a mergeability GitHub has not worked out yet keeps what the card showed for a poll or two instead of flapping) (*In the merge queue*, *Behind its base branch*, and so on). Failing checks
  are listed under it (five, then *and N more*). A merged or closed pull request keeps only its
  checks line.
- **Details:** the branches, the *Fix CI, review comments and conflicts* and *Auto-merge* switches, the merge
  method picker and *Stop following this pull request* (`pull_requests.unbind`; while auto-merge is on the button reads *Stop following and turn auto-merge off*, because unbinding turns it off first and, if GitHub refuses, keeps the binding and says why). The auto-fix
  switch is an ordinary `pull_requests.set_monitor` call: it can be turned on while the pull
  request is open (the daemon refuses a pull request the signed-in account did not open and says
  so) and off at any time, with what it does beside it and in its accessible name. After a wake
  the card shows a warning notice, *Untrusted comment text was handled*, with a *Got it* button
  (`ack_untrusted`) that clears it, and a line saying how many comments from people without write
  access woke nothing (`ignored_comments`). The *Auto-merge* switch is on while GitHub holds the
  request, and its note says plainly that GitHub then merges when its own rules pass **with nobody
  looking at the code again** and that Imperium never merges it itself. Turning it **on** runs the
  app's own `auto_merge_enable` command (`src-tauri/src/auto_merge.rs`): a native confirmation
  dialog, written from the daemon's status, names the repository, the branch and base, the commit
  and the method, and only *Turn on auto-merge* continues (the webview never holds a challenge; the
  daemon answers only the installed desktop app). Turning it **off** is an ordinary
  `pull_requests.set_auto_merge` call with `enabled: false`. The picker lists only
  `allowed_methods`, preselects `github.automerge.default_method` when allowed and otherwise the
  first allowed of squash, merge, rebase, and is inert once the request is on; it says so when the
  repository's methods could not be read or the requested method is not allowed. The switch is
  disabled, with the reason beside it, for a draft (*GitHub does not allow auto-merge on a
  draft*), a merged or closed pull request, `auto_merge.reason_unavailable` (a repository that
  does not allow it, a merge queue, merge settings the token cannot read) and
  `github.automerge.allowed = false`. Rules in `sessions/prCard.ts` and `sessions/autoMerge.ts`
  (`test/prCard.test.ts`, `test/autoMerge.test.ts`, and `test/autoMergeScan.test.ts`, which fails if
  a mod's allowlist or sources name an auto-merge call).
- **Errors:** `PrStatus.error` shows in a warning `Notice` above the last good data, which stays;
  the card does not blank. A binding still awaiting its first read shows the neutral loading line with the daemon's
  reason; a real failure shows the warning. Focus moves with the card: Cancel and ending the binding
  return it to *Bind a pull request*, and a successful bind puts it on *Details*. Switching sessions
  resets the card.
- **No pull request:** one muted line with *Bind a pull request*, which opens an address field
  (`https://github.com/owner/repo/pull/12`, checked in the window before it is sent) and *Bind*
  (`pull_requests.bind`); the daemon's refusal (another repository, no token) shows under the
  field. An archived session shows only *Pull request owner/repo#12*, with no polling.
- **GitHub's text is data.** Titles, branch names, check names and the error are drawn as React
  text only: no Markdown, no HTML, no `href`. They go through the Extensions window (Plugins tab)'s `plain()` (control
  and direction characters removed) and onto one line. The one link, *Open*, is shown only when the
  daemon's address is exactly `https://github.com/<owner>/<repo>/pull/<n>` and opens in the user's
  own browser (`openExternal`).

### Exporting transcripts (implemented)

A session's ⋯ menu in the Projects panel has **Export as Markdown** and **Export as JSON**,
for running and archived sessions alike. The app asks the daemon for `session.export`, which
builds the transcript from the session's journal, and saves it through the native save dialog
(a download in a browser build). In the app the shell opens the save dialog itself and
writes only the file picked there (`save_export`; the page cannot name a path, only a `.md` or
`.json` file name to suggest, and transcripts over 64 MiB are refused). Exports are verbatim,
so they can hold anything an agent read or ran, secrets included: when one looks like it
holds a credential the warning names the kinds of secret the matcher is sure of and counts the other
strings that only look like one (git hashes do not count). The
shell asks before opening the save dialog (in a browser build the page asks in its own
ConfirmDialog, *Save anyway*), and the CLI prints a warning. No warning does not
mean no secrets: read an export before sharing it. The transcript holds every message, each tool call with its arguments and result, the
subagent task tree with each subagent's own log under the task that started it, compaction
notices, and the files attached to messages or created by agents. Subagents of an archived
session open in the agent view like any other (read-only: no *Resume* or *Cancel*, no
composer). The CLI does the same with `imperium session export <id> [--format md|json]
[--no-subagents] [-o file]` ([02](02-architecture.md)). A redacted copy to share is made with
`imperium session bundle` or *Share as bundle* ([02](02-architecture.md#session-bundles),
[below](#sharing-sessions)).

### Session search (implemented)

A search box sits at the top of the Projects panel (*Search sessions*, or *Search this
environment's sessions* in an environment's view). Typing searches what was said and done in
every session, running and archived, with `session.search` (after a short pause in typing; Escape
clears it); while a query is entered its results replace the list. Each result is one session:
its title (with an archive mark when archived), the best excerpt with the matched words marked,
and what matched (*You*, *Reply*, *Tool*, *Subagent brief*, *Subagent report*, or *Title*), when,
how many more matches the session has, and *related* for a match found by meaning rather than by
its words. Choosing a result opens the session scrolled to that point of the conversation, the
entry outlined for a moment: each transcript entry remembers the index of the history event it
started at, and the hit's `event_index` picks the entry holding it. The search call is exported
as `searchSessions` (`apps/desktop/src/sessions/sessionSearch.ts`) for the command palette. How the index
is built and ranked is in [17](17-memory.md#session-search-implemented).

### Attachments and voice input (implemented)

The composer has a dictation language menu beside the mic button (`voice.language`). `voice.status` answers the language, the model, whether it is English-only and whether live text is on; with an English-only model and another language the composer refuses before it opens the microphone, and the daemon refuses the recording too.

With `voice.partials = "on"` and local transcription, the composer sends the last 20 s of audio every 1.5 s, one request at a time (`voice.transcribe` with `partial`). The text appears labelled "Provisional" outside the draft and outside any live region; release or cancel drops late replies, and the final text of the whole recording is announced once. A provisional pass never downloads a model, asks for consent or restarts the server. The voice spike measured too much lag for `auto` to turn it on.

Accessibility of the voice surfaces (`e2e/voice-a11y.spec.ts`: axe, a spy on every live region, keys, reduced motion, forced colours):

- A polite live region says "Reading aloud" once each time reading starts; the voice previews in Settings have their own inside the dialog. Esc and the stop-speaking key stop.
- The recording status is read once: its ticking clock is hidden from screen readers, and a failure is an alert. The recording state is written out, not only coloured, and its dot is still with reduced motion.
- The consent card takes focus on Cancel, which sends nothing, as does Esc; focus then returns to the message.
- The dictation language is the app's own select, in the tab order between the message and the mic button.
- Each "Remove" of a hosted-speech consent names its service.

**Attaching files.** The session composer takes files three ways: the paperclip button (a native
file picker in the app, the browser's in a browser), pasting (a screenshot or copied files), and
dropping them on the composer, which shows a dashed ring while files are over it. In the app the
window reports dropped files by path; in a browser the files themselves are uploaded (up to
12 MB each, the most one daemon message carries). Each file is staged with `session.attach` and
shows as a chip above the message box: a thumbnail for images, an icon otherwise, its size, a
spinner while it uploads, and a warning with the reason when the daemon refused it (too large,
unreadable). Its tooltip names the file's path and how the model will receive it. Chips can be
removed before sending; a message can be sent with attachments and no text. The chips go with
the message (`session.send`'s `attachments`, also when it waits in the queue, where a paperclip
and count mark it) and show on the message in the transcript, from the journal, so resumed and
archived sessions show them too.

What the daemon does with a file depends on what it is (read from its first bytes, not its
name) and where it is:

- **Where it lives.** A file inside the session's folders or path grants is referenced where it
  is. Anything else (pasted, uploaded, or dropped from elsewhere) is copied into the session's
  attachments folder, `<data>/attachments/<session id>/`, which the session's tools may read
  (a read-only grant) and which is deleted with the session. Files over
  `sessions.attachment_max_mib` (default 10) are refused. When the message is sent the daemon
  checks each attachment again: it must still be in the attachments folder or inside the
  session's folders and grants (a client cannot point it elsewhere), and its kind and size are
  read again from the file.
- **Images** (PNG, JPEG, GIF, WebP) go to the model as image parts when the session's model has
  vision: its model table row is tagged `vision`, or it is a local llama.cpp model with a
  multimodal projector (`mmproj`) beside it. For a model without vision see
  [images for a model that cannot see them](#images-for-a-model-that-cannot-see-them-implemented):
  another model describes the image, or, when none can, the agent is told it could not be seen
  and given the image's path to use with its tools. The composer chip says which: *described*
  when `attachments.describe` is on and a model could describe it (the daemon's `session.attach`
  answer says so), *path only* when none can; the tooltip repeats it. Whether the model is up
  when the message is sent is not known earlier, so a description that then fails is reported in
  the message's notice.
- **PDFs**: the text is extracted (the `pdf-extract` crate) and included, up to 100,000
  characters with a truncation marker; for a vision model the JPEG page images embedded in the
  PDF (what scanned pages usually are) go along as images. A page with neither extractable
  text nor an embedded JPEG is drawn to a PNG (the `hayro` crate, no system library), so
  scans in other encodings and drawn-only pages are seen too. Up to eight images per file,
  JPEGs and drawn pages together, in page order. For a model without vision, a PDF with no
  text layer has those images described like an image.
- **Limits on reading.** A PDF is untrusted and its parser and renderer cannot be
  interrupted, so its text is extracted, its JPEGs are taken out and its other pages are drawn
  in a child process (the `imperium` program started again) held to 768 MiB of memory by a cap
  unit and stopped after 10 seconds for each of these steps; what was finished by then is
  kept. A drawn page's longest side is at most 1568 pixels (small pages are enlarged at most
  three times) and its PNG under 5 MB; a page declaring a size no page has, or coming out
  blank, is skipped. When drawing fails, the attachment keeps its text block and any JPEG
  images.
- **Text files** (UTF-8 without NUL bytes) are included up to 100 KiB, cut at a character
  boundary with a marker naming how much was left out and the path to read the rest from.
- **Anything else** is a path the agent reads with its tools.

Files can also be **mentioned** from the message box, see
[file mentions and /init](#file-mentions-and-init-implemented).

The model reads the files in an `<attachments>` block before the message's text, read again at
the start of the turn, but only while the path is still the one checked when the message was
sent and is a regular file; a file replaced by a link, a pipe or device, or moved in the
meantime is reported as unreadable instead, and so is an image or PDF that grew past the size
seen at send (text is cut at 100 KiB anyway). Known limits: the check and the read are two
steps, so a swap in between is not caught, and a hard link put at the same path is
indistinguishable from the file. The context breakdown counts that block and the images (estimated at 800
tokens each, calibrated by the reported prompt size) as **Attachments**. In a remote runtime
(Docker container, WSL, SSH) the attachments folder is not reachable by the agent's tools; text,
PDF text, and images still go in the message.

### File mentions and /init (implemented)

**`@` mentions.** Typing `@` at the start of a word in the session composer opens a picker over
the session's files, best match first (a fuzzy match of what is typed against the path, at the
start of a name or path segment scoring highest). The arrow keys move through it, Enter or Tab
chooses and Esc closes it for that word. Choosing a file puts `@path` in the message (`@"my
notes.md"` when the path has spaces) and adds a chip, staged with `session.attach` like any
other file, so a text file is included up to the attachment limit with a truncation marker and
anything else is a path (see [attaching files](#attachments-and-voice-input-implemented)); there
is no second attachment path. A directory is named, not attached: its chip is ready at once,
and the sent message ends with a line saying which folder `@docs` is. Deleting the `@path`
from the message drops its chip, and removing a chip takes its `@path` out of the message.

The daemon makes the list (`session.files`, with `query` and `limit`), so the app never walks
a disk and a remote, SSH or container session works the same: the search covers every folder
of the session and the project worktrees beside them, skips `.git`, honours `.gitignore` and
`.ignore` files, does not follow links out of the workspace, and leaves out any file or folder
that a permission rule asks about or denies (the way `glob` does). The walk is kept for
five seconds per set of folders, so typing only ranks it again, and a local walk stops after four
seconds or 200,000 entries (the result then says it is truncated). In a remote runtime the list
covers the session's folders only (not project worktrees, path grants or `.ignore` files): it
comes from `git ls-files` there (honouring `.gitignore`), or `find` outside a repository, read
NUL-separated so names with non-ASCII characters or line breaks stay whole, and each path is
checked against the rules afterwards. The attachment of a mention is `session.attach` with
`mention: true`, which holds it to the same limits: a path outside the session's folders and
path grants is refused instead of copied into the attachments folder, and so is a file that a
rule asks about or denies (read it through the agent so the rule applies). A mentioned file in
a remote runtime is read there (up to the attachment limit) and copied into the attachments
folder.

**`/init`.** Sending `/init` (optionally followed by what to emphasise) in a session does not
send that text. The app calls `session.builtin` with `command: "init"` (`session.init` stays for older clients), and the daemon sends the built-in prompt of
`imperium_engine::init_prompt` as an ordinary user message: the agent reads the README,
manifests, CI files and a sample of the code with its read tools, then writes `AGENTS.md` in
the project folder (the file Imperium loads as project instructions, together with
`CLAUDE.md`) with its edit tools, so permission rules apply and the edit is approved as any
edit is under the session's permission mode. An existing `AGENTS.md` is never overwritten: the prompt
tells the agent to find what is missing or out of date and make targeted edits that keep its
structure and wording, and to update a lone `CLAUDE.md` instead of creating a second file. The
message waits in the queue while the agent is busy and waits on the session's budgets like any
message. `/init` is a command of the session composer only: in a subagent's view it is sent as
text.

**`/code-review` and `/security-review`.** Two more built-in commands of the session composer,
sent the same way: the app calls `session.builtin` (`command` `code_review` or
`security_review`, `args` the text after the name; `session.init` is the same call for `init`
and stays for older clients), and the daemon sends the built-in prompt of
`imperium_engine::review_prompt` as an ordinary user message. The agent reviews with its normal
tools (`git`, `gh` when installed, the file tools) under the session's permissions; no tool was
added, and the prompt tells it to report and not to edit, so an edit still goes through the
approval path. One agent does the whole review (no `spawn_agent` fan-out in this version). The
arguments are an optional effort word, then an optional target:

- **Effort**: `low` (a few findings it is highly confident of), `medium` (the default), `high`
  (thorough, with moderately confident findings marked) or `max` (`xhigh` is the same: exhaustive,
  uncertain findings included with their confidence). It steers the review's depth only; the
  session's own reasoning effort is separate.
- **Target**: none reviews the uncommitted changes (`git diff HEAD`, untracked files) and the
  branch's commits against its base; a number or `#123` reviews that pull request of the session's repository with `gh pr diff`, and a
  pull request URL is given to `gh pr view` and `gh pr diff` whole, so a pull request of another
  repository is the one reviewed (when `gh` is missing the agent says so and may offer a
  `git fetch origin pull/N/head`, which is approved like any command); anything else is a branch
  (reviewed against its base) or a path (its current content and changes), whichever it turns
  out to be.

Every finding is reported with `path:line`, a severity, a confidence and a suggested fix.
`/security-review` covers injection, authentication and authorisation, secrets, path traversal,
SSRF, XSS and CSRF, unsafe deserialisation, cryptography, trust-boundary races, unsafe code and
dependencies, and each finding carries exploitability reasoning. Examples: `/code-review`,
`/code-review 123`, `/code-review high feat/x`, `/security-review max src/auth`. The registry
(`sessions/slash.ts`) holds each command's description and argument hint.

**Skills (`/<skill>`).** Typing `/` at the start of the message opens a picker: the built-in
commands first, then the session's skills (`session.skills`: the user's, the project's and its
plugins' skills that the user may invoke), each with its argument hint and description, matched by
full name or by the part after the plugin (`deb` finds `doctrine:debugging`). Arrow keys move,
Tab or Enter completes the name (Enter on a name already complete sends), Esc closes it. A
message that invokes a skill, `/<skill> [arguments]`, is sent as an ordinary message, and always
queued (even with Ctrl+Shift+Enter), since it starts a turn of its own: the daemon expands it to
the skill's instructions with the arguments filled in, and the skill's `allowed-tools` limit that
turn. A built-in command keeps its name over a skill of the same one; see
[invoking skills](06-extensibility.md#invoking-skills-and-their-tool-limits-implemented).
The picker also lists the prompts of the session's connected MCP servers after the skills, as `/mcp__<server>__<prompt>` with the prompt's declared arguments as the hint (a plug icon); they are sent as ordinary messages and queued the same way, and the daemon fills the prompt's arguments from the words that follow and sends what the server returns as the turn, framed as untrusted (see [06](06-extensibility.md#mcp-prompts-as-slash-commands-implemented)). A built-in command and a skill keep their names over a prompt.

#### Images for a model that cannot see them (implemented)

When the session's model has no vision, an attached image (and the page images of a PDF with
no text layer) is described by a model that has, and the model reads the description in the
`<attachments>` block where the image would have gone:

- **Which model.** `attachments.describe_with` names a row of the model table (its `id` or its
  `<endpoint>:<model>` spec), used as given. Unset, routing picks a row tagged `vision` (a task
  tagged `vision`: `[[routing.rules]]` and `require = ["vision"]` apply, unavailable or backed-up
  local models are skipped), and when the session's model runs on this machine only a local
  row, so a picture is not sent to a hosted model unasked; with no local vision row it is not
  described, and the model is told so. In a hosted session, routing may pick another provider's
  `vision` row, so the image goes to that provider. Naming a hosted row in `describe_with`
  from a local session sends the image off the machine on purpose: the session's notice then
  says "sent to a hosted model". A local llama.cpp model with a projector but no `vision` tag
  is not picked; tag its row or name it in `describe_with`.
- **How it is framed.** The text is wrapped as a machine-generated description (naming the
  model that wrote it), marked as untrusted data about the file and not text from the user or an
  instruction; tags that could close the block (`</attachment>`, `</description>`) inside it
  are defused. The describing call is told to treat text in the image as content to transcribe.
- **Budgets.** One call per attachment (a scanned PDF's pages go in one call), at most
  `attachments.describe_max_tokens` tokens (up to four times that for a multi-page PDF) and
  `attachments.describe_timeout_s` seconds (a local model's loading time counts); the whole
  message waits at most twice that, and a model that timed out or failed is not asked again for
  the message's other images ("describing model unavailable"); at most
  `attachments.describe_max_images` images (attempts count, failed or not) and
  `attachments.describe_max_chars` characters of description per message, later ones noted as
  not described. While the session is stopped, describing waits for it to go on, and a call
  the stop cut short is asked once more after the resume instead of leaving the image unseen.
  A notice ("describing N images…") says so before the first call. A scanned PDF is parsed
  once for the whole message: the text read to decide whether it needs describing is the text
  the model is given. The call counts toward budgets and the usage log as any model call, and a
  model whose budget does not allow it is not called.
- **Cache.** A description is kept for the session by the SHA-256 of the file and the describing
  model, so the same file attached again, or in a later message, is not described again. A
  resumed session keeps the descriptions in its saved conversation; the cache itself is not
  saved.
- **When nothing can describe it** (no vision row, `attachments.describe` off, a failed or slow
  call, a budget, a limit above), the model is told in the block that the image could not be
  described and why and that it has not seen it, and the user gets a notice naming the
  attachment and the reason. An image is never left out without a word.

**Push-to-talk.** Hold the push-to-talk key (Settings → Keyboard: Ctrl+Space by default, Alt+Space,
Ctrl+Shift+Space, F8, or *Off*; on macOS Cmd counts as Ctrl, and where the system keeps a
combination for itself, such as Spotlight's, pick another) while
focus is in a session, to record from the microphone and release to transcribe, or press the mic button beside the message
box to start and again to stop. A status line above the composer shows a pulsing dot and
the time while recording, then *Transcribing…*. The words go into the message box at the caret
(not sent), so they can be checked first. Esc cancels a recording; a tap shorter than 0.3 s is
discarded.

**Capture and the recording indicator.** An AudioWorklet (`public/pcm-worklet.js`, a same-origin
file) feeds samples that become 16 kHz mono PCM16 in a WAV built in memory; nothing is written to
disk or logged. `voice.input.mode = "toggle"` starts on one press and stops on the next, or after
`voice.input.max_seconds` (default 120); the mic button toggles in both modes, and Esc cancels. Every
microphone track stops on stop, cancel, error, window close and session switch. While one is live,
"Recording" shows in the composer and the window title bar. Starting a recording stops speech
playback. A window without `getUserMedia` or `AudioWorklet` says it cannot record. On macOS the app
carries the audio-input entitlement; on Linux it enables WebKitGTK media streams and allows the
microphone only to its main and panel windows.

The audio goes to the daemon (`voice.transcribe`), which sends it to the
OpenAI-compatible `/audio/transcriptions` endpoint configured as `[media.transcription]` (see
[media](09-media-generation.md)); without one the status line says speech-to-text is not set up.

**Consent before speech leaves this computer.** A hosted speech request to a host that is not this
machine needs a consent for that endpoint, origin and kind (recorded audio or reply text), else the
daemon refuses it (`VOICE_CONSENT_REQUIRED`) and sends nothing. After something you did in a visible
window the app shows a card: Allow once, Always for this endpoint, or Cancel. Loopback endpoints and
local engines never ask. "Always" is kept in `voice-consent.json` in the data folder (only your own
process can change it; a missing or unreadable file means no consent) and listed, removable, under
Settings, Speech. Speech requests follow no redirect and use no proxy. While a hosted
transcription is in flight the status line reads *Transcribing on <host>*.

**Reading replies aloud.** `voice.speak` strips markdown, leaves out code blocks unless
`voice.speak.read_code` is on, and streams one `voice.audio` chunk per sentence to the requesting
connection only; nothing is written to disk or the session log. `voice.stop`, a new `voice.speak` or
closing the connection ends it. `voice.speak.engine = "auto"` uses a local engine, else the system
voices, never the hosted one; `"hosted"` uses `[media.speech]` behind the consent gate. Settings,
Speech says when the system has no voices.

**Voice section (implemented).** Settings, Speech has a "Voice" sub-heading with the
engine, voice, speed, auto-read, read code blocks, recording mode and key, language and live
transcripts. The voice row (`VoiceRow`) lists the engine's voices (`voice.voices` for Kokoro, the
webview's for the system) with licence and attribution, and "Preview" reads a fixed sentence.
Changes apply to the next utterance.

In the app every assistant message has a speaker button (stop while it plays). One reply plays per
window: another speak, a new message, a recording, Esc (consumed only while something plays) or the
rebindable stop key (Ctrl+Shift+.) ends it. Audio clips are scheduled back to back with Web Audio.
`voice.speak.auto_read` (off by default) reads each reply of the focused session that the window saw
start, never loaded history, a background session or a detached window. The app cannot detect a
screen reader, so turning auto-read on is the explicit choice; with one running a reply is spoken
twice. `voice.speak.rate` (0.5 to 2.0) sets the speed.

**Local whisper (implemented).** With `[voice] transcription = "local"` (default `hosted`) the
daemon transcribes on this machine instead: it runs whisper.cpp's `whisper-server` as a
supervised child process and sends the recording to its OpenAI-compatible
`/v1/audio/transcriptions` route on a loopback port. Nothing leaves the computer.

- **Setup.** `voice.local.binary` names the `whisper-server` (found on `PATH` when empty) and
  `voice.local.model` a ggml model file such as `ggml-base.en.bin`. With no model, turning on
  `voice.local.download` fetches `voice.local.model_file` from `voice.local.model_repo` the first
  time, through the same Hugging Face path model downloads use, into the models download folder;
  it is off by default so nothing downloads unasked. The app sends WAV; ffmpeg is used only
  when `voice.local.convert` is on (off by default).
- **Lifecycle.** The server starts on the first recording (loading the model takes a few
  seconds, shown as *Transcribing…*), is checked until it answers (`/health`, else its start
  page) and abandoned after `voice.local.start_timeout_s`, stays up while recordings come, and
  stops after `voice.local.idle_stop_s` of no use (never during a transcription). One that exits
  on its own, or whose last request failed, is replaced by the next recording. Its output is
  `<data>/logs/whisper.log`.
- **Memory beside the language models.** Before starting, the server's footprint (the model file
  plus a quarter and 256 MiB) is planned against the room left beside the loaded models: on
  the GPU when it fits there and `voice.local.gpu` is `auto`, else on the CPU (`--no-gpu`) in
  RAM, else the recording fails saying how much memory is missing. While it runs, its memory is
  taken from the budget the residency controller plans language-model loads against, and added
  back into the controller's readings of free memory so it is taken off once, not twice. Loading
  a model while the server starts is serialised: the server looks at the room only after any
  model load in flight has finished.
  It never makes a language model leave. When a language model cannot load only because of the
  memory it holds, the server stops as soon as no transcription is running and the model loads;
  the next recording starts it again, on the CPU if the GPU is taken.
- **Failures** (no binary, no model, no room, a server that did not start or answered with an
  error) reach the push-to-talk status line as its error, naming the setting to change or the
  log to read.

Not built: swapping an idle language model out to give whisper the GPU (it falls back to the
CPU instead), streaming partial transcripts while still recording, and a status row for the
server on the Local models page (`model.residency` events do not carry it).

The microphone needs the operating system's permission. macOS asks the first time (the app's
`Info.plist` carries the usage description); on Windows, WebView2 asks; a refusal shows how to
allow it in the system's privacy settings. No Tauri capability is involved (recording is a web
API), and on Linux it depends on WebKitGTK's media support.

### Comments on the assistant's replies (implemented)

Select text inside one assistant message and a **Comment** button appears under the selection
(it is a button in the page, so it is reached by Tab after selecting with the keyboard too). It
opens an input anchored there: Enter adds the comment, Escape cancels. A selection in a user
message, in a tool call, or one that runs across two messages offers no button. While a comment
is being written or pending, its excerpt is highlighted with the CSS Custom Highlight API
(`::highlight(review-comment)`), which marks the text without changing the transcript's
elements; switching Markdown rendering off or on rebuilds the text, and a highlight on it is then
lost (the comment stays).

Pending comments are listed above the composer, numbered in the order they were added, each
with its excerpt and a button (`Remove comment N`) to drop it. There is one list per session,
kept in memory only: it survives switching to another session and back, but not a restart.

On send, the message is each comment in order (the excerpt as a quoted block, a blank line, then
the comment), then the composer's own text, all separated by blank lines. The excerpt is trimmed,
cut after 500 characters with an ellipsis, and has a `>` and a space before every line:

```text
> drops the last token
> It never reads past the delimiter.

Is this the off-by-one?

Please fix both.
```

A send with comments and no text is allowed. A message with comments is never a slash command or
a skill invocation. The list clears once the daemon accepted the message (a used-up budget that
asks first counts as accepted: the message waits for the answer) and stays after a failed send,
so the comments are not lost. Nothing changes in the protocol or the daemon: only the user
message text is shaped. The pure part (quoting, message assembly, the per-session lists, where a
selection may be commented on) is `apps/desktop/src/sessions/comments.ts`; the button and input
are `panels/CommentLayer.tsx`, the list `components/CommentList.tsx`.

## Setting up models (implemented)

Models already on disk are set up from the app, with no config file edit and no daemon restart.
Each step below writes the user's `config.toml` through the settings table and applies the change
to the running daemon at once ([04](04-models-and-routing.md#setting-up-models-from-the-app)).

- **First run.** While no model is usable (no default, no table row with a configured endpoint,
  no runnable local model), the new-session composer and the Local models page show three
  cards, each with an icon, one line of explanation and one large action (`--control-h-lg`):
  *Add a model folder* (*Add folder*: the native folder picker; the folder is scanned at once and the
  number of models found is reported), *Download from Hugging Face* (*Download*: on the Local models page it
  opens the [model browser](#model-browser-implemented); in the composer it opens the Local models page), and *Connect an API endpoint* (*Connect*: a form of `Field`s for a
  name, base URL, API key, and an optional model, which then becomes the default; the key goes to
  the system keychain, `models.add_endpoint`). The cards stack in a narrow column and sit side by
  side in a wide one; failures show as `Notice`s.
- **Local models off by default.** A card at the top of the Local models page holds the *Enabled* switch of
  `models.local.enabled`. While it is off the card says so, with how to turn them on; the models below carry an *off* badge, their *Use* and
  *Test* buttons are disabled, and setup (*Add folder*, *Download*, the download form) waits for
  the switch. Each model row also has its own *Enabled* switch (*Use this model*), kept while the
  global one is off. The Models panel says the local rows are off, and the new-session view
  suggests no house model and offers no setup that downloads. See
  [04](04-models-and-routing.md#local-models-are-off-by-default-implemented).
- **Rescan.** *Rescan* calls `models.rescan` (a plain re-read of `models.local` does not scan),
  shows a spinner while it works and then how many models it found and which are new or gone, or
  the error. It lists models as off when the switch is off and enables and starts nothing.
- **Layout.** The Local models page (the model configuration dialog's first item under *Local
  models*; it replaced the Local models panel) has the switch card, then a small, quiet *Rescan*
  (scan the folders again) and *Find more models* (the model browser), the model folders, the
  models, the skipped items, the Hugging Face download form with every download's progress
  (a finished one can be dismissed), and the *llama.cpp runtime* card at the bottom. Saved
  layouts that still place the old panel (the global layout and environments' own, imported
  presets, and repository layout files) open without it (`layout/removedPanels.ts`). A model's own
  switch saved on the page also drops an unsaved switch of that model in the dialog. It shows no free-memory summary
  (the [Resources panel](#resources-panel-implemented) does). The model tables use the shared
  `.table` and nothing in these panels has a fixed minimum width, so a side column of about 255 px
  (the default layout at 1024 px wide) shows every control inside it: the Models table drops its
  Tags column below 44 rem of panel width and its Where and Tier columns below 36 rem (they move
  to lines under the name), and the Local models table drops the *On this machine* column below 52
  rem (the fit moves under the name) and below 44 rem becomes one block per model, its name and
  facts above its actions.
- **Model folders.** The Local models page lists the folders scanned, with *Add folder* and a
  button on each of `models.folders` that stops scanning it (its files stay); the download folder
  is marked *downloads*. Model folders are also set in Settings → *Models*: *Add folder…* (the native
  folder picker; the folder is added to `models.folders` and scanned at once) and the *Model
  folders* list, one path per line, where a folder is removed (nothing in it is deleted). The
  first-run choices above also add one.
- **Runtime.** A *llama.cpp runtime* card runs `runtime.status` when the page opens: which
  `llama-server` is used and where it comes from (*Your llama-server*, *Found on this computer*
  with how it was installed, such as winget or LM Studio, or *Imperium's build* with its
  release), its path, backend (*CUDA 13*, *Vulkan*, *CPU*, ...), whether the GPU is visible,
  its build number (with the release Imperium uses when it is older), and a verdict (*ready*,
  *check*, *not ready*) with the problem and what to do in words, such as *llama-server can't
  see your GPU — the CUDA runtime is missing or the NVIDIA driver is too old for this build*.
  With no runtime it offers a *Download llama.cpp* button: Imperium never downloads one without
  a yes, so the button (and *Install official build*, and every *Update*) first shows what it
  would download, from where (`github.com/ggml-org/llama.cpp`), how many MiB and the SHA-256 of
  each file, with *Download and install* and *Cancel*, and only then starts (through the app's
  own `runtime_user_call` command, so the daemon knows it is the user's own process), with a progress bar from
  `runtime.install_progress`; a vLLM model folder with no vLLM set up shows its offer, which
  points to the vLLM card below (and names `imperium runtime vllm setup`). The **vLLM** card
  (`runtime.vllm_status`) says whether vLLM is set up, or why this computer cannot run it. Each
  allowed way has a *Download and set up* button that first lists every line of the plan, the
  download size among them, with *Cancel*; only the confirmation starts it. While it runs the step
  is announced; a failure shows the step, the last lines and *Try again*; after success, and after
  *Remove…* (which first names what is deleted), the card offers *Restart now* (the window may then
  need *Retry* to reconnect). A server shows the state without buttons, and an older
  imperium-core shows no card. *Use detected…* is a choice list of
  the other `llama-server` executables found on this computer, with *Use this*; *Install
  official build* installs llama.cpp's latest build for this machine (falling back to the next
  build when one does not run); when the daily check found a newer release the card says
  *Update available: bNNNNN (you have bNNNNN)* with *Update to bNNNNN*, which installs it
  beside the build in use (or, for a llama-server you chose, in a sibling folder, leaving your
  folder as it is);
  *Choose file…* opens the native file picker for your own; *Stop using my llama-server* drops
  a custom server. When an update is available
  ([llama.cpp updates](04-models-and-routing.md#llamacpp-updates)) the card says so: *Update*
  runs the package manager's upgrade (`runtime.update_external`, through the app's own
  `runtime_user_call` command, since only the user's own process may replace that binary) and shows its
  output (`runtime.update_progress`); *Use
  Imperium's build instead* installs the official build for a folder Imperium does not modify.
  When the server in use changes, the model listing is read again.
- **Choosing a local model without a runtime.** When no `llama-server` is there
  (`models.local` reports the runtime not installed), choosing a llama.cpp model in a session's
  model selector first says *No llama.cpp runtime yet — open Local models → Runtime to install
  one or choose an existing llama-server*, with *Open Local models*, *Use anyway*, and a button
  that keeps the current model.
- **Models.** Each model row shows its id, its repository (`unsloth/Qwen3-8B-GGUF`), *vision*
  when a projector is paired, *default*, quantisation, size, trained context and per-session
  context, and fit on this machine. *Use* makes it the default for new sessions (`models.use`),
  *Test* loads it and sends one short prompt, showing the reply, tokens, tokens per second and
  load time under the row (`models.test`); a loaded model has *Unload* (`models.unload`) instead;
  a model in the download folder has *Remove*, which first asks (what is deleted, its size, and
  that it cannot be undone) and then deletes the files (`models.remove` with the row's
  repository, through the app's own connection); and the sliders button shows that model's
  settings in the same dialog. Rows are told apart by path, since two repositories can give the
  same model id. Models
  that cannot run here say why under the row. Items left out of the scan (image models,
  diffusers pipelines, unreadable files) are listed, with the reason, in a collapsed section.
- **Benchmark.** [Settings → Models](#local-model-benchmark-implemented) can measure each local
  model's load time and speed on this machine.
- **Settings.** `models.default`, `models.folders`, and `runtime.llamacpp.custom_path` changed in
  Settings apply at once too; *Install llama.cpp automatically* (`runtime.llamacpp.auto_install`,
  which only offers the download), *Check for llama.cpp updates*
  (`runtime.llamacpp.check_updates`) and *Update a package-manager llama.cpp*
  (`runtime.llamacpp.update_external`) are there as well.

**Stop and resume (implemented):** while the agent or any subagent works, the session header
shows **Stop**. Ctrl+. (⌘. on macOS) does the same, and on a stopped session it resumes. Stop
halts the root and every subagent at their next safe point
([03](03-agent-engine.md#stopping-a-session)): a tool call in flight finishes (a file search
ends at once), a model request
in flight is cancelled and sent again on resume, and local models may free the session's
slots. The status badge reads *Paused*. The header's **Resume** and a banner above the composer
("Stopped. The agent and its subagents are paused where they were; messages you send wait in
the queue.") continue the work. While stopped, the composer still works: messages you send
are queued (with Edit, Steer, and Remove as usual) and run after Resume. The Agents panel
shows running subagents as `paused`. The stop survives a daemon restart; the session waits
for Resume.

**Composer, queue, and steering (implemented):** the composer stays enabled while the agent
works, and sending while a turn runs always queues: the send key (Enter, or Ctrl+Enter, as set
in Settings) and the send button (which reads *Queue* then) put the message in the queue for
after the running turn. Waiting messages are listed just above the composer, dimmed and in
italics while they wait, each marked *Queued* with three buttons: *Edit* (inline; Enter
saves, Escape cancels), *Steer*, and *Remove*. *Steer* (`session.queue` with
`action: "steer"`) moves that message into the running turn: it is marked *Steering…* with an
accent edge until the agent reads it at its next safe point (after its current model response
and tool calls), and can then only be removed, not edited; an edit already open on it closes,
and an edit the daemon refuses is reported. If the turn ends first it runs as the next turn,
ahead of the rest of the queue, whose order is kept
([03](03-agent-engine.md#queueing-and-steering)). The one shortcut that steers directly, without
queueing first, is Ctrl+Shift+Enter in the composer. A steering message also pauses the
subagents the agent is running, which the [Agents panel](#agents-panel-implemented) then shows.
The list follows `queue_changed`, so every window, detached panels included, shows the same
queue, and it empties as messages are delivered. In the transcript a steered message is a user
bubble with an accent edge where the agent read it, labelled *Steered*, or *Steered — N
subagents paused* when it paused any.

If the daemon refuses a message or a built-in slash command fails, the app shows the error
and returns the draft and its attachment chips to the same session's empty composer. A subagent's
composer follows the same offline and recovery behavior for messages and follow-ups. If newer text
or attachments already occupy the composer, they stay in place and a notice
offers **Restore failed draft** once the composer is empty. The action fills the composer
for review. Use Send to retry. Failed drafts last for the life of the window.

**Context breakdown (implemented):** the footer's context meter shows how full the root
agent's context was on its latest model call, as a slim bar (amber from 70%, red from 90%) and
`12.3k / 32.8k` (or just the tokens when the window is unknown; its tooltip gives the
percentage). Pressing it opens the *Context window* section, which shows, for the
selected agent (root first, then each subagent by task id, chosen from a list when there is
more than one), what that agent's latest call read, from its `context_breakdown` event
([03](03-agent-engine.md#context-management)): one bar from 0 to the configured maximum in
three regions. **Used** is the request by category, each category coloured. The **pre-allocated
buffer** is context reserved but not yet used, drawn hatched: the room held back for the reply
(the call's `max_tokens`, `reserved_output_tokens`) and, for a local model, whatever its server
allocated to the agent beyond the request (`allocated_context`, within its `--ctx-size` pool),
whichever is larger; a hosted model with no reply cap has no buffer. **Unallocated** is the rest
up to the maximum, drawn empty. The maximum is the model table's `context_window`
(`configured_window`); when the row sets none, the context window the model reports, and the
notes under the table say so; when neither is known, the bar spans what is allocated and nothing
is unallocated. Allocation never exceeds the maximum, and a request over it fills the bar and is
reported as over. The heading reads `used / allocated / max tokens`; a table lists every
category by name with its tokens and share of the maximum, then the used total, the buffer, the
allocated total, the unallocated space and the maximum (the pure computation is
`sessions/contextRegions.ts`). A daemon before protocol 0.69 sends none of the new fields, so
the buffer is empty and the maximum falls back to the reported window.
Colour only repeats what the table says in words: the bar has a text label, and each
segment and swatch is named; the buffer is hatched, not only tinted, and keeps a visible hatch
in forced colours. Below it, the counting method in words (*Exact, counted with the
model's tokenizer*; *Calibrated to the provider's count*; *Estimated; the provider reported no
usage*) and the prompt tokens served from cache. A negative template overhead is listed but not
drawn. Session totals and recent outputs follow.

## House models on first run (implemented)

While the user has no model at all (no configured hosted endpoint, no local model found in the
model folders, no default) and local models are on, the new-session view shows the house-model
card above the model setup. The Local models page shows the same card
(`models/local/PrincepsCard.tsx`), fed by `models.house`; the desktop code names no model and no
download source. The card names the offered package and its size, says in one sentence why that
version fits this computer, lists what is missing, shows downloaded and total size while it
downloads and offers *Resume* after a failure. Once installed it offers *Make default* and says
that the Emperor and Consul profiles then use it too; nothing becomes the default without that
press. With nothing offered it says in one line that Imperium's own model is still in training,
with no download button. The ghost × button dismisses the suggestion for good (the
`houseModelsDismissed` setting); the Local models page still shows the card and offers *Suggest
again on new sessions*.

## Model browser (implemented)

The title bar's *Model browser* button (also *Open model browser* in the command palette, and
*Find more models* on the Local models page) opens a large sheet, about 90% of the window, for
finding a model on the Hugging Face Hub and downloading it. It is laid out like a desktop
model-search window, in Imperium's own styling: a list column of about 380 px on the left, the
selected repository on the right, and no title row (the search box is at the top of the list and
the close button in the top-right corner; `Dialog`'s `bare` variant). It is `models/browser/`
(rules in `browserModel.ts`, tested without a window).

- **Search and filters.** *Search models on Hugging Face*, then a compact row: *Format* (GGUF
  for llama.cpp, or safetensors for vLLM), *Task* (any, text generation, vision, embeddings) and
  *Sort* (*Best match*, *Most downloads*, *Most likes*, *Recently updated*). The Hub has no
  relevance order the daemon passes on, so *Best match* is its trending score among the names that
  match. Typing searches a moment later (`models.hf_search`, 40 results).
- **Result cards.** Compact, two lines each (about 48 px): the repository's name without its
  owner in bold (cut with an ellipsis), with a lock when it is gated and, at the right, a
  *Recommended* star when `models.recommend` names it; then, muted and small, owner · parameters
  (*30.5B*) · downloads · likes · when it last changed (*3 d*, *1 mo*). Tags are not on the cards
  (the task and format are chips in the detail pane). Each card's accessible name says all of it
  in words (*Qwen3-8B-GGUF by unsloth, 8.2B parameters, 123,456 downloads, 789 likes, updated 3
  days ago, recommended for this machine*), and a recommended card's reason is its tooltip. The
  open card is highlighted. With the search box empty the list is headed *Recommended for this
  machine*: `models.recommend`'s ranking for chat at 8K context, one card per repository. A new
  list opens its first card unless the open one is in it. The list is a listbox: from the search
  box Down Arrow goes into it, Up and Down Arrow (and Home and End) move the highlight, Enter opens
  it, and a click does both.
- **The repository.** Its name, large, *by* its owner, chips for the parameters, the format, the
  task, *gated* and *known publisher* (or *unknown publisher*, from the recommendation), and a
  *Hugging Face* button that opens `https://huggingface.co/<owner>/<name>` in the browser (only
  for a name of that shape). A note says when it is gated (downloading needs a token whose
  account accepted the terms: `imperium secret set huggingface`).
- **Download options.** At the top right of the header a split control: the main button names the
  chosen quantisation, its size and *Download*; the chevron (*Download options*) opens a menu
  listing every quantisation (`models.hf_files`) with its size and a compatibility line, a dot and
  words in the fit's colour: *Full GPU offload possible* (green), *Full GPU offload, experts in
  RAM (N layers)* (accent), *Partial GPU offload possible* (amber), *CPU only* (grey), *Likely too
  large for this machine* (red). The recommended one (the recommendation's, else the daemon's
  default when it fits, else the first that fits on the GPU) is marked *Recommended* and chosen
  until another is. The menu is a listbox: Up and Down Arrow, Home and End move, Enter or Space
  chooses, Esc closes it without closing the browser, a click outside closes it, and focus goes
  back to the chevron. A quantisation that does not fit cannot be downloaded.
- **Memory strip.** Under the header, and at the foot of the menu for the highlighted
  quantisation: *Weights 16.5 GiB · KV cache 3.2 GiB at 64K (q8_0) · Runtime 1.5 GiB · Total 21.2
  GiB*, with the context slider (2K up to the model's trained context, `context_trained`, when
  the daemon reports it; it opens at the context `models.recommend` ranked at for a recommended
  repository, else at 8K, and keeps the user's choice once moved) and the KV cache type (*f16*, *q8_0*, *q4_0*); every compatibility line
  follows them live. The KV cache is recomputed from the per-token figures the daemon reports
  (full-attention layers per token, plus sliding-window layers up to their window), and the runtime
  is the daemon's overhead at that context. Every fit is worked out against the same total memory
  budget the daemon uses, in the daemon's placement order (all on the GPU, then a
  mixture-of-experts model's experts in RAM for the fewest first layers, then a layer split, then
  the CPU; safetensors fit only all on the GPU, and only on Linux), so a longer context or a larger
  cache type never improves the line. A KV figure the daemon marks as an estimate says *estimate*;
  an unknown one says *unknown*, is counted as a fifth of the weights as the daemon counts it, and
  gets the plain fit (no expert split). A *Vision projector* box adds the projector when the
  repository has one.
- **Model card.** `models.hf_card` fills the rest of the pane and scrolls on its own, shown as
  Markdown with no HTML, no images fetched (their alt text shows) and no live links (a link shows
  as text with its address), its front matter left out, under a note that the uploader wrote it.
  It is untrusted text.
- **Downloads.** While the chosen quantisation downloads, the split control is its progress bar
  with the percentage and *Cancel*; once it is done (or found among the local models) it says
  *Downloaded* with *Open Local models*, which closes the browser and opens the model dialog's
  Local models page. A failed download says why, with *Dismiss*. Every download, this one and any
  other, is also in the [model downloads card](#model-downloads-card-implemented); the browser
  keeps no list of its own. A finished download refreshes the model lists.
- **Local models off.** While `models.local.enabled` is off the browser says nothing is downloaded
  and why, with *Turn on local models* (`config.set` through the app's own connection); searching
  and comparing still work, and *Download* stays disabled until they are on.

## Model downloads card (implemented)

Model downloads are tracked app-wide in a card at the bottom-right of the main window, under any
failure toasts in the same corner stack, whether or not the model browser is open (it stays above
the browser's sheet). It is `models/downloads/` (rules in `trayRows.ts`, tested without a window).

- **What it lists.** Every download the daemon reports, wherever it started (the model browser,
  the Local models page, the CLI): those running when the app connects (`models.downloads`), then
  each `models.download_progress`. One card stacks them, a row each: the model and quantisation, a
  progress bar, and *42% · 1.7 GiB of 4.0 GiB · 50.0 MiB/s · about 1 min left* (the speed and time
  left once a second of readings is in, over the last 10 seconds), with *Cancel*
  (`models.download_cancel`).
- **How long.** A running download stays until it ends. A finished one says *Downloaded*, and a
  cancelled one *Cancelled*, for about 2 seconds, then goes. A failed one shows its error and goes
  after the user has had it in front of them for 10 seconds: the time counts only while the window
  is shown (`document.visibilityState`) and focused and the card is on screen (an
  `IntersectionObserver`), and pauses otherwise; *Dismiss* removes it at once. The card hides
  when no row is left.
- **Placement and access.** The corner stack sits just above the composer's send button when it
  would otherwise cover it (a narrow or one-column layout). The card is a labelled region
  (*Model downloads*) whose buttons are reachable by keyboard and named for their download; a
  polite live region says each download's state (*downloading*, *downloaded*, *cancelled*,
  *failed*), not every percentage. Its entrance is still under reduced motion.

## Model configuration dialog (implemented)

A modal edits model settings. It uses the Settings window's shell (`Dialog`: the same
sheet, sizing, header with the title and ×, navigation column, and Esc or a click on the backdrop
to close), with a footer for its actions. It opens from *Configure models* in Settings (Models and
Local runtime), from the title bar's *Local models* button (on the Local models page; over the
dialog already open on another page it moves there, and it shows as pressed only while that page
is shown), from the session's and the new-session model choices, and from *Configure* in the
Models panel (on the model table). The navigation column has a *Search models* field and two
groups, *Local models* (first the Local models page, described under
[setting up models](#setting-up-models-implemented), then the models in `models.folders`) and
*Model table*, each model with its
badges; a model with an [alias](10-configuration.md#model-aliases) is listed by it, with its id
beside it and on hover, and the search matches either. The selected model's alias (or id) is the
heading.

Each model's settings are tables, one row per setting, in groups (the rows, their groups and the
wording of their explanations are one declarative table, `models/modelSettingsTable.ts`). A row has the
setting's name with a small *(i)* button, a line saying what it affects (memory, speed, quality,
routing, cost, names, availability, reliability), the value and a *reset* that clears the saved
value. The *(i)* is a keyboard-focusable button with a shared `Tooltip`: hovering it (after 400 ms)
or focusing it from the keyboard opens a tooltip that says in plain words what the setting does and
what changing it trades off (it is the button's `aria-describedby` while it shows, so a screen
reader reads it too), and Esc closes the tooltip without closing the dialog. A touch tap (or a click
where hover is unavailable) toggles the same help inline under the setting's name instead, with
`aria-expanded` on the button; Esc closes the tooltip only while the button has focus. The settings tables are the shared `.table`; the tier, cache-type, flash-attention and
new-default pickers are `Select`s (no native select is left in the dialog); in-body warnings and
the dry run's validation message are `Notice`s, and a failed save shows as a `Notice` between the
header and the settings. A local model's groups:

- *Identity and availability*: **Use this model** (a switch, below), *Display name* (the alias
  shown instead of the id everywhere a model is named, with the id as the placeholder; empty shows
  the id again, or a table row's alias from config.toml) and *Model card* (what the model is good at
  and notes, which agents read when they pick a model to delegate to
  ([model cards](04-models-and-routing.md#model-awareness-and-model-cards-implemented)); a *From
  the model's metadata* fold shows what its header and model card say, with *copy into the card*
  while the card is empty);
- *Context and memory*: max context per agent (a number of tokens or *auto*, offered in the field's
  list; the placeholder shows the sized ceiling, such as *auto (131072)*), KV pool tokens (empty:
  starts small and grows on demand; a number fixes it), slots, K and V cache types (`q8_0` about
  halves the KV memory), flash attention, max GPU layers and *Experts in RAM* (`cpu_moe_layers`:
  default, *Auto*, *Off* or a number of layers whose experts stay in RAM; mixture-of-experts GGUF
  models only, shown in the memory estimate as an *Experts in RAM* row);
- *Speed: speculative decoding*: *Draft model* (the field lists the other installed llama.cpp
  models; with a draft set, *Draft max tokens*, *Draft min tokens* (0 or more, at most the maximum
  in effect) and *Draft GPU layers* (empty is llama.cpp's `auto`) become editable);
- *Limits*: max wait and max output tokens (0 is uncapped); *Advanced*: extra arguments (one per
  line).

Each field is optional and shows the effective value as its placeholder. For a vLLM model the
cache types, flash attention, GPU layers and draft rows are shown dimmed as not used. A
model-table row has *Identity and availability* (the same three rows), *Routing* (tier and tags)
and *Context and cost* (context window and the two prices, both or neither); the form edits
existing rows only and does not add or remove them.

**Estimated memory.** Above its settings a local model has an *Estimated memory* table, marked
*≈ estimate*: VRAM, RAM, the total needed, the model weights, the KV cache and where it would run
(all layers on the GPU, *22 of 36 layers on the GPU, the rest on the CPU*, CPU only, or too large),
each with its own *(i)*. The figures are the daemon's planner's for the settings being edited, not a
second formula in the app: the debounced (500 ms) `models.set_config` dry run returns
`required_bytes`, `kv_pool_bytes`, `weights_bytes`, `vram_bytes`, `ram_bytes`, `gpu_layers` and
`placement` for the model under the effective settings (context, pool, K/V cache types, GPU layers,
draft model; calibrated by the measured memory of earlier loads), and the table follows them,
greyed with *updating…* while the answer is on its way. The total is weights + KV pool + runtime
overhead (+ a draft model); the KV pool is its tokens times the bytes per token, which the cache
types scale, worked out for the pool at its ceiling (`effective.pool_max`: the fixed pool, or the most an
empty pool may grow to, which is the max context times the slots, cut to what fits), because that is
the most the model may reserve; a pool that starts small and grows with use does not make the figures
creep up. The KV cache row says so (*KV cache at max context 32,768*, or *at the full pool of
131,072 tokens* when the slots share more than one context; with no figure for the model's KV size
per token it names no size). The planner then fills the GPU with as many layers as fit and puts the
rest, with their share of the pool, in RAM (all of it in RAM on the CPU lane). The machine state it
assumes is an empty one: the memory measured when the daemon started, the same the context ceiling
and the pool were sized against, so nothing else loaded counts and a drift of the live readings
cannot show a pool that fits as split between the GPU and RAM. The *Local models* row's badge is
different: it shows what loading the model now needs, at the pool it has now (the smaller, starting
one until calls grow it), against the live memory, while the dialog shows the most it may reserve.
The figures are estimates, and the real ones also depend on the driver. A table row that names a local
model (`llamacpp:` or `vllm:`) shows that model's estimate; a hosted row says it *runs remotely*.

**Use this model.** The switch turns a model off without forgetting its settings. Off, the model
is greyed in the dialog's navigation (with an *off* badge) and its tables, dimmed with an *off*
badge in the Models panel and on the Local models page, left out of the session model selector (except for a session already on it, whose selector keeps
showing it by its name with *(off)* and dimmed until another model is chosen), the new-session
chooser and the command palette, never chosen by routing or by an escalation retry, not offered to
agents (`list_models`) or the OpenAI-compatible API, and cannot start a session or be made the default
model; turning it on again restores all of that. A local model's switch is saved as its spec in
`models.disabled`; a model-table row's is its own `enabled`, and a row whose model is off in the
local list is off too, with its switch locked and a note saying so (see
[disabled models](04-models-and-routing.md#disabled-models-implemented)). The daemon refuses to
switch off the default model, so switching it off shows a *choose a model* list of the other models
that are on: *Apply* or *Save* then makes that one the default (`models.use`) and switches the old
one off; with no choice made, saving shows "choose another default model before switching it off". If that save fails after the default was changed, the message says the default was already changed. A default that is off counts as none in the new-session chooser, with a *Your default model is off; pick one* note.

*Apply* (or Ctrl+S) saves without closing: the dialog shows "Saved" for a moment and the values now
in effect (such as a cut pool or the layers on the GPU), and closing it afterwards keeps what was
applied; *Save* saves and closes. Both are disabled while nothing has changed. The summary says how
much context one agent gets, and warns when a fixed KV pool was cut to keep the layers on the GPU
or when the weights do not fit on the GPU, says which draft model the model drafts with (its memory
is in the figures), and shows the notice when a configured draft is missing, incompatible or does
not fit and the model runs without it. The footer shows the file the settings are saved to,
*Cancel* (or *Close* once nothing is pending), *Apply* and *Save*. *Save* sends only the models that
differ from what is saved, each as a whole-settings update, then closes and refreshes the panels; a
failure keeps the dialog open with the message. *Reset model* clears all of a model's saved
settings. A loaded model's badge reads `loaded · <in use>/<slots> busy · pool <reserved>/<pool>`.

A model's alias (`models/modelNames.ts`, from `models.list` and `models.local`) is what the interface
names it by: the session model list and the command palette's *Use …* entries (the id in the
description, and the palette's search matches either), the Models panel, the Local models page, the
Resources panel's loaded models, the session list's hover, the context breakdown, the telemetry table,
the Agents panel and task lines, and notices such as *Switched model from … to …*. The real id or
spec is the secondary text or hover. Ids and specs sent to the daemon and stored in settings are
unchanged. A notice already shown keeps the name it was written with.

## Consul escalation

Settings, Agents has a "Consul escalation" switch that asks before turning on and writes the
user's own `escalation.*` keys. A takeover's question and hand-back show in the conversation as
plain-text notices (the takeover and a skip have the daemon's own notices). A takeover's and a
critic's replies are also ordinary agent text in the transcript, rendered as Markdown like any
other.

### Waiting on you (implemented)

The panel once called Approvals lists what every session of the connected daemon waits on:
permission requests and questions, subagents included, pending plan reviews, and the approvals
queue, each once. A card is answered in place (the transcript's own cards) and names its session,
which its title opens. Plan reviews are read there and answered in the session. An answered,
expired or withdrawn request leaves every client (`permission_resolved`, `permission_withdrawn`,
`questions_answered`), and what was asked before a daemon restart is closed on restore. The phone
keeps its approvals list.

Save rule (environment window and model configuration): Save and Cancel; unsaved changes ask before being discarded; Ctrl+S (Cmd+S) saves and stays (a new environment closes once created); a disabled Save shows its reason beside it. There is no Apply button.

## Machine pool (implemented)

Settings -> Machine pool pairs the user's own computers on the local network (journey SET-16).
Both fingerprints are shown at pairing; a finished pairing is noticed by reading `pool.peers` while
`pairing_open`. All `pool.*` calls go on the app's own connection, so a remote daemon that refuses
them, or a daemon without the `pool` feature, gets the reason and no controls. "Last seen" comes from
`pool.status` and only for computers this one sends work to. While worker mode is on, the header and
a tray icon say so; both follow the local daemon and no setting or dismissal removes them.

## The pool in the session and the Resources panel (implemented in the app)

- Resources has a Pool group (paired workers: state, load, GPU, free GPU memory, the reason it takes
  no work). A subagent on another computer has a chip with that computer's name in the Agents panel,
  and its permission request says "on <computer>". Without the pool or a paired worker none of this
  appears and nothing is reported as an error.
- A dispatch preview waiting in a working session lists what would be sent and left out, with a
  checkbox per grantable secret (unticked). Send and Cancel call `pool.dispatch_decide` as the user's
  own call; Cancel sends nothing. Nothing queues a preview yet: `pool.dispatch_preview` answers
  an empty list and `pool.dispatch_decide` refuses every id, so the card does not appear.
- Settings -> Machine pool -> Audit lists this computer's pool audit entries (`pool.audit`: user
  only, read only, newest first, `before`/`limit`; names of secrets, never values) and exports them
  to a file.
- Names, paths and request texts from another computer are shown as plain text with hidden
  characters made visible.

The Browser panel's **Cookies** menu lists the domains with a cookie after the user's own takeover
or action (names only), takes the session off the saved sign-ins for good, and clears browsing
data after a confirmation. Both go through the app's own connection
([05](05-tools-and-isolation.md#browser-cookies-sign-ins-and-unattended-turns-implemented)).

## The Agents panel (implemented)

Top to bottom: totals (cost, tokens, elapsed, running, done, failed), the main agent (model, effort,
context, cost, model time of the current or latest turn), a card per running or paused subagent
(title, profile, plan steps or context fill, its three most used tools, and why it waits), and one
line per finished or failed one. Opening a log, resuming, cancelling, keeping as knowledge and
retiring stay on each row. Collapsed it is a strip of marks, and the choice is remembered. A dash
stands for an unknown value. The marks are placeholders with the profile's name until the helmet-bot
art is approved.

Checked against [the design principles](22-ui-design-principles.md): the existing row, menu, tooltip
and status patterns; every control is a button reachable by keyboard; nothing animates; lines wrap in
a narrow column.

## Sharing sessions

A session's row menu offers *Share as bundle* (a preview of every replacement, then the file),
*Import session* and, on an imported session, *Fork into an environment*. All three are calls
made as the user (`runtime_user_call`). Text from a session or a bundle is drawn as plain text.
A file that is not text is listed unticked and ticking it warns that nothing in it is replaced;
memory and personal names are left out unless ticked, and every changed choice asks for a new
preview before the bundle can be made. On a server the made bundle is fetched with
`session.bundle_read`, saved through the same save dialog as an export and then removed there, and
*Import session* is not offered. *Sign with my key* signs the bundle. An imported signed session
shows its signer's fingerprint, or the name pinned to it, and says that a signature identifies who
produced it and does not make the content safe; *Pin name* names that key.
