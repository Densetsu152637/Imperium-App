# Changelog 0.2

## Releases

### 0.2.560 (unreleased)

#### What you will notice

- **Long sessions.** A turn no longer ends because the context window is full while something can still give way, and a daemon restart in the middle of a turn no longer loses it. Task-scoped context is now on by default, so finished work leaves the conversation and stays recallable.
- **Persistent agents.** An agent has its own page with status, pause, notes and activity, can be given recurring work, and has a phone tab. Unattended work on hosted models is limited by default to 2,000,000 tokens or US$2.00 per agent per day.
- **Scheduled tasks and workflows.** Approved scheduled tasks now run, from a new Schedules panel or `imperium schedule`. Tasks that an agent makes or changes, and new or changed `[[schedules]]` entries, wait for your approval first. Workflow runs can be started, watched, stopped and resumed from the desktop app, `imperium workflow` and `imperium mcp-serve`; typing "swarm", "cook" or "ultracode" offers one (`workflow.triggers` turns that off).
- **The agent's browser.** `browser_open` and `browser_read` are **removed**: use `browser_navigate` and `browser_get_text`. The browser asks per site, "allow for the session" and allow rules no longer answer for it, it cannot fill password or payment fields, and it is now always headless (`web.headless` is ignored). You can take it over, and watch it live in the Browser panel.
- **Stricter approvals.** Several things that ran or were allowed before now ask or are refused: for example `pip install` asks in auto mode, a consequential browser step in an unattended session is refused, and language servers no longer run a project's build code unless you turn that on. New: a `dont_ask` mode, plan approval, and permission rules you can edit in Settings.
- **Files and code.** The Files panel now edits and saves files. Language servers add problems, hover text, completions and quick fixes for trusted projects; they stay off unless `editor.lang.enabled` is set.
- **Voice.** Dictation stays on your computer unless you set up a transcription service, and speech goes to a hosted service only after you allow that host. Every reply has a speaker button.
- **Claude and hosted models.** An endpoint on `anthropic.com` now uses Claude's own Messages API with no configuration change, so the chosen effort takes effect. Picking a hosted model for a local session shows what would be sent and asks first.
- **Phone app.** It now pairs only through the link of `imperium phone pair --qr`: older links and typed codes are refused, and phones paired before keep working. An app lock is **on by default**, and there are notifications for waiting approvals.
- **Sharing and teams.** A session can be shared as a redacted bundle, imported and forked, and a team's settings can be kept in a repository. Team settings that lower budgets or add deny or ask rules apply at once; the rest waits for you.
- **Server.** The desktop app can attach files to a session on a server, releases publish a signed server image, and there is a guide to running Imperium on a server. The compose overrides for llama.cpp and vLLM now name their endpoints `llama_server` and `vllm_server`.
- **Command line and updates.** `imperium update` updates a command-line install, keeps running sessions and can roll back; the desktop app follows the same update channel. On Windows the installer now installs **for the whole computer** under Program Files and asks for elevation, also on updates; it removes your earlier per-user copy and keeps your settings and data.
- **After the update.** The `harness` setting and flags are now called `profile` (the old names still work). Approvals of harnesses you or a model wrote, and tuned overlays, must be accepted again, and old evaluation reports do not compare with new ones.
- **Off or not available yet.** Auto mode's second version, the offline reference lookup, memory consolidation and Imperium Cloud on the local API are off until you turn them on. The machine pool and starting a hand-over are not in released builds, the relay for phones away from home is not available, and no lookup pack is published.

#### Added

- `imperium team push -m <message>` publishes your team-scope settings after a scan for secrets and paths, and a team can require SSH-signed commits.
- Settings has a Team page: join a team, decide its proposals, ignore its rules, publish with a preview, and export or import settings.
- Share as bundle: binary files, memory and personal names can be chosen (all off by default), a server's bundle can be saved to this computer, and Import is not offered on a server.
- A session bundle can carry the session's checkpoints as git packs (off by default): only what each checkpoint adds, scanned for secrets, with a preview of the files and of what is left out.
- A fork of an imported session can take the checkpoints of its bundle into picked repositories and rewind to them (`imperium session fork --checkpoint-repository`).
- A joined team's settings now apply: lower budgets and new deny or ask rules at once, everything
  else after you accept it in `imperium config proposals`. Dropping a key or leaving the team takes
  its effect away, and your settings files are never changed.
- `imperium team join|pull|status|leave`: fetch a team's settings repository over https, ssh or file without checking anything out, keeping the last good copy.
- `imperium team ignore|unignore` turns single team rules off; `team status` and `config explain` list every team rule and its state.
- The Files editor shows a running language server's problems, hover text and completions, and lists problems by file. It stays off unless `editor.lang.enabled` is set, and server text is shown as plain elements that cannot run or load anything.
- The Files editor offers a language server's quick fixes (`Ctrl+.`), reviews edits to other files before anything is written, and can format or fix on save (`editor.lang.<language>.format_on_save` and `fix_on_save`, off by default).
- Agents have a `diagnostics` tool that reads what the running language servers and built-in parsers report, showing only files the agent may read without asking; it starts no server. `harness.diagnostics_tool` turns it off.
- The Files editor imports VS Code colour themes as untrusted data (hex colours only) and can adjust them to 4.5:1 contrast. No third-party theme ships yet.
- The Files editor colours code by the language server's semantic tokens, above the grammar's colours, following an imported theme's semantic rules. `editor.semantic_highlighting` turns it on or off.
- The Files panel edits and saves writable files (Ctrl+S), with a confirmation before saving a file that holds secrets or configures the agent.
- The Files editor keeps up to 20 tabs per session (places only, never text), asks before unsaved text is closed or left, creates new files, and has Settings -> Editor (auto save off by default, line wrap, tab width).
- The Files editor notices changes made outside it: saved text updates in place; unsaved text can be merged, compared, replaced or kept. A busy file is retried once and a deleted one can be saved again.
- Agents learn about your saves: a write over a file that changed since the agent read it is refused (`harness.stale_write_check`), the next turn is told which files you saved (`harness.user_edit_notes`), and a rewind during a turn now stops the turn first.
- `imperium lookup status|install|remove` manages the offline reference packs on the daemon's computer. Downloads come only from the addresses pinned in this build, are checked by size and SHA-256, resume after an interruption and are never started by the daemon itself; `imperium run --fetch-lookup-packs` is the flag for a headless run. No pack is published yet, so nothing is installed until one is.
- A built-in MCP server, `imperium_lookup`, can serve the installed lookup packs to agents. It is off by default (`mcp.builtin.lookup.enabled`), runs confined with its own resource caps or not at all, and its name cannot be taken by a configuration, a project file or a plugin.
- The desktop shows the reference lookup in Connectors (switch, packs, licences, install and remove) and the first-run tour offers the core packs. Nothing is downloaded until you press Install, and an optional pack asks for its licence first. No pack is published yet.
- `tools/lookup-eval` holds the item sets and runner that compare a model with and without the built-in reference server. A headless run can ask for that server with `--flag lookup=true` (off by default).
- An endpoint with `kind = "anthropic"` now calls Claude over Anthropic's own Messages API, where
  the reasoning effort takes effect and thinking summaries are shown. An endpoint on `anthropic.com` under the default kind is called the same way. Thinking blocks are
  kept in memory and sent back unchanged on later requests; requests with tools
  use prompt caching, and the cost counts cache writes and reads at their own prices (#893).
- Persistent agents report one status (idle, working, waiting for you, paused, blocked or not running), warn after three failed summaries in a row, and keep an activity record of their turns, requests and failures.
- With `browser.diagnostics` on (your own config only), the agent can read the browser console
  and request list, with secrets and query values redacted, and run a script in a page that has
  no sign-ins; every script is shown to you and asked about.
- The agent's browser input can no longer fill password, code or payment fields or touch a
  CAPTCHA, and steps such as buying, sending or deleting are asked about every time.
- `browser_handoff` gives the browser to you for a sign-in or a similar step and waits until you
  give it back. The browser is now always headless; `web.headless` is ignored.
- The Browser panel now shows the agent's active tab live while it is on screen.
- Browser cookies follow `browser.cookies`; background sessions and turns nobody typed cannot use
  your saved sign-ins; you can opt a session out or clear browsing data, and the Browser panel
  lists the sites that have a cookie.
- The Browser panel has a Cookies menu: the sites with cookies, stop using saved sign-ins in a
  session, and clear browsing data.
- `browser_download` sends the browser's sign-in cookies for the approved site with the request,
  to that site only (never after a redirect elsewhere), and the approval says so.
- Over Anthropic's Messages API (`kind = "anthropic"`), a structured reply's schema is now
  enforced by the API as `output_config.format`.
- Imperium Cloud calls are held against local hard caps (by default 1 per session, 5 per day and 25 per month in the account's currency) before they are sent, and settled at the gateway's charge. A missing or altered caps file blocks the calls until the caps are set again.
- The local OpenAI-compatible API can serve Imperium Cloud models, once you allow it in the caps (off by default). Its calls are held against the caps and booked at the gateway's charge.
- A repeated `web_search` is answered from the fetch cache, `web_fetch` can fetch a page afresh,
  and `browser_download` saves a `blob:` file the current page offered.
- `moe_context_policy = "balanced"` for a large mixture-of-experts model that does not fit whole on
  the GPU: agents keep the full context window, Imperium reserves GPU memory for what they really
  use, and the rest goes to the model's experts for faster replies. The model restarts when one
  call needs more memory than it holds, or while nobody uses it, and never under a running
  reply. When the memory is not there, the smaller window is said (#889).
- A model can now see PDF pages that hold no text and are not JPEG scans: they are drawn as images, within limits on size, memory and time.
- Scheduled runs are bounded by `scheduler.max_running` (default 2) and held back by do not
  disturb (`scheduler.dnd`). A held run shows as deferred with the reason and who holds what it
  waits for, and is skipped after its `max_defer`; only your own run now passes. Two local models
  run scheduled work together only when both fit the video memory.
- `imperium schedule` can add, edit, show, enable, disable, delete, list the runs of and stop
  scheduled tasks, from flags or a TOML file, with `--json` for `list`, `show` and `runs`.
- Scheduled runs on a local model wait while another program holds a machine-wide hardware lease
  on the GPU, and hold a lease of their own for GPU compute while they run
  (`scheduler.hardware_lock`).
- A Schedules panel (Ctrl+Shift+S): create and edit scheduled tasks with what a run may do shown
  first, review and approve proposed ones, run, stop, pause all, and open each run's session.
- A window connected to a server can attach files from this computer, by dialog or by dropping
  them. They are uploaded in chunks with progress and cancel, only the file name is sent, and the
  server keeps the copy with the session and deletes it with the session.
- Browser site grants: the agent's browser tools ask per site (allow once, always, deny, never), including each action of a `browser_batch`. Allow rules and "allow for the session" no longer answer for browser tools. `browser.blocked_sites` refuses sites. Your `web.allow_domains` become read-only grants once; after that it only governs `web_fetch`.
- Browser site grants also cover redirects, popups, frames and workers: an ungranted site is stopped before any request reaches it, and the result names the address to open.
- `agents.max_concurrent` now limits how many of a session's subagents run at once (0, the default, is no cap). Those over the cap wait for a place; a queued one can be cancelled before it calls a model.
- Settings → Permissions edits your allow, ask and deny rules as Claude Code strings, lists rules that need review, and has an Auto mode tab with the calls Auto mode blocked, each approvable to run once. The environment window shows its rules as text and its repository's rules with their trust state.
- Harness packages can declare pure profile hooks (compaction, spawning, review, tool gating) that only narrow
  what the engine allows; a failing tool hook denies the call. The engine call sites are wired separately.
- A harness package's `hook_compact` can now have a Ratio session compact its conversation earlier than the
  fit budget. The budget, and `context.auto_compact_at = 0`, still hold.
- A harness spawn hook can refuse a subagent or choose its model, within the same checks as a named model,
  with at most 16 subagents a turn.
- A harness package's `hook_review` can accept, retry or stop a subagent's report, or ask for a critic pass.
  Retries it asks for are limited to 3 a task and to `routing.escalation_attempts`.
- A harness package's `hook_tool` can hide or refuse tools for its agents and their subagents. It only
  narrows: deny rules, the safety floor and approvals decide as before.
- Deleting an environment now removes the worktrees made for its sessions, after showing what goes
  and what stays. Worktrees that hold work are kept unless you choose to remove them, and only
  merged branches are deleted.
- The MCP server can create a git worktree of a repository an environment already holds, with
  `create_worktree`. The daemon chooses the folder from your worktree settings, adds it to the
  environment, and removes it with the environment under the same safeguards.
- `consul_model` under `[harness.settings."user:emperor"]` in your own configuration gives Emperor's
  Consul reviews a different model from Emperor's own; unset, both stay on `princeps`.
- `skip_method` under `[harness.settings."user:consul"]` leaves one of Consul's critique methods out of
  a headless review, to measure what it adds. Reviews that gate work are unaffected.
- Harness candidates can be reviewed and promoted from the desktop app, with a native confirmation and presence check, and reverted in one click (`imperium harness revert`).
- Standing ranges let a session try named overlay values for 7 days, with a canary, automatic revert and a review list. None is granted by default.
- With `ratio.enabled` and `ratio.authored` on, an agent that can run no command and start no
  agent can propose changes to a harness package (`harness_knobs`, `propose_overlay`,
  `propose_tool`, `propose_patch`, `candidate_status`). Proposals are checked by Ratio, kept per
  environment in the daemon's data folder and never run or applied by themselves.
- The evaluator for harness candidates: candidate and baseline over every case of a pinned suite, a second run with a new seed, a token ceiling, cancellation and a stored evidence record. `imperium harness candidates`, `evidence`, `suites` and `suite-import` show and pin what it works with. `imperium harness evaluate` runs one on the default model; it needs `ratio.enabled`.
- A selected harness can evaluate its session's own candidate with `meta.evaluate`; it gets held-out totals only.
- Evaluation suites for harness candidates can be imported: the file is sealed under the user's Ratio key and pinned by SHA-256 in the user's own configuration (`harnesses.suite_import`, `harnesses.suites`).
- A harness candidate that only changes tune values read by model-only thoughts (`effects: model`, `tools: []`, plan mode, a fresh context) is evaluated in sessions with no tools, no delegation and no workspace write, without a sandbox. A suite with write tasks is refused for it. Every other candidate is evaluated as before.
- Aedile's round counts and context caps are `tune(evolvable)` knobs with fixed ranges (defaults unchanged), and it has a pinned evaluation suite of 24 code and general cases with a visible and held-out split (`harnesses/aedile/suite.toml`).
- Aedile's verify step is a slot with three shipped variants. They appear among the harness candidates for the user to evaluate, approve and revert; until one is approved Aedile behaves as before.
- `imperium models check <id>` checks a local GGUF model: what its header says, where it would
  be placed, and one tool call against the loaded model. A model is loaded only when you ask,
  and a loaded model is unloaded for the test only after you agree. Results are saved.
- Local model rows have "Checks": the file's header, its planned placement, and a smoke test that
  runs only on a click and asks before it unloads another model.
- `imperium config export` and `imperium config import` move your shareable settings between your own computers. Narrowing changes and personal preferences apply on import; anything else waits as a proposal for `imperium config accept` or `decline`, and can be undone. Secrets travel by name only, and an export stops if it would carry a secret or a folder of this computer.
- `imperium session bundle <id>` makes a redacted copy of a session to share, as one `.imperium-session` file. It first shows what would be replaced (secrets, this computer's folders, names, saved memories) and writes nothing without `--yes`; `-o <file>` copies it to a file, also from a remote daemon. Binary files are left out unless you name them. A bundle left on the daemon's machine is deleted after a day.
- `imperium session import <file>` stores a session bundle as a new, archived, read-only session,
  after checking the whole file. It is searched only with `--searchable`.
- `imperium session fork <id> --environment <name>` starts a new session from an imported one.
  Only the conversation is taken from the bundle.
- Desktop: a session's menu shares it as a redacted bundle (with a preview), imports a bundle
  and forks an imported session into an environment.
- Agents have a `move_file` tool that moves or renames a file or folder. It asks and is refused by the rules for reading and editing the source and for writing the destination, so `Edit` rules cover it. It never replaces a folder, and replaces a file only when asked to with `overwrite`.
- A guide to running Imperium on a server (`docs/24-server.md`) and a README for the server stack.
- The documentation link check no longer counts an anchor written inside inline code.
- Releases publish a signed server image for x86-64 and arm64 to `ghcr.io/densetsu152637/imperium-server`, after a smoke test, and attach a compose file pinned to it.
- Escalation takeovers are now limited (2 a turn, 5 a session, and the step limit or the task's budget), report how they ended, and can be cancelled. A call you declined is not asked for again during a takeover.
- A finished escalation takeover is now judged by an independent read-only critic on another frontier model (or handed back as unverified when there is none), and a takeover that needs an answer asks the agent that delegated the task.
- `imperium run --escalation std:consul_escalation` lets a work-mode headless run escalate to
  Consul, and its JSON reports `escalation`. Chat sessions never escalate and say so once.
- Settings, Agents has a Consul escalation switch; a takeover's questions and hand-back show in the
  desktop and terminal conversations.
- Headless evaluations can use code mode: `--flag code_mode=on` (off by default; `auto` turns it on for a local model) offers the agent `run_script`, with `script_calls`, `script_exec_secs` and `script_output_chars` to set its budgets, and the result lists each program that ran.
- The first `run_script` program after the daemon starts on Windows now waits for its folders to be labelled instead of failing.
- Built-in checks in the editor: JSON, JSONC, TOML and `package.json` problems are shown without any language server, in trusted and untrusted projects alike.
- A language server that is not installed now says which command installs it. Agents are asked every time before installing such tools for the whole user, and a configured server program inside a project starts only once approved.
- The desktop app can save a session file through its own connection to Imperium Core: only its own pages may ask, and saving, like the terminal, is refused while a trusted mod runs in the app's window or a WebView2 policy changes how the window loads.
- A project can be trusted from the desktop app's file viewer. Trust is remembered by the folder itself, so another folder put at the same path is not trusted, and git worktrees of a trusted repository are trusted too. Agents cannot trust a project.
- A Language Server Protocol client (`imperium-lsp`): bounded messages, no edit applied by a server, and files outside the project folder ignored.
- Language servers for trusted projects, through the daemon's `lang.*` methods: started without a shell or inherited tokens, capped by `limits.lsp`, at the strictest sandbox tier of the project's sessions, and their edits held for review. Project trust and `editor.lang.enabled` govern them.
- The resource cap documentation now says what stays open, what it takes to enforce caps on local model
  servers (they still only warn), and lists every place that starts a process with its cap or why it has
  none. CI prints what a cap unit adds to starting a process and a hook on Linux, Windows and macOS.
- `imperium-core lookup-serve` serves installed offline reference packs as a read-only MCP server with a `lookup` tool.
- The built-in reference server has its own resource cap class, `lookup` (1 GiB of memory, 4 processes, below-normal priority), set with `limits.lookup.*`. Other MCP servers keep the `mcp` class.
- Settings has an "Imperium Cloud" page (balance, spend, caps, data policy, top up, low-balance alert, off by default), you can sign in and out there, sessions on `imperium:` models show a "Cloud" badge, and `imperium cloud status` shows the same amounts. Locally priced amounts in Usage and Budgets read `US$`.
- The environment of the exact calculator: a pinned `uv`, a managed Python and SymPy under the data folder, verified before use and removed again if a step fails. Nothing is set up by itself.
- `imperium cas status`, `setup` and `remove`. Setup asks first and shows the size, source and folder.
- Agents can calculate exactly (algebra and calculus) with the `cas` tool, confined with no network and no user files. It appears only after `imperium cas setup`.
- The app asks once before setting up the exact calculator, and Settings -> Agents shows its state and reason with Set up and Remove. A phone, a scheduled or headless session never raises the question and cannot answer it.
- Agents have a `codeq` tool that answers where code is defined, who calls it and which tests reach it, using tree-sitter (labelled heuristic). Turn it off with `harness.code_query`. When a language server is already running for a trusted project, its complete answers are used and labelled proven; it is never started for this.
- Emperor runs a plan step's `Check:` command before its final reply, looks up `Need:` questions on the web and checks cited URLs.
- The review pane shows what a session can prove (checks with exit status, screenshots, a reading order) and adds it to the pull request text; keys are masked in the body.
- The phone app lists the knowledge agents of a session, and a phone paired with `interact` can ask them.
- `imperium secret rekey` changes the key or passphrase of the encrypted secret file used where there is no OS keychain, and the desktop shows "Secrets in a file" while that fallback is in use.
- Added an offline replay of the App request accounting against the Ratio completion reserve vectors (test only; findings are listed in the test folder).
- Added an offline replay of offering one optional reconsideration before a turn stops, over the Ratio deliberation vectors, the review observations and the attempt records (test only; no behaviour change).
- `scripts/eval/harness-live.mjs` checks the shipped Ratio harnesses against a local model and writes a report of the run.
- Ratio programs can watch a local model's hidden reasoning for loops (`model.generate_watched`): a
  loop stops the request or has it answered with thinking off, and a resample changes the seed and
  temperature. The reasoning stays in memory. `agents.loop_detection` does not turn this off.
- `imperium sandbox exec --backend container` runs a command in a throwaway container from an image you already have (`isolation.container_image`): nothing is pulled, the network is off unless asked, and it never falls back to the host.
- The Approvals panel is now "Waiting on you": permission requests, questions, plan reviews and
  approvals from all sessions, answerable in place.
- Lictor spike (`extensions/lictor`, not part of the app): observe and act on one Windows window through UI Automation after a fresh consent, with a Stop window and Ctrl+Alt+F12, a confirmation for consequential actions, password and elevated windows refused, and three test fixture apps.
- Lictor spike: a Ratio profile that proposes one typed action per observation, 30 recorded tasks on the test apps and a measurement runner for a model served on this machine only.
- Memory recall and `memory_search` now also find entries by the files, flags and names they mention, by their links, and, with an embedding model configured, by meaning; `memory_search` takes `since` and `until`.
- Memories can carry typed links, a last valid day and keywords; superseded and expired ones are no longer recalled, and `memory_search` takes `as_of`.
- Memory has a history: `imperium memory history`, `show --at` and `restore`, with a per-entry purge.
- A branched session's memory changes stay with the branch until it is merged; a deleted branch's are dropped.
- `imperium memory overlay list|apply|drop` shows and decides waiting memory changes; `memory.branch_writes = shared` turns overlays off.
- Memory retrieval has a personalized PageRank variant for evaluation; it is off and the product ranks as before.
- Memory consolidation (`imperium memory consolidate`, or weekly or monthly with `memory.consolidate`; off by default): a model proposes links, keywords, descriptions and stale flags, which wait until you apply them.
- `memory.search_cache` (off by default) ranks `imperium memory search` with a SQLite cache of the memory files.
- An offline evaluation of memory, docs and session search (`cargo test -p imperium-memory --test eval -- --ignored`).
- Agents have a `move_text` tool that moves or copies whole lines of a text file, named by their first and last line, next to an anchor line in the same or another file, without sending the text itself. Both files must have been read first and unchanged since.
- Speech can run through a managed local media sidecar (`media.speech.backend = "sidecar"` with `media.sidecar.enabled`), off by default. `imperium media setup` asks before it downloads anything, and so does an agent's first speech call. `imperium media status` reports whether it is set up.
- The local speech recognition server and the media sidecar now each keep their own memory reservation; one no longer replaces the other's.
- Local speech through the media sidecar: `kokoro-speech` (Kokoro-82M, English voices, default `af_heart`). Setup, only with your consent, downloads PyTorch, the G2P model and the pinned weights and names the size; synthesis then works offline. Unknown voices and paths are refused.
- Local speech and video jobs are scheduled with the language models: a job claims the memory it needs, asks before unloading an idle model, never unloads a busy one, waits up to 10 minutes and says so in the session. A ComfyUI on another machine is not scheduled.
- A subagent's profile, effort and parent now reach clients, with its tokens, context fill and tool counts.
- Phone app: local notifications for waiting approvals, failed scheduled tasks, budget alerts and
  sessions that stop working, built from the computer's name and the kind only. Android also checks
  for waiting approvals every 15 minutes while the app is closed. Two switches in Settings turn them
  off. iOS notifies only while the app is open.
- Phone app: an app lock, on by default. Answering an approval or a question, sending to a session
  and starting or controlling one first asks for the phone's fingerprint, face or screen lock; one
  success counts for five minutes. Nothing is sent when the phone has no screen lock or the prompt
  is cancelled, and turning the lock off asks too.
- Machine pool: secrets granted to one task reach its sandbox or container commands as environment variables, are removed (plain, base64 and URL-encoded) from the task's events and commits, are held in memory only until the task or its lease ends, and are audited by name.
- More groundwork for the machine pool, not in release builds yet: with the `pool` build feature, `imperium pool worker on` lets your paired computers connect to this one over the local network and ask whether it is free. It is off until you turn it on, gives way to your own sessions, and takes no work yet.
- More groundwork for the machine pool, not in release builds yet: a computer that sends work keeps its connection to each paired one, opens it again when it is lost, also at a new address the other one reported, and `imperium pool status` shows which are connected or lost and what they report.
- Builds with the `pool` feature can run a session's model on a paired computer with the model spec `pool/<worker>/<model>`; tools still run on your computer. A lost worker falls back to a local model, and `imperium pool status` shows the models a worker offers and its free GPU memory.
- Builds with the `pool` feature can place a subagent's local model calls on a paired worker (`spawn_agent`'s `machine`, an agent file's `machine`, or `pool.dispatch.auto`, off by default). Workers now stop taking work while their user is at the keyboard, another program uses the GPU, or on battery, on Windows and macOS too.
- Machine pool: the computer that sends work now builds a filtered, secret-scanned snapshot of the project (a git bundle with no history, or a tar for a plain folder) with the list of what is left out and why. Nothing is sent yet.
- Machine pool: a computer that takes work keeps the snapshots each paired computer uploads apart, under caps, and checks every one before it is stored or checked out. Nothing from an upload runs, and the user's own git drivers never see these files.
- Machine pool: a computer that takes work can now run a read-only task from a paired computer, in a throwaway sandbox or container without network, asking that computer before every command. The pool stays off by default.
- Machine pool: a read-only subagent can run on a paired worker. You are asked before a project is first sent, your rules judge every command the worker asks to run, and its report returns as the subagent's result.
- Machine pool: a paired computer's task may change a git project. After each command the folder is walked inside the sandbox and committed under `refs/pool/<task>/`, ignored files stay out, and the result is returned as a git bundle.
- Machine pool: the check and replay of a writer task's returned bundle, which keeps the result under `refs/pool/<task>/` and changes no branch or work tree. Sending writer tasks from this computer is not available yet.
- Settings → Machine pool in the desktop app: pair your own computers on the local network with a one-time code, see them, revoke one direction, set when this computer offers itself, and turn worker mode on. The header and a tray icon show while it is on. Needs a build of imperium-core with the `pool` feature.
- The machine pool in the desktop app: a Pool group in Resources, the computer a subagent runs on, the worker named on its permission requests, a preview to approve before anything is sent to a worker, and an audit view with export in Settings → Machine pool. The daemon gains a user-only, read-only, paged `pool.audit` call. The preview appears once the daemon serves it.
- A repository's permission allow rules can now work, once you trust them: run `imperium permissions trust` in its folder. Trust covers exactly the rules you saw; any change to them turns them off until you trust them again. `imperium permissions list` and `revoke` show and remove it.
- A hook can now answer `permissionDecision: "allow"` or `"ask"`. An allow skips the question only for a command you approved with `imperium hooks approve`, and never passes a deny or ask rule, the safety floor or plan mode. Editing the command or its script removes the approval.
- `dont_ask` permission mode: never asks; what `default` would ask is refused (pre-approved tools still run). Headless evaluations now run in it.
- `permissions.disable_bypass_mode` and `permissions.disable_auto_mode` turn the `full` and `auto` modes off.
- `permissions.additionalDirectories` now opens those folders to the file tools, from the next call.
- A turned-off mode is no longer listed by the desktop's mode pickers.
- An environment file that asks for `dont_ask` while your mode is `ask` now gives `plan`, so nothing runs unasked.
- `permissions.accept_edits_commands` now works: `accept_edits` runs plain `mkdir`, `touch`, `mv`, `cp`, `rm`, `rmdir` and `sed -i` substitutions inside the working folders without asking (not on Windows). Off by default; Settings, Permissions shows the switch.
- `/add-dir <folder>` and the session footer's Add folder open a folder to one session's file tools until it ends. Only you can add one; agents, bridges and harnesses are refused.
- `imperium run --allow <rule>` lets a headless run make calls you allow, inside its throwaway sandbox only.
- Auto mode has a second version, off until you choose it ("Auto-mode version" in Settings > Permissions, `permissions.auto.classifier = "v2"`). It refuses a risky call instead of asking you, tells the agent why and lets it carry on; it asks you again after 3 refusals in a row or 20 in a session. In this version edits inside the working folders run without the classifier, broad allow rules wait until the session leaves Auto, and you can change the rules it judges by in your `config.toml`. `imperium auto-mode defaults` and `imperium auto-mode config` print them.
- Auto mode, classifier version 2: a push of the session's own branch and installs of what the
  project's manifest names reach the classifier instead of asking; downloads piped into an
  interpreter are stopped. New `imperium auto-mode replay` counts what versions 1 and 2 would ask.
- `imperium auto-mode eval --cases <file>` measures your auto-mode classifier on labelled cases.
  Nothing a case names runs.
- Permissions: a new session can start in Auto by default (attended, confined by a sandbox, classifier version 2 on a model that passed the measurement, no mode set and Auto not disabled), and moves to Default with a notice when it no longer qualifies. The list of measured models is empty, so nothing changes yet.
- Phone app: pairing by QR code now uses Noise keys (`imperium phone pair --qr`, the app's new scan
  button), so no token is stored or sent and replies up to 16 MiB arrive whole. Revoking a phone
  removes its key. Phones paired before keep working.
- With `[ratio.authored] enabled = true` in your own configuration (off by default), the root agent can
  write a small Ratio harness for itself with `write_harness` and run it with `run_harness`, for example to
  put one question to its model several times and take a vote. A run has no tools, files, network or secrets,
  uses only the session's own model, and stops at `ratio.authored.contained_budget`. On a hosted model it
  runs only when `provider_tools = false` on the model's row or endpoint says that the provider runs no tools
  by itself. A harness that needs the agent's own tools asks you first, showing its whole source, and asks
  again when it changes or would have more. Versions and your answers are in the session's history as
  `harness_authored` and `harness_approved` events.
- Approving a harness a model wrote now shows its authority and whole source as scrollable plain text, in the desktop app and the CLI, with control and hidden characters escaped. The conversation also records each harness the model wrote and each approval, and the desktop lists the session's authored harnesses.
- A conversation that read secret data now shows a banner in the desktop app naming the three ways on: a local model, declassifying it, or forking before the first labelled message. Declassifying works only from the installed desktop app, after you confirm a native dialog, and is recorded in the session.
- A session that runs a Ratio harness can now open the harness's files as plain text and replay a recorded turn from the desktop app, stepping through its events, with any divergence and redacted count shown.
- Approved scheduled tasks now run: several triggers, time zones, jitter and catch-up of missed runs, with a run log you can list and runs you can stop. A task in `auto` is still skipped.
- The ownership record that decides which computer may run a handed-over session (not yet in use).
- A session that runs on another computer refuses messages, changes and deletion; a restored data
  folder freezes those sessions until you continue them as branches.
- A library for sending a project to another computer as a scanned git snapshot without its history, and for applying the commits that come back. Files that hold secrets stay behind, and nothing uses it yet.
- With task scopes on, the agent can declare a sub-goal finished (`done_with`) and can read stored work back by path or by searching it, not only by id.
- CI fails a pull request that changes the bounds, assumptions or stubs of the command screen's Kani proofs without the label `kani-review`, and `.doctrine/protected-paths` lists the proof and test files that implementer agents are not to edit.
- The daemon can turn reply text into speech (`voice.speak`, `voice.stop`) with your system's voices or a hosted speech endpoint you allow.
- Every reply has a speaker button. Speech stops with that button, Esc, Ctrl+Shift+. (rebindable), a new message or a recording, and `voice.speak.auto_read` (off by default) reads finished replies of the focused session.
- A worker eval runner and scorer (`harnesses/scripts/worker_eval.py`) for the Apparitor and Quaestor sets and a new Aedile fix-the-test set. Scoring the Aedile set runs code the model wrote, so it needs `--run-checks`.
- Ratio harnesses can start and await subagents with `agents.spawn`, `spawn_as`, `join`,
  `join_as`, `delegate` and `std:workflow`, under the same permission checks as `spawn_agent`.
- Workflow runs: `workflows.list`, `run`, `get` and `stop`, with `workflow.event/1`
  notifications. A run inherits its starter's authority, only narrows it, and is held by the
  daemon to caps on agents, tokens and wall time. Hosted `strong` models need the user's option.
- A `run_workflow` tool for a chat session's root, offered only in a turn whose message a user
  client flagged; no client sends that flag yet.
- Saying "swarm", "cook" or "ultracode" in a message you type offers a workflow run of the matching size for that turn, and asks first when it is not plainly an order. Turn it off with `workflow.triggers`.
- `imperium runtime ncm install`, `update` and `remove`: a released ncm-server is installed only from a pinned, hash-checked release and re-checked file by file at every launch. No release is pinned yet, so `install` refuses.
- The local models view can offer the approved Princeps package, hash-checked on download and before each load. None is approved yet, so nothing is offered; nothing loads from its package folder without it, while your own model of that name loads as before.
- A headless evaluation trace now has a checked shape: it binds what a task ran with, counts time, tokens, child calls, retries and spend once, and refuses hidden models, missing or double-billed costs, reused state, stale delivery and unknown fields. A synthetic trace is never a live result. Nothing is run or turned on by it.
- The phone app shows the pet of the computer it is looking at, and a tap pats it. It goes away with `pets.enabled` off, and a pairing that may not pat sees no button.
- `media_video`: short videos from a prompt, or from a project image, through your own ComfyUI
  (`[media.video]`). It is offered only when configured and asks first.
- Permission rules can be read and saved as `allow`, `ask` and `deny` strings by scope, and a call Auto mode version 2 blocked can be listed (`/blocked`) and approved to run once.
- Persistent agents can be paused, resumed, restarted and given a fresh conversation, and a deleted agent can be restored for 30 days.
- Persistent agents keep notes across conversations. You can read, edit and clear them; a note from a conversation that holds outside text is only proposed until you accept it.
- Persistent agents: usage is counted per agent (its turns, reviews and the sessions it starts), and a budget can have the scope `agent`. An agent that uses up a blocking budget of its own is paused, with the budget named as the reason.
- Unattended work on hosted models has a default daily limit of 2,000,000 tokens or US$2.00 per agent (`budgets.unattended_daily_tokens`, `budgets.unattended_daily_cost_usd`; 0 turns one off).
- Each agent has its own limits on started sessions (2 at once and 20 a day unless set). Raising them is the user's own action.

  Note: a release older than this one rejects a configuration that holds a budget with `scope = "agent"`.
- Persistent agents: notices about an agent are kept until you read them, so one raised while no app was open arrives at the next start. New notices say when an agent is blocked, waits for you, could not be started or cannot summarise its conversation. Answering one opens the agent, and the environment window's Agents row counts the unread ones.
- A persistent agent has its own page in the environment window: status, Open chat, Pause (with what it stopped), Resume, Restart, a fresh conversation and its activity. Its session's menu has Agent settings and says why Archive and Rename are off.
- A persistent agent's page shows its notes (with when and by which turn each changed; edit, remove, add, clear), the notes proposed to it (accept or dismiss), and its context by category with the loaded skills.
- `imperium env agent` takes `--model`, `--mode` and `--effort`, and has status, send, pause, resume, restart, fresh, restore and notes commands. `rm` asks before deleting unless `--yes` is given.
- A persistent agent can be given recurring work from its page and with `imperium schedule add --to-agent`; the turn such a task starts asks before anything but a read.
- Phone: an Agents tab lists the persistent agents with status, reason, warning and open suggestions. Pause and Dismiss need the `approve` scope. Resume and starting a suggestion need the new `resume` scope, given on the computer when the phone is paired (`imperium phone pair --qr --scopes read,approve,resume`; a typed code cannot grant it). Phones paired before keep their scopes. With the app lock on these four actions ask for it.
- A session's running turn can now be cancelled (`session.control` with `cancel_turn`): the turn ends within five seconds instead of being held, every call it had asked for gets a result, the conversation is saved, and the session takes its next message without a resume. A cancelled turn is not continued after a restart.
- Debug builds: `IMPERIUM_TEST_FAIL_SUMMARY` makes every summary call fail, to try the fallback by hand. Release builds ignore it.
- `initiative.keep_awake` (off by default) keeps the computer awake while an agent's turn or review runs; the agent page shows the setting and why it cannot work.
- A persistent agent's journal can be split into 8 MiB segments (off by default; set `IMPERIUM_JOURNAL_ROTATION=1`).
- Journals split into segments are read, searched, copied and erased as one; a missing segment makes the conversation count as labelled.
- `imperium phone pair --qr --scopes read,approve,interact` pairs a phone that may drive agents in plain sessions: send messages, answer questions, stop, resume and start a session in an existing environment. It is off unless asked for, is paired by the QR link only, and never approves a tool call without `approve`.
- Releases attach a signed Android APK and its SHA-256 when the repository holds the signing secrets
  (Android 7.0 or later). The `Phone` workflow can be run as a signing dry run that publishes nothing.
- `plan.approval = "review"`: in a session a person watches, nothing is written until you approve
  the agent's plan (`submit_plan`), which you can edit or refuse from the desktop app or
  `imperium chat`. The default, `auto`, is unchanged.
- Machine pool through the relay (cargo feature `pool-relay`, off by default and not in release
  builds): account-assisted pairing with the same code, a relayed channel that moves to the local
  network when it can, and a relay switch that is off. No command turns the switch on yet.
- Relay protocol: a computer connect kind, one-direction pool tickets, pool pairing tickets and a
  typed "monthly pool cap reached" answer. Phone messages are unchanged.
- A test runs every shipped Ratio harness on the scripted host, so a package that cannot finish a task, or
  calls a tool outside its brief, fails CI.
- Remote channel: optional padding of the encrypted messages to 256-byte steps, off by default.
- With remote access on, the daemon connects to the relay and serves paired phones over the
  end-to-end channel: the pairing link carries the relay, phones get tickets that are renewed
  before they end, and revoking a phone ends its sessions and tells the relay. The phone app does
  not use the relay yet, and this build names no relay host.
- Added `imperium phone away on|off|status` and the `remote.enable`, `remote.disable` and
  `remote.status` calls. Remote access is off unless you turn it on, only you can turn it on,
  and it needs an Imperium Cloud sign-in. This build names no relay yet, so turning it on says so.
- Phone: sign in to reach paired computers through the Imperium relay when away from their network (not available on Android yet, and the relay is not yet available).
- Desktop: an Away from home settings section (relay switch with disclosure, paired phones with revoke) and a title-bar notice while it is on.
- With remote access on, the daemon sends a push request for a waiting approval to phones that
  registered for push, with a title only that phone can read and only if it asked for one.
- Relay protocol: a paired phone can register a platform push token with the relay and gets a
  random handle for it (`PushRegister`, `PushRegistered`, `PushUnregister`). Older messages are
  unchanged.
- A Ratio harness can load another by name with `meta.harness`: the harnesses the model wrote in earlier turns (with `ratio.authored`) and the `user:`, `plugin:` and `project:` packages your harness settings name. Authored, plugin and project ones run with no tools and their results are untrusted.
- The `critic` setting of `std:consul_escalation` now loads the harness it names, such as `user:consul.critic`; an unusable setting leaves the built-in critic reviewing, with a warning.
- A Ratio turn a daemon restart cut off is finished from its tape, at most once and without running any tool call again.
- With `ratio.resume` on (off by default), a running Ratio turn keeps its tape in the session data folder until it ends.
- A Ratio harness can use `tools.browser_screenshot()`: it gets the page as an `Image` that a model tagged `vision` reads when its server counts the picture's tokens exactly (llama.cpp does; hosted providers are not sent images). The picture is not kept in turn tapes or workflow journals, so replaying such a turn stops with `image not stored`.
- Ratio programs get exact token counts from a model's own tokenizer: bare text through `/tokenize` (vLLM too) and rendered requests through `/apply-template`; otherwise an estimate.
- `imperium run --headless --suite <file> --harness <package>` runs a Ratio suite on your endpoint and prints Ratio's report, with `--baseline`, `--keep-tapes` and `--no-wall`.
- Ratio programs can call `model.embed` with a named model or the configured `memory.embedding_model`. Secrets go only to an embedder on this machine, and embedding requests follow no redirect.
- Scheduled tasks can run in `auto` mode unattended: calls that are not allowed pause the run for you, commands never run, and every call that runs without your answer is recorded (`imperium schedule runs <id> --calls`). `auto` runs stay unavailable until a classifier model has been measured.
- Scheduled tasks have written user journeys (`docs/journeys/schedules/`) and end-to-end checks, and the `scheduler.*` settings now show in Settings under "Agents and workflow".
- Agents connected through `imperium mcp-serve` can list scheduled tasks and their runs, and propose, change or delete tasks. A proposal runs only after you approve it, is held to `scheduler.agent_max_budget_usd`, and no tool can approve, run or resume a task.
- Session bundles can be signed (`imperium session bundle --sign`, or *Sign with my key*). Importing checks the signature and shows the signer's fingerprint, which `imperium signing pin` can name. A signature identifies who produced a bundle; it does not make its content safe.
- A server can take a conversation handed to it from another of your computers, when its operator
  turns on `handover.accept` in the configuration file and sets `handover.marker_file` (off by
  default, in builds with the `handover` feature).
  `imperium server handover list|keep|erase` settles records from the server's own shell.
  It refuses a conversation that its default model, a hosted one that has not read it, would read.
- `imperium session continue-on <remote> <id> [--yes]` hands a conversation to a saved server that
  takes hand-overs, after a preview (builds with the `handover` feature). Project files are not
  sent yet.
- `imperium session bring-back <id>` brings a handed-over conversation home with what it did there,
  and asks before erasing the other copy. A notice names the hosted providers used there, and a
  rewind across the hand-over is refused.
- A hand-over can take a Git project's files along (`handover.files`, off by default): a scanned snapshot without history goes out, what changed there comes back as the branch `imperium/returned/<session>-<n>`, and it reaches your folder only when you apply it, in the Review panel or with `imperium session returned-files`.
- Desktop: a session can continue on another computer and be brought back. It previews what would leave, shows where the session runs, opens it there, lists what did not return before the other copy is erased, and warns before a forced branch. Starting a hand-over needs a build with the `handover` feature, which released builds do not have.
- A server's operator can pair a phone from the server's own shell (`imperium server phone-pair`, `phone-list`, `phone-unpair`); the phone listener must be on in its configuration. The phone app shows a handed-over session as one entry that follows the computer running it.
- Requests to hosted models now mask stored secrets and certain credentials, leave out private and
  local-only memory, and are recorded per provider and model. The stored conversation is unchanged.
  Summaries and stored results are written without that memory, a Ratio harness that can call a
  hosted model is refused it, and a notice says when its text was left out of something else. What a
  model wrote about a memory in its own words is still sent.
- Picking a hosted model for a local session now shows what would be sent and asks first, in the
  desktop app and the CLI; the model selector says whether a model is local or hosted.
- Teams can share an extension lock list and environment templates; each entry waits for your yes, and `imperium team bind` makes an environment from a template with your own folders.
- Context cull: with task scopes on, tool results and write bodies nothing needs any more are stored and replaced by one-line stubs at cull points, readable again with `recall_scope(id="m<N>")`. Text from outside cannot pass for these stubs.
- Context cull: a cull book and classifier that names tool results no longer needed (superseded, retried, duplicate, consumed, aged).
- Task scopes: old finished work now leaves the conversation entirely (stored first, still recallable), and summaries past their budget shrink to the scope index, so long sessions need compaction far less often.
- With task-scoped context on, the desktop lists a session's tasks with Recall (the stored text,
  shown to you only) and Pin, and the command line says when a task opens, is set aside or is
  recalled.
- `scope.list` and `scope.read` answer for the user on this computer only; a client on an older protocol is sent no task-scope events.
- Task-scoped context: the engine now reports scopes opening, closing and being recalled, can list
  an agent's scopes and pins and read back a stored scope from the journal and the scope store, and
  the context breakdown shows finished task summaries and culled results on their own.
- With `harness.task_scope` on, a Ratio harness program can open, close and recall task scopes of its own (`context.scope_open`, `context.scope_close`, `context.recall`). Recalled text is untrusted data, another agent's or frame's scopes cannot be named, and a frame whose tools lack `recall_scope` is refused.
- `imperium run` takes `--flag task_scope=on|off|auto` and then reports the run's context figures
  (tokens, compactions, live context, recalls, re-fetches, culled calls and fallbacks), and
  culling is now recorded in the session's events. `scripts/eval/task-scope/` holds the paired
  off/on evaluation suite and script.
- `imperium update` updates a CLI archive install: `--check`, `--channel stable|experimental` (or the `update.channel` setting) and `--rollback`. Downloads are signed with the desktop updater's key, all shipped programs are replaced together, and a new daemon that does not answer is rolled back.
- Updating no longer drops what was running: before the daemon stops it records its sessions, names the background commands, terminals and outside MCP clients that will not come back, and the new daemon restores the sessions and tells them what was lost.
- Desktop journeys for dictation, hosted consent, a refused microphone, read aloud, auto-read interrupted by a
  recording and switching the personality voice, over one shared microphone and audio stand-in; and
  `scripts/voice-smoke.mjs`, a by-hand check of real Kokoro to real whisper.
- Whisper and Kokoro share memory with the language models, never evict one, and show a row each on the Local models page.
- A licence manifest of the speech and voice models (source, revision, licence, attribution, SHA-256) and
  a check that refuses any model whose licence is not allowed. No download or voice picker uses it yet.
- Read-aloud audio can carry a small chain of built-in voice effects (filters, ring modulation,
  chorus, bitcrush, a light vocoder, a small reverb), the same bytes on every system.
- Personality voice profiles (`<id>.voice.toml`): a voice, rate, pitch and built-in effects per
  personality, applied to read-aloud. `voice.speak.personality_voice` turns it off or replaces the
  voice. A profile holds no recording and no person's name.
- Voice profiles for several built-in personalities (Luxion has a light synthetic one), and a
  personality voice row in Settings with Preview, a voice override and an Off switch.
- Choose the dictation language from the composer (`voice.language`); an English-only whisper model refuses another language before recording and names a multilingual one.
- Dictation now stays on this computer unless you have set up a transcription endpoint. Nothing is downloaded without asking first; whisper models are listed on the Local models page.
- Live provisional text while dictating (`voice.partials = "on"`, local transcription only; `auto` is off). It is shown beside the message box and never inserted until the final pass.
- Dictation: `imperium runtime whisper install|update|status` installs a checked `whisper-server` for you, and a new binary takes effect without a restart.
- Read aloud can use Kokoro on this computer once `imperium media setup` has run.
- Settings, Media and voice has a Voice section: engine, voice with its licence, speed, auto-read, code
  blocks, recording mode and key, language and live transcripts, with a Preview button. New read-only
  method `voice.voices`.
- Agents of a workflow run on a local model wait for their model's lane and a GPU lease before they
  run, and a waiting one says who holds it. `workflow.max_concurrent_runs` (default 1) queues further
  runs.
- `imperium workflow list`, `run`, `status`, `resume` and `stop` run and follow workflows from the
  command line. `--budget` of `workflow run` is a token count and `--wall` limits its time.
- A workflow run keeps a journal in the data folder and can be resumed: `workflows.run` with
  `resume`, or automatically after a daemon restart (`workflow.resume_on_start`, on; at most 3
  times). A resume is refused when the package, the tape version or the tape changed, and never
  has more permission than the run started with.
- `imperium mcp-serve` can list, run, watch, stop and resume workflows (`run_workflow` and five more tools), under the same approval rules as its sessions.
- Workflow packs' Ratio packages (`ratio.packages`, including the bundled Doctrine pack's) can
  run as `pack:<pack>/<package>` workflows. Each needs your approval of its hash first
  (`imperium workflow approve`).
- A scheduled task can run a workflow instead of a prompt, under the task's permissions, allow
  rules, folders and budget. The approval covers the package's hash: a changed package needs
  approval again.
- The Agents panel offers Resume on a stopped workflow run, and the desktop, command-line and MCP
  workflow journeys are written down and covered by checks.
- The Agents panel of a workflow run shows its phases and agents live, with the run's caps, each
  agent's log and Stop. Checked against the UI design principles (docs/22): existing panel, list,
  status mark and empty state components; one quiet action; states named in text and not by colour
  alone; untrusted text shown plain and cut. Not yet walked.

#### Changed

- The Windows installer now installs for the whole computer under Program Files and asks for elevation, including on updates. It removes your earlier per-user copy and keeps your settings and data; other users' copies are left alone.
- Language tooling is tested end to end with real servers on Linux, and the TypeScript server no longer fetches `@types` packages on its own.
- The Linux end-to-end test now saves a file from the editor through the app's real relay, and checks that a mod frame, a Preview page and an agent's process cannot.
- The built-in reference server stays off by default. A test now allows its default to be turned on only with a committed, current and passing measurement; a value you set yourself is kept either way.
- The offline reference `lookup` tool is easier to find with tool search, and its use, the
  `think.answer_from` example and the `lookup_schema = 1` trace contract are documented.
- In the Browser panel, clicking the page while the agent drives now takes the browser over.
- An endpoint on `anthropic.com` now uses Claude's native Messages API with no config change, so
  the chosen reasoning effort takes effect, also for the effort a Ratio program asks for.
- Contributor documentation: an ordinary pull request into a release train can merge on verified local evidence instead of hosted checks, which do not start on it. Security and train pull requests still wait for their hosted gates.
- The phone app pairs only by Noise keys, from the link of `imperium phone pair --qr`; older
  links and typed codes are refused. The numeric code pairs the browser page only, and `POST
  /pair` needs the page's `Origin`. Phones paired before keep working until revoked.
- Turns nobody waits for, including scheduled runs, now share one admission gate: one local model
  at a time, and your own sessions go first. A scheduled session also waits its turn on a remote
  model and holds back for up to 15 minutes while the machine is busy.
- Every browser action that writes on a page is now judged by the auto classifier in all modes: it runs when allowed, is refused and listed when blocked, and asks you when nothing could judge it.
- The bundled Imperium Doctrine is now release 0.19.0. A skill file that declares itself shared, such as the critic rounds, is served to subagents even when its skill is for the main agent. The short core of rules for small contexts may now take up to 8,000 tokens, so a local model needs a larger context to use it.
- Subagents in Imperium get the Imperium lane of the bundled Doctrine: its entry, Imperium's own rules and the leaf workflow, and no Claude-only file.
- Tests now hold the bundled workflow pack to its two lanes: an Emperor root and its Aedile leaf get the Imperium entrance and no Claude-only guidance.
- Promoting a model-only thought uses the same native dialog, which now shows its behaviour diff, cases passed, baseline and canary as plain text. Evidence is bound to the exact values evaluated, and a candidate that changed afterwards is refused.
- Headless runs, `imperium sandbox exec` and `status` now use the throwaway sandbox on macOS (Seatbelt) and Windows (AppContainer), not only on Linux. Windows commands run in `cmd`, as unsandboxed ones do; user-profile tool chains need a read grant.
- With `pets.pet` unset, the pet shown is Imperium's mascot when its package is installed, and the
  first pet otherwise. The mascot's art is not shipped yet.
- With tool loading on, the loader lists each deferred built-in tool on one line and MCP and plugin tools by name, and a tool found with `tool_search` (or run with `call_tool`) joins the tool list, so it can be called by its own name.
- More read-only calls of one step run at the same time: memory reads, plain read-only commands that need no approval, and MCP tools that say they only read.
- With an escalation profile bound, a subagent task that is started again with the same brief keeps its count of rejections and its one takeover, and so does a session that is resumed after a restart, rewound or branched. Before, a restart or a fresh start of the same task allowed another takeover.
- The verdict of a critic that reviews a task for escalation is recorded in the session's journal, whatever the agent that asked for it reports.
- The computer algebra core is now a checked, pinned copy of the CAS package, run as a command (`python -m imperium_cas run`); the unused built-in MCP server and its dependencies are gone.
- Memories an agent saves are checked first: missing reasons, broken links and near-duplicates are refused before you are asked to approve them.
- Memories that name files or sessions that are gone are marked "may be out of date"; session search also finds file names and parts of code symbols.
- The Agents panel shows totals, the main agent, a card for each running subagent and a line for each finished one, and collapses to a strip.
- Machine pool: a subagent whose worker computer is lost stays interrupted and can be resumed on this computer once the worker's lease has passed. A computer doing pool work that slept past its lease starts no tool call, and being told to forget one task no longer ends the others.
- Switching back to a local model no longer asks the hosted model for the summary unless you ask
  (`/model <id> --summarize-with-previous`); a long conversation is summarised in parts that fit
  the local model. The switch is refused while a subagent still works on a hosted model, and a
  paused one continues on the local model.
- Settings now has 16 pages in four groups (App, Agents, Connections, System); related sections share a page under sub-headings, and a row at its default says what the default is.
- Connectors and Plugins are one Extensions window with tabs Connectors, Plugins, Skills, Marketplaces and Trust; opened from Settings it returns there when closed.
- The environment window and the model dialog share one save rule: Save and Cancel, a question before unsaved changes are discarded, Ctrl+S or Cmd+S saves and stays, and a disabled Save says why. The Apply button is gone.
- The phone's browser page uses the navy and white theme, and on a touch screen every control in the
  phone app and page is at least the touch size.
- Voice input records WAV, so local transcription no longer needs ffmpeg (`voice.local.convert` is now off by default). The mic button starts and stops with a press, a "toggle" key mode and a time limit are available, a "Recording" indicator shows while the microphone is open, and the microphone now works in the macOS release app and on Linux.
- Speech is sent to a hosted service only after you allow that host: the app asks with Allow once, Always or Cancel, and Settings lists what you allowed so you can remove it. Hosted speech requests follow no redirects and use no proxy.
- While a recording is transcribed by a hosted service, the composer names the host.
- Aedile now gives a failing `Check:` one fix round, then tries at most 3 candidates one after another, each on a fresh fork of the conversation. The candidates share the workspace and build on each other's files. A check that passes after a failure proposes one lesson, shown as a notice and not saved.
- Messages waiting for a persistent agent are kept in an inbox in its own store, so a restart restores each of them once.
- Initiative reviews and digests now run in their own short session: your conversation with the agent keeps its mode and tools, and your messages no longer wait behind a review. It receives one short note with the new suggestions, which the agent reads with `read_suggestion`.
- Agent reviews go to the most overdue agent first, and `initiative.max_parallel_reviews` (default 1) lets reviews of different agents run side by side without one hanging review blocking the rest.
- A persistent agent is added and edited in one form that saves only with Save and asks before unsaved changes are lost: initiative, permission mode, effort, request expiry, role templates, MCP and plugin pickers, a first task, and a warning when the environment has no existing folder.
- A shared daemon now stays up while a persistent agent has queued or waiting work (not while it is paused), and an agent's page says what running unattended needs, with a switch to start the daemon at login.
- Docs: journey ENV-04 now covers the agent page, form, Pause, requests, notes, scheduled work and running unattended with their error branches, and the persistent agent section of the automation docs names the test or walk point behind each statement.
- A long session no longer keeps its whole history in memory; the older part is read from its journal when a transcript is opened.
- On a small context window, a persistent agent whose system prompt, tools and load manifest take more than 35% of it now loads rarely used tools on demand, leaves optional references out of the manifest, and warns on its status when that is not enough. Required rules are kept.
- The daemon's `harness` request parameter is now `profile`, and so are the settings
  `profile.select` and `profile.offered` and the flags `--profile`, `--subagent-profile` and
  `--force-subagent-profile`; `/profile` works like `/harness` in chat. The old names still work.
- The Aedile profile is now version 0.2.0. It behaves as before and still runs only as a subagent. Sessions pinned to the old Aedile resume on the native loop with a notice.
- The Apparitor and Quaestor profiles are now version 0.2.0. They behave and report as before; Apparitor also states its tool allow list as an obligation that Ratio's checker enforces. Sessions pinned to the old packages resume on the native loop with a notice.
- The Consul profile is now version 0.2.0. Its critique format and what Emperor imports from it are unchanged. Sessions pinned to the old Consul resume on the native loop with a notice.
- Ratio harnesses run on Ratio v0.12.0 (Host API 13). Every program's hash changed, so approvals of authored harnesses and tuned overlays made before the update must be accepted again, a tape recorded under a tuned overlay must be recorded again, and evaluation reports from before the update do not compare with new ones. Imperium offers no scoped context, so those built-ins are refused.
- Test: the native loop and `std:default` are compared on five scripted headless tasks; every excluded difference is named.
- Scheduled runs get their task's allow rules only, wait for you without approving anything, hold their token, time and cost budgets, and can all be stopped with `imperium schedule pause-all`.
- Task-scoped context is on by default. A project can turn it off (not on), sessions keep the mode they were created with, and knowledge agents keep their loaded corpus.
- The desktop app and `imperium update` follow one update channel (`update.channel`), and an app update records what the daemon was running before stopping it.
- Voice accessibility: screen readers hear "Reading aloud" once per start and no longer the recording clock every second; the consent card takes focus on Cancel and closes with Esc; the dictation language uses the app's own select; hosted-speech consents have distinct "Remove" names.
- Stopping or archiving a workflow run now cancels every agent of it instead of pausing them.

#### Fixed

- A turn no longer ends because the context window is full while something can still give way (#894). Before, a turn of one instruction and many large tool results failed as soon as the summary could not be written. Now tool results give way round by round, the current turn's included; then the oldest messages are dropped for one note that keeps everything you wrote word for word and the list of files; then the newest results are cut to their first lines and the path of a saved copy. Each drop is one chat entry that names its cause and the amount removed.
- Every request leaves room for the reply: 15% of the window, or the local model's reply cap when that is smaller.
- One turn makes at most three summary calls, and stops asking after two that failed or freed too little. A summary call that takes longer than the new setting `harness.summary_timeout_s` (300 seconds) is ended.
- When a model with a smaller window takes over a conversation and no summary can be written, the next turn fits the conversation without one instead of failing.
- A turn that cannot fit even so sends nothing and fails with the new reason `context_blocked` on `turn_failed` (protocol 0.130), which says what is left and what helps.
- A long conversation on a model with a balanced memory (`moe_context_policy = "balanced"`) keeps
  its context window when another loaded model is idle: the idle one makes room. Sessions run by a
  Ratio harness are told when the window really changes, a stopped message no longer leaves the
  model due for a restart, a prompt the local API underestimated is sent again with room for it,
  and testing a model paused after such a restart begins with the memory that worked (#889).
- Work an agent does on its own (a scheduled session, the report of a session it started, an initiative review) now gives way to you: it waits while the machine is busy, ranks below your calls to local models and takes turns with other such work, one local model at a time. A message from you makes the running turn yours.
- An action in an empty stacked panel, such as New schedule, now takes the first click on Windows.
- Files: the Markdown preview no longer calls a small file too complex on a busy computer, and Esc then Tab leaves the editor even when that Esc closed Find.
- Settings, Editor: ticking Auto save or Wrap long lines, and choosing or removing an editor theme, now shows and applies at once.
- Unarchiving a session that something still held after it was archived no longer fails with "another running session holds this journal".
- A Ratio turn that a restart interrupted and that resumes from its saved tape is no longer reported as failed first.
- `imperium run` prints the `code_mode` block of a run with that flag again.
- An input large enough to be stored as an artefact is no longer refused as too big for the window.
- A Ratio harness no longer sends the whole window as `max_tokens` to a hosted endpoint.
- Consul: a review on a model whose context window Imperium does not know (such as a separate `consul_model` endpoint) no longer comes back incomplete; its methods now run one at a time there.
- A very large message is again stored as an artefact instead of being refused as too big for the context window.
- With tool loading on, a tool found with `tool_search` is in the tool list from the next model call, not only from the next turn.
- A `done_with` note now shows its brackets as parentheses in the stubs it leaves, as intended, instead of as angle quote characters.
- The Schedules panel now sits after Preview and Browser, so Preview's address is in view again, and the Browser panel no longer lays out its closed cookie menu's buttons.
- A fork of an imported session can start again when the conversation has plain replies.
- The local API says when an Imperium Cloud model waits for your permission in the Cloud settings.
- Fixed: workflow pack packages with a hyphen in their name, and the `tools.browser_open` and `tools.browser_read` calls of harness programs, work again.
- Scheduled work stays under its limits: a restart cuts off a scheduled turn, a task's message to an agent is followed to its end and taken back on pause, delete, change or disable, a run's cost counts the calls of harness programs, and a task that asks for a worktree is skipped while worktrees are off.
- The review of a scheduled task shows its workflow arguments, hosted-model choice and target agent; only you can let a scheduled workflow use hosted models; scheduled work can be added from an agent's page.
- Workflow runs: `basic` and `standard` agents start, a resumed run collects its agents and survives a half-written journal line, a finished run takes no further message, and `workflow stop` exits successfully.
- Server: the llama.cpp and vLLM compose overrides start the daemon. Their endpoints are now named `llama_server` and `vllm_server`, since `llamacpp` and `vllm` are reserved for models the daemon runs itself.
- A configuration with `media.image.backend = "sidecar"` starts again: the image table is ignored with a warning.
- `imperium config explain` answers when the settings are invalid.
- A Ratio session asks for its compaction summary in one request when the conversation fits the model's window, instead of splitting it into parts.
- Cancelling a taken-over subagent now ends its running model call, and the takeover is handed back as cancelled.
- Scheduled turns, recalled local-only memory, attached files, downloads, batched browser actions and imported rules now follow the same limits as their direct forms.
- Attached PDFs are read in a capped helper process, and several reads of outside input are bounded.
- A project language server, a team file address and a memory you confirmed are approved for what they really are.
- Answer fields of an agent's questions keep their label in the session while Waiting on you shows the
  same questions.
- Daily and per-agent limits now cover work nobody started: scheduled messages to persistent agents, sessions an agent starts in such a turn (also after a restart), harness evaluations and embedding calls, and memory consolidation.
- A scheduled run keeps its budget for every model call, stays "started" until its agent's turn ends, can be stopped, and is not continued after a daemon restart.
- A scheduled workflow no longer waits on itself for a local model, and agents left behind by a completed run are stopped.
- Stopping, pausing or cancelling now reaches subagents and tasks on pool workers, and work that ran on a pool worker is not retried on a hosted model unless a routing rule names it.
- An expired permission request or question of a persistent agent is now reported.
- The desktop and phone apps declare the current protocol version, so agent notices (waiting for
  you, blocked, over budget and others) reach them again.
- In the desktop app, remote status, revoking a browser site, marking agent notices read and
  pinning a bundle signer work again, and the saved browser sites are listed.
- An imported or accepted budget or permission rule applies at once, without a restart.
- Saving budgets no longer writes the team's budgets into your own settings.
- A `harness.*` setting from a higher layer, such as the environment, is no longer overridden by a
  `profile.*` setting in a file.
- `imperium phone pair --scopes` is refused by an older daemon instead of granting its default set.
- An agent's browser typing stays out of password and payment fields.
- Older clients and daemons: session history and redaction previews load across versions.
- The desktop app asks before closing a window or restarting would drop unsaved editor text, an unsaved note or a scheduled task you are writing.
- Emptying a schedule's folders or choosing the default mode now takes effect, and the schedule review shows everything you approve.
- Away from home, saved browser sites, signer names and agent notices work from the app again.
- Saving your permission rules keeps the team's rules in force.
- "Never allow" and "Always allow" for a site work from the approvals list, the phone only offers answers the computer accepts, and hand-over is not offered where it is unavailable.
- Settings opens the pane whose rules could not be saved and marks it as unsaved.
- Language servers: moving files or lines now pauses a server as writing them does, also while it is
  stopped; the TypeScript compiler and configured plugins are watched; approvals of programs compare
  the whole file; open tabs keep working after an idle stop, an eviction or an agent's command; a
  confined server can write its cache; hostile patterns and frames no longer stall the daemon.
- Workflow runs started from an agent's session keep the agent's profile and limits, completed runs
  take no more work, and a resumed run is never looser than its session.
- Harness approvals list every folder the agent reaches, and `dont_ask` no longer approves as full.
- A promotion or standing range applies only what passed, and never drops a promoted change unsaid.
- Commands are watched in every folder they can write to.
- `imperium update` starts the daemon detached, and a failed update or rollback keeps the earlier
  version.
- Pool: forgetting one task removes only that task, a cache in use is not evicted, command output is
  bounded and relayed workers never count as local.
- Desktop control shows the text it would write before you confirm it.
- A model of your own called `princeps` loads again; only the house package folder is checked against the approved package.
- Read aloud offers only the Kokoro voices that work, and another saved voice speaks with the default one. Hosted read aloud now asks for your consent.
- A failed update or rollback keeps the earlier version to go back to.
- Only you can consent to the speech setup download, not a paired phone. A stopped setup no longer lets a second one run beside it.
- Speech runtime and model downloads no longer time out in the app, run once at a time, and check the free disk space first.
- A damaged or hostile PDF can no longer hang the daemon or fill its memory while its text is read.
- Local speech is refused with a clear message when the loaded models leave no video memory, and dictation warns about an English-only model before you record.
- A media job waiting on your answer no longer silently holds up other sessions.
- Tightened who may widen rights: workflow runs in wider environments, sessions that run without
  asking, agent names and roles, environment runtimes and saved deny rules are now the user's own.
- Team rules stay on running sessions after a rule list is saved.
- A hook's "ask" is answered by the user; hook approvals no longer cover commands that run code
  outside the covered files.
- Plan review holds `dont_ask` sessions, resumed runs and started sessions are never wider than
  their source, and handed-back agent records cannot change rights.
- Approval records, agent start counts and pool-placed local work are protected as intended.
- The desktop app can read and change remote access, paired phones, signer names and browser
  sites again. Blocked calls shown only in part can no longer be approved.
- A restart no longer loses work that was waiting: queued and just-sent messages, scheduled runs that
  had not begun, workflow runs waiting for their turn and reports still owed are taken up again.
- Moving a session or the working folders, branching after journal rotation and keeping what a fork
  of an imported session saves to memory work again.
- Erasing a session also removes its workflow run record and its key and lock files. A team's budget
  limits are no longer saved as your own, and an exported bundle is never larger than one that can be
  imported.
- Damaged or unwritable state no longer replaces good data (conversation, schedule history, trust key,
  remote files), and exports search for every secret Imperium itself keeps.
- Handing a session to another computer and back works while the daemon keeps running and recovers from interrupted steps; copies left there can be expired and erased.
- Pairing phones and pooling computers share one key in either order, pausing a pool worker stops its calls, a stopped task no longer stays on the worker, and pool snapshots are searched for the secrets this computer knows.
- A paired phone keeps its way through the relay, drops it on signing out, and offers Resume when it may.
- A bundle too large to be opened again is refused when it is written.
- Secrets and private text are handled more strictly: Imperium's own keys are searched for with an OS keychain too, a labelled conversation is left out of bundles, hosted speech, memory consolidation and pool dispatch are sent no stored secret, deleting a session removes its workflow journal, durable tapes keep labelled values as digests only, and `imperium update --rollback` keeps the earlier version when it fails.
- A scheduled message to an idle agent is seen as delivered, so its schedule runs again instead of staying busy.
- A stopped or interrupted workflow run can be resumed with the subagents it was working with, and time spent queued no longer counts against it.
- Memory consolidation holds each Imperium Cloud call once, and harness evaluations are priced and held to the daily limits.
- Model calls are booked even when the usage file is slow to write.
- After a restart, turns you added to a finished scheduled run's session are kept and continue.
- A stop or cancel reaches a task for a pool worker while its project is still being sent, and a message you send no longer discards the worker's work.
- On the desktop, notices are marked read, a workflow run can be stopped and resumed, and an agent's activity and schedules load; team budget alerts already sent are not sent again after a settings reload.
- Desktop fixes: opening the Agents section clears the unread notices again; a quick fix or fix on save never replaces text typed since it was asked for; Cmd+Q on macOS asks about unsaved files; docking a detached panel keeps it in the layout until its window has closed; leaving an agent's page or opening a chat from the environment window asks before a half-written note or task is dropped; and a paired phone no longer offers buttons for the media download question, which only the computer can answer.
- Language servers stopped for being idle or over the server limit stay stopped until one of their files is used, and large pnpm projects are no longer re-read on every request.
- A plugin from a team's shared list without hooks or servers now waits for your approval like the rest of the list.
- A newly paired computer in the pool reports without a restart, and worker mode comes back when its old port is taken.
- Choosing another verifier variant, or granting a knob range again, works as before.
- A remote session no longer stops language servers of local projects under a folder of the same path.
- On a server, a call that needs the local speech sidecar now says at once why it cannot be set up there, and a paired phone can decline its setup request.
- A rollback that cannot put the earlier version back now keeps it where no later update removes it.
- Attaching many files at once no longer fails some of them.
- In the `accept_edits`, `auto` and `full` permission modes, the desktop sends a new session's first message and resumes a workflow run again. Stopping a run needs no confirmation of who asks.
- A workflow run keeps the limits of what started it: the session's model and scheduled-run allow rules, and only you start one without a session in a mode that runs calls unasked.
- A turn under a temporary permission limit (a scheduled message, a pull-request wake) is not continued or repeated without it.
- Fewer forms of hook command can be approved to skip the question; `imperium hooks approve` says why.
- A session whose message is still being prepared is no longer moved or restarted under it. Such a message now counts as queued: it survives a restart and can be removed.
- A remote move of text between two names of one file is refused instead of losing the moved lines.
- A damaged repository trust key is replaced, and a damaged team file no longer switches the team's rules off silently.
- Bringing a handed-over session back a second time keeps the compacted conversation.
- Connections through the relay follow its flow control, so pairing, long histories and long prompts get through.
- Erasing or closing a handed-over session removes its conversation and project files, and a failed erase is reported and can be repeated.
- A returned session shows the turns done on the other computer, a copy on a computer that is gone can be forgotten, and continuing restored sessions as branches makes each branch once.
- A secret store that cannot be read at start no longer freezes handed-over sessions; a store inside the data folder now needs `handover.marker_file` for a hand-over.
- The token of a server saved in the desktop app is masked like other stored secrets.
- A scheduled task for a stopped or paused agent stays in its queue and runs when the agent is resumed. Pause all also takes back messages of configured schedules, and of project agents.
- Run now releases a held stored task instead of doing nothing or starting a second run.
- A stopped workflow run takes up its interrupted agents again when resumed, without counting them as new agents.
- Changing a workflow argument to `false` or an empty value ends the schedule's approval.
- Editing a scheduled workflow task keeps its workflow, and the form of an agent task shows what applies to it.
- Messages waiting for a persistent agent survive a change of its permission mode, effort or runtime.
- `imperium workflow run` shows requests asked before it listened, and drops those answered or expired elsewhere.
- After a configured run whose turn failed, its session takes new messages. Turns you start in a finished scheduled session survive a daemon restart.
- A configured workflow schedule's time limit counts from when its run starts, not while it waits in the queue.
- Stopped and interrupted workflow runs and Ratio turns can be resumed again. With `ratio.secrets` on they cannot, and Imperium says so.
- Deleting a running workflow's session starts the next queued run; a team push message may name a slash command; a declassified conversation can be read aloud by a hosted voice.
- Revoking a pool pairing removes the other computer's uploads and your earlier approvals for it, failed pool checkouts leave nothing behind, and updating a lookup pack deletes the old version.
- Memory consolidation no longer keeps a second hold against the Imperium Cloud caps.
- Text written from issues or pull requests stays out of later review facts, and a conversation that read such a suggestion starts no work on its own, also after a restart.
- A language server is checked again before it loads a project, a replaced server no longer disturbs its successor, and with build code allowed a procedural macro's and a build script's sources count like build files.
- Long PDFs keep the text read before the time limit and say where it stops; attached source files keep their own `<description>` tags.
- A team repository in a folder with a space can be joined again, and a reload no longer drops the team's rules for a moment.
- A one-time browser site answer ends with its download, plugin hook timeouts are capped, and a paired computer can queue no more tasks than it can hold.
- A stopped workflow run that was interrupted in a model call can be resumed again, where it ended as failed.
- A permission request or question of an initiative review is shown as its agent's again: it expires after the set time and leaves a notice.
- On Windows a batch of calculations no longer starts more workers than the calculator's confinement allows, which made the whole call report a missing protection.
- The exact calculator's package moves from version 0.3.0 to 0.5.1. A calculation started from a virtual environment no longer fails with "the worker exited with status 101": each worker starts as one process from the base interpreter, and at most two run at once under the broker.
- The calculator's macOS notes now say which layer denies what: Seatbelt denies network use, and the descriptor limit denies socket creation. The protection itself is unchanged.
- Editing a persistent agent while it works no longer risks two sessions writing its history: a new name or role applies from its next turn without stopping it, and a runtime change waits for the old turn to end before the agent starts again.
- What persistent and project agents ask now reaches the approvals list from any of their turns,
  names the agent, and expires after `initiative.request_expiry_min` minutes when nobody is waiting
  for the turn, so an unattended agent no longer waits forever.
- A review by a persistent agent that runs too long is now cancelled instead of stopping the agent, time asleep or waiting for you or a model no longer counts toward the limit, and repeated timeouts give one notice and longer gaps.
- A schedule's message to a stopped or missing agent is now shown as held or not delivered, repeats
  that wait are merged into one, and an agent's queue takes at most 50 waiting messages.
- A Ratio turn no longer dies of a full context window while something can give way. A summary that fails is followed by the same steps the native loop takes, applied to the request only, and the window is read from the runtime at every model call. A prompt the server refuses as too large is sent once more, smaller, and never again as it was. A turn that cannot fit says so (`context_blocked`).
- Compaction summaries no longer fail because the conversation is larger than the summarising model: it is summarised in parts, and an empty reply is asked again once.
- Text inside messages and tool results is treated as data when it is summarised, a summary never carries approvals, keeps your restrictions, and is marked as written by a model.
- The notice that compacting would not help is shown again if the condition returns.
- A hosted or custom model's "context too long" refusal is recovered: the conversation is shrunk and the call sent once more, and the window it reports is remembered for the session.
- A model with no known window is offered a summary instead of growing until it is refused; nothing is dropped or blocked on that guess.
- A message the model's context window cannot take is no longer added to the conversation or retried over and over: the turn fails once, the message stays queued, and the queue waits until you change the model or the pins, compact, or resume the session. A turn that ran out of room part way goes on from its finished rounds.
- Reading a saved tool result that was cut to fit no longer saves another copy each time it is cut again.
- A session an agent started now reports only its final answer, cut at 8000 characters.
- A persistent agent keeps its own model, permission mode and effort across restarts, including
  what you choose in its chat.
- A persistent agent that cannot start is tried again (after 30 s, doubling to 10 min), says "not running" with the reason on its row and in `imperium env agent list`, sends one notice per failed start, and has "Open chat" on its row.
- Reviews and waits no longer hang or lose approval requests when events are dropped, and a review
  does not start while you are talking to the agent.
- A daemon restart no longer loses the report of a session an agent started, resets the daily count of started sessions, or sends a report to the wrong agent. Agent work that restarts interrupted too often now waits for you: `imperium env agent continue` or `discard`.
- A session that finishes before the agent that started it is back after a restart no longer keeps its report until the next restart: the agent gets it as soon as it starts.
- A daemon restart in the middle of a turn no longer loses the turn: its conversation is kept on disk at every round, and after the restart the turn goes on from there. Nothing it had finished is run again; a call that had started with no saved result is told to the model as "outcome unknown, check before repeating" and is never run again automatically. A turn is taken up twice at most, and a turn that had run a program an agent wrote (`run_harness`) is not taken up by itself.
- The saved conversation is no longer written in place: it is written beside the file, flushed and renamed over it, with the content before kept as a copy. A session whose conversation file was cut short no longer starts on an empty conversation: it stays listed with the reason, and you choose to open the previous copy or to start again empty. Neither deletes a file.
- A Ratio harness reply that the program composed itself now appears in the session, and typed subagent reports decode under Ratio 0.12. The bundled Doctrine research pack passes `ratio check` again.
- A turn run by a Ratio harness reports its model calls as its steps, as the native loop does, instead of always 1.
- A stored schedule that messages an agent shows again where its last message went, an agent that cannot start because its store is from a newer version still leaves its notice, and a workflow run is no longer titled by a model call outside its caps.

#### Removed

- Removed the `browser_open` and `browser_read` tools. Use `browser_navigate` (or `browser_tab_new`)
  and `browser_get_text`; calling an old name says so. Saved rules naming them still load.

#### Security

- Global and local `pip install` and `pip uninstall` (also `python -m pip`) now ask in auto mode; version 2 still judges `pip install -r <file in the folder>`.
- A consequential browser step no longer asks in an unattended session: it is refused.
- On a server, an agent's notes can no longer be written, cleared or decided on over the protocol.
- A headless run lists the calls `dont_ask` refused under `permission_requests` again.
- `done_with` now also covers recently read files.
- Settings saves the push-to-talk transcription setting again.
- Secret detection recognises more known keys and tokens, and a pool snapshot leaves out more files that could carry one.
- Language servers no longer run a project's build code unless you turn it on, and are paused when an agent or command changes the files that decide what they run.
- Language servers that can run project code are suspended while an agent's command runs (stopped where they cannot be).
- While a background command runs, the project's build files are checked each second, so a change pauses its language servers.
- A `lookup` confinement profile runs the reference server with read access to its packs only, no network and no child processes.
- In `auto` mode, what a harness written by the agent writes or runs with the agent's authority is
  now put to you, as for any other program the agent wrote.
- Exported and bundled sessions reveal less about redacted text: each export holds its own stand-ins for task lineages and harness and profile hashes.
- Scheduled tasks made or changed by an agent now wait for your approval before they can start, and so do new or changed `[[schedules]]` entries (those you already have keep running). Approve them in the approvals queue or with `imperium schedule approve`.

#### Docs

- Docs: the relay is described as hosted, optional and account-bound, not yet available, with no self-hosted relay; CI keeps its default host in one place.

### 0.2.550 (unreleased)

#### What you will notice

- **Effort in code sessions.** The effort setting now also applies to cloud models and to servers you configure, as it already did in chat. **A higher level can cost more** on those models, and medium, the default, can cost more than before on some of them. Some Claude models ignore the setting: on Anthropic's own endpoint, Claude 4.7 and later, and Mythos Preview, decide how much to think themselves, so the levels make no difference there, and the selector says *sent as the model's default*.
- **Stop and search.** Stop ends a running file search at once, and a stopped turn shows as stopped instead of failed.
- **Ratio and review gates.** Ratio sessions no longer fill the Windows credential store, and a review gate keeps every unresolved finding, so a blocker cannot stay hidden.

#### Changed

- The effort selector says *sent as the model's default* for Claude 4.7 and later, and Mythos Preview, on Anthropic's own endpoint, which ignores the effort there: the model decides how much to think itself. The request is unchanged (#893).
- The effort of a code session now applies to hosted models and configured servers too, as a chat session's already did; until now only Imperium's own local models got it, and the others thought as their provider has it by default. **Higher levels cost more on hosted models**, and the default, medium, can also cost more than before on a model that did not think unless asked, such as Claude 4.5 to 4.8. On Anthropic's own endpoint Claude 4.7 and later decide themselves how much to think, so there the levels make no difference between them. An effort a Ratio program asks for still wins. Set it per session beside the model, or for new sessions with `models.effort`.
- A server that refuses a request because of its reasoning effort is sent it once more without it, instead of failing the turn.
- A reply of a Claude model on Anthropic's own endpoint is no longer cut at 9,000 to 32,000 tokens, thinking included, when an effort is sent, in chat and code sessions: it may be as long as the model allows, or the thinking budget plus 32,000 tokens for a model Imperium does not know. A reply limit a program sets still holds.

#### Fixed

- Stop now ends a running file search (`glob` and `grep`) at once, and a turn you stop is shown as stopped instead of failed; a turn a time limit or Imperium itself stops says so (#877).
- Agents are told to read the bundled workflow pack's text by reference, and are given only its Node tools meant for agents, each as a whole command, instead of the folder of all its scripts. A file tool given a path in the pack's folder is still refused, without asking, and the refusal names the reference to load or says that the file is not served (#878).
- Workflow pack text no longer links to `workflows/*.js` scripts that only another host can run (those with an `export const meta` header). The link names the pack's Ratio orchestration of the same name, or says that the script cannot run here (#879).
- Ratio sessions no longer fill the system's credential store, which made saving their state fail with "Windows error code 8". They made at least one entry for each session; now two entries serve all sessions, and the rest is in sealed files in the data folder. Entries of older versions are moved there, and those of deleted sessions are removed, at the first start (#880).
- When the credential store is full, a session says so once, in clear words, instead of after every restart.
- A remark, question or refusal from the model that names sessions is no longer used as a session title; the title is then the start of your first message (#881).
- Consul keeps every unresolved finding through all review rounds. It no longer merges different failing inputs that share a location and wording, or cuts a new blocking finding when twelve already stand, so a review gate cannot stop or converge with a blocker hidden. Only what is shown is limited, and it says how many findings were left out (#891).

### 0.2.549 (unreleased)

#### What you will notice

- **Local models.** A large mixture-of-experts model, or one that only lacked room for its context,
  should keep its layers on the GPU and load once. Other models too big for the card still run
  partly on the CPU. A server that runs out of GPU memory as it starts is retried
  with a smaller plan.
- **After a graphics failure.** If the graphics device is lost, or the model server keeps crashing
  on the GPU, Imperium stops reloading local models by itself. Press Test in Local models, or run
  `imperium models test`, to try again.
- **Models such as Qwen4.** Medium effort (the default), compaction and auto mode work again where
  the model's chat template refused the request. The effort selector shows when another level is
  sent.
- **Servers.** The desktop app can now connect to an Imperium server, under Settings → Servers,
  through pinned TLS or, on macOS and Linux, an SSH socket. For TLS you first store the token with
  `imperium secret set`. In that window you can work with environments, agents, permissions,
  budgets and model settings; what the server refuses is left out, mostly with the reason.
- **Your typing is safer.** A message that could not be sent is kept for you to retry, even if you
  have typed something newer.
- **Smaller desktop fixes.** Crowded side panels stay usable, and the Comment button on reply text
  stays on screen and also appears for text that was already selected.
- **macOS.** A helper in the app bundle adds the `imperium` command to new Terminal sessions, or
  removes it; the README gives the command to run.

#### Changes for existing users

- **New licence.** Imperium's own code is now under the AGPL + No AI License (AGPL-3.0 only, plus
  the No AI terms); the SearXNG launcher stays under MIT. Earlier versions keep the licence they
  were released under.
- **Resource caps on local connectors.** Process limits you set for a local MCP connector are now
  applied. If Imperium cannot set up resource caps and `limits.mode` is `enforce` (the default), it
  does not start local MCP servers or the browser; `imperium limits status` says why.
- **A memory cap on the browser on Windows.** The agent's browser now runs under default resource
  caps there: 4 GiB of memory and 512 processes. A heavy page can reach them and end the browser; you
  can raise the memory cap with `limits.browser.memory_mb`.
- A failed Ratio compaction summary now counts against the model-call budget.
- `imperium runtime ncm use` now needs the full path to the server program.

#### Known limits

- In a window connected to a server you cannot attach files from this computer (paste an image, or
  put the file in the project on the server and mention it with `@`). You also cannot change
  connectors, switch a session between chat and code, or use the terminal. Some other settings and
  actions are read-only or missing there.
- Large local models keep long memory (context) by default. A balanced mode comes later; today you
  can set `moe_context_policy = "speed"` for a mixture-of-experts model in the configuration file.
- macOS builds are not currently published on the experimental channel.

#### Added

- Connect the desktop app to an Imperium server through pinned TLS or, on macOS and Linux, an SSH socket in Settings → Servers. Each credential is stored in the native secret store for one address and key pin and deleted with its server. Controls the server refuses are hidden or read-only (63/10).
- Add scripted review tests for distinct objections, copied agreement, and blockers hidden by display limits.

#### Changed

- Updated the Rust dependencies (Tauri 2.13 with its plugins, sysinfo 0.40, windows-sys 0.101, nix 0.32, tokio 1.55 and others) and the matching Tauri npm packages. The autostart plugin stays at 2.5.1, so the login entry stays per user.
- The project's own code is now licensed under the AGPL + No AI License (AGPL-3.0 only, plus the No AI terms). Earlier published copies keep the licence they were released under.
- Consolidate repeated test setup for the engine and core integration suites (SIZE-2).

#### Fixed

- Apply user-configured limits to local MCP connectors, report cap stops in the local status listing, and retire browser processes and profiles off the async worker (68/4b).
- Keep a capped process running on macOS when one of its children has exited but is not reaped yet, and check a browser profile again on the next start when its previous browser could not be confirmed stopped.
- Refuse local MCP servers and the browser under `limits.mode = "enforce"` when the daemon cannot set up resource caps, and say so in `imperium limits status`.
- Ignore process limits on an MCP server reached by URL with a warning instead of rejecting the whole settings file.
- On Windows, release a browser profile only when every process of the previous browser is gone, not when its job reports none.
- On a machine with very little or unreadable memory, the automatic session and total memory caps are at least 2 GiB instead of 0, which stopped every command as it started.
- A large mixture-of-experts model, or one that only lacked room for its context, on a card it does
  not fit whole now keeps its layers on the GPU and loads once. Other models too big for the card
  still run partly on the CPU. For the first two: per-layer embedding tables that always stay in RAM
  no longer count as GPU memory, the shared context pool no longer takes layers from the GPU, memory
  read while a model is being swapped out is ignored, and a waiting reply no longer restarts the
  model for a few more layers (#876).
- A local model whose server runs out of GPU memory as it starts is now started with a smaller
  plan, which is remembered, instead of the same one again (#876).
- By default a mixture-of-experts model still gets the longest context that fits with every layer
  on the GPU, with its experts in RAM where needed. Set `moe_context_policy = "speed"` for a model
  to put more of its experts on the GPU beside a shorter context (#876).
- In a window connected to a server, create and change environments and agents, start suggested work, undo an agent's config change, and save permissions, budgets and model settings on that server. Actions the server refuses are left out with the reason, such as connector changes, the chat or code mode, attaching files and the terminal. A draft written for one daemon is never saved on another (#886).
- A search typed in Settings right after choosing a section is no longer cleared (#886).
- The option list of a labelled select is named after its label for screen readers, not after its
  current value (#886).
- Keep failed composer drafts and attachments available for manual retry when newer text is already in the message box (#638).
- On macOS, the app bundle now includes a helper that adds the `imperium` command to new login shells, or removes it, after you install the DMG. You run it in Terminal and confirm the paths; the steps are in the README (#641).
- Open desktop side panels keep enough height to show useful content. Crowded side rails scroll, and Preview's address field and Show button stay on one row (#752).
- The Fedora RPM smoke test retries repository and dependency download failures and skips optional dependency downloads.
- Return a session-not-found error when `harnesses.check` receives a closed or unknown session ID.
- Windows Rust CI now fails when its CAS confinement tests cannot use the AppContainer (#833).
- Pause automatic local model reloads after graphics device loss or repeated GPU server crashes. Use Test in Local models or the CLI to retry (#839). The pause survives a daemon restart when the data folder is safe from other accounts; otherwise it lasts until the restart and says so.
- Chunk workers and reducers retain the hosted model the user chose for them through a
  routing rule, so they can receive follow-ups and resume after the session switches to a
  local model.
- Count failed Ratio compaction summaries against the frame's model-call budget and include their usage when available (#843).
- Fix Clippy errors in page angle conversion, benchmark rates, and telemetry calculations.
- Keep the Comment button and input within the visible window when selecting assistant reply text near an edge or in a stacked panel.
- Verify that the Projects window docks after a real click even when closing the window interrupts
  Playwright's click acknowledgement.
- The Comment button now also shows for text that was already selected when the conversation
  appeared; before, such a selection was missed until it changed (#853).
- Compaction and auto mode work again on local models whose chat template refuses contradictory
  thinking settings, such as Qwen4: a call that switches thinking off no longer sends a reasoning
  effort with it, which the server answered with HTTP 500 (#875).
- An evaluation with `--thinking off` against a server on this machine follows the same rule, also
  for an effort given in `--chat-template-kwargs`, and its result says in `effort_sent` which effort
  the model was sent.
- A turn at medium effort, the default, works on local models whose chat template lists the levels
  it accepts and leaves that one out, such as Qwen4, which refused it with HTTP 500: it is sent as
  the nearest level the template names, and the effort selector shows which, such as
  *Medium effort (sent as high)* (#885).
- `imperium runtime ncm use` now requires the full path to the server executable. Relative paths are refused before the approval prompt.
- The shared RPC test fixture uses a separate in-memory secret store for each connection,
  so session startup and cleanup in those tests no longer depend on the host keychain.

### 0.2.548 and earlier

Changes shipped in builds up to 0.2.548 that had not been collected here before.

#### Added

- A new session that starts in chat while `harness.select` names a Ratio profile now says so once,
  with the mode control under the conversation (`/mode code` in `imperium chat`) as the way to start
  that profile. Sessions where you named the mode or the
  harness, and resumed sessions, say nothing new. (#797)
- Add an operator-confirmed, single-use permission-envelope reference for MCP session starts.
- When no default model is set and one has been found, the Local models page offers once to make it the default (#639).
- Ratio hosts can answer the `commitments` built-ins from a session's store: append-only findings, decisions and questions, with one owner per decision key, compare-and-set status changes, entries marked `stale` when what they rest on changes, and brief slices of a job's keys. Imperium's own harnesses do not grant commitment keys yet.
- Every session has a mode: chat (the native loop) or code (a Ratio harness). Home starts in chat and
  other environments in code; `session.create` `mode`, `set_mode`, `--mode` and `/mode` choose one, and
  choosing is the user's own call. The agent profile named in `harness.select` keeps its tools and
  instructions in both modes.
- A local model that the installed llama.cpp is too old for now says so before anything loads: its row names the build it needs and `imperium runtime update`, it is not offered or loaded, and it cannot be made the default. A default that stops being supported stays your setting: it is skipped with a notice, never for another model, until llama.cpp can run it (a default an earlier build had already cleared cannot be restored; choose it again). `imperium runtime status` lists such models. A failed load now returns the last lines the server printed, its command line and exit code are in the log without API keys, and a model whose experts stay in RAM reads `gpu (experts in RAM)`.
- The redaction pass that sharing a session will use, with a dry-run report. It replaces every secret the daemon can reach (as written, URL-encoded or in base64), credentials in URLs and `Authorization` headers, this computer's folders, personal names and saved memories, and never adds or drops an event or message. Nothing uses it yet: `session.export` is still verbatim.
- The settings that may ever sync are now an allow-list: a setting nobody has listed never leaves the machine, personal ones stay out of a team's shared settings, and a change that widens what agents may do is marked for review. Nothing syncs yet (11/1).
- A Terminal panel in the desktop app: shells of the open session in tabs, replayed after a reload.
  It is closed by default (Ctrl+Backquote opens it, F6 leaves the terminal). Shell output cannot
  write the clipboard or have a window report typed back, and a link opens only after a
  confirmation.
- A file a reply names with its line (`src/lib.rs:12`) is a link that opens it in the Files panel at that line; one outside the session's folders does not open and says why. A changed file in the Review panel has *Open file*, at its first change, and a file the session changed has *Show diff* in the Files panel. The Files panel reads through the app's own connection, which Imperium Core requires in the installed app (55/8).
- CI starts the server package with the TLS override until it is healthy, and the compose check refuses an override that lowers the isolation tier (63/8).
- The desktop draws a `run_script` call as a card with the calls its program made nested under it, live and after resuming, and the CLI indents them. An approval in the Approvals panel that the daemon takes back now loses its buttons and shows why.
- The daemon can save a file for the desktop app's editor (`files.write`). A save is refused when
    the file changed, was replaced or was removed since it was opened, when the path leads outside the
    session's folders, and for files in git folders or the daemon's own folders; secret files and files
    that change what agents run need the user's confirmation.
  - `files.write_enabled` (on by default, your own `config.toml` only) turns saving from the desktop app
    off; files are then shown read-only.
  - A release daemon answers terminals and saves only to a release build of the desktop app, not to a
    development build beside it.
- A save from the desktop app's editor (`files.write`) replaces an existing file in one step on
  Windows, macOS and Linux, so a crash or a full disk leaves the old text or the new one. The new
  file keeps the old one's permissions and attributes and, on Windows, its named streams. Where that
  is not possible the file is written in place, and the save's note says so and why: another user's
  file, a compressed, sparse or encrypted one, one on FAT, exFAT or a network share, or one that
  another program goes on holding.
- *Present* (button or F5) shows a Markdown file as slides over the whole window, split at top-level breaks or, without any, at level 1 and 2 headings, with keyboard navigation and full screen.
- A low-memory watchdog stops the processes Imperium started, lowest value first, before the machine runs
  out of memory (`limits.watchdog`). The Resources panel shows what it did and each process tree against
  its memory cap.
- `web.search = "local"` (and `local` in `web.search_fallback`) searches through a SearXNG that the daemon runs on this computer. The first search starts it, it listens on loopback only, and it stops after 30 minutes without a search. Where it is not installed, `web_search` says so.
- A persistent agent can have its own model, chosen in its form from the same list as the composer
  (or with `model` in `environments.agent_create` and `agent_update`); its row shows the model it
  runs on. A change applies from the agent's next turn and keeps its conversation. An agent whose
  model cannot be used (removed, not downloaded, no key) is not started, with a reason naming the
  model, and is never run on the default instead.
- The build checks that the bundled Doctrine pack is exactly its pinned commit, and tests run its plan, usage-report and changelog tools offline (APP-TOOLS/pack-check).
- Agents and their subagents are told where the bundled pack's Node tools are, or that they are unavailable because Node 24 or newer is not installed (APP-TOOLS/run).
- A model whose name, metadata, repository or tags say its refusals were removed (abliterated,
  uncensored and the like) is marked "refusals removed" in the model browser, the Local models page
  and `list_local_models`, and never decides auto-mode permissions: the next eligible model does, or
  you are asked. To let one decide anyway, name it in "Auto-mode classifier without refusals"
  (Settings, Permissions) and say yes to the warning in the session. A downloaded model keeps what
  its Hugging Face tags said; when they cannot be read, it is treated as marked.
- Agents can look at a web page: `browser_screenshot` shows the model the tab as an image and
  `browser_zoom` enlarges a part of it. Credential fields, card numbers and embedded frames are black
  in the image. A model that cannot see images gets a description from one that can.
- Tests that a Ratio profile whose tool set names `context_load` is offered it and can open the required-before-action gate with it, that a set leaving it out still refuses it, and that a subagent a profile runs is given its role's required workflow items in its first message (DCT-LANES/I5).
- After `edit_file` or `write_file`, the result has one more line when the change left a Rust,
  TypeScript, JavaScript, Python, JSON or TOML file with a bracket, string or comment that does
  not close. It names the line and what is missing.
- A Ratio profile can give its model tools of its own (`pub tool` declarations): they are offered beside Imperium's tools, and a call to one runs in the profile, with no more rights than the profile has at that point.
  - `harnesses.check` lists the tools a package declares, with the built-ins with effects and the Imperium tools each one can reach.
  - An approval card, in the transcript and in the Approvals panel, says what the tools of the session's own Ratio profile can do before you answer. A subagent can run a profile of its own, so its cards say that is not known.
- The throwaway sandbox has a Windows backend, an AppContainer at Low integrity: a command cannot
  read the user's files or the Credential Manager, open other processes or reach the network, and
  works in a copy of the folder that only that run can open. Nothing runs commands in it yet:
  `imperium sandbox exec` and headless runs do not use it until its tests have passed on Windows.
- The throwaway sandbox has a macOS backend, Seatbelt: a command reads only the system's program
  folders and its own copy, writes only the copy, its home and its temporary folder, and reaches
  neither the network, the keychain nor other processes. Nothing runs commands in it yet: headless
  runs and `imperium sandbox exec` do not use it until its tests have passed on macOS.
- A memory can be marked `share: local-only`, and `memory.cloud` (`allow`, `index-only` or `deny`) says which
    memories may be sent to hosted services that work on them. What a chat model is shown does not change.
  - Memories an agent saved carry `confidence: inferred`, unless you were shown the whole text and approved it. Saving, editing or forgetting one keeps the fields
    Imperium does not know, and the rest of the text, as they were.
- With `harness.peer_board` set (it is 0, off, by default), an agent on a local model can give one task to
  several agents at once with `run_board`. Each runs on its own slot, they post to one shared board and read
  each other's posts, and nobody manages them. A run larger than the slots the runtime grants is refused.
  Every post and read is in the session history, and each run reports its silent-agent rate.
- `imperium phone pair --qr` shows a QR code for the phone app with the address, the key to pin and
  the one-time code. `--url` or the new `phone.public_url` setting gives the address, and
  `--trust system` marks a `*.ts.net` address as using a publicly trusted certificate.
- The phone app pairs with your computers from a pairing link or typed details, answers their
    requests, follows sessions read-only and shows schedule, auto-fix and pull request activity, with
    a switcher between computers. The connection and its key stay in the app's native part: the device
    token is kept in the Android Keystore or the iOS Keychain and never reaches the page. A computer
    whose certificate changed must be paired again, and a revoked phone deletes its token (PH/5).
  - `imperium phone revoke` also ends the phone's open connections; until now a connected phone kept its
    access until its connection dropped (PH/5).
- Groundwork for the machine pool, not in release builds yet: with the `pool` build feature, `imperium pool pair` pairs two of your own computers on your local network with a one-time code, and `imperium pool peers` and `imperium pool revoke` list them and take a pairing back.
- Permission prompts offer Claude Code's answers: save a rule for each command that needed approval (at most five, and only for a short list of known programs and subcommands such as `git status`, `cargo test` or `npm run`; any other command keeps asking), allow file edits in the working folder for the session, allow and switch to auto mode, or deny with a comment the agent reads. A plain No to the main agent now stops its turn. Only file edits in the working folder and model cards keep a session allowance: commands, web fetches, MCP tools, media tools, pull requests, browser tools and memory saves no longer have one. A web fetch is not offered a rule for every site. Saved allow rules that name `source`, `eval`, `parallel`, `poetry run`, `bundle exec`, `conda run`, `nix run` and the like are no longer applied, as those for `sudo` or `npx` already were not, and a call that must ask every time offers this call or no (PP/4).
- Ratio profiles can use memory (`memory.search`, `read`, `remember`, `edit`, `forget`, `recall`, `propose`, `index`) and the session (`session.ask`, `request_approval`, `checkpoint`, `rewind_files`, `branch`, `start`, the plan and the session's facts). Permission rules on `ratio_approval`, `session_checkpoint`, `session_branch` and `session_rewind_files` apply to them; a rewind and `declassify` ask you every time.
  - A memory marked `private: true` (or `, private` after a `Memory.md` section's type) is left out of prompts, and is a secret for Ratio profiles while `ratio.secrets.enabled` is on: only `memory.read`, `memory.search` and `memory.recall` read it, and no memory tool of the profile, its scripts or its subagents does.
  - With `ratio.secrets.enabled`, a command that names a path of `ratio.secret_paths` asks every time and is refused in an unattended session.
- Ratio profiles can use the typed tool built-ins (`tools.read_file`, `tools.run_command`, `tools.web_search`, `tools.mcp_call`, `tools.plugins` and the others, except `tools.browser_screenshot`), `eval.run_tests`, and in `context.*` pins and stored artefacts with their chunks. Each one is decided as the tool it stands for. An extension a profile installs asks you every time, in every permission mode, is refused where nobody attends, and stays withheld until you approve it in the desktop app. An evaluation runs `eval.run_tests` only in its throwaway sandbox.
  - `read_only_tools` of an MCP server in your own configuration (`[mcp.servers.<name>]`) names its tools that only read: a Ratio profile can stop a call to one at once, and call it from a frame with fewer tools. It skips no question, and the same field in a project's file is ignored.
- The library for tuning a local model: a time-bounded, cancellable search over server settings within the planner's memory budget, and a store of tuned profiles tied to the model file, runtime build and hardware.
- `imperium models tune <model>` finds the fastest server settings for a llama.cpp model that fit
  in memory and loads the model with them from then on. It can be cancelled, keeps what you set
  yourself, and is also offered in the Local models dialog, which shows when a model was tuned and
  by how much. `models.local.tuned_profiles = false` turns the use of tuned settings off.
- The daemon can store scheduled tasks made by a client (`schedules.create`, `schedules.update`,
    `schedules.enable`, `schedules.delete`), beside the `[[schedules]]` in your configuration. A task
    works in an environment, is limited to folders inside it, and can never have the `full` permission
    mode; one that names no mode is stored with `auto`. Only you can make or change one. **Stored tasks
    are kept but not started yet**; `[[schedules]]` run as before.
  - `schedules.list` also shows stored tasks, and says where each schedule comes from (`origin`).
- CI reports lines of code per crate, split into source, inline tests, tests and docs, in the `docs` job summary of every pull request (SIZE-1).
- A failed tool call shows a "Failed" chip on its row, a folded group of calls says how many failed, and the session header counts the failed and denied calls of the agent and its subagents (TOOLFAIL/3).
- A tool provider built into Imperium can mark a result as authoritative, and the model is told so in one fixed line. Text that claims the mark, MCP servers and plugins cannot set it, and it never changes a permission, a hook or an approval. No shipped tool marks its results yet.
- With task scopes on (`harness.task_scope`), you can pin a finished piece of work or a single tool result so that it stays in the conversation, through a compaction too (`scope.pin` and `scope.unpin`). What a later plan step depends on now stays until that step is done.
  - The tool results that task scopes move out of a conversation are now closed to agents: no file tool reads or writes them in any permission mode, commands in the OS and container tiers cannot see them, and every stored file is signed. A file that was changed, copied from elsewhere, or signed with a lost key is read as untrusted text for local models only. Results stored before this version count as such files.
  - A hosted model can no longer read the summary of finished work whose results only a local model may read.
- A session can be moved to another project, or out of all of them, from its own menu ("Move to
    project…") or the project's ("Move the open session here…"). It takes the new project's folders,
    permissions and limits, and nothing you allowed it before comes along; when the new project allows
    more, the app lists what changes and asks first. A busy session is refused with the reason. New
    daemon method `session.move`, for the user only.
  - Rewinding files to a checkpoint is refused in a folder the session no longer works in.
- Kani proofs for the command screen's form readers: on every short input they do not panic, find
  nested carets and alias names exactly, and let a path through only inside the working folder. A
  separate CI job runs them on Linux, checks that none is vacuous and that each fails on a mutant of
  its function (VERIFY/3).
- A subagent can owe a structured report: started with a report schema, it delivers its result with
  `submit_report`, and the engine checks the value against the schema. An invalid report goes back to
  the subagent with what is wrong, a limited number of times; the task then fails with `SchemaMismatch`.
- `imperium pet` shows the pet in a terminal, in step with the desktop, as Kitty graphics, Sixel or coloured half blocks (`--graphics`, `--scale`), or as one line for each change when the output is not a terminal; `imperium pet list` lists the installed pets.
  - The pet now waits for approval requests from unattended work until they are answered or withdrawn, and works (waking first if it sleeps) while a scheduled task runs. `pet.state` carries the daemon's clock (`now_unix_ms`), so a client whose own clock is wrong still draws the right frame.
- `imperium run` takes `--subagent-harness` (and `--force-subagent-harness`) to choose the Ratio
    harness of a run's subagents, `--ratio-tape-mode lenient` (a request that differs from the tape is
    made live and its key listed) and `full` (a digest of every output too), and
    `--flag ratio.steps`, `ratio.heap_mb` and `ratio.call_depth`, which only lower a limit.
  - `ratio.trust` applies to runs: with `ask`, a package of your own that has trust sites runs only with
    `--flag ratio.trust=allow` or your configuration's `allow`.
  - A run's JSON has `subagent_harness` and, under `ratio`, `scores`, `expectations`, `trust_sites`,
    `authored` and `tape`. A value labelled secret is shown by its digest only.
  - `imperium harness replay <session> <turn>` and the `harnesses.replay` method run a recorded harness
    turn again from its tape with no live effect. The tapes of a session's 20 newest harness turns are
    kept with it.
- With `harness.task_scope` on (it is off by default), an agent can read finished work back with
  `recall_scope` and bound its own work with `begin_task` and `end_task`. A Ratio frame narrower than
  the session cannot recall, and a turn woken by review comments cannot begin or end a task.

#### Changed

- An administrator's SSH session on Windows stays refused for `imperium run --headless` with
  `--permission-mode full` or `accept_edits`, `--harness`, `--agent` and `--plugin-dir`, unless the
  daemon itself runs elevated: an ordinary daemon cannot rule out that an agent started the command
  (#687). Use the machine's own terminal, or log in as a standard user.
- `imperium` and the background service refuse what only you may do (such as `imperium runtime install`, `imperium search install`, approving an ncm build or changing a setting that is yours alone) only when something shows that an agent is behind the call: the daemon's mark, a daemon above it, an agent's job or unit, a start by the Task Scheduler or the WMI host, or, for rights the background service gives, SSH. When nothing shows it but not everything can be checked, the call goes on and is recorded as `unknown`, not as yours. The installed desktop app passes a start by a system service. A background service started by an agent gives no such rights. On Windows such a command of the command line is also refused over SSH while the background service runs. Commands of the command line are recorded, not every call, with who ran them (`user`, `agent` or `unknown`) in `commands-by-caller.jsonl` in the data folder. It is a guard, not a boundary.
- After an update, new Home sessions start in chat, also when `harness.select` names a Ratio
  profile. Running `/mode code` starts the chosen profile again. In other environments with no
  `harness.select`, sessions now run `std:default` instead of the native loop. (#797)
- Ratio harnesses now run on Ratio v0.10.0. A session that pinned a harness which has changed says so and runs the native loop until you select the harness again. Turns recorded by the previous version cannot be replayed, and say why. Evaluation reports from before the update do not compare with new ones. Your own harnesses must move `eval.script_model`, `eval.script_tool`, `eval.script_agent` and `eval.agent_calls` into `test` blocks, pass `model.loop` options by name, and handle the new `looping` stop reason. `model.generate_watched` is not supported.
- Workflow pack files and agent definitions follow the innermost registered pack's lane rules. Subagents can return structured results through a per-session report inbox, where Imperium checks that each result matches its assigned task.
- `imperium run --headless` takes `--permission-mode full` and `accept_edits`, `--harness`, `--agent`
  and `--plugin-dir` in an SSH session from another machine too (Windows, and Linux with
  systemd-logind). An SSH session from the machine itself, one whose client is not known, and every
  process an agent started stay refused, and so does everything else that is only the user's over SSH.
  On Windows an administrator's SSH session is refused too, unless the daemon itself runs elevated.
- The project's own code is now licensed under the MIT + No AI License, in every manifest, the README, the Nursery mod and its notice. Earlier published copies keep the licence they were released under.
  - One exception: the SearXNG launcher (`runtimes/searxng/imperium_searxng.py`) stays under plain MIT, with its own `runtimes/searxng/LICENSE-MIT`, because it runs in process with AGPL-3.0 code.
- A model on this machine with a context of at most 65,536 tokens is required to load only a short core of Imperium Doctrine's rules (every safety rule, at most 5,000 tokens); the other rules are named with when to load them, and words in a task no longer make it load files. `harness.workflow_core` is `auto`, `on` or `off`; larger contexts and hosted models are unchanged. A context too small for that core, under about 8,900 tokens, starts no turn and says why (LOCAL-CTX/2).
- Emperor's check of its own changes costs a local model far less after the answer. Consul's reviewers
  answer without thinking first, in at most 1,500 tokens and 5 minutes each, a change that cites no link
  needs no source check, and a small change (up to 3 files and 150 lines, nothing sensitive) gets one
  reviewer in place of all. Hosted models are reviewed as before (LOCAL-THINK).
- A mod can switch the shown session only on your press inside it, once per press. The unsent
  message and attachments now stay with their session, and permission buttons ignore clicks for a
  moment after a mod's switch.
- One secret matcher replaces four. Memory now also refuses a JSON web token and a password in a URL, and no longer takes a 40 or 64 character hex hash for a token. The export warning names the secrets it is sure of and counts the strings that only look like one.
- Web search defaults to local search: SearXNG, run by Imperium on this computer. It searches once
    you installed it, from Settings, Web and browser or with `imperium search local install`. Both show
    every download, its source and the licence first, and nothing is downloaded before you approve
    it. A provider you chose, and `web.search = "none"`, stay as they are.
    If you set only `web.search_fallback`, local search now comes before those providers. Until you
    install it, it contacts nothing and your providers answer as before; set `web.search = "none"` to
    use them alone.
  - New settings `web.local.engines`, `web.local.safe_search`, `web.local.timeout_s` and
    `web.local.idle_stop_s`. Changes to them and to the search provider need no restart.
  - An engine that blocks local search is paused until its time is over, also across restarts;
    Settings and `imperium search local status` say which one, why and until when.
  - Web settings stay yours alone to change. A refused change (from an agent, a mod or a paired phone)
    now has the code of other settings that widen what agents may do, `-32005`, for all of them.
- Emperor reads a subagent's structured result: a blocked report goes back to the plan instead of review, claimed commits and paths (also against the commits the engine made of a writer's work) are checked before Consul is asked, and Consul reviews the report with the parsed result block.
- Push-to-talk (Settings, Chat) now takes any key combination you choose: press Change and hold it.
  A combination used by sending a message or by a shortcut is refused and the holder is named.
- A headless run works in a copy of the workspace that Imperium makes, on every system, unless it says `--sandbox none`, which now reads your folder but never writes to it. Where no sandbox backend exists yet (Windows, macOS), commands are still refused, and what the file tools change is reported but reaches your folder only with `--sandbox-apply`. A run on an environment copies the environment's first folder.
  - A headless run's permission mode is at most `default`. `--permission-mode full` and `accept_edits` are lowered to it with a warning, and `session.control` cannot raise a running one above it, so a call that would ask is denied.
- `edit_file` answers with the changed lines, numbered as `read_file` numbers them, instead of only
    `edited <path>`, so a model does not have to read the file again. Rewriting a file with
    `write_file` says how many lines changed. A file the agent may not read without asking shows
    no lines or count.
  - When a local model ends a turn or a task without running anything that could write a file, the
    agent or MCP client that asked for the work is told that nothing able to write a file ran.
- On the Local models page each model has "Make default" (was "Use"). It is unavailable, with the reason shown, for a model with a problem, and for a model without refusals that "Auto-mode classifier without refusals" names.
- The window's title bar and every column are now separate rounded sheets with an 8 px gutter between them and round the window's edge. The gutter comes out of the sheets, so the column minimum widths (220, 360 and 280) are unchanged.
  - In the Projects list the selected row carries an accent bar and a heavier title as well as its wash, and a row's ⋯ menu is visible at rest beside the time instead of appearing only on hover. Under a coarse pointer it is always fully shown.
  - The title bar names the background service "Imperium Core" with its version, as the rest of the app does.
  - A project's folders and a session row's details show in a tooltip that keyboard focus reaches too, as do the hints on the update buttons, and the layout editor says in words how to dock a panel that is in its own window; none is a native title any more.
  - The layout editor's bar and its Windows strip are sheets like the panes, with a solid fill.
  - After the command palette runs a command, or a dialog closes whose opener is gone, keyboard focus goes to the session pane and shows there; it is no longer left on the page.
  - In a narrow Projects list (under 256 px, as at an 860 px window) a session's row shows its title in the place of its time; the time is the last line of the row's tooltip. The side panels' empty-state hints use their panel's whole width, so they stay whole in the default window. The session pane's own ⋯ menu, which Tab reaches, now shows as a small bar in the pane's corner while it holds focus or is open.
  - A side panel too low for its empty state shows whole things or none: the title first, then the hint only if all its lines fit, then a bar or action only if it fits whole. Nothing is cut through its letters and no button is drawn in half. What was left out shows as soon as the panel has room, and a control left out shows when the keyboard reaches it. A panel with content still scrolls.
- The Models panel shows a Local models summary (on or off, how many models and how many are loaded)
    with one button that opens the Local models page, and it fits a 280 px side column. Its filter reads
    "Filter models", and a model's id and spec show in a tooltip on its name. Until the app has read
    the local models listing, the summary shows no "on" or "off".
  - A setup action that cannot run yet ("Add folder", "Download", "Connect") says why in words under its
    button. An Agents row gives its model, cost and task id in a second line where the panel has room, and
    in a tooltip on hover and keyboard focus.
  - In the Review panel a changed file's row folds with one button, and its Accept and Reject sit beside
    it, always shown. Review, Browser, Preview, Resources, Usage, Telemetry, Worktrees, the pull-request
    card and a knowledge agent's section say in words why an action cannot run, or what it is doing, and
    keep their details in tooltips that the keyboard and a tap can reach, not in hover-only titles. A
    Worktrees row lists under it, across the table's width, why Sync, Merge or Remove cannot run; in a
    side column the table is the worktree and its four actions, with who made it, its base line, state
    and size as one line under the name, so the actions stay in view.
  - A button that is working (Unload in Resources, Refresh in Worktrees) stays in place and keeps keyboard
    focus; while a model unloads its row's state reads "Unloading…". The reason lines of the Review panel
    and the pull-request card keep their height (the Review panel's holds two lines, for its longest
    reason), so rows and buttons do not move when an action or the session's turn starts and ends.
  - The address fields of Preview and Browser, the commit message and the pull-request address are drawn
    as the app's fields, and Preview's and Browser's text and buttons are the size of the other panels'.
- The Environments and Sessions panels are now one Projects panel: each environment is a collapsible
  project with its sessions under it, and sessions with no environment sit under "Unsorted". A saved
  layout keeps the list open in the place you had it. The "By environment" sort and the Sessions
  panel shortcut (Ctrl+Shift+S) are gone; the Projects panel keeps Ctrl+Shift+E. The Worktrees panel
  now always lists every worktree.
- The auto-mode command screen is now checked by property tests, by tests against the real Windows
  command shell and file system, and by a nightly fuzz run. A change to the screen also runs the
  Windows checks on its own pull request.
- With `isolation.tier` unset, the daemon now defaults to the `os` tier where the sandbox works
  (bubblewrap on Linux, `sandbox-exec` on macOS). On Windows, or when the probe fails, sessions run in
  `policy` and say why (session header, transcript, `imperium chat`, journal). Sessions on their own
  worktrees can commit inside the sandbox, and Settings shows the resolved tier.
- The repository was renamed from Imperium-AI to Imperium-App. The old GitHub URL redirects, and the updater follows the redirect.
- A pull request into a release train that changes Rust code or the generated protocol types also
  runs the tests of the `imperium-protocol` crate on Linux and fails when the checked-in types differ,
  so stale generated types are caught on the pull request that caused them.
- Every release train node PR, security changes included, runs the same fast checks, because the
    train's own PR into `experimental` or `main` runs and gates the full Rust, deny, limits and sandbox
    jobs on Linux and Windows before anything leaves the train. A node PR that touches a sensitive path
    without the `security` label says in its CI summary that it needs a security review and a merge by hand.
  - Temporary merge-train branches run full hosted CI on every push under `CI gate (staging)`.
  - Changing a pull request's base branch re-runs CI and the bundle check, so one that leaves a release
    train is gated for its new base instead of keeping the train's light result.
- The licence is now MIT + No AI License.
  - Settings no longer lose unsaved drafts, use one set of permission-mode names, ask before a reset and group long panes.
  - The navy backdrop is drawn once, so scrolling is smoother.

#### Fixed

- The test of a cancelled local-model call can no longer hang, and a model stream that does not end now fails its test by name after 30 seconds (#657).
- With a Ratio profile, a tool call whose arguments are not valid JSON no longer ends the turn. The
    arguments are repaired as in Imperium's own loop, now including unescaped Windows backslashes. If
    that fails, the model gets an error, and the loop guard stops one that keeps sending such calls.
  - Commands and paths with control characters are refused. On Windows this includes commands of
    several lines; join them with `&&`.
- The Windows `.msi` installer puts the `imperium` command on the system PATH, once, when it installs under Program Files, and uninstalling removes that entry only.
- With a Ratio profile, a tool call that a local model writes as text runs, as in Imperium's own
    loop, and a call to a tool that does not exist is answered with the closest names.
  - The loop guard stops a model that keeps calling tools that do not exist, whatever the names.
  - A call to a tool that does not exist gets the same answer in a Ratio frame with a permission mode,
    rules or folders of its own, where it was reported as a refusal by the frame.
- Scrolling up slowly in a transcript no longer jumps back to the end: small steps, as from a trackpad,
  now leave the latest message the way a large one does.
- A mod panel starts reliably on macOS and in Safari: the app now listens before the panel's frame can
  report that it is ready.
- A plugin switched off and on again in quick succession, around a change of scope in the Plugins
  window, could stay off: an action that finished first re-enabled the switches and an older list
  could replace a newer one.
- Archiving a session takes back its open approval cards in every client (Fixes #700).
- After a plain No on an approval, no other call of that turn starts, also where the session's mode
  would run it without asking: the parallel calls a Ratio profile still has queued are dropped, and
  a running `run_script` program ends at its next call. A No with a comment still lets the turn go
  on (#704).
- After the daemon restarts, a permission request or question never gets the id of an earlier one, so an answer on an old card cannot reach a new request. An answer to one from before the restart is refused with the reason, and the app closes the cards of a turn that failed (#709).
- Installing the managed SearXNG downloads its pinned uv straight from the release's fixed address and checks it against the pinned SHA-256, so it no longer fails with "403 Forbidden" where GitHub's limit for requests without an account is used up. Where GitHub is still asked (the SearXNG source and llama.cpp builds), a refusal is asked again after the time it names, up to a minute, and otherwise the error says when to try again (#713).
- In auto mode, a command with many wildcards in one word no longer stalls the command check: matching a file name now takes time in proportion to the pattern and name lengths, with the same matches as before (#717).
- Following new messages in a transcript reads three scrolls correctly: a short drag of the scroll bar
  upwards no longer snaps back to the end, a wheel turn that cannot move the transcript no longer stops
  following, and content that grows above the view no longer resumes it (#730).
- Stopping, archiving or deleting a session ends the work of its subagents at any depth, also when
  the turn that started them is over: their model calls are given up, their requests taken back,
  and the calls left of an answer do not run (after a stop, not before the resume).
  A session whose subagent still works is shown as working, and is not released as idle (#734).
- After a conversation is shortened, a required workflow rule counts as loaded only when Imperium loaded it: text in a skill or project file that looks like the rule no longer stands in for it, and a rule that was dropped before a restart in the middle of a turn still holds the next write after it (#746).
  - When a full context is shortened inside a Ratio turn and a required rule does not fit, writes and commands are held at once until the rule is loaded again. Before, they were held only from the next message on (#746).
  - A review wake, a schedule's message or a message from another agent is no longer listed as your own words when a conversation is shortened, also after a restart. The agent still sees it, marked as a message from the app (#816).
- A model answer with neither text nor a tool call no longer makes the session unusable: it is asked for once more, a second empty answer is reported in a notice, and stored sessions that hold one work again (#769).
- A single-call subagent whose model answers with nothing fails after that one call again; it is not asked a second time.
- A built-in file read at its turn, a read run ahead and the lines an edit's result shows now
  make their permission checks in one function, so a rule added there holds for all three.
  Ordinary reads are decided as before (#781).
- When the machine-wide llama.cpp install cannot read its release from GitHub, the message now also says that GitHub may have refused the request because its limit for the network address is used up, and when to try again (#790).
- Ask and deny rules decide every call of the agent's own tools (subagents, sessions, memory,
    skills, plugins, `run_script`, the tool loaders) when it runs, as they do for every other tool: a
    rule added during a turn holds for the next call, for the model, a Ratio profile and a script
    (#791).
  - A permission mode changed during a Ratio turn applies from the turn's next call. A mode that the
    profile itself sets for a part of its work still holds there: scripts and subagents, whose own
    calls it could not limit, are refused in that part, also when the session is in the same mode
    (#793).
- A question asked by a stricter part of a Ratio profile shows the command, or the path and the
  whole file change, in the desktop app, the command line and every other client that shows a
  session's questions. Before, it named the tool only. Characters that could hide or reorder the
  question are shown as escapes. An answer to it still covers that one call, and nothing is saved
  from it (#792).
- Approval numbers no longer start again at 1 when the background service restarts: they count on, so an answer reaches only the request it was given for. An answer to a number from before the restart is refused with the reason, in the app, on the phone and in `imperium approvals`. After this update the numbers start at 10001 (#794).
- Everything that waits for a session now ends when the session is archived or deleted: a scheduled
    run, an auto-fix wake whose subagent still works, a session a project agent started, and a question
    to a knowledge agent, which is cancelled. Deleting a session takes back its approval cards, as
    archiving does, and the calls of an unarchived session no longer count as auto-fix spending (#795).
  - Archiving or deleting a session ends its foreground command in a remote runtime too, there as well
    as here. A background command that starts just after a stop is ended at once, and a question
    cancelled while the session is stopped ends without a resume (#764).
- In a Ratio turn, the second request after an empty answer now counts against the turn's limits (the session budget, the program's limits on model calls, tokens and cost, and `agents.max_steps`), is not sent when one of them leaves no room for it, happens at most once per turn, and its tokens and cost are part of the usage the program sees (#796).
- Windows: a long path (`\\?\`) with a letter outside ASCII right after a very short name no longer
  crashes the path check. It is judged like any other device path and asks. (#807)
- With task scopes on, a required rule loaded inside a task that had ended could leave the conversation at a compaction while the write gate still counted it as loaded. Such a rule is now kept, and any reference that does leave the conversation is asked for again before the next write or command.
- *Show diff* in the Files panel now brings the file's first changed line into view in the Review
  panel, not only its row. The panel a link last led to (Files or Review) keeps a usable height in a
  full column, until a link leads to the other panel or you move a divider there; sizes you set and
  folded panels stay as they are. In a narrow window the panel opens as a sheet, and closing it
  returns focus to the link. (#836)
- Auto mode no longer counts the text of a review comment that woke a session as one of your
  requests when it judges later calls. Your own messages still count, also those you send while
  the session works on the comment.
- Fixed workflow links to resolve relative paths from their source instruction and rooted `${CLAUDE_PLUGIN_ROOT}/` links into published pack skills as skill references.
- Evaluation now accepts absolute workflow pack paths from the daemon's filesystem.
- A local model no session uses any more (its sessions deleted or archived) now unloads after a minute by default and gives up its Hardware-Lock hold, so it no longer blocks loading another model. A model an open session has used stays for at least 15 minutes while idle, and still gives way to another model that needs the memory. `runtime.llamacpp.idle_unload_s` now defaults to 60 (#627).
- A turn you stopped now goes on when you resume the session, also after a daemon restart, instead of being reported as a daemon failure (#629).
  - A resumed session with a waiting message no longer shows needs attention before its turn starts (#633).
- Persistent agents keep their title, pin and saved state across daemon restarts (#630).
  - A persistent agent that cannot start now lists the reason (`start_error`) and is tried again when the model settings change, for example when `models.default` is set (#632).
- A local model whose server exits twice running while loading, for the same cause, is flagged unusable in the local model listing and the session status detail; the error gives the cause line from the server log and names another local model to use (#631).
- A worktree request that cannot be met no longer creates and then archives a session: `session.create` takes `worktree_strict`, which refuses first, and the MCP `start_session` with `worktree: true` sets it (#635).
- Code mode (`harness.code_mode`: off, on or auto) can be switched in Settings and with `imperium config set`; new sessions use the change without a restart, and the setting says why when the worker is not installed (#637).
- The local model listing shows an unknown context as unknown instead of 4294967295, sizes no KV cache from that value, and reads a context length keyed under another architecture prefix (#639).
  - A file name such as `UD-Q3_K_XL` is now the quantisation label, rather than the dominant base type in the file header (#639).
  - A model card no longer reports log probabilities for an `ncm:` row (#639).
  - The runtime status names the llama.cpp build the server reports, in the CLI and the desktop runtime row, not the pinned release (#640).
- The Windows `-setup.exe` installer (not the `.msi`) puts the `imperium` command on your PATH, once, and uninstalling removes that entry only.
  - `imperium config get <key>` is another name for `imperium config explain <key>`.
- A workflow pack whose manifest names a file it does not have is not used, and the reason names the
    manifest, the missing paths and the pack version.
  - The bundled Doctrine is 0.17.1. `imperium pack list` shows the Doctrine version sessions use beside
    the newest installed one and warns when they differ.
  - `scripts/pin-doctrine.sh` re-pins the bundled Doctrine in one command.
- The loop guard now counts a run of tool calls that the permission system denied or nobody answered,
  even when every call differs: the agent is told to change approach, and a second run ends the turn as
  blocked on approval.
- A large local model no longer restarts several times on an agent's first calls: a model loaded soon after its pool was shrunk or unloaded starts at the size it needed (remembered for an hour from when it was given up or a call last needed it), a shrunk pool still loaded grows straight back to it, it is not restarted to move it to the GPU within a minute of a load, and a waiting call is told the restart is for growing or moving (#645).
- The background service writes its own log (`imperium-core.log` in its data folder) however it was started, reports at the next start that the previous run did not stop cleanly after a crash or kill, and logs a panic with its location (#646).
- A Ratio harness frame with fewer tools, folders, or its own mode or rules no longer runs a tool that
  an evaluation variant gave another tool's name: the call is refused, since the frame's checks read
  the name the call carries.
- A turn you stopped while it waited for your approval now goes on when you resume the session after a daemon restart; the call is asked again (#720).
  - An initiative review that was stopped keeps its limits after a daemon restart, even if its turn could not be kept (#720).
- A tooltip no longer takes a click meant for what it covers: in the session list the tooltip of one
  row could stay over the next row and swallow its click. A tooltip still stays while the pointer is
  over it, closes on a press anywhere, and only one shows at a time (#848).
- A turn that fills the model's context window no longer ends with an error: inside a Ratio turn, the older messages of the main conversation, and of a program's own, are summarised for the model when they no longer fit, and the user's requests, the paths of the files read and changed and the app's notices stay word for word. The stored conversation, its marks and its rollbacks are unchanged; the summary counts against the budgets and keeps the secrecy labels of what it stands for (#742).
- Allow rules, skills' file limits and the `glob` and `grep` tools match whole file and folder names:
    `**/test.mjs` finds `test.mjs` in any folder. To match every name that ends the same way, start the
    name with a star: `**/*test.mjs`. If an allow rule relied on such an ending, Imperium now asks.
  - Deny rules, ask rules and `--sandbox-exclude` cover everything they covered before. On macOS, deny
    and ask rules for files now ignore case, as on Windows.
- A compaction no longer loses the user's task on a small context: the user's requests stay word for word (up to 4,096 tokens, later corrections first), with the paths of the files read and changed and the plan, and loaded reference text gives way first and can be loaded again; a required reference that was left out holds writes and commands until then. A turn whose required references never fit ends and says so. When no useful summary fits, the session says so instead of going on without one (LOCAL-CTX).
  - `harness.tool_loading` is `auto` by default: a model on this machine with a context of at most 65,536 tokens is offered the file and command tools and finds the others on demand. `on` and `off` work as before; an explicit `auto`, which was on for every model on this machine, is now off above 65,536 tokens (LOCAL-CTX).
  - The `run_command` description and the system prompt say which shell runs the command, and that files are found and searched with `glob` and `grep` (LOCAL-CTX).
- A local model no longer thinks for minutes in one call. How long it may think follows the effort you
    choose: 1,024 tokens at low, 4,096 at medium, 8,192 at high and 16,384 at max. The setting
    `runtime.llamacpp.max_thinking_tokens` is the number at medium and scales the others (0 for no limit).
    At the limit, or when the reasoning goes round in circles, the call is sent once more with thinking
    off and goes on from the work so far. It never limits an agent's steps, and the answer keeps its own
    room. Low effort now thinks briefly instead of not at all. Summaries, titles, the auto-mode classifier and other side calls of a
    local model run without thinking (LOCAL-THINK).
  - Ratio profiles on a local model ask for the model's reply limit instead of its whole context, so
    reviewers run side by side; a longer answer goes on in another call. A profile's `effort` and
    `thinking` now reach the model (without them, a local model has the session's effort), and the session says when a profile is checking the answer.
- Images attached to a message reach the model on a turn a Ratio harness drives, as image parts beside the message's text, and stay in the conversation for later turns (RATIO-CTX-GATE).
- The Linux end-to-end check opens a terminal in the app as a user starts it, and tries a mod frame and a Preview page against it. Under WebDriver the app turns terminals off, so the check could not pass there.
- Show workflow context in the token breakdown for completed Ratio conversation calls that receive it.
- Stopping a session now cancels every call it has open: a root turn run by a Ratio profile ends with
  its parallel branches, and a turn that waits for a local model's slot leaves the queue. Archiving or
  ending a session with a running turn, or one waiting on a permission, stops it first and takes the
  request back, with the approval card of an unattended run (STOP-LEAK, #626).
- Work meant for a local model no longer goes to a hosted one unasked. A session on a local model stays local: a hosted model is used only when you chose it for that task (a matching routing rule, `knowledge_model`, `escalate`, an agent file) or switch the session to it; when no local model can take a task, it is refused with the reason. A session an agent starts takes the starting session's model, and one on an initiative turn the model you gave that agent.
  - A named model that is not available now fails the task with the reason and the available models instead of routing it elsewhere, also for a model named in an agent file. A task confined to local models (by the call, a rule or a local `knowledge_model`) is refused rather than run on a hosted session model, and a failed local subagent is not retried on a hosted one unless your `escalate` list names it. `imperium config set` lets an agent narrow a task-scope setting again.
- Pin the engine to the Ratio v0.8.0 release and keep the harness revision and driver aligned with that release.
- The tests of headless runs, voice rules and scope summaries match the evaluation gate, the bundled
    voice rules and the `recall_scope` tool that this release adds.
  - An agent's attempt to set `policy.voice_strength` is refused at once. Before, the user was asked
    first and the change was refused afterwards.
- The tests of a review wake that runs out of time no longer depend on how fast the machine is, and a
  new one checks that a call decided after the wake gave up still asks under the wake's limit.

#### Security

- Code mode on Windows is off when Imperium crashes while checking its folders, for example after
  they moved, instead of relying on an earlier check. It is on again once the same folders pass a
  later check, or after a restart when they pass (#723).
- The safety floor refuses the `imperium` commands that share or sync your data (`config import`, `session import`, `team push` and the like) when an agent runs them; they are yours to run. Read-only commands such as `team status` follow the normal permission rules.
- Confined processes on Windows (code mode workers, and the confined Python workers and their front)
    now carry an access list that states what their shared owner may do, reading the list and nothing
    more, instead of relying on Windows to refuse a confined process its owner's rights.
  - Code mode on Windows is off until a restart when Imperium cannot start checking its folders after
    they moved, instead of relying on the check of the old place.
- Code mode on Windows no longer starts after a restart when a file in Imperium's folders failed its
    confinement check: a folder counts as checked only once everything in it passed, so folders set
    by an earlier release are checked once more. A data folder that is a link is checked behind the
    link, a file with no access list counts as open, and the worker refuses a job object that lacks
    the limits of the daemon's launch.
  - Code mode workers on Windows can no longer open each other: a program that escaped the interpreter
    could take over another session's worker and call tools with that session's permissions.
- The check that decides whether the OS sandbox works on this machine now gives up after ten seconds instead of hanging the daemon's start, and with `isolation.os_backend = "landlock"` it checks Landlock itself rather than bubblewrap. Where Landlock is missing or fails, an unset `isolation.tier` resolves to `policy` with the reason in the session's notice.
  - bubblewrap is now found in one way everywhere: a root-owned program at `/usr/bin/bwrap`, `/bin/bwrap` or `/usr/local/bin/bwrap`. The throwaway sandbox (`imperium sandbox exec`, headless runs) no longer looks on `PATH`; name a program elsewhere with `IMPERIUM_SANDBOX_BWRAP`.
- On Windows every command the daemon runs for an agent now starts in a Job Object the daemon owns, which its children join and cannot break away from, and `imperium` uses it to tell an agent's command from yours: a process in the job is an agent's, and one outside it is yours only while every running daemon has its job and its parents lead back to Windows Explorer or the top of the process tree. This is a guard, not a boundary: a command that sets out to can still start a program outside the job, through Windows Explorer or with one of your own programs named as its parent, and that program can pass as yours. If the daemon cannot make that Job Object, it refuses to run agents' commands.
- The permission limit of a turn woken by review comments now holds across stops and restarts. A wake
    message still waiting when the daemon stops is removed with a notice, and a subagent that worked
    in such a turn can no longer be continued after the limit ends.
  - Subagents started before this version do not record whether they were limited, so they cannot be
    continued either; start a new one instead.
