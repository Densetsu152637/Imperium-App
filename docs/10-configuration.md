# 10 — Configuration

## Layers

Later layers override earlier ones, key by key:

1. Built-in defaults
2. User config: `<config>/config.toml`
   (2a. App settings: `<config>/models.toml`, written by the desktop app; see below)
3. Host config (SSH host's own `config.toml`)
4. Project config: `<project>/.imperium/config.toml` (shareable) and
   `<project>/.imperium/config.local.toml` (git-ignored). **Narrow-only, not a plain layer:** the
   files belong to the repository, so they are never merged as settings. They are read through an
   allow-list and checked against layers 1 to 3 so they can only make things stricter (see the
   environment layer below)
5. Session overrides
6. Environment variables (`IMPERIUM_*`) and CLI flags

Implemented so far (phase 0): defaults, user config, app settings, and environment variables. A session's settings add an **environment layer** after these: the
environment's own `.imperium/config.toml` (first folder) checked against the user's settings so it
can only narrow them, never run a program, and start servers or plugins only for a folder in
`mcp.trusted_projects` ([14](14-projects-and-automation.md#environment-configuration-implemented)).
`imperium env config <env>` shows what it changes. Host config, session overrides, and CLI flags arrive with the features that need
them.

- **Environment variables** use `IMPERIUM_<SECTION>__<KEY>` with a double underscore between
  levels, for example `IMPERIUM_DAEMON__PORT=8080` sets `daemon.port`. Values are read as TOML
  (`8080`, `true`, `["a"]`) and otherwise as plain strings. Only nested keys can be set this
  way; `IMPERIUM_HOME` is not configuration (it relocates all data directories).
- **The app layer** (`<config>/models.toml`, shown as `app settings <path>` by `config explain`)
  holds the model settings saved from the desktop's model settings dialog
  (`runtime.llamacpp.models."<id>"` and `models.overrides."<id>"`). It is loaded after the user
  file and project files and before environment variables, so what is saved in the app wins over
  `config.toml`, key by key; your hand-written `config.toml` is never rewritten, and the same
  keys written there work too and show as effective when the app saved nothing. The app
  refuses invalid values when saving and writes nothing; when the daemon or the CLI loads, an
  entry of the file that does not validate is dropped with a warning (logged by the daemon, listed
  by the loader), and a file that is not valid TOML is ignored with a warning, so a bad
  `models.toml` never stops the daemon; saving from the app refuses such a file (naming it and
  the parse error) rather than overwrite it. A save applies only what `models.toml` changes:
  edits made to `config.toml` while the daemon runs take effect when it restarts. A hand edit of
  `models.toml` applies without a restart: the daemon checks the file every few seconds and
  applies a change as a save from the app would be (a file that is not valid TOML, or whose
  settings do not load, changes nothing and is logged; a changed file is applied once two
  polls read it the same, and an empty file is never applied, so an editor that truncates
  before writing does not clear the live settings).
- **Unknown keys are ignored**, so a config written for a newer version still loads; a known
  key with the wrong type is an error naming the problem.
- `imperium config explain <key> [--project <dir>]` shows the effective value and the layer
  that set it (for example `set by environment variable IMPERIUM_DAEMON__PORT`). With
  `--project` it also lists what the project's own `.imperium` files apply and refuse as
  narrowing; they are never shown as the layer that set a value. `imperium workflow` ignores the
  project's files for the same reason (a repository cannot name workflow packs to trust).
- `imperium pet [--graphics auto|kitty|sixel|blocks|text] [--scale N]` draws the daemon's pet in a
  terminal, and `imperium pet list` lists the installed pets ([16](16-pets.md#rendering-and-options)).
- `imperium config set <key> <value>...` and `imperium config unset <key>` change a setting from
  the same table the app uses (below), such as `imperium config set policy.personality luxion`.
  A local model's own setting, `runtime.llamacpp.models."<id>".<setting>` (the id quoted when
  it holds a dot), is written to `models.toml` instead, where it wins over `config.toml`, and
  applies at once, as the model dialog's save does; a setting a local model does not have is
  refused. `config explain` takes the same key.
  With a daemon running they go through `config.set`, so settings it applies at once take
  effect; otherwise they write the user file directly, except when the command runs for one of
  the daemon's agents (it, or a process it descends from, carries the daemon's spawned mark, or
  an ancestor is the daemon). A command that cannot read its process tree to the top cannot
  tell whether an agent runs it, which is common on Windows: it is refused while a daemon runs,
  and with none running it writes the file and is recorded as unknown. A change to a
  user-only setting is judged this way before any daemon is connected to or started, and every
  judged change is recorded in `commands-by-caller.jsonl`
  ([05](05-tools-and-isolation.md#user-only-settings)).

### Editing settings from the app

The desktop app's Settings page reads and changes settings through the daemon:

- `config.describe` lists every user-settable scalar and list setting (one table in
  `imperium-config`, `registry.rs`) with its `key`, `section`, `label`, `description`, `kind`
  (`bool`, `integer`, `number`, `string`, `path`, `path_list`, `string_list`, `enum` with
  `options`, or `secret_ref`), `default`, effective `value`, the `source` layer that set it
  (`default`, `user`, `project`, or `env`), and `restart`. A `secret_ref` shows the secret's
  name only, never its value.
- `config.set { key, value }` writes the value into the **user** config file (created when
  missing), keeping its comments, formatting, and unknown keys; a `null` value removes the key so
  the default applies. The whole configuration is then loaded and validated, and an invalid
  change is undone and reported as an error. Project files are never written. When an
  environment variable sets the key, the file is still written but the result says
  `overridden: true`, since the variable keeps winning.
- The daemon reads its configuration once at start, so `restart: true` (nearly every setting)
  means the change applies after a daemon restart, which the app offers. Settings with
  `restart: false` (`models.suggest_downloads`, `models.local.enabled`, `models.default`, `models.effort`, `models.folders`,
  `runtime.llamacpp.custom_path`, `policy.personality`, `policy.voice_strength`, and `workspaces.root`, which moves the working folders first) apply at once; a changed `models.folders` is scanned again
  at once. The desktop app's model setup and `models.add_folder`, `models.use`,
  `models.add_endpoint`, and `runtime.set_server` write these keys the same way
  ([setting up models](04-models-and-routing.md#setting-up-models-from-the-app)).

**User-only settings.** Every setting is the user's own unless it is named as one an agent may
set (`AGENT_SETTABLE` in `imperium-policy`'s `settings.rs`): display preferences, the reasoning
effort, routing and context thresholds, the knowledge and memory switches and budgets, the
personality, the auto-merge method, the voice and image model choices, and the archive and
attachment-description limits. `config.set` of any other setting (what widens what agents may do,
where files are kept, which model runs, what agents remember, how long and how widely they run,
and `limits.*` and `hardware.*`; the full class is in
[05](05-tools-and-isolation.md#user-only-settings)) is answered only to the user's own process,
with `-32013` (`USER_ONLY_SETTING`) to anyone else; so are `workspaces.move`,
`models.set_config` (model cards excepted, which agents write with `set_model_card`),
`models.use`, `models.add_folder`, `models.remove_folder` and `models.add_endpoint`. A new
setting is user-only until it is named as one an agent may set. `workspaces.root` never names a
folder inside, or holding, the configuration or data folder (the default
`<data>/workspaces` excepted). A daemon or CLI started by a command an agent ran ignores
`IMPERIUM_*` variables for user-only settings, with a warning; this is best effort, since it
reads the spawn mark from the environment, which an agent can unset.

Structured lists and maps (`endpoints`, `models.catalog`, `routing.rules`, `mcp.servers`,
`projects`, `schedules`, `hooks`, `github.watch`, `media.speech`, `media.transcription`) are not
listed; edit them in the file.

### Implemented settings

| Key           | Default | Meaning                                                        |
| ------------- | ------- | -------------------------------------------------------------- |
| `daemon.port` | `0`     | Port of the local WebSocket listener; `0` picks a free port at each start |
| `daemon.server` | `false` | Server mode ([02](02-architecture.md#server-mode-implemented)). **Environment only:** read only from `IMPERIUM_DAEMON__SERVER` (the server image sets it); a `daemon.server` in `config.toml` or the app settings file is ignored with a warning, and `config.set` refuses it, so no agent can turn server mode on to open the calls that only the user makes on a desktop. |
| `daemon.socket` | `true` | Also serve the daemon on a local socket only your user can open (a Unix domain socket under `<data>/ipc/`, or a Windows named pipe), with the same protocol and token. Evaluation runs (`imperium run --headless`) and plugin approvals need it, and an SSH forward can reach it ([02](02-architecture.md#protocol)). Turning it off refuses both. Needs a daemon restart |
| `daemon.socket_dir` | unset (`<data>/ipc`) | Unix only: the folder of the local socket. A folder you choose must already be the daemon user's own, a real folder and mode 0700 (a missing one is created at 0700), or the daemon refuses to start; ignored on Windows with a warning; it then also holds `endpoint.json` for `imperium remote connect --server-dir` ([02](02-architecture.md#protocol)). **User-only:** read only from your own `config.toml` and `IMPERIUM_DAEMON__SOCKET_DIR`; the app settings file ignores it with a warning. Needs a daemon restart |
| `api.openai_compatible.enabled` | `false` | Serve the local models (and the hosted ones in `expose`) to other tools as an OpenAI-compatible API ([04](04-models-and-routing.md#openai-compatible-local-api-implemented)); starts and stops at once, also through `imperium api enable` and `api.set`. **User-only:** `config.set` of it (and `imperium config set`) is answered only to a process of the user's own on the local socket, `-32005` otherwise (a token holder over loopback TCP, a paired device, an agent's command, the app's Terminal pane, `imperium --remote`/SSH): change it from a local session on the host. |
| `api.openai_compatible.port` | `0` | Port of the API server. `0` means none is chosen yet: the first enable picks a free one (from 11500 up), saves it here, and keeps it. **User-only:** `config.set` of it (and `imperium config set`) is answered only to a process of the user's own on the local socket, `-32005` otherwise (a token holder over loopback TCP, a paired device, an agent's command, the app's Terminal pane, `imperium --remote`/SSH): change it from a local session on the host. |
| `api.openai_compatible.bind` | `127.0.0.1` | Address the API server listens on. A loopback address (`127.0.0.1`, `::1`, `localhost`) unless `allow_lan` is set; any other is refused when it is written, by `config.set` and `api.set` alike (the same check, with `allow_lan`; `api.set` saves all its keys or none), and the server does not start on one that got into the file another way. **User-only:** `config.set` of it (and `imperium config set`) is answered only to a process of the user's own on the local socket, `-32005` otherwise (a token holder over loopback TCP, a paired device, an agent's command, the app's Terminal pane, `imperium --remote`/SSH): change it from a local session on the host. |
| `api.openai_compatible.allow_lan` | `false` | Lets `bind` be an address other computers can reach. Risky: the API is plain HTTP, so anyone on the network who learns the API token can use your models and the hosted ones exposed. **User-only:** `config.set` of it (and `imperium config set`) is answered only to a process of the user's own on the local socket, `-32005` otherwise (a token holder over loopback TCP, a paired device, an agent's command, the app's Terminal pane, `imperium --remote`/SSH): change it from a local session on the host. |
| `api.openai_compatible.max_concurrent` | `4` | Most [API](04-models-and-routing.md#openai-compatible-local-api-implemented) calls in flight at once (running, or waiting for a model); one more is refused with a `429` `rate_limit_exceeded` error. Applies at once. **User-only:** `config.set` of it (and `imperium config set`) is answered only to a process of the user's own on the local socket, `-32005` otherwise (a token holder over loopback TCP, a paired device, an agent's command, the app's Terminal pane, `imperium --remote`/SSH): change it from a local session on the host. |
| `api.openai_compatible.expose` | none | Specs (`<endpoint>:<model>`) of hosted model-table rows the API also serves, spending your keys and money; nothing hosted is served unless listed. Local models need no entry. **User-only:** `config.set` of it (and `imperium config set`) is answered only to a process of the user's own on the local socket, `-32005` otherwise (a token holder over loopback TCP, a paired device, an agent's command, the app's Terminal pane, `imperium --remote`/SSH): change it from a local session on the host. |
| `agents.max_steps` | `0` | Model calls an agent may make in one turn before it stops; `0` is no cap (the default). Budgets and the loop guard still end a turn. Subagents inherit it: 0 caps none of their turns, and a positive value caps each of theirs. A subagent stopped by it is continued, not replaced ([03](03-agent-engine.md)). Evaluation runs keep their own `max_steps` flag (default 50). **User-only** |
| `agents.max_concurrent` | `0` | Subagents of a session running at once, at each depth of delegation; further spawns wait ([03](03-agent-engine.md#budgets-and-limits)). `0` is no cap. Read when a session is made. An environment's files may only lower a cap, or set one where you have none. **User-only** |
| `agents.loop_detection` | `true` | Watch each turn for an agent going round in circles ([loop guard](03-agent-engine.md#loop-guard-implemented)): the first detection tells the agent to change approach and shows a notice, a second in the same turn ends the turn (the session needs attention). Off in evaluation runs. **User-only** |
| `agents.loop_repeat_limit` | `3` | How many times the same call with the same result, a cycle of 2 to 8 calls, or the same reply must repeat to count (at least 2). **User-only** |
| `agents.loop_window` | `12` | How many recent calls the same-call check looks at. **User-only** |
| `resume.mode` | `wait_for_reset` | When a provider's usage runs out: `wait_for_reset`, `at_time`, `retry_every`, or `stop` (each session can override it) |
| `resume.at_time`, `retry_every_minutes`, `max_wait_hours` | none, `5`, `12` | Local `HH:MM` for `at_time`; retry interval; longest wait in one turn |
| `agents.resume_days` | `7` | Sessions active within this many days continue after the daemon restarts |
| `context.auto_compact_at` | `0.85` | Compact an agent's conversation mid-turn when the next model call would read this share of its model's context window; `0` never does, and anything from 0 up to 0.5 means 0.5. On a local model it starts earlier when that share would leave less than the reply's reserve (its reply cap, `runtime.llamacpp.max_output_tokens` or its own; 8,192 tokens when uncapped; never below half the window). A local model's window is the context it is served or planned with, or a smaller `context_window` from the model table. Needs a known window; the system prompt and loaded workflow context are never compacted ([mid-turn compaction](03-agent-engine.md#context-management)) |
| `harness.dereference` | `auto` | Rewrite the user's message into a standalone prompt before the root agent reads it (pronouns and "that file" resolved from the state and recent conversation): `auto` (only when the root's model runs on this machine), `on`, or `off`. The original stays in the transcript; a failed or slow rewrite is skipped. Never in unattended sessions. `auto` here and in `state`, `hints` and `clarify` follows the root's current model: an escalation to a hosted model turns the aids off (the prompt's harness paragraph is rewritten and the tools are no longer offered), and returning to a local model turns them on again ([harness aids](03-agent-engine.md#harness-aids-for-small-models)) |
| `harness.dereference_max_tokens`, `dereference_timeout_s`, `dereference_history_chars` | `400`, `20`, `6000` | Most tokens the rewrite may write, seconds it may take before the original is used, and characters of earlier conversation it reads (at most 2000, 120 and 20000, whatever is set) |
| `harness.state_reemit_turns` | `8` | Repeat the state at the top of a turn when its newest copy is this many user turns back (instruction and mid-turn steering messages are not counted), so a small model reads it near the end of its context; `0` repeats it only when it changes; any whole number from `0` up |
| `harness.state` | `auto` | Keep the entities, goals and constraints of the conversation as a small JSON state (offering the root `update_state`) and put it at the top of each turn: `auto`, `on`, or `off` |
| `harness.state_max_chars` | `1200` | Most characters of JSON the state may take; the oldest entries are dropped first |
| `harness.hints` | `auto` | Put guidance for messages that point at something unseen ("that file", "the issue from earlier", "deploy it") at the top of the turn they arrive in: `auto`, `on`, or `off` |
| `harness.clarify` | `auto` | Offer the root `request_clarification` and tell it to ask instead of guessing: `auto`, `on`, or `off`. Never in unattended sessions |
| `harness.commit_coauthors` | `models` | Git coauthors on review, writer and auto-fix commits. Choose `models` for each identifiable contributor, `imperium` for one application credit or `off` for no additions. Only the user can set this. After changing or resetting it, restart `imperium-core` and start a new session before making edits. For shell commits, this setting only guides the agent. See [commit attribution](07-desktop-ui.md#git-commit-coauthors). |
| `harness.result_spill` | `true` | Save a tool result too large for the conversation (a sixteenth of the agent's window, never below the minimum) to a file in the session's results folder and show the agent its first and last lines and the path ([large tool results](03-agent-engine.md#large-tool-results)). Applies to every agent; off keeps results in the conversation |
| `harness.result_spill_min_chars` | `4000` | The fewest characters of a tool result kept whole before it is saved, whatever the window |
| `harness.clarify_below` | `0.7` | Confidence below which the root agent is told to ask with `request_clarification` instead of guessing |
| `harness.adaptive_effort` | `false` | Think at `low` effort on a model call that follows a tool result that worked, and at the session's effort on a turn's first call and after a failed tool call ([per-call effort](04-models-and-routing.md#per-call-effort)); off sends the session's effort on every call |
| `harness.clear_stale_results`, `harness.clear_after_turns` | `true`, `2` | When a conversation reaches `context.auto_compact_at`, first replace the results of file reads, searches and fetches from turns older than the last `clear_after_turns` (at least 1) user turns with a short stub, keeping the calls, and skip the summary when that frees enough room; with it off the conversation is always summarised. Nothing changes below the threshold ([clearing stale tool results](03-agent-engine.md#context-management)) |
| `harness.summary_timeout_s` | `300` | Seconds one call that summarises a conversation may take (at least 1, at most 3600) before it is ended; the conversation is then fitted without a summary: older tool results give way first, then the oldest messages ([the context guarantee](03-agent-engine.md#the-context-guarantee)) |
| `harness.parallel_reads` | `4` | Most file reads, listings and searches (`read_file`, `list_dir`, `glob`, `grep`) of one model step that read at the same time; `0` or `1` runs every call one after another, `8` is the most. Calls still run through permissions, hooks and approvals in call order and the results go back to the model in call order; anything that writes, runs a command or asks keeps its place ([parallel reads](03-agent-engine.md#parallel-reads-implemented)). Evals default to `0` (the `parallel_reads` flag) |
| `harness.tool_loading` | `auto` | Reach tools on demand: `off`, `on`, or `auto` (only for an agent whose model runs on this machine with a context of at most 65,536 tokens, or an unknown one). On, an agent is offered the file and command tools with `tool_search` and `call_tool`, and finds and runs every other tool by name instead of carrying every schema on each call; a note in the system prompt says how ([reactive tool loading](03-agent-engine.md)). `imperium run` sets it per run with `--flag tool_loading=on\|off\|auto` (default `off`; `auto` is on with `--local`) and reports the core and deferred tools, what was searched and called on which call, the tool bytes per call and a catalog hash, see [evals](03-agent-engine.md#running-evals-through-the-harness-implemented) |
| `harness.peer_board` | `0` | Most agents one `run_board` call may put on a shared board, and the number used when the call names none; `0` leaves the tool out ([shared boards](03-agent-engine.md#shared-boards)) |
| `harness.workflow_core` | `auto` | Require only a short core of the workflow's rules before an agent acts (its safety rules, at most 8,000 tokens) and name every other rule for the agent to load on demand: `off`, `on`, or `auto` (only for an agent whose model runs on this machine with a context of at most 65,536 tokens, or an unknown one) ([workflow contract](18-workflow-contract.md#how-agents-load)). `imperium run` always serves the full files |
| `harness.code_mode` | `off` | Offer `run_script`, a short Python program whose functions are the agent's own tools ([code mode](03-agent-engine.md#programs-code-mode)): `off` never offers it, `on` offers it to every agent, `auto` only to an agent whose own model runs on this machine. A change applies to new sessions without a restart. The worker count (`harness.script_workers`) and whether the `imperium-script` worker is installed are fixed at the first code-mode session until the daemon restarts; while the worker is missing, the setting says so |
| `harness.script_calls`, `script_suspensions`, `script_approval_wait_secs`, `script_exec_secs`, `script_wall_secs`, `script_memory_mb`, `script_workers`, `script_output_chars`, `script_code_chars` | `40`, `200`, `600`, `10`, `300`, `256`, `8`, `6000`, `20000` | Per-program budgets of code mode: tool calls, requests of any kind, seconds in all of waiting for approvals, seconds of interpreter time, seconds in all (waits for approvals not counted; the time its tool calls take counted, a call still running then is stopped), interpreter memory in MiB, programs at once across the daemon (read when the first session uses code mode; a change needs a daemon restart), characters of printed output that go back to the model, and the longest program accepted |
| `harness.task_scope` | `on` | Tag what each plan step or finished subagent task loads, and when the task ends move its tool results out of the conversation into the session's scope store, leaving a short summary: `off`, `on`, or `auto` (only for an agent whose model runs on this machine). Each summary is a model call on the agent's own model. With the setting `off` the conversation is exactly what it was. A project's `.imperium` files may only set it to `off`. A restored session keeps the mode it was created with. |
| (culling, no setting of its own) | with `harness.task_scope` on | Before a model call, at a cull point (a task closed, the provider cache gone cold after 300 s, the context at 60 % of the window, or a rewrite that pays for itself), tool results and write bodies nothing needs any more are stored beside the scopes as `m<N>.json` and replaced by one-line `[culled: m<N> ...]` stubs, read back with `recall_scope`. Pinned results, instruction files and results of the newest calls stay. After three failed store writes nothing more is removed in that session. The numbers are built in for now; `harness.task_scope = off` turns culling off too |
| `harness.task_scope_summary_tokens`, `task_scope_min_tokens`, `task_scope_store_mib`, `task_scope_max_mib` | `300`, `1500`, `512`, `64` | The sizes of task scopes: the most tokens a scope's summary may take, the fewest tokens of tool results a finished task must hold to be moved out (smaller ones stay), the most MiB the session's scope store may take in all, and the most MiB one scope may take there (never above the store; a larger one is not ejected and a notice says so). Only your own configuration raises them or turns `harness.task_scope` up; an agent's `config.set` of these is accepted only when it narrows what leaves the session (`task_scope` no higher than now, the summary and store sizes no higher, `task_scope_min_tokens` no lower) and refused otherwise. A project's `.imperium` files cannot set them (of the `[harness]` keys there only `task_scope = "off"` is taken), so a repository can neither turn task scopes on nor raise what leaves the session. A `single_call` agent and a question fork never eject or cull; a knowledge agent keeps the corpus it loaded |
| `files.write_enabled` | `true` | `false` refuses every save from the desktop app's editor and shows files read-only. Read without a restart; user config only: a project's or environment's `.imperium/config.toml` cannot set it. |
| `sessions.auto_archive_on_pr_close` | `true` | Archive a session once the pull request it watches is merged or closed ([archiving sessions](14-projects-and-automation.md#archiving-sessions)) |
| `sessions.agent_state_keep` | `true` | Keep each agent's state (a subagent's conversation, plan, and usage) in `<data>/sessions/<id>.agents/`, so finished subagents can be resumed with a follow-up, also after a restart; deleted with the session ([agent state](03-agent-engine.md#agent-state)) |
| `sessions.auto_archive_after_days` | `0` | Archive an idle session after this many days without activity; `0` never does. Working, waiting, pinned, and agent sessions are never archived |
| `sessions.worktree_dir` | empty | **User-only.** Deprecated for `worktrees.location`, still read, and no longer shown in the settings window (`imperium config set` still takes it). While `worktrees.location` is `in-repo`, a set folder applies as `custom` with `<folder>/{repo}/{branch}`, the same folders as before, from whichever layer sets it (`config.toml`, the app's settings file, `IMPERIUM_SESSIONS__WORKTREE_DIR`); nothing is rewritten on load. Beside any other `worktrees.location` it has no effect and the configuration warnings name it as superseded (the key is kept). It must be an absolute folder without `{` or `}` (a value in the file that is not is ignored with a load warning; `config.set` refuses it). Settings → Worktrees offers *Move to Worktrees settings* (`worktrees.location` with `move_legacy`), which rewrites only `config.toml` and is refused for a value from another layer ([worktrees](14-projects-and-automation.md#worktrees)) |
| `worktrees.mode` | `on-request` | **User-only.** When sessions start on a git worktree: `off` (a request for one shares the environment's folders instead, with a warning in the `session.create` result, and writer subagents share their delegator's), `on-request` (a session asks with `worktree: true`, a writer subagent has `access: "write"`: the behaviour before this section), or `per-session` (every new session in an environment with local folders starts on worktrees unless it says `worktree: false`) ([worktrees](14-projects-and-automation.md#worktrees)). Only the user changes `worktrees.*` and `sessions.worktree_dir` (and an environment's `worktree_dir`): `config.set` and `environments.create`/`update` refuse an agent's command, a mod's page and a paired phone, though an agent's shell command can still edit `config.toml` itself, as [05](05-tools-and-isolation.md) says (the *Who can change this* note under web search). A new worktree reads the settings afresh, but a running session's writers keep the ones the session started with: a change reaches them from the next session |
| `worktrees.location` | `in-repo` | **User-only.** Where worktrees go: `in-repo` (`<repo>/.worktrees/<branch>`, excluded from git), `data` (`<data>/worktrees/<repo name>-<8 hex of the repository path's hash>/<branch>`), `sibling` (`<repo>/../<repo name>.worktrees/<branch>`) or `custom` (`worktrees.custom_path`; with no path yet, worktrees stay in the repository without a warning). An environment's own worktree folder override wins. While this is `in-repo` and `sessions.worktree_dir` is set, the effective location is `custom` with `<worktree_dir>/{repo}/{branch}`, the old layout. Settings → Worktrees shows the location in effect |
| `worktrees.custom_path` | empty | **User-only.** Where worktrees go with `location = "custom"`: an absolute folder that must not lead into the repository (a worktree made there is refused). A plain folder (no `{` or `}`, such as `D:\Worktrees`) is kept as written and used as `<folder>/{repo}/{branch}`. Placeholders are optional: a template with `{repo}`, `{branch}`, `{session}` and `{task}` (slashes in a branch become `-`) sets the layout itself and must then contain `{branch}`, `{session}` or `{task}` so each worktree gets its own folder. A relative path, or a template with none of those three, is ignored with a load warning (worktrees go in the repository) when it is in the file, and refused by `config.set`. `location` and `custom_path` can be set in either order |
| `worktrees.branch_prefix` | `imperium/` | **User-only.** What the branch of a session's or writer's worktree starts with (`<prefix><first 8 characters of the session id>`, and `-<task id>` for a writer). Empty, or ending in `/` or `-`, valid at the start of a git branch name and as a Windows folder name (no `"`, `<`, `>` or `\|`, no part ending in a dot); a prefix in the file that is not is ignored with a load warning (`imperium/` is used), and `config.set` refuses it |
| `worktrees.base` | `head` | **User-only.** What a new worktree starts from: `head` (the repository's current `HEAD`), `default` (the remote's default branch, `refs/remotes/origin/HEAD`, else `HEAD`) or a ref name (refused when it is not a commit). A writer whose delegator is itself on a worktree always starts from the delegator's `HEAD`, and so does a session whose environment folder is itself a linked worktree: `base` is ignored there |
| `worktrees.cleanup` | `manual` | **User-only.** When worktrees are removed on their own: `manual` (only `session.delete` with `remove_worktrees` does), `on-archive` (archiving a session removes its and its writers' worktrees, and the session starts on the environment's folders if it is unarchived) or `on-merge` (a clean merge removes the merged worktree once nothing works in it: a branch's own worktrees after a merge that also archives the branch, except one that holds work whatever `keep_unmerged` says (commits its start commit lacks, a checked-out submodule; a worktree with uncommitted changes is never merged) and every one when the merge skipped a submodule; and a writer's worktree, which is clean, after the Worktrees pane merges it). Branches are always kept |
| `worktrees.keep_unmerged` | `true` | **User-only.** Automatic cleanup never removes a worktree with uncommitted changes, a checked-out submodule or commits its start commit lacks (all of them, when the start commit was not recorded); it is left in place and logged. Files git ignores are not looked at, so they are **not** protected, and with `false` cleanup removes a worktree with uncommitted work in it (its branch stays, its uncommitted files do not) |
| `worktrees.max_worktrees` | `20` | **User-only.** Most worktrees Imperium makes per repository (counted: the linked worktrees in the folders Imperium makes them in, under any `location`, and those a session records, whatever their branches are called; one you made by hand elsewhere is not); a new one is refused above it |
| `worktrees.max_disk_gb` | `50` | **User-only.** Most gigabytes the worktrees Imperium made may take per repository (a walk of at most 200,000 entries that does not follow links, logged as a warning when it stops there, and reused for five minutes); a new one is refused above it |
| `sessions.checkpoints` | `true` | Before each root turn that changes files in a git repository, record the session's files as a commit on a private ref (`refs/imperium/checkpoints/<session>/<n>`), without touching the index, HEAD, or branches, so `session.rewind` can put the files and the conversation back ([checkpoints](14-projects-and-automation.md#checkpoints-and-rewinding)) |
| `sessions.attachment_max_mib` | `10` | The largest file that can be attached to a message, in MiB, checked when it is attached and again when the message is sent. Uploads from the app (pasted files, browser drops) travel over the daemon connection, which carries about 12 MiB of file at most ([attachments](07-desktop-ui.md#attachments-and-voice-input-implemented)) |
| `attachments.describe` | `true` | When the session's model cannot see images, describe an attached image (or the page images of a scanned PDF) with a vision-capable model and give the model the description, framed as machine-generated data, in place of the image. Off, or with no such model, the model and the user are told it could not be seen ([images for a model that cannot see them](07-desktop-ui.md#images-for-a-model-that-cannot-see-them-implemented)). Read when a session starts |
| `attachments.describe_with` | none | The model that describes images: the `id` or `<endpoint>:<model>` spec of a row of the model table, used as given: naming a hosted row sends the image to that provider even when the session's model runs on this machine (the notice says so). Unset, routing picks a row tagged `vision`, on this machine when the session's model runs here; in a hosted session it may pick another provider's |
| `attachments.describe_max_tokens` | `400` | Most tokens one description may take (a multi-page scanned PDF gets up to four times that) |
| `attachments.describe_timeout_s` | `60` | Seconds one description may take, a local model's loading included, before the image is noted as not described. A message's descriptions take twice this at most; a model that timed out or failed is not asked again for its other images |
| `attachments.describe_max_images` | `8` | Most images described for one message; the rest are noted as not described |
| `attachments.describe_max_chars` | `6000` | Most characters of descriptions one message may carry in all; a description over what is left is cut with a marker |
| `workspaces.root` | `<data>/workspaces` | The folder that holds a working folder for every environment: its `Memory.md` and one scratch folder per session, deleted when the session is archived ([environment working folders](14-projects-and-automation.md#environment-working-folders-implemented)). Must be absolute. Changing it (Settings → *Working folders*, `imperium config set workspaces.root`, `imperium workspaces move`) moves the existing folders there first and refuses a folder that is not empty, is inside the current one, or is inside or holds the configuration or data folder; applies at once. **User-only** (`config.set` and `workspaces.move`) |
| `models.catalog` | none | The model table: `[[models.catalog]]` rows with `id`, `spec`, `location` (`local` or `cloud`), `tier` (`basic`, `standard`, `strong`, `frontier`), optional `alias` (a [display name](#model-aliases)), optional `tags` (`reasoning` or `thinking` mark a model that can reason, `no-reasoning` or `no-thinking` one that cannot; `vision` marks a model that reads images and `no-tools` one that cannot call tools, which [routing](04-models-and-routing.md#routing-extras-implemented) uses to skip models a task cannot use), optional `reasoning` (`true` or `false`: whether the model can reason, so sessions send it their [reasoning effort](04-models-and-routing.md#reasoning-effort); over the tags, a local model's chat template and the model's name), optional `cache_lifetime_s` (how long a hosted provider keeps a prompt cached for the model, default 300, which a [knowledge agent](21-knowledge-agents.md)'s question cost estimate uses), optional `provider_tools` (`false`: the provider runs no tools by itself for this model; over the endpoint's), and optional `context_window` (tokens per request, for [context breakdowns](03-agent-engine.md#context-management); llama.cpp models report their own), optional `placement` (`auto` by default, or `cpu` to pin a `location = "local"`, `llamacpp:<id>` row to the [CPU lane](04-models-and-routing.md#runtimes): served with no GPU layers, in system RAM only, never swapped out for the GPU; a cloud row or another spec is refused at startup), and, only valid with `placement = "cpu"`, optional `parallel` (slots, default `1`), `context` (tokens per slot, default `runtime.llamacpp.context`) and `max_wait_s` (longest a call waits for a slot or for room on that row, default `3600` or `runtime.llamacpp.max_wait_s` if longer); a CPU-pinned model is started with `--n-gpu-layers 0 --device none` (plus `--no-mmproj-offload` with a projector), and rows naming the same model must agree on these; see [routing](04-models-and-routing.md#routing) |
| `routing.prefer` | `cheapest` | Tie-breaker among suitable models: `cheapest`, `local`, or `cloud` |
| `routing.rules` | none | `[[routing.rules]]` delegation rules with optional `when_tier`, `when_tag`, `location`, `tier` (raises the task's minimum tier), `use` (model table ids in order), `require` (capabilities every chosen model needs: `vision`, `tools`, `long_context`), `cpu_lane` (prefer a [CPU-lane](04-models-and-routing.md#runtimes) row that can take the task now) and `escalate` (model table ids to retry a failed task on, one per attempt) |
| `routing.builtin_rules` | `true` | Whether the built-in [task-class rules](04-models-and-routing.md#task-classes) (hard tags prefer cloud `frontier` rows, menial tags prefer local rows at the task's own tier) apply when none of `routing.rules` matched |
| `routing.builtin_cpu_lane` | `true` | Whether the built-in rules sending `critique`, `review`, `verify` and `proof-check` tasks to a CPU-lane row that can take them now apply (after `routing.rules` and the task-class rules; needs `routing.builtin_rules` too) ([routing extras](04-models-and-routing.md#routing-extras-implemented)) |
| `routing.max_queue_wait_s` | `120` | A local model whose expected wait for a slot is longer than this many seconds is skipped for the next eligible route, with a notice; `0` turns the check off. CPU-lane rows and local models outside the table (reached only by a rule or a name) are exempt; a task confined to a location stays in it even when every row there is backed up |
| `routing.cost_score` | `false` | Rank subagent models by price times `routing.score_mtok` plus `routing.wait_usd_per_min` times the model's load time and queue wait, instead of by price alone; scores within a cent tie, and a tie goes to a local row ([routing extras](04-models-and-routing.md#routing-extras-implemented)) |
| `routing.score_mtok` | `0.02` | Millions of tokens a task is priced at in the cost score (0.02 is about 20,000 tokens) |
| `routing.wait_usd_per_min` | `0.05` | What a minute of model load and queue time counts for in the cost score, in US dollars |
| `routing.deadline_tokens` | `2000` | Tokens a task is assumed to generate when a `spawn_agent` `deadline_s` is checked against a local model's measured tokens per second; a local row whose load, queue wait and expected run exceed the deadline is skipped (a row with no measurement is not) |
| `routing.knowledge_model` | empty | The model a subagent meant to be kept as a [knowledge agent](21-knowledge-agents.md) (spawned with `knowledge`, or tagged `knowledge`) prefers: a model table id or `<endpoint>:<model>`. Empty prefers Emperor when a row of the table is tagged `emperor` or has the table id `emperor`. A preference: it gives way to an explicit `model` or `location`, a task tier above the row's, a rule of yours, and a row that cannot take the task now; a model that is turned off, missing from the model folders or not in the catalog falls back to normal routing, with a note. Turned off with `routing.builtin_rules` |
| `routing.long_context_tokens` | `100000` | Context window (tokens) a model needs to count as long-context for a task tagged `long-context` or a rule with `require = ["long_context"]`; an unknown window does not qualify |
| `escalation.profile` | empty | The harness profile (one of your own agent files, or a built-in one such as `consul`) that takes over a subagent task that keeps being rejected, continuing it with its conversation, tools, permission mode, budget and location (never more), at most once per task. Empty binds nothing. Read only from your own `config.toml`: the app settings file, `IMPERIUM_ESCALATION__*` variables, a project's files and an environment's config are ignored with a notice; changing it asks you every time in every permission mode, and an agent's command, a mod's page and a paired phone are refused ([escalation takeover](03-agent-engine.md#escalation-takeover-implemented-the-mechanism)) |
| `escalation.kinds` | `["critic_rejected"]` | The rejections that count: `approval_declined`, `tool_failed`, `critic_rejected`. Needs at least one when a profile is bound |
| `escalation.threshold` | `2` | Counted rejections of one task within one turn that start a takeover (1 to 10) |
| `routing.escalation_attempts` | `0` | Times a failed (or, as the report's first line, `CONFIDENCE: LOW`) subagent is retried on a stronger route: the matching rule's `escalate` ids in order, else the tier above the model that ran last. Off by default because each retry is another model run charged to its budget; an unsure local model is never retried on a hosted one, writer subagents are not retried, and initiative turns never escalate ([routing extras](04-models-and-routing.md#routing-extras-implemented)) |
| `models.default` | none | Model for new sessions, as `<endpoint>:<model>` (split at the first `:`, so `ollama:qwen3:8b` works); applies without a restart; `config set` refuses a bare id: a model-table id is stored as its spec, and the daemon qualifies an unambiguous local id as `llamacpp:<id>` (offline the CLI refuses it and names the form); *Use* on the desktop's Local models page and `imperium models use` set it |
| `models.effort` | `medium` | [Reasoning effort](04-models-and-routing.md#reasoning-effort) new sessions start with: `low`, `medium`, `high` or `max`; each session changes its own (`session.control` `set_effort`, `/effort` in the CLI, the selector beside the model in the app). Sent only to models that can reason, in chat and code sessions; higher levels cost more on hosted models; applies without a restart, to sessions created from then on |
| `endpoints.<id>.base_url` | — | OpenAI-compatible base URL, ending before `/chat/completions` |
| `endpoints.<id>.api_key` | none | `{ secret = "<name>" }`, read from the keychain when a session starts. *Connect an API endpoint* in the app (`models.add_endpoint`) writes `base_url` and this reference, storing the key as `<id>-api-key`. An endpoint whose key names a server's, a plugin's or one of Imperium's own secrets is left out with a warning in the daemon's log; the rest loads. |
| `endpoints.<id>.pricing."<model>"` | none | `{ input_usd_per_mtok, output_usd_per_mtok, cached_input_usd_per_mtok?, cache_write_usd_per_mtok? }`; a cache price left out is the input price, or Anthropic's multiple of it on a `kind = "anthropic"` endpoint or one on `anthropic.com`; models without prices report no cost |
| `endpoints.<id>.kind` | `openai` | The API the endpoint speaks, choosing its model client: `openai` (OpenAI-compatible Chat Completions; an endpoint on this machine is also tried for llama.cpp's tokenizer) or `llamacpp` (the same, always using llama.cpp's tokenizer for [context breakdowns](03-agent-engine.md#context-management)) or `imperium` (the Imperium Cloud gateway; only as the endpoint `imperium`, whose `base_url` defaults to the built-in host and sends its key `imperium.cloud` nowhere else; a price under it is ignored, the gateway's charge is the cost; a `imperium.*` secret named by any other endpoint, MCP server or setting is refused at load) or `anthropic` ([Anthropic's Messages API](04-models-and-routing.md#anthropics-messages-api-kind--anthropic), opt-in) |
| `endpoints.<id>.provider_tools` | none | Whether the provider runs tools by itself, such as a web search, for this endpoint's models. Unset counts as yes. A [harness a model writes](03-agent-engine.md#harnesses-a-model-writes-implemented-in-part) runs contained on a hosted model only where this, or the model's own row, is `false` |
| `models.folders` | none | Folders scanned for GGUF models (`llamacpp:<id>`), including LM Studio and Hugging Face cache layouts, and Hugging Face folders (`vllm:<id>`); the `llamacpp` and `vllm` endpoint ids are reserved. Applies and is scanned at once; *Add folder* in the app and `imperium models folders add` append to it |
| `models.local.enabled` | off; written once at the first start of the version that added it: on when local models were set up before, else off | Local models (llama.cpp, vLLM) may be routed to, picked, started, downloaded or installed; off until you turn it on, though they stay listed as off ([04](04-models-and-routing.md#local-models-are-off-by-default-implemented)). An agent cannot turn it on. |
| `models.local.tuned_profiles` | `true` | Load a local model with the settings `imperium models tune` found for it on this computer. Off: every model loads as your own settings say; the profiles are kept ([04](04-models-and-routing.md#tuning-a-local-model-implemented)) |
| `models.suggest_downloads` | `true` | Sessions may offer to download a suitable local model from Hugging Face when the best available one is poor for the task ([model download suggestions](04-models-and-routing.md#model-download-suggestions)); applies without a restart, and a suggestion's "Don't ask again" sets it to `false` in the user file |
| `models.hidden` | none | Specs of the models the user hid (`llamacpp:<id>` for a local model); the desktop app keeps it in step with its hidden marks. Agents' `list_models` leaves them out, and a hidden local model outside the model table is not offered for delegation by name ([model awareness](04-models-and-routing.md#model-awareness-and-model-cards-implemented)) |
| `models.list_models` | `root` | Which agents of new sessions get `list_models`: `root`, `all` (subagents too), or `off`; applies without a restart |
| `models.suggestions` | six well-known GGUF repositories (Qwen3 4B and 14B, Qwen2.5-Coder 7B, Qwen3-Coder 30B-A3B, Gemma 3 4B and 12B) | `[[models.suggestions]]` rows suggestions choose from: `repo`, `capabilities` (`chat`, `code`, `tools`, `vision`), `size` (`small`, `medium`, `large`; default `small`), `context` (tokens), and `mmproj` (download the vision projector too); setting any row replaces the built-in list |
| `models.download_dir` | first of `models.folders`, else `<data>/models` | Where [Hugging Face downloads](04-models-and-routing.md#downloading-from-hugging-face) go, as `<owner>/<repo>/` below it; must be absolute; scanned with `models.folders` |
| `runtime.llamacpp.backend` | `auto` | llama.cpp build to install and use: `auto` (the best that runs here: CUDA 13, CUDA 12, Vulkan, CPU on an NVIDIA GPU; Vulkan then CPU on an AMD or Intel GPU; Metal on Apple Silicon), `cpu`, `vulkan`, `cuda12`, `cuda13`, `rocm`, or `metal` ([runtimes](04-models-and-routing.md#runtimes)) |
| `runtime.llamacpp.custom_path` | none | Your own `llama-server` executable, used instead of an installed build; applies to models loaded from then on, without a restart (*Choose llama-server…* in the app, `imperium runtime use`). When it is written (`config.set` or `runtime.set_server`, one check for both) it must be an absolute path to an existing file named like a llama.cpp server; a file that goes missing later fails neither a start nor a write of another key |
| `runtime.llamacpp.context` | `"auto"` | Most tokens one agent may use on a local model: `"auto"` (what the model was trained for, capped to what fits in memory beside its weights with every layer on the GPU when the weights fit) or a number of tokens. Compaction is planned against it. See [runtimes](04-models-and-routing.md#runtimes) |
| `runtime.llamacpp.parallel` | `2` | Deprecated: with a fixed `context` and a numeric `initial_pool`, the starting KV pool is `context × parallel` (at most `initial_pool`). It caps nothing: sessions beyond a model's slots queue |
| `runtime.llamacpp.slots` (or `max_slots`) | the larger of `16` and `parallel` | Default `--parallel` of each model: most calls one server decodes at once, `1`-`256`. Slots share one KV pool and reserve none of their own, so the ceiling is high and the pool never grows with it. A CPU-pinned model defaults to `1` |
| `runtime.llamacpp.pool_tokens` | none | Fixes the tokens of KV cache all slots of a model share (`--ctx-size` with `--kv-unified`), at least `context`; it never grows, and is cut to what fits beside the weights on the GPU when it does not. Unset, the pool starts as `initial_pool` says. The planner counts the KV cache once, for the pool |
| `runtime.llamacpp.initial_pool` | `"auto"` | The KV pool a model starts with when `pool_tokens` does not fix it: `"auto"` (the ceiling, the most one agent may use, so a long conversation never restarts the model to grow the pool) or a number of tokens to start at and grow from on demand, which restarts the model between calls (a growth whose running calls have not finished within 30 s is called off). See [runtimes](04-models-and-routing.md#runtimes) |
| `runtime.llamacpp.find_existing` | `true` | With no build installed and no `custom_path`, use a `llama-server` already on this machine (on `PATH`, package managers, LM Studio, fixed llama.cpp checkout folders; [where](04-models-and-routing.md#runtimes)) that starts and supports the flags Imperium passes, preferring one that sees the GPU. Unpacked downloads in the home or Downloads folder are only listed as candidates, never run until adopted with `custom_path` |
| `runtime.llamacpp.auto_install` | `true` | With no `custom_path` and no usable `llama-server` (or only a CPU build on a machine with a GPU, or Imperium's build of an earlier release), offer llama.cpp's official build for this machine the first time a local model is needed. It is only offered: nothing is downloaded until the user approves it in Local models or with `imperium runtime install` ([runtimes](04-models-and-routing.md#runtimes)) |
| `runtime.llamacpp.check_updates` | `true` | Look for a newer llama.cpp release at most once a day (a small request to GitHub, only while local models are on) and show *update available* in `imperium runtime status` and Local models. A check downloads nothing; `imperium runtime update` and the *Update* button ask first, and install beside the build in use (or, for a `custom_path`, in a sibling folder) ([updates](04-models-and-routing.md#llamacpp-updates)) |
| `runtime.llamacpp.prefer_user_build` | `false` | Use the llama.cpp builds installed for this user alone (in `<data>/runtimes/llama.cpp`) before the machine-wide install. Off, a machine-wide build an administrator installed (in an administrators-only folder) serves every account and tool ([machine-wide install](04-models-and-routing.md#machine-wide-llamacpp-install)) |
| `runtime.llamacpp.update_external` | `ask` | A `llama-server` installed with winget, scoop, Chocolatey, or Homebrew that is older than the pinned release: `off`, `ask` (offer *Update*), or `auto` (run the package manager's upgrade while no model is loaded from it) ([updates](04-models-and-routing.md#llamacpp-updates)) |
| `runtime.llamacpp.cache_type` | `f16` | Default KV cache type of keys and values: `f32`, `f16`, `bf16`, `q8_0`, `q4_0`, `q4_1`, `iq4_nl`, `q5_0`, or `q5_1` |
| `runtime.llamacpp.flash_attn` | `auto` | `--flash-attn`: `auto`, `on`, or `off`; a quantised V cache type needs `on` or `auto` |
| `runtime.llamacpp.max_output_tokens` | `8192` | Most tokens one local reply may generate before it is retried once without a cap; `0` = uncapped (the call reserves the whole context). See [runtimes](04-models-and-routing.md#runtimes) |
| `runtime.llamacpp.max_thinking_tokens` | `4096` | Most tokens a local model may think in one call at medium effort; low is a quarter of it, high twice and max four times. At the limit its thinking is ended and the call is sent once more with thinking off, carrying the end of what it worked out; `0` = no limit at any effort. Never limits an agent's steps. See [thinking allowance](04-models-and-routing.md#thinking-allowance-of-local-models) |
| `runtime.llamacpp.models."<id>".*` | none | Settings of one local model, overriding the defaults above: `alias` (a [display name](#model-aliases); never restarts the model), `context` (`"auto"` or tokens), `pool_tokens` (fixes the pool; at least `context`), `slots`, `cache_type_k`, `cache_type_v`, `flash_attn`, `max_gpu_layers` (cap on the layers placed on the GPU), `cpu_moe_layers` (`"auto"`, `"off"` or a number of layers whose experts stay in RAM), `moe_context_policy` (what gives way when a mixture-of-experts model does not fit whole on the GPU. `"context"`, the default: the whole window is reserved at once; no restart for a long conversation, slower replies. `"speed"`: more experts, a shorter window. `"balanced"`: agents keep the full context window; Imperium reserves memory for what they really use and gives the rest of the GPU to experts. The model restarts when a call needs more, or while idle; see [runtimes](04-models-and-routing.md#runtimes)), `max_wait_s`, `max_output_tokens`, `reasoning` (`true` or `false`, over what the chat template says about [reasoning](04-models-and-routing.md#reasoning-effort); never restarts the model), the [speculative decoding](04-models-and-routing.md#speculative-decoding-implemented) keys `draft_model` (the id of an installed, smaller GGUF model with the same tokenizer family; unset = no draft), `draft_max` (tokens the draft proposes per step, at least 1) and `draft_min` (at least 0, at most the maximum in effect: `draft_max`, or llama.cpp's default of 3 when unset); unset keeps llama.cpp's defaults, and `draft_gpu_layers` (`0` keeps the draft in RAM, a smaller number than its layers splits it; unset is llama.cpp's `auto`, planned as all on the GPU), where the draft keys other than `draft_model` need `draft_model`, a model may not be its own draft, and a draft that is missing, incompatible, or does not fit leaves the model running without it, with a notice, and `extra_args` (added after `runtime.llamacpp.extra_args`; may not contain a flag Imperium sets, such as `--ctx-size` or the draft model flags, with or without `=value`; the global `runtime.llamacpp.extra_args` are checked for the draft flags only, so older global flags such as `--flash-attn on` keep working). **Breaking, draft flags only:** an `extra_args` that passes `-md`, `--model-draft`, `--draft`, `--draft-max`, `--draft-min`, `-ngld` or another draft flag (any `--spec-draft-*`, `--draft*`, `--*-draft`, `-hfd`, `-ctkd`, `-devd`, `-td` and the like), in a model's or the global `extra_args`, is now refused when the settings load; configure the draft with `draft_model` and its keys instead. A CPU-lane row's `parallel`, `context` and `max_wait_s` count too; a row and this table setting different values are refused. Changing a loaded model's settings restarts it once nothing is using it; `max_wait_s` and `max_output_tokens` apply without a restart. Model ids may contain dots: write them as quoted keys |
| `models.overrides."<id>".*` | none | What the app changes on a model-table row: `alias` (a [display name](#model-aliases), over the row's own), `enabled`, `tier`, `tags`, `context_window`, and both `input_usd_per_mtok` and `output_usd_per_mtok` (the endpoint price for that model). An id that names no row is ignored. `enabled` is also accepted on `[[models.catalog]]` rows; `false` leaves the row out of routing |
| `models.disabled` | none | Specs of models the user switched off (*Use this model* in the [model configuration dialog](07-desktop-ui.md#model-configuration-dialog-implemented)): `llamacpp:<id>` or `vllm:<id>` for a local model, the row's `<endpoint>:<model>` for a hosted one. A disabled model is never routed or escalated to, not offered by `list_models`, the OpenAI-compatible API or a model picker, and cannot start a session or be `models.default`; a spec the model table names is off the same way when every row for it has `enabled = false`. The app keeps it in `models.toml`; A row's own `enabled = false` means the same for sessions and as `models.default` (when every row for its spec is off). `models.set_config` refuses to switch off `models.default`, and `config.set` / `models.use` refuse to write an off model to it ([04](04-models-and-routing.md#disabled-models-implemented)) |
| `runtime.llamacpp.idle_unload_s` | `60` | Seconds a model no live session uses stays loaded while idle. A model an open session has used stays at least 15 minutes (or this long when longer); 0 unloads any idle model at once ([idle unload](04-models-and-routing.md#idle-unload)) |
| `runtime.llamacpp.ram_headroom_mb` | `2048` | System memory kept free when placing models; the one RAM budget is free RAM less this, shared by GPU models' RAM share, every server's `--cache-ram`, and models pinned to the CPU lane (their weights and KV) |
| `runtime.llamacpp.cache_ram_mb` | `8192` | Host memory (MiB) for llama.cpp's prompt cache (`--cache-ram`), which restores the prompt of an agent that lost its slot to another instead of reading it again; capped to the RAM left in the budget after the model and the models that stay loaded beside it (and room for a model swapped out only because of a cache), counted as RAM held by the model, `0` turns it off |
| `runtime.llamacpp.swap_cache_mb` | `8192` | Disk (MiB) under `<data>/swap` for the slots of models [swapped out](04-models-and-routing.md#runtimes) to make room for another, restored when they come back; only slots of agents that can come back (mid-turn or waiting for subagents) are saved, and past the limit the files of agents that cannot go first, then the oldest of the session holding the most; `0` turns saving off |
| `runtime.llamacpp.min_residency_s` | `30` | How long a model needing room waits for an agent mid-turn on a loaded model to finish or start waiting, and how long that model stays loaded before it may be swapped out; a model nobody is mid-turn on is swapped out at once |
| `runtime.llamacpp.max_swaps_per_min` | `6` | Swaps allowed per minute; beyond it, a call for a model that does not fit beside the loaded ones waits for the minute to move on (within `max_wait_s`), and routing treats such models as unavailable; `0` turns swapping off, and such a call fails at once |
| `runtime.llamacpp.swap_gain` | `2.0` | Idle models are swapped out for a model that fits beside them only when it gets more than this many times the GPU memory alone; `1.0` swaps whenever it gets more, so subagents run fully on the GPU; must be at least `1.0` |
| `runtime.llamacpp.gpu_rebalance` | `true` | Re-plans how many layers of each running llama.cpp model sit on the GPU as VRAM frees up (another program or model released it): a model started with layers on the CPU restarts with more, or all, of them on the GPU once its calls have drained, every 30 s and whenever a model stops or the free VRAM changes. At most one upgrade per model per 5 minutes; layers are never moved off the GPU by it; a failed restart falls back to the previous layer count ([04](04-models-and-routing.md#residency-controller-implemented)) |
| `runtime.llamacpp.max_wait_s` | `600` | Longest a call waits for a slot on a local model or for room to load it (behind models in use, or for the swap limit's minute) before it fails with an error naming this setting |
| `runtime.llamacpp.extra_args` | none | Extra `llama-server` arguments, for example `["--flash-attn", "on"]` |
| `runtime.cursus.custom_path` | none | The `cursus-server` you built for Cursus (Princeps, `cursus:<id>`) models, as you named it. Set it with `imperium runtime cursus use <path>` at a terminal (no `--yes`), which shows the file's SHA-256 without running it and, once you confirm, copies it to `<data>/runtimes/cursus-server/user/<sha256>/` and records whether it has CUDA; that copy is what runs, re-hashed at every launch. Setting the key alone approves nothing, and no `cursus-server` is looked for on `PATH` ([04](04-models-and-routing.md#cursus-models-cursus-server-implemented-stage-1)). Must be absolute |
| `runtime.cursus.device` | `auto` | Where `cursus-server` runs a model: `auto` (CUDA when the approved build has it and the model fits on the GPU, else the CPU), `cuda`, or `cpu`. A model is never split between the two |
| `runtime.cursus.context` | `32768` | Most tokens one call to a Cursus model may use: `auto` (the model's 1M ceiling, capped to what fits) or a number. The server gets one slot with this whole context |
| `runtime.cursus.extra_args` | none | Extra `cursus-server` arguments. `--host` and `--port` (and their abbreviations and `=` forms) are refused: it always listens on `127.0.0.1` at a port Imperium picks |
| `runtime.cursus.update` | `ask` | When a newer `cursus-server` release is pinned than the installed one: `ask` (`runtime cursus status` says so, and it waits for `imperium runtime cursus update`) or `off`. Nothing installs by itself. |
| `hardware.vram_mb`, `hardware.ram_mb` | probed | Override the hardware probe, which reads NVIDIA, AMD, Intel and Apple Silicon GPUs ([hardware awareness](04-models-and-routing.md#hardware-awareness)); the memory corrections measured by benchmark runs are kept under `<data>/calibration/`, one file per hardware fingerprint, and are not settings |
| `gpu.enabled`, `gpu.backend`, `gpu.afterburner_path`, `gpu.compute_profile`, `gpu.restore_profile`, `gpu.max_clock_mhz` | off, `afterburner`, the usual install path, unset, unset, unset | Select the user's saved compute profile (MSI Afterburner `-ProfileN`) while a local model server uses the GPU, and the user's own when the last stops; both profiles (1 to 5) are needed to switch. User-only; Imperium never sets a clock ([plan](plans/gpu-clock-profiles.md)) |
| `runtime.vllm.command` | none | The `vllm` executable for Hugging Face model folders (`vllm:<id>`; Linux, and Windows through WSL2). Unset: the managed environment from `imperium runtime vllm setup` when there is one, else `vllm` on `PATH`; set (to `vllm`, too), it is used as it is. On Windows a path starting with `/` or `\\wsl$\<distro>\...` is run inside WSL2 |
| `runtime.vllm.wsl_distro` | WSL's default distro | On Windows, the WSL2 distribution `imperium runtime vllm setup --wsl` installs vLLM in and the daemon starts it in ([04](04-models-and-routing.md#vllm-in-wsl2-windows-implemented)); an installed WSL2 distro, never `docker-desktop`. Read by setup and, for a `runtime.vllm.command` inside WSL, by the daemon; the distro of an environment already set up is the one in its record |
| `runtime.vllm.version`, `docker_image` | the pinned ones (`runtimes/vllm.env`) | The vLLM release and Docker image `imperium runtime vllm setup` installs (a `--version` flag overrides the release); read only by that command, so changing them does not touch an environment already set up. With no `runtime.vllm.command` set, the daemon starts the managed environment when there is one |
| `runtime.vllm.max_gpu_memory_utilization`, `extra_args` | `0.9`, none | Cap on vLLM's share of GPU memory; extra `vllm serve` arguments |
| `mcp.servers.<name>` | none | An MCP server: `command`, `args`, `env` for stdio, or `url`, `headers`, `bearer_token` for HTTP (an HTTP server with neither a `bearer_token` nor an `Authorization` header can be signed in to with OAuth: `imperium mcp login <name>`, or Sign in in Connectors; the tokens live in the keychain, never in this file; `oauth = { client_id, client_secret = { secret }, callback_port }` names a client you registered yourself, from your own config only, see [OAuth for remote servers](05-tools-and-isolation.md#oauth-for-remote-servers-implemented)); `allow` (tools that run without asking), `read_only_tools` (tools that only read, your own config only; see [MCP](05-tools-and-isolation.md#mcp)), `enabled`, `timeout_s` (default 60), `sampling` (default false: lets the server ask your model for replies, each request still asked of you; your own config only, never a repository's); see [MCP](05-tools-and-isolation.md#mcp). A server whose `bearer_token` or `secret_env` names another owner's secret (another server's `mcp.<name>.…`, a plugin's `plugin.…`, or one of Imperium's own, `imperium.…` and `api.openai-token`) stays configured but turned off and without its secret references (so no project's or environment's server of the same name takes its place), with a warning in the daemon's log; the rest of the file loads. Its own `mcp.<name>.…` secrets and plain names are fine. Saving, installing, testing, turning on or off, removing or signing in to a connector (`mcp.*`), and a plugin's secrets (`plugins.set_secret`, `plugins.delete_secret`), are user-only, `-32005` otherwise: they need a local session on the host, not `imperium --remote`/SSH or the app's Terminal pane. |
| `mcp.trusted_projects` | none | Project folders whose `.mcp.json` servers may start and whose `.claude/agents` and `.imperium/agents` named agents load. **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `extensions.plugin_dirs` | none | More plugin folders (Claude Code layout), besides `<config>/plugins`. A plugin from these folders or `<config>/plugins` may rewrite tool calls and prompts with its hooks ([06](06-extensibility.md#rewriting-hooks-implemented)), so a folder here that an agent with write access can modify (inside a repository a writer agent works in) lets that agent plant a rewriting plugin; keep them outside your projects. The safety floor asks before a file tool writes into them. **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `extensions.lazy` | `true` | Load skills and plugins on first use: agents start with only each one's name and description ([06](06-extensibility.md#lazy-skills-and-plugins-implemented)). `false` puts every skill's instructions in the prompt and starts every plugin's servers with the session |
| `extensions.eager` | none | Skills and plugins, by name, loaded up front even when `extensions.lazy` is on |
| `plugins.marketplaces.<name>` | the official marketplace | A plugin marketplace: `source` (a git URL, a folder on this machine, or `owner/repo` on GitHub), `revision` (a branch, tag or commit; git only) and `enabled` (default `true`); written by `plugins.marketplace_add` with your comments kept ([06](06-extensibility.md#plugin-marketplaces)). `claude-plugins-official` (`anthropics/claude-plugins-official`) is built in: it is listed without a download, `enabled = false` turns it off, and its name is refused with any other source in every layer, an environment variable included. Clones are staged under the data folder, not the config folder. Names are 1-64 letters, digits, `.`, `_` or `-`, not starting or ending with a dot, and two names that differ only by letter case are refused (file systems fold case), as is the official name in another case. A repository's `.imperium/config.toml` cannot set `[plugins]` |
| `memory.enabled` | `true` | Global memory and each environment's `Memory.md` ([17](17-memory.md)) |
| `memory.write.global` | `ask` | Whether agents may save global memories: `auto`, `ask`, or `off`. (`memory.write.project` and `memory.write.project_private` were folded into the environment scope and are ignored in older config files, see [17](17-memory.md#migrating-older-project-memory).) |
| `memory.write.environment` | `ask` | Whether agents may write to an environment's `Memory.md`, which every later session there reads as part of its instructions, so a write shows the whole entry for approval by default ([17](17-memory.md#environment-memory-implemented)) |
| `memory.recall` | `true` | Put the best-matching memories before each message |
| `memory.max_index_tokens`, `memory.max_recall_tokens` | `1500`, `1500` | Budgets for the index in agent instructions and for recalled memories |
| `memory.session_search` | `true` | Index sessions in the background for `session.search`, and offer agents `search_sessions` ([17](17-memory.md#session-search-implemented)) |
| `memory.session_search_scope` | `environment` | Which sessions an agent's `search_sessions` reaches: `environment` (its own environment, or outside any, its folder) or `all` |
| `memory.embedding_model` | empty | Model table id or `<endpoint>:<model>` of an embedding model on an OpenAI-compatible endpoint, for search by meaning; empty searches by keyword only |
| `memory.search_cache` | `false` | Rank `imperium memory search` with a SQLite (FTS5) copy of the memory files under `<data>/memory/index`. Only you can change it ([17](17-memory.md#search-cache)) |
| `memory.cloud` | `allow` | Whether a saved memory may be sent to a hosted service that works on memories, such as a hosted embedding model: `allow` (all but entries marked `share: local-only`), `index-only` (names and descriptions, never the text) or `deny`. It does not change what a cloud chat model is shown in its prompt. Only you can change it ([17](17-memory.md#privacy)) |
| `workflow.enabled` | `true` | Serve workflow packs and project instruction files to agents ([18](18-workflow-contract.md)) |
| `workflow.packs` | none | Workflow folders, such as a clone of Imperium Doctrine. The entry `builtin:imperium-doctrine` names the bundled snapshot and the Imperium adapter pack beside it when present (untrusted, like the default pack); `builtin:agent-custom-workflow` is its deprecated former name and still works, with a notice. Any other `builtin:` name is read as a folder and skipped with a notice. Without the bundled snapshot, a `builtin:` entry is skipped with a notice |
| `workflow.default_pack` | `true` | With no `packs`, use the bundled Imperium Doctrine snapshot (and the Imperium adapter pack beside it, when present) |
| `pack-sources.toml` (own file in the config folder, not a setting) | none | Update sources for policy packs, added with `imperium pack add-source`; read from this file only, never from a project or the environment ([08](08-agent-policy.md#pack-updates)) |
| `policy.personality` | `marcus_aurelius` | The root agent's personality, by id: `<config>/personalities/<id>.md` wins over a workflow pack's `personalities/<id>.md`, then the bundled one. `none` (or empty) turns it off; an id that is not found falls back to `marcus_aurelius` with a notice in the session. Applies to new sessions without a restart ([personalities](08-agent-policy.md#personalities)) |
| `policy.voice_strength` | `on` | `on` adds the workflow pack's voice-strength rules (`personalities/voice.md`) to the selected personality, after the frame's warnings-first and plain-deliverables rules, which still win; `off` leaves the personality alone. Nothing is added when no pack has the file, or when the personality is `none`. Subagents never get it. Applies to new sessions without a restart ([voice strength](08-agent-policy.md#personalities)) |
| `workflow.enforce` | `warn` | `required-before-action` refuses writes and commands until required context is loaded; `warn` and `off` do not |
| `workflow.max_concurrent_runs` | `1` | Workflow runs that execute at once; a further run queues and its wall time starts when it does. Only your own setting: an agent cannot raise it |
| `workflow.resume_on_start` | `true` | Continue a workflow run the daemon was stopped under when it starts again, up to 3 times. A run you stopped stays stopped. With `ratio.secrets` on a run that had begun cannot be resumed. Only your own setting |
| `<config>/mods/<id>/` | none | UI mods (folders with `mod.json`), shown as panels; see [UI mods](06-extensibility.md#ui-mods) |
| `schedules` | none | `[[schedules]]` with `id`, `trigger` (`cron`, `every`, or `at`), `action` (`project` and one of `prompt`, `command`, or `agent` (a message for the project agent), optional `model`, `timeout_s`), `missed`, `overlap`, `notify`, `enabled`, `prefer_quiet` (default `false`: hold a due run until the machine is quiet, for at most `max_defer`, default `2h`, then run anyway) and `conditions = { when_quiet = true }` (wait for a quiet machine however long it takes); see [schedules](14-projects-and-automation.md#schedules). Tasks made in a client (`schedules.create`) are not kept here but in `<data>/schedules/tasks.json`; see [stored tasks](14-projects-and-automation.md#stored-tasks) |
| `web.enabled` | `true` | Offer `web_fetch` and `web_search` to agents (with no search provider, `web_search` tells the agent to ask you to set one up) |
| `web.search` | `local` | **User-only.** `local` (SearXNG on this computer, once you installed it; see [05](05-tools-and-isolation.md#local-search-implemented)), `searxng` (with `web.searxng_url`), `brave`, `tavily`, `kagi`, `exa` (with `web.api_key = { secret = "<name>" }` or the provider's own key below, a keychain secret), or `none`: no provider of its own, so search is off unless `web.search_fallback` names one. New sessions use a change. A reference to a server's (`mcp.…`), a plugin's (`plugin.…`) or one of Imperium's own secrets (`imperium.…`, `api.openai-token`) is left out with a warning in the daemon's log, and `config.set` refuses it. |
| `web.search_fallback` | none | **User-only.** Providers (`local`, `searxng`, `brave`, `tavily`, `kagi`, `exa`) tried in order after `web.search` when it is blocked, fails or finds nothing; the result names the provider that answered. With `web.search = "none"` these alone form the chain ([05](05-tools-and-isolation.md#blocked-pages-and-search-fallbacks-implemented)) |
| `web.local.engines` | `duckduckgo`, `google`, `bing`, `brave` | **User-only.** The engines local search asks. Engines that solve a challenge page, and the Wikimedia ones, are refused |
| `web.local.safe_search` | `off` | **User-only.** `off`, `moderate` or `strict` |
| `web.local.timeout_s` | `3` | **User-only.** Seconds one engine may take, 1 to 30 |
| `web.local.idle_stop_s` | `1800` | **User-only.** Seconds without a search before the server stops; `0` keeps it running |
| `web.brave_key`, `web.tavily_key`, `web.kagi_key`, `web.exa_key` | none | Keychain secrets (`= { secret = "<name>" }`) holding each provider's key; a provider with none uses `web.api_key`. The search API providers are your own accounts: set them up and switch them on yourself. A reference to a server's (`mcp.…`), a plugin's (`plugin.…`) or one of Imperium's own secrets (`imperium.…`, `api.openai-token`) is left out with a warning in the daemon's log, and `config.set` refuses it. |
| `web.archive_fallback` | `false` | When `web_fetch` meets a CAPTCHA or bot-protection challenge, ask the Wayback Machine for a copy (labelled archived, with its date). Sends only the page URL, and only for public pages: never URLs with credentials, single-label or private-network names, private or loopback addresses, or names resolving to them |
| `web.allow_domains` | none | Domains `web_fetch` reads without asking (subdomains included). **User-only:** `config.set` of it, as of every `web` key, is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `web.cache_ttl_s`, `web.cache_max_mb` | `900`, `50` | The longest `web_fetch` reuses a page and the most disk its cache uses; `0` for either turns the cache off, and the lifetime is at most 2592000 (30 days). Pages with cookies, authentication or `no-store`, `private` or `no-cache` are never cached ([05](05-tools-and-isolation.md#fetch-cache-and-robotstxt-implemented)) |
| `web.robots`, `web.robots_unreachable` | `respect`, `allow` | `respect` refuses pages the host's `robots.txt` disallows for Imperium (`off` does not check); `allow` or `deny` what an unreadable file (5xx or no connection) means |
| `web.browser`, `web.browser_path`, `web.headless` | `true`, found automatically, `true` | Browser tools over CDP (Chrome, Chromium, or Edge) with their own profile |
| `web.download_dir`, `web.download_max_mb` | empty, `25` | Where `browser_download` saves files (an absolute folder; empty means a `downloads` folder in the session's scratch folder) and the largest file it saves in MB (`0` turns downloads off, at most 4096); the browser itself never downloads ([05](05-tools-and-isolation.md#fetch-cache-and-robotstxt-implemented)) |
| `media.image` | none | `backend = "openai"` with `endpoint` and `model`, or `backend = "comfyui"` with `comfyui_url` and `workflow`; see [media](09-media-generation.md) |
| `media.speech`, `media.transcription` | none | `endpoint` (an `[endpoints]` entry) and `model`; speech also takes `voice`. `media.transcription` also serves push-to-talk in the app ([voice input](07-desktop-ui.md#attachments-and-voice-input-implemented)) |
| `voice.transcription` | `auto` | Where push-to-talk speech is transcribed: `auto` (see below), `hosted` (the `media.transcription` endpoint) or `local` (a whisper.cpp `whisper-server` the daemon supervises on this machine, [local whisper](07-desktop-ui.md#attachments-and-voice-input-implemented)). Needs a restart |
| `voice.local.binary`, `voice.local.model` | none | The `whisper-server` executable (found on `PATH` when unset) and the ggml model file it loads |
| `voice.local.download` | `false` | With no `voice.local.model`, download `voice.local.model_file` from `voice.local.model_repo` (Hugging Face, defaults `ggml-base.en.bin` from `ggerganov/whisper.cpp`) the first time local transcription is used, into the models download folder. Off: nothing is downloaded |
| `voice.local.gpu` | `auto` | `auto` offloads whisper to the GPU when it has room beside the loaded language models, else it runs on the CPU; `off` always uses the CPU. Its memory is reserved against the language-model budget while it runs, and it stops itself, once idle, when a language model cannot load for lack of that memory |
| `voice.local.threads`, `voice.local.language` | `0`, `auto` | CPU threads (`0` lets whisper.cpp choose) and the language code (`en`, ...) or `auto` |
| `voice.language` | `auto` | The dictation language, a tag such as `de`, or `auto`. Sent with each recording to the local server or the hosted endpoint; `auto` sends none, and the local server then uses `voice.local.language`. An English-only model (`.en.` in its file name) refuses another language. User only |
| `voice.partials` | `auto` | Live provisional text while recording: `on` sends the last 20 s to the local server every 1.5 s. `auto` behaves as `off`; nothing is sent unless `on` and `voice.transcription = "local"`. User only |
| `voice.local.idle_stop_s`, `voice.local.start_timeout_s` | `300`, `120` | Seconds without a recording before whisper-server stops (`0` keeps it running), and seconds it may take to load its model before the start is abandoned |
| `voice.local.convert`, `voice.local.extra_args` | `false`, none | Start whisper-server with `--convert` so compressed audio is decoded by ffmpeg (which must then be installed; the app records WAV and does not need it); extra command-line arguments |
| `phone.bind` | off | Address and port to serve paired phones on, such as `127.0.0.1:7681`; only loopback addresses unless `phone.allow_lan`. A loopback listener is plain HTTP: reach it through an encrypting proxy such as `tailscale serve`; see [mobile](15-mobile-and-remote.md). **User-only:** `config.set` of it (and `imperium config set`) is answered only to a process of the user's own on the local socket, `-32005` otherwise (a token holder over loopback TCP, a paired device, an agent's command, the app's Terminal pane, `imperium --remote`/SSH): change it from a local session on the host. |
| `phone.allow_lan` | `false` | Accept a `phone.bind` other computers can reach, and serve HTTPS and WSS only, with a self-signed certificate (see [mobile](15-mobile-and-remote.md)). Risky on a shared network: the phone must accept the certificate warning, so compare the fingerprint `imperium phone pair` prints first. **User-only:** `config.set` of it (and `imperium config set`) is answered only to a process of the user's own on the local socket, `-32005` otherwise (a token holder over loopback TCP, a paired device, an agent's command, the app's Terminal pane, `imperium --remote`/SSH): change it from a local session on the host. |
| `phone.public_url` | unset | The `wss://` or `https://` address phones reach this computer at, used by `imperium phone pair --qr` when `--url` is not given. Unset, the listener's own address is used. Only you can change it. |
| `pets.enabled`, `pets.pet` | `true`, the mascot if installed, else first found | The pet and which one ([16](16-pets.md)) |
| `pets.folders`, `sleep_after_minutes`, `fidget` | none, `5`, `true` | More folders of Pixel Pets v3 packages; when it sleeps; idle fidgets |
| `pets.behaviours` | `false` | Run the selected pet package's WebAssembly behaviour; the user's alone ([16](16-pets.md#behaviours-of-pet-packages-implemented)) |
| `isolation.tier` | unset: `os` where the OS sandbox works, else `policy` | Where agents' commands run: `policy` (tier 0), `os` (bubblewrap or Seatbelt), or `container` ([tiers](05-tools-and-isolation.md#isolation-tiers)). Unset, the daemon probes at start and uses `os` on Linux with working bubblewrap and on macOS; elsewhere (Windows, bubblewrap missing or refused its namespaces) it falls back to `policy`, and each session shows a notice naming the reason ([the default tier](05-tools-and-isolation.md#the-default-tier)). A set value is kept as written, with no probe or notice. Bubblewrap is used only as a root-owned program at `/usr/bin/bwrap`, `/bin/bwrap` or `/usr/local/bin/bwrap`, never through `PATH`: with it installed elsewhere (NixOS, Linuxbrew), an unset tier resolves to `policy` and a set `os` refuses every command, naming those paths. **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `isolation.os_backend` | `bwrap` | What the OS tier uses on Linux: `bwrap` (bubblewrap) or `landlock` ([05](05-tools-and-isolation.md#isolation-tiers)). **User-only**, like the other `isolation.` keys. |
| `isolation.container_runtime`, `container_image`, `network` | `docker`, `ubuntu:24.04`, `true` | Container tier settings; `network = false` cuts sandboxed and container commands off the network. `imperium sandbox exec --backend container` uses the runtime and an image you set yourself (the default image does not count) and takes its network from `--network`, not from `network`. **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `permissions.mode` | `default` | The [permission mode](05-tools-and-isolation.md#permission-modes-implemented) sessions people start begin in: `ask` (ask before anything not read-only, ignoring allow rules), `default` (the rules decide), `auto` (like `default`, but a classifier may let a call that would ask run; see [auto mode](05-tools-and-isolation.md#auto-mode-implemented)), `accept_edits` (file edits run without asking), `plan` (read and plan only), `dont_ask` (never asks: what would ask is refused), or `full` (everything runs except what deny rules or the safety floor stop; the floor is a best-effort guard against destructive commands and secret-file writes that applies everywhere, unattended sessions' pre-approved tools included, but is not a security boundary). Each session changes its own (`session.control` `set_permission_mode`, `/mode` in the CLI, the selector in the session footer); unattended sessions (schedules, project agents, auto-fix) start in `default`; ask rules ask every time in every mode. Applies without a restart, to sessions created from then on. **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `permissions.subagent_push` | `deny` | What a subagent's `git push` (any spelling) does: `deny` refuses it in every permission mode with a reason pointing at the root agent, `ask` puts each push to the user. The root agent is not affected, and neither are auto-fix sessions, which are root sessions ([git rules](05-tools-and-isolation.md#git-rules-implemented)). Applies to sessions started afterwards. **User-only:** `config.set` of it is answered only to the user's own process on the local socket, since `ask` widens what agents may do; an environment's configuration file cannot set it. |
| `permissions.read_only_commands` | `false` | The [read-only command set](05-tools-and-isolation.md#the-read-only-command-set) (`ls`, `cat`, `grep`, `git status`, ...) runs without a rule; its path arguments are still checked (a secret or credential path asks, a `Read` deny refuses). Applies to sessions started afterwards. **User-only:** `config.set` from anyone but the user's own process is refused with `USER_ONLY_SETTING` (`-32013`), and the floor refuses an agent's `imperium config set` of it. |
| `permissions.check_redirect_targets` | `false` | A command that redirects to or from a file may match an allow rule once every target passes the `Edit` or `Read` check ([rules](05-tools-and-isolation.md#rules)). Applies to sessions started afterwards. **User-only**, as above. |
| `permissions.accept_edits_commands` | `false` | `accept_edits` also runs in-scope `mkdir`, `touch`, `mv`, `cp`, `rm`, `rmdir` and `sed -i` substitutions without asking ([limits](05-tools-and-isolation.md)); on Windows these still ask. **User-only**, as above. |
| `permissions.auto.classifier` | `v1` | Which auto-mode classifier decides: `v1` lets a call run or asks you, `v2` lets it run or refuses it and tells the agent why ([version 2](05-tools-and-isolation.md#classifier-version-2)). Applies to sessions started afterwards. **User-only**, as above. |
| `permissions.auto.classify_all_shell` | `false` | `v2` only: no allow rule lets a command run without the classifier while the session is in `auto`. Applies to sessions started afterwards. **User-only**, as above. |
| `permissions.auto.hard_deny`, `soft_deny`, `allow`, `environment` | `["$defaults"]` | `v2` only, set in the file: the rules the classifier judges by, in plain words; `"$defaults"` stands for the built-in entries, and a list without it replaces them ([the lists](05-tools-and-isolation.md#classifier-version-2)). `imperium auto-mode config` prints the result. **User-only**, as above. |
| `permissions.auto.flagged_model` | unset | A model without refusals, by model table id or `<endpoint>:<model>`, that each session may ask you to accept as the auto-mode classifier. **User-only:** only you can set it ([05](05-tools-and-isolation.md)). |
| `permissions.auto.model`, `timeout_s`, `max_fallbacks`, `cooldown_s` | none, `20`, `3`, `300` | The classifier of the `auto` permission mode ([auto mode](05-tools-and-isolation.md#auto-mode-implemented)): the model table `id` or `<endpoint>:<model>` of the model that classifies (empty: routing picks the cheapest basic-tier model, on this machine when the session's model runs here; a hosted row is refused for a local session and the user is asked); seconds one classification may take; consecutive asks or errors after which it rests; seconds it rests, during which every call asks. Applies to sessions started afterwards. **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `permissions.grants`, `permissions.rules` | none | Path grants outside environments (`{ path, mode }`, mode `read` or `read_write`) and allow / ask / deny rules (`{ tool, pattern, action }`) for every environment; edited in Settings → Permissions ([permissions](05-tools-and-isolation.md#permissions)). **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `permissions.allow`, `permissions.ask`, `permissions.deny`, `permissions.additionalDirectories` | none | Claude Code's three rule lists (`Bash(npm test *)`, `Read(~/.cargo/**)`, `WebFetch(domain:docs.rs)`, `mcp__github__get_*`) and its folder list, read from the user file beside the older `rules` (a project's `.imperium/config.toml` may add `ask` and `deny` only, and its `.claude/settings.json` its `permissions.ask` and `permissions.deny`). They decide calls together with the older `rules` (converted to the same grammar): deny, then ask, then allow, across every scope ([rules](05-tools-and-isolation.md#rules)), and `imperium permissions migrate --dry-run` prints how the older rules convert and lists these, each checked (see [permission rules, old and new shape](#permission-rules-old-and-new-shape)). A rule is kept as the text written; one that does not parse is reported, never turned into a looser one. **User-only:** as for `permissions.rules`. |
| `permissions.needs_review` | none | Allow rules converted from an older rule that would allow more in the new grammar (a `*` inside a word crosses spaces) or would let a command run any code (an interpreter, a shell, a wrapper, a runner, or every command). They are kept here, listed by the migration report, and **not applied** until you move one to `permissions.allow` or narrow it. |
| `budgets.week_start`, `budgets.month_start_day`, `budgets.thresholds` | `monday`, `1`, `[50, 80, 100]` | When weekly budgets start (a day name) and monthly ones reset (1 to 28), at local midnight; the percentages that alert for budgets without their own ([budgets](#budgets)) |
| `budgets.limits` | none | Token and cost budgets (`{ id, name, scope, target, window, tokens, cost_usd, thresholds, action }`); edited in Settings → Budgets ([budgets](#budgets)) |
| `projects` | none | `[[projects]]` with `path`, `agent` (run a project agent), `agent_model`, `max_sessions` (2), `max_sessions_per_day` (20), `prefer_quiet` (default `true`: the agent's sessions get their brief only when the machine is quiet, for at most `max_defer`, default `2h`) |
| `load.sample_s`, `load.settle_s` | `5`, `60` | How often (seconds) the daemon looks at the machine for the [load view](14-projects-and-automation.md#quiet-periods), and how long it must look calmer before the level drops (so a pause between two of your messages is not quiet) |
| `load.busy_cpu_pct`, `load.saturated_cpu_pct` | `70`, `95` | Overall CPU use (percent) at which the machine counts as busy, and as saturated; not counted while a background session is working |
| `load.busy_free_ram_mb`, `load.saturated_free_ram_mb` | `1024`, `512` | Available memory (MiB) below which the machine counts as busy, and as saturated; keep the busy value below `runtime.llamacpp.ram_headroom_mb` (2048), which model placement leaves free, or a machine with models loaded would never read quiet |
| `load.saturated_swaps_per_min` | `3` | Local models swapped out in the last minute at which the machine counts as saturated; `0` ignores swaps |
| `load.interactive_hold_min` | `5` | Minutes after one of your sessions last used a local model during which background work may not swap that model out |
| `github.watch` | none | `[[github.watch]]` with `repo` (`owner/name`) and `project` (a local clone whose `origin` is that repository) |
| `github.autofix.enabled` | `false` | Fix the user's pull requests whose checks fail ([auto-fix](14-projects-and-automation.md#github-auto-fix)) |
| `github.autofix.push` | `ask` | `ask` queues an approval before each push; `auto` pushes without asking. **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `github.session_gh` | none | Ids of environments whose sessions keep the GitHub CLI's login. Every other environment's commands drop `GH_TOKEN`, `GITHUB_TOKEN` and `GH_CONFIG_DIR`, and the OS sandbox hides `gh`'s config folder ([auto-fix](14-projects-and-automation.md#github-auto-fix)); setting it hands those sessions the login. **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `github.automerge.allowed` | `true` | `false` refuses every request to turn on GitHub's auto-merge from the desktop app. User config only: a project's file is never merged as settings. It never turns anything on ([auto-merge](05-tools-and-isolation.md#auto-merge-the-desktop-app-alone-implemented)). **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `github.automerge.default_method` | `squash` | `squash`, `merge` or `rebase`: the method the pull-request card preselects when the repository allows it, otherwise the first allowed of `squash`, `merge`, `rebase`. A preference only, never "on"; user config only |
| `terminal.enabled` | `true` | `false` refuses every new terminal of the desktop app's Terminal panel. Read without a restart; user config only: a project's or environment's `.imperium/config.toml` cannot set it. Changing it (`config.set` or `imperium config set terminal.*` or `unset`) needs the user's own process on the local socket, the same grant check as a plugin approval (`peer::may_grant`): a token holder over loopback TCP, a paired device, an agent's command (it carries the spawn mark) or SSH gets `-32005` (and, as for every method, params that are not an object get `-32602`: [02](02-architecture.md#protocol)). The command-line client run from your own terminal passes, but not one run in the app's own Terminal pane: that shell carries the spawn mark, so the grant check refuses it like an agent's command; an agent that runs `imperium config set terminal.*` is asked about it first (the agent floor), like `extensions.plugin_dirs` |
| `terminal.shell` | none | The program a terminal runs and its arguments, such as `["/usr/bin/fish", "-l"]`. Empty: the account's shell (when `/etc/shells` lists it, else `$SHELL` when listed, else `/bin/sh`) as a login shell on macOS and Linux; on Windows PowerShell 7 from its install folder or App Paths key, else Windows PowerShell, else `cmd.exe` (never `ComSpec` or a `PATH` search). A bare name is looked up on `PATH`, skipping empty and relative entries and entries inside the session's folders. User config only, read without a restart. The shell gets the daemon's environment minus `ENV`, `BASH_ENV`, `ZDOTDIR`, `PROMPT_COMMAND`, `NODE_OPTIONS`, `PYTHONSTARTUP`, `PERL5OPT`, `RUBYOPT`, `JAVA_TOOL_OPTIONS`, `LD_*`, `DYLD_*`, `GIT_CONFIG*` (git's injected configuration) and the daemon's `IMPERIUM_*` variables (`IMPERIUM_HOME` stays); the list is not exhaustive. Its `PATH` keeps only absolute entries (empty and relative ones, which a shell would search from the repository, are dropped). On Windows it also gets `NoDefaultCurrentDirectoryInExePath=1`, so `cmd` and `CreateProcess` do not look for a bare program in the working folder first. It gets `TERM=xterm-256color`, `COLORTERM`, `TERM_PROGRAM=Imperium`, `IMPERIUM_SESSION_ID` and the spawn mark `IMPERIUM_SPAWNED_BY_DAEMON=1`; it runs as you, outside every isolation tier and permission rule |
| `github.autofix.max_attempts_per_pr` | `3` | Stop after this many wakes per pull request that did not end in a push the user accepted (failing commits for Fix CI, every review and conflict wake too) |
| `github.autofix.poll_s` | `120` | Polling interval in seconds (at most 60 while a client shows the pull-request card) |
| `github.autofix.model` | default model | Model for the sessions auto-fix starts |
| `github.autofix.responders` | `["fix_ci", "address_review", "resolve_conflicts"]` | Which kinds of wake exist at all. A pull request's own auto-fix switch (the card's *Fix CI, review comments and conflicts*) then turns them on for that pull request: a wake needs both. `fix_ci` (a failing commit wakes the bound session), `address_review` and `resolve_conflicts` (a pull request GitHub reports as conflicting with its base branch wakes it to merge the base in) are all built ([review-comment wake](14-projects-and-automation.md#review-comment-wake-implemented-stage-7-protocol-063), [conflicts](14-projects-and-automation.md#merge-conflicts-the-review-hook-event-and-evaluating-a-model-implemented-stage-9)) |
| `github.autofix.comment` | `ask` | `ask`: a reply to a review thread waits until you approved its exact text (which you may edit); `auto`: replies are posted without asking, so a reviewer can steer the session into reading a file and have it posted publicly (a reply that looks like a key or token still asks) ([replies](14-projects-and-automation.md#replies-fix-ci-on-the-wake-path-and-the-budget-implemented-stage-8-protocol-064)). **User-only:** `config.set` of it is answered only to the user's own process on the local socket, `-32005` otherwise, since it widens what agents may do ([05](05-tools-and-isolation.md)); on a server it stays open. |
| `github.autofix.comment_replies_per_hour` | `6` | Replies per pull request per hour; more are held (not posted) |
| `github.autofix.budget_usd_per_day` | `0` (no limit) | What auto-fix wakes and the sessions auto-fix starts may spend per local day on models with prices; once spent, nothing is woken until the next day |
| `hooks` | none | `[[hooks]]` entries with `event`, optional `matcher`, `timeout_s`, and either `command` or `url` (an HTTP hook, with optional `headers` whose values may use `${secret:name}` from the keychain); see [hooks](06-extensibility.md#hooks) |
| `harness.settings."<package>".<key>` | none | Short text values (at most 4 KiB each) a Ratio package reads with `meta.setting(key)`, by the package's qualified name, such as `[harness.settings."user:consul"] calculator = "mcp__calc__eval"`. Read from your own config only: an environment's `[harness]` is ignored with a notice, and an authored package gets none. A harness profile's `harness_settings` add to these for that agent only ([06](06-extensibility.md#named-agents-implemented)). `[harness]` is one table for two things whose keys do not overlap: the small-model aids above and the Ratio harness keys (`settings`, `select`, `offered`), as Ratio's specification names them. Like `ratio.*`, only your own process changes them through `config.set` |
| `harness.select` | `native` | The harness **code mode** runs (`std:default` when unset or `native`): a harness profile, a package or the absolute path of a `.ratio` file ([selecting a harness](03-agent-engine.md#ratio-harness-selection-implemented), [session modes](03-agent-engine.md#session-modes-chat-and-code-implemented)). Chat mode, the default in the Home environment, does not run its harness but keeps the `model`, `tools` and instructions of a profile it names. Needs `ratio.enabled`. Your own config only; Settings → Agents edits it as *Default profile*, and new sessions use a change at once (the desktop's new-session picker starts on it, and a pick there is for that session only) |
| `harness.offered` | `["std:*"]` | The packages a model may name (`spawn_agent`'s `harness`, `run_harness`): qualified names, or a source prefix ending in `*` (`user:*`, `plugin:p/*`); a bare `*` names nothing. A model never names a file or a profile. Your own config only |
| `ratio.enabled` | `true` | Whether an agent may run a harness written in Ratio instead of the native loop, headless runs included. On by default; `enabled = false` refuses every harness. Only your own config turns it back on: an environment's `.imperium/config.toml` can only turn it off (the other keys below narrow as their rows say; `ratio.trusted_projects`, `ratio.authored`, `ratio.secrets`, `ratio.log_level`, `ratio.live_view_rate` and every `[harness]` key are ignored with one notice per key). The Ratio packages in `<config>/harnesses/` run with your trust, so file tools never write there and a command that names the folder is asked about. Settings → Agents edits it as *Ratio profiles*; new sessions use a change at once |
| `ratio.trust` | `ask` | What a package's trust sites do (Ratio chapter 03): `allow`, `ask` or `deny`. An environment can only make it stricter. In a run nobody can be asked, so `ask` refuses a package that has trust sites, except the ones that ship with Imperium and Ratio |
| `ratio.limits` | `steps = 5000000, heap_mb = 64, call_depth = 512, depth = 8, width = 16, tool_calls = 500, min_reply_tokens = 256` | The interpreter's limits for one harness turn (`steps`, `heap_mb` and `call_depth` apply now, clamped to Ratio's maxima). An environment can only lower each |
| `ratio.secret_paths`, `ratio.secret_commands` | empty | Path globs whose contents, and command prefixes whose output, are secret (read by later RatioHost stages). An environment can only add entries |
| `ratio.secrets`, `ratio.log_level`, `ratio.live_view_rate` | `{ enabled = false }`, `info`, `10` | Read and kept for the RatioHost stages that use them; your own config only |
| `ratio.authored` | `{ enabled = false, contained_budget = { tokens = 50000, model_calls = 20, wall_s = 120 } }` | With `enabled = true`, the root agent has `write_harness` and `run_harness`: its model writes Ratio harnesses and runs them, or offered packages, with no tools, on its own model and within `contained_budget` for each run, or with its own tools once you approve that version. A hosted model needs `provider_tools = false` on its row or endpoint to run one contained ([harnesses a model writes](03-agent-engine.md#harnesses-a-model-writes-implemented-in-part)). Needs `ratio.enabled`. New sessions use a change; evaluations never have the tools. Your own config only |
| `ratio.trusted_projects` | empty | Project folders whose `.imperium/harnesses/` packages load as `project:<name>` (RatioHost stage 9). Your own config only; `config.set` of it is answered only to the user's own process |
| `limits.mode` | `"enforce"` | What happens when a process Imperium started reaches its cap: `"enforce"`, `"warn"` or `"off"` (no caps; the watchdog keeps its own switch). Only you can change it (see [resource caps](05-tools-and-isolation.md#resource-caps-implemented-in-part)); a project's file and an environment variable can only move it towards `enforce`. The caps apply to commands, stdio MCP servers, command hooks, browser processes and daemon tools. If the daemon cannot set up resource caps at all, `"enforce"` refuses to start stdio MCP servers and the browser, and commands, hooks and daemon tools run without caps; `"warn"` and `"off"` start all of them without caps. `imperium limits status` then shows why the setup failed and what is refused or runs without caps. The setup is not tried again while the daemon runs: restart Imperium, or set `"warn"` |
| `mcp.servers.<name>.limits.memory_mb`, `.processes` | unset | Optional process caps for a local stdio connector. Set them in your user file. Each number takes priority over the corresponding `limits.mcp.servers."<name>"` value and the class default. The minimum is 64 MiB for memory and 8 for the process count. On a server set by `url` they are ignored with a warning, because it has no process on this machine; the rest of the file still applies. |
| `limits.<class>.memory_mb`, `.processes`, `.cpu_percent` | `"auto"`, `"auto"`, `0` | Caps of one unit of a class: `commands`, `mcp`, `hooks`, `browser` or `internal`. Memory and processes are `"auto"` or a number (at least 64 MiB, at least 8); CPU is 0 (no cap) or 5 to 100 percent of the whole machine, not enforced on macOS or on Linux without a cgroup. Named servers (`limits.mcp.servers."<name>".memory_mb`) and one environment's commands (`limits.environments."<id>".commands.memory_mb`) are edited in the file |
| `limits.session.memory_mb`, `.processes`, `limits.total.memory_mb`, `.processes` | `"auto"` | Caps of every unit of one session together, and of all of them |
| `limits.models.mode`, `limits.models.margin_mb` | `"warn"`, `2048` | Local model servers' own mode (`"enforce"`, `"warn"` or `"off"`) and the margin added to their cap, which is 1.5 times the planner's estimate plus the margin. It stays `warn` until the evidence in [resource caps](05-tools-and-isolation.md#moving-model-caps-to-enforce) exists |
| `limits.watchdog.enabled`, `limits.watchdog.reserve_mb` | `true`, `"auto"` | The low-memory watchdog's switch and the free memory it keeps (8% of RAM, at least 2 GiB) |

`sessions.requests` (on by default) keeps every request of your messages until it is settled; off records, adds and holds back nothing.

Remote access through the relay has no setting: there are no `remote.*` relay keys. Its switch is a
signed state file, turned on and off by `imperium phone away` (see [mobile](15-mobile-and-remote.md#remote-access-through-the-relay)).

`profile.select` and `profile.offered` are the names of what was `harness.select` and `harness.offered`.
The old names still work. When both are set the new one wins with a warning, and writing either
writes `profile.*` and removes the old key. Only your own settings set them.

### How an environment's sessions start

An environment's own record (Environment window, or `imperium env sessions <env>`, not a config
key) can name how a session **you** start there begins: `mode` (`chat` or `code`), `profile` (as
`harness.select` takes it; `native` for none) and `code_mode` (`on`, `off`, or `auto` for local
models only). A pick made for one session wins over the environment, the environment over your
settings, and those over the built-in default; a value left unset follows your settings.

```sh
imperium env sessions Work --mode code --profile consul --code-mode auto
imperium env sessions Work --code-mode follow
```

It is your own record: an agent, a mod, a paired phone and a project's `.imperium/config.toml`
cannot set it, and a profile that does not resolve is refused when you save it. With `ratio.enabled`
off, or a profile that no longer resolves, the session starts in chat with a notice; a start that
names `code` mode is refused instead. `code_mode = on`
without the worker says so in the session instead of failing it. A running or resumed session keeps
what it recorded.

`profile.remote` (default `["shipped"]`) lists what a paired phone or another computer may choose as a
new session's profile: `shipped` (the packages that came with the app and are not replaced by a folder
of yours), qualified names (`user:mine`) and source prefixes (`plugin:p/*`); an empty list accepts none.
Accepting a profile accepts the model it names, too. Only your own settings set it.

Configuration is read when the daemon starts; restart it after editing.

### Permission rules, old and new shape

`[permissions]` still reads the older `rules = [{ tool, pattern, action }]` and also reads Claude
Code's `allow`, `ask` and `deny` lists and `additionalDirectories` (the user file; an
environment's rules in `environments.json` stay in the older shape for now). Evaluation still
uses the older shape; the new lists are read, kept as written, and reported.

`imperium permissions migrate --dry-run` reads your configuration, your environments and each
local environment's own files, writes nothing, and prints:

- each older rule as the rule string it converts to (`run_command` `cargo test` becomes
  `Bash(cargo test *)`; `read_file`, `list_dir`, `glob` and `grep` become `Read`, `write_file`
  and `edit_file` become `Edit`; an absolute path gains `//`). An allow on `list_dir`, `glob` or
  `grep` is held, not converted, since `Read` also shows file contents; an allow on `read_file`
  becomes `Read`, which also lists and searches, and one on `write_file` or `edit_file` covers
  both. A deny or ask rule always matches at least what it
  matched before: a command pattern ends in a `*` that reaches the rest of the line (`rm -?f`
  becomes `Bash(rm -*f)` and `Bash(rm -*f *)`), a file name without `/` becomes `//**/name` (any
  folder, as before), and a tool `*` becomes both the path rules and the command rule;
- every allow rule held back as "needs review, not applied": a `*` or `?` inside a word (Claude
  Code's `*` crosses spaces, so the rule would allow more), a program that runs any code (an
  interpreter, a shell, a wrapper, a runner), an allow for every command, a path pattern whose
  meaning differs between the grammars, and a path allow that is not a folder ending in `/**`
  (Claude Code's path patterns also match everything under what they name). This stage only
  prints them; once the migration writes, they will be kept in `permissions.needs_review` and do
  nothing until you accept or narrow them;
- your own `allow`, `ask`, `deny` and `additionalDirectories` entries, each rule read as Claude
  Code reads it: one that does not parse is listed as not valid and is never applied;
- each relative path anchored to an environment's first folder (`src/**` becomes `/src/**`), and
  each environment allow that used to override a stricter global deny or ask and now loses to it;
- what a project's `.claude/settings.json` adds: its `permissions.ask` and `permissions.deny`; its
  `permissions.allow` is read and held, never applied from this read; its `additionalDirectories`,
  `defaultMode` and `hooks` are ignored and listed. A file that is not valid adds nothing, so the
  ask and deny rules it meant to add are not in force, and it is named here and among the
  environment's refused lines;
- every change to what runs unasked, with the setting that turns it on.

A deny or ask rule that cannot be written exactly is widened to the whole tool, never dropped; an
allow rule that cannot be read with certainty is held, never guessed.

Two differences come from how a command line is read rather than from the rules. The older rules
never allowed a line with a redirect or a command substitution; the new allow rules can, and
stopping a redirect into a file is `permissions.check_redirect_targets`' job. The older engine
also split a line at `;`, `&` and `|` inside quotes, so a deny on `rm` caught
`echo "a; rm x"`; the new reader keeps quoted text as one argument, which runs nothing.

## Initiative

`[initiative]` limits what persistent agents do on their own
([14](14-projects-and-automation.md#initiative-implemented)); each agent chooses `off` (the
default), `suggest` or `act` for itself.

| Key | Default | Meaning |
| --- | --- | --- |
| `initiative.review_every_min` | `240` | Minutes between an agent's reviews of its environment |
| `initiative.idle_min` | `10` | Minutes the user's sessions in the environment, and their chat with any of its agents, must have been quiet before an agent looks |
| `initiative.digest_every_hours` | `24` | Hours between work-left digests (part of a review); `0` turns them off |
| `initiative.max_suggestions` | `5` | Suggestions one review may make |
| `initiative.max_sessions_per_day`, `initiative.max_concurrent` | `2`, `1` | Sessions an agent in `act` may start per day and at once (each agent has its own count) |
| `initiative.poll_s` | `60` | Seconds between the daemon's looks at which agents are due (it does nothing in between) |
| `initiative.review_timeout_s` | `1800` | Seconds a review may take before the agent is stopped (it stays restricted until its turn ends) |
| `initiative.read_forge` | `true` | Show a review the open issues and pull requests of the GitHub repositories the environment's folders have as `origin`, read with the daemon's GitHub access before the review starts; their text is untrusted data and work from it is suggested, never started by the agent ([14](14-projects-and-automation.md#initiative-implemented)) |
| `initiative.forge_max_items` | `15` | Most issues and pull requests one review is shown, from all the environment's repositories; `0` shows none |

## Budgets

Budgets put limits on model usage over a window and alert as it fills up. The daemon records
every model call a session makes (subagents included) by local day, environment, and model spec
in `<data>/usage.json`, keeping 400 days, so windows and alerts survive restarts.

```toml
[budgets]
week_start = "monday"     # weekly windows start at local midnight on this day
month_start_day = 1       # monthly windows reset on this day of the month (1 to 28)
thresholds = [50, 80, 100]
limits = [
  { id = "all-month", scope = "global", window = "monthly", cost_usd = 50.0, action = "ask" },
  { id = "work-week", name = "Work", scope = "environment", target = "<environment id>", window = "weekly", tokens = 5000000, action = "block" },
  { id = "router-day", scope = "endpoint", target = "openrouter", window = "daily", cost_usd = 5.0, thresholds = [80, 100] },
  { id = "big-model", scope = "model", target = "openrouter:anthropic/claude-sonnet", window = "monthly", tokens = 20000000 },
]
```

- **Scope:** `global` counts every call; `environment` the calls of sessions in one environment
  (`target` is its id); `endpoint` the calls to one endpoint (`target` is its name, such as
  `openrouter` or `llamacpp`); `model` the calls to one model (`target` is its spec,
  `<endpoint>:<model>`); `source` the calls that come through an entry point rather than from
  a session (`target` is `api`, the [OpenAI-compatible API](04-models-and-routing.md#openai-compatible-local-api-implemented),
  whose calls also count toward `global`, `endpoint`, and `model` budgets). A used-up `source`
  budget that asks or blocks refuses API calls with a `429` error.
- **Window:** `daily`, `weekly`, or `monthly`, in the daemon machine's local time.
- **Limits:** `tokens` counts prompt plus completion tokens; `cost_usd` counts calls to models
  with prices ([pricing](04-models-and-routing.md)). Local models have no price, so they count
  tokens only, unless one is configured for them. With both limits, whichever is further along
  counts. Each budget needs at least one.
- **Alerts:** each threshold (a percentage, default 50, 80, 100) alerts once per window; a call
  that crosses several sends one alert for the highest. Alerts go to every client as
  `budgets.alert`; the desktop shows them as notifications (Settings → Notifications).
- **Action** when a budget is used up: `warn` (the default) only alerts; `ask` makes each new
  turn in the scope ask first (`session.send` fails with `-32008` until it is repeated with
  `confirm_budget`); `block` refuses new turns in the scope until the window resets. The check
  also runs before every model call, every compaction (automatic, manual, and on a model switch)
  and every subagent spawn, against the model that call uses, so a budget used up in the middle
  of a turn stops the next call there (the turn fails with the budget message), a subagent on a
  blocked endpoint or model is refused, and steering a running turn is gated at its next call.
  Compaction summaries are counted in the usage (they are paid calls); the short title calls are
  neither gated nor counted. A budget that asks pauses the agent with a permission request
  (an unattended session's waits in the approvals queue like any other), once per budget, per
  session, and window: parallel subagents raise one prompt, and with several used-up budgets that
  ask, each one is asked. The approval (or `confirm_budget`) is held in the daemon's memory, so a
  restart asks again, and it ends when the window rolls over. It is not skipped by allow rules,
  the `full` permission mode, or pre-approved tools, and declining fails the turn. A call already
  running finishes. Scheduled runs
  and project-agent briefs in a scope that asks or blocks do not start.

`budgets.get` returns the budgets and where each stands, `budgets.set` replaces them (applied at
once; budgets without an id get one), and `budgets.usage` returns usage by day with the top
environments, endpoints, and models for the Usage panel ([07](07-desktop-ui.md#budgets-and-usage-implemented)).

## Knowledge agents

`[knowledge]` controls [knowledge agents](21-knowledge-agents.md): finished read-only subagents kept
so that other agents can ask them questions. Stages 1 and 2 are implemented. The settings are read when a session starts: a
change applies to new sessions, not to running ones.

| Key | Default | Meaning |
| --- | --- | --- |
| `knowledge.enabled` | `true` | Offer `keep_as_knowledge` to the root, `spawn_agent`'s `knowledge` and the question tools; `false` turns the feature off |
| `knowledge.max_per_session` | `4` | Most knowledge agents one session keeps; promoting another is refused with the list, oldest asked first |
| `knowledge.parallel_answers` | `2` | Forks answering one knowledge agent's questions at once on a hosted model; a local model always answers one at a time |
| `knowledge.answer_max_steps` | `6` | Most model calls one answer may make |
| `knowledge.max_questions_per_turn` | `20` | Most questions one agent may ask in one turn |
| `knowledge.answer_reserve` | `0.25` | Share of its model's window a kept conversation must leave free for answers (a conversation is never compacted to make it fit) |
| `knowledge.slot_cache_share` | `0.5` | Share of the saved-slot cache (`swap_cache_mb`) the saved slots of one session's local knowledge agents may take together; promoting another is refused past it. `swap_cache_mb` stays the global cap over all sessions |
| `knowledge.stale_threshold` | `0.3` | Share of a card's file sources that changed since they were read, above which answers are marked degraded |
| `knowledge.default_timeout_s` | `300` | How long a question waits for its answer unless the call asks for another time (at most 600); the wait pauses while the session is stopped |

`routing.knowledge_model` (above) names the model such agents prefer.

## Secrets

API keys, OAuth tokens, and pairing keys are stored in the OS keychain (Windows Credential
Manager, macOS Keychain, Secret Service on Linux) through the `keyring` crate; Linux without a
Secret Service uses [an encrypted file](#encrypted-file-fallback-implemented). Config files
reference secrets by name only:

```toml
[endpoints.openrouter]
base_url = "https://openrouter.ai/api/v1"
api_key = { secret = "openrouter" }   # resolved from the keychain
```

A Hugging Face token for gated or private models is read from `HF_TOKEN`, or else from the
secret named `huggingface`. The [OpenAI-compatible API](04-models-and-routing.md#openai-compatible-local-api-implemented)'s
bearer token is the secret `api.openai-token`, made on first use by `api.token`; it is shown
and rotated only there (Settings → API, `imperium api token`) and is never written to the config
file, the data folder, or the logs.

Secret names are 1–64 characters of lowercase letters, digits, `.`, `_`, and `-`, starting
with a letter or digit. `imperium secret set <name>` (value from standard input, or a
prompt without echo) and `imperium secret delete <name>` write the secret store directly (keychain, or the encrypted file below); the
`secret.*` protocol methods arrive with the desktop settings UI.

A plugin installed from a marketplace or by an agent keeps the values its servers' `${VAR}`
need as the secrets `plugin.<plugin>.<var>` (lowercased, at most 64 characters in all), set
with `plugins.set_secret` and removed with `plugins.delete_secret` or `plugins.uninstall` with
`delete_secrets`; see [06](06-extensibility.md#plugin-marketplaces). The value is read when a
session starts and goes into that server's environment, headers or URL only.

### Directory secrets (implemented)

For a server, `secrets.store = "directory"` reads each secret from a file instead of a keychain:
the secret `x` is the file `<secrets.directory>/x` (default `/run/secrets`, where Docker mounts
its secrets). Both settings, and `github.token_source`, are read only from your own
`config.toml` and from the environment (`IMPERIUM_SECRETS__STORE`,
`IMPERIUM_SECRETS__DIRECTORY`, `IMPERIUM_GITHUB__TOKEN_SOURCE`); a project's files are not
settings layers, and the app settings file is ignored for them with a warning. They are not
offered by `config.set`.

- **Reading.** The name is validated as for every secret, so it cannot leave the folder. The file
  must be a regular file, opened in one step without following a link (`O_NOFOLLOW` on Unix,
  `FILE_FLAG_OPEN_REPARSE_POINT` and a check of the opened handle on Windows, so a symbolic link
  or junction swapped in is refused), so a link, a FIFO or a folder is refused; Windows device
  names (`con`, `nul`, `prn`, `aux`, `com1`-`com9`, `lpt1`-`lpt9`, with or without an extension)
  are refused as names on Windows. The file is at most 64 KiB, UTF-8; one trailing newline is removed; an empty file is "not
  stored". It is read at each load, so replacing a file and restarting the stack is enough. There
  is no fallback: a name with no file is not stored, never looked up in a keychain or
  `secrets.enc`. Errors and logs name the secret and never its content, and the folder is never
  listed. The daemon warns, once per secret, when a file is accessible to group or others (use
  `chmod 400`, owned by the daemon's user).
- **No writes.** Storing or deleting a secret fails with `-32010` (`feature: "secret_write"`,
  `secret: <name>`) and the text "secrets on this server are Docker secrets: add the file
  `<name>` to the stack's secrets and restart"; nothing is written to the folder, the keychain,
  the encrypted file or the data folder. This covers `plugins.set_secret`,
  `plugins.delete_secret`, `mcp.save` and `mcp.install` with secret values, `models.add_endpoint`
  with an API key, `api.token` with `rotate`, and `imperium secret set` and `delete` (which
  follow the daemon's `secrets.backend` record, `directory`, and fail before reading a value).
  `plugins.uninstall` with `delete_secrets` uninstalls and says the secrets were left;
  `mcp.remove` with `forget_secrets` removes the connector from the config and leaves its secret
  files (the daemon logs that it did).
  `mcp.login` is `-32010` (`feature: "mcp_login"`) on a server or over this store, and
  `mcp.logout` has nothing to remove. A remote MCP server that takes a static token gets it from
  a file through `bearer_secret` or `secret_env`.
- **The API token** is the file `api.openai-token`; a missing file leaves the OpenAI-compatible
  API off rather than minting one.
- **GitHub.** With `github.token_source = "secret"` the daemon's own GitHub requests use the
  secret `github.token` (and no `gh` login or `GH_TOKEN`); the default `gh` is unchanged. Agents'
  commands never receive it.
- **Not built.** Ratio's own key and anchor ([below](#ratio-state-in-the-secret-store-implemented))
  are written through the secret store and are not available over this store; nothing the daemon mints (such as MCP sign-in tokens) is kept.

### Ratio state in the secret store (implemented)

A session that runs a Ratio harness keeps state that resumes after a restart. The secret store
holds two entries for all of it, however many sessions and subagents there are:

| Entry | Holds |
| ----- | ----- |
| `imperium.ratio.tape-key` | The user's Ratio key, made on first use. The keys that seal the files below are derived from it (HMAC-SHA-256, one per purpose) |
| `imperium.ratio.anchor.<id>` | One for each data folder: the SHA-256 of the newest version of the data folder's sealed table of store heads, so an older copy of the table that is put back is not accepted. Made when a harness first saves state |

The data folder holds the rest, sealed with XChaCha20-Poly1305: each session's secret key in
`sessions/<id>.agents/ratio-key.sealed`, and every session's store heads in `ratio-heads.sealed`.
Each file names the key it is sealed under, without telling anything of it.

- **Another secret store.** The daemon can start with a store that lacks the key or the anchor: on
  Linux the encrypted file while the keychain is locked, or a data folder restored without its
  store. It then changes none of the files and makes no second key. Sessions, and tapes of
  evaluation runs, use keys kept in memory, and a session says so in one notice. With the right
  store back at a later start, all of it opens again. When secrets move from the encrypted file into a
  keychain that has a Ratio key already, both keys stay (`imperium.ratio.tape-key-2` and on, for
  opening only).
- **When the store is gone for good**, the saved harness state cannot be opened any more; the
  transcripts are not affected. To let sessions save state again, stop Imperium and delete
  `ratio-heads.sealed` in the data folder and every `ratio-key.sealed` in `sessions`:
  `find <data> -name 'ratio-*.sealed' -delete`, or in PowerShell
  `Get-ChildItem <data> -Recurse -Filter ratio-*.sealed | Remove-Item`. The harness state of every
  session then starts empty.
- **A file that is damaged**, or a table that is older than its anchor, is renamed to
  `<name>.<n>.aside` before a new one takes its place.
- **Copies.** A data folder that is copied or moved gets an anchor of its own when a daemon first
  starts in it, and both then keep their state. Start the copy before the original saves state again;
  otherwise the copy's table counts as an older version, and its store heads start empty. Entries of
  versions up to 0.2.557 are moved by the first of the two that starts, and only that one has them.

- **Why so few.** Windows Credential Manager holds at most 2560 bytes in one entry, and a limited
  total for each user that Microsoft does not document, shared by every program. When it is
  full, a write fails with error 8, "not enough memory resources". Versions up to 0.2.557 made an
  entry for each session (`imperium.ratio.key.<session>`) and one for each agent's head
  (`imperium.ratio.head.<session>.<agent>`).
- **Older entries.** After every start, in the background, the daemon moves the entries of the sessions the folder has, archived ones
  included, into the files, and removes those of its deleted sessions (a journal without a record;
  `ratio-entries-removed` lists the ones done). A session that opens meanwhile waits for
  its own entries only. When one fails, the next start tries again. An entry
  of a session the data folder does not know stays, because it may belong to an installation with another
  data folder. Once every installation of yours has started in a newer version, the
  `imperium.ratio.key.…` and `imperium.ratio.head.…` entries that are left belong to no session and
  can be removed in Credential Manager.
- **Going back to an older version.** It does not find the moved state and starts it empty, with
  entries of its own. When a newer version starts again, the state that counts is the older version's
  if it saved any for the session in this folder, else the one saved before. Its entries are removed.
  Entries that belong to a copy of the folder stay.
- **A deleted session** takes its sealed key and its store heads with it. An archived one keeps
  them, in the files only.
- **A full store** is named in one notice in each session it affects, not again after a restart.
  The state is then kept in memory until there is room.

### Encrypted file fallback (implemented)

On **Linux only**, where there is no usable keychain (headless without a Secret Service), the
daemon and `imperium secret` keep secrets in `secrets.enc` in the data folder instead. Windows
and macOS always use their keychain and never the file.

On macOS every keychain call is time-limited (5 seconds), because the login keychain can wait
forever for an unlock prompt nobody can answer (a daemon under launchd with no logged-in GUI
session). A call that times out fails as an unavailable keychain, so Ratio keeps its state in
memory for that session, as on headless Linux. After a timeout the daemon reports the keychain
unavailable for 30 seconds without asking it again, then probes it afresh; only one keychain
call is ever in flight, so a keychain that never answers holds one thread. A timed-out call is
abandoned, not cancelled: a secret write or delete it was slow to start may still apply later.

The daemon makes the choice **once**, when it starts, keeps it, and records it in
`secrets.backend` in the data folder; `imperium secret` follows that record (and detects for
itself only when the daemon has recorded nothing, warning when a running daemon might use the
other store). If the keychain disappears after the daemon recorded `keychain`, `imperium secret`
writes fail (they never fall back to the file) until the daemon restarts and records `file`. With a
working keychain, every read, write and delete goes to it and a keychain
error (locked, unreachable) is reported as an error: it never makes a secret get written to the
file, and a failed delete is never reported as "not stored". Only a daemon start that finds no
keychain uses the file.

The whole file is one XChaCha20-Poly1305 message with a fresh random nonce per write, so neither
values nor names are readable, and the header (format version, key derivation) is authenticated
and parsed strictly (unknown or extra fields are refused, and a recorded Argon2id cost outside
8 MiB to 1 GiB, 1 to 10 passes and 1 to 8 lanes is refused before anything is derived). Writes
take a lock, reread, and replace the file atomically through a new random-named temporary file,
with mode `0600` on Unix, and the data folder is made `0700` when created. The key comes from one
of two places:

- **A key file** (the default): `secrets.key`, 32 random bytes made with mode `0600` on first
  use. It needs no prompt, so an unattended daemon can start. It is refused if it is a symbolic
  link or other users can read it, and it is never recreated next to existing secrets, since a
  new key could not open them. It protects the secrets file when only that file leaks (a backup,
  a synced folder). **Any program running as you, including an agent's shell commands and file
  reads, can read the key file and so decrypt everything**: the safety floor asks before an
  agent *writes* these files, but cannot stop reads.
- **A passphrase**: set `IMPERIUM_SECRETS_PASSPHRASE_FILE` to the path of a file (private to
  you; on Unix mode `0600`) holding it, in the environment of the daemon and the CLI. The
  variable holds a path, never the passphrase: an environment variable is inherited by every
  program the daemon starts for an agent. The key is derived with Argon2id (64 MiB, 3 passes;
  the file records its own cost and salt). Keep the passphrase file somewhere agents are not
  given access to, ideally on a separate or removable volume; without the file nothing can be
  decrypted. A file made one way is not opened the other way, and the error says which is needed. Off
Linux the variable is ignored with a warning.

This is **weaker than a keychain**: a keychain also stops other programs running as you, and this
file does not. The daemon logs a warning at start and `imperium secret set` prints one whenever
the fallback is in use. When a later daemon start finds a keychain, it moves every secret from the file into it. The
file's copy wins over a value already in the keychain (it is the newer one: a keychain write
is reported as failed unless it also removes the file's copy), and until the move a read finds the file's copy
without moving it. An unreadable leftover file is logged and ignored for reads, and a keychain
write that cannot remove an older file copy fails rather than being quietly shadowed. The file
is deleted once empty (the key file is left, and may be deleted by hand). Name the passphrase
file `something.key` so the safety floor asks before an agent writes it.

`imperium secret rekey` makes a new key file, and `imperium secret rekey --new-passphrase-file
PATH` moves a passphrase store to the passphrase in `PATH`; then point
`IMPERIUM_SECRETS_PASSPHRASE_FILE` at it and restart the daemon, which still holds the old one.
Rekeying is a command of this machine only (no RPC, refused with `--remote`), the safety floor
asks before an agent runs it, and it is refused for keychain and folder stores and when the
current key or passphrase does not open the file. A key-file rekey writes `secrets.key.new`,
then the secrets file, then renames the new key; after a crash in between, the store still opens
and the next write finishes or discards the rekey. While the fallback is in use the desktop shows
"Secrets in a file" in the title bar. Not built: a passphrase prompt, and switching between a key
file and a passphrase.

Secrets are never written to logs, transcripts, telemetry, or exported sessions,
and the protocol exposes `secret.set` / `secret.delete` but no read.

## Example

```toml
[ui]
scale = 1.25
font_scale = { prose = 1.1, code = 1.0 }
density = "compact"
max_prose_width_ch = 90

[models]
folders = ["D:/Models", "E:/LLM/gguf", "ssh://lab/models"]
default_root = "openrouter:anthropic/claude-sonnet"

[endpoints.local-vllm]
kind = "openai"
base_url = "http://192.168.1.20:8000/v1"

[runtime.llamacpp]
backend = "auto"          # auto | cpu | cuda12 | cuda13 | vulkan | rocm | metal
custom_path = ""
find_existing = true      # use a llama-server already on this machine until one is installed
auto_install = true       # offer the official build the first time a local model needs one (never downloaded unasked)
check_updates = true      # look for a newer llama.cpp release once a day (downloads nothing)
prefer_user_build = false # use your own llama.cpp builds before the machine-wide install
update_external = "ask"   # off | ask | auto: package-manager llama.cpp updates
idle_unload_s = 60
context = "auto"          # most tokens one agent may use, or a number
slots = 16                # most calls one server decodes at once; no cap on sessions
# pool_tokens = 65536     # fixes the KV pool; unset, it starts as initial_pool says
initial_pool = "auto"     # start at the ceiling, or a number of tokens to grow from

# What the desktop's model settings dialog writes to <config>/models.toml:
[runtime.llamacpp.models."Qwen3-8B-Q4_K_M"]
alias = "Qwen 3 (8B)"
context = 32768
slots = 4
cache_type_k = "q8_0"
cache_type_v = "q8_0"

[models.overrides.coder]
enabled = false

[routing]
prefer_local = true
max_session_cost_usd = 5.0

[agents]
max_depth = 3
max_concurrent = 8        # replaces local-paths/plan.md
manager_pool = "excluded" # replaces local-paths/pool-managers.md

[isolation]
default_tier = "policy"   # policy | os | container | remote
exec_from_hosted_models = "container"

[worktrees]                # full options: 14-projects-and-automation.md#worktrees
mode = "on-request"        # off | on-request | per-session
location = "in-repo"       # in-repo | data | sibling | custom
cleanup = "manual"         # manual | on-archive | on-merge

[policy]
personality = "marcus_aurelius"   # the default; "none" turns personalities off

[telemetry]
otlp_endpoint = ""
prometheus = false
```

## Model aliases

Any model, local or in the model table, may have an `alias`: a display name, such as
`Qwen 3 (4B)` for `Qwen3-4B-Instruct-2507-Q4_K_M`, that clients show instead of its id. A local
model's alias is `runtime.llamacpp.models."<id>".alias`; a model-table row's is `alias` on its
`[[models.catalog]]` row, or `models.overrides."<id>".alias` (what the desktop's model dialog
writes), which wins. A table row with no alias of its own is shown by the alias of the local model
its spec names. The id is unchanged: config, `[[routing.rules]]`, `spawn_agent`, `--model` and
`models.default` still use ids and specs, and an alias is never accepted in their place. An
alias is trimmed, non-blank, without control characters and at most 80 characters; an invalid
one is refused naming the key. `models.list` and `models.local` report each model's `alias`
(`null` without one), and `imperium models local` prints it under the id.

## Model cards

Any model may have a `card`: what it is good at (coding, writing, research, ...) and notes,
which agents read through `list_models` when they choose a model to delegate to
([model cards](04-models-and-routing.md#model-awareness-and-model-cards-implemented)). It sits
where the alias does: `runtime.llamacpp.models."<id>".card` for a local model, `card` on a
`[[models.catalog]]` row, or `models.overrides."<id>".card` (what the model dialog writes),
which wins. A card may span lines; it must not be blank, have control characters other than line
breaks and tabs, or be longer than 4,000 characters. `models.config` reports each local model's
`metadata_card` (what its header and Hugging Face model card say), which agents read after it.

Agents write cards too, with `set_model_card`: the card goes to the app settings file
(`models.overrides."<id>".card` for a table row, `runtime.llamacpp.models."<id>".card` for a local
model), applies at once, and is recorded in the config change journal with what the file held
before, so Settings → *Changes by agents* or `imperium config undo <id>` puts it back
([06](06-extensibility.md#agents-manage-the-app-config-implemented)).

## Other recommended options

- Per-endpoint rate limits, timeouts, and retry policy (spend caps with alerts are
  [budgets](#budgets)).
- Model aliases (`fast`, `smart`, `vision`) usable in routing rules and prompts.
- Proxy settings and custom CA certificates.
- Transcript retention period and automatic redaction rules.
- Import/export of the whole configuration (secrets excluded) for moving between machines.

## Which settings may sync

Settings sharing works from an allow-list (`SYNC_UNITS` in `imperium-config`). A setting that is not on it never leaves the machine, so a new setting cannot leak by
accident. Model table rows, endpoints (with the name of their secret, never its value), budgets
and permission rules may be shared with a team. Pet settings and the personality id move only
between your own machines. Paths, secrets, isolation, resource limits, hooks, MCP servers and the
phone, API, daemon and remote settings never sync. A change that arrives applies by itself only
when it narrows, such as a new deny rule or a lower budget; every other change waits for your
approval.

### Export, import and proposals

`imperium config export [-o file]` writes the syncable settings of your own `config.toml` and the
app's settings file as TOML with a format version. Secrets appear by name. The export stops,
naming the key, if a value holds a known secret or an absolute path.

`imperium config import <file>` applies narrowing changes and personal preferences at once and
leaves every other change as a proposal. A file over 1 MiB, of a newer format or not valid TOML
is refused and writes nothing; unknown keys are ignored with a note. `imperium config
proposals`, `accept <id>` and `decline <id>` act on the proposals, kept in
`<data>/sync/proposals.json`. Accept is refused when the value changed since the proposal was
made. `imperium config changes` and `undo <id>` list and reverse what was applied or declined.

Import, accept, decline, reading the proposals and undoing one of these changes are only for your
own process on this computer. The `[desktop]` section (theme, layout, notifications and similar)
travels through the desktop app; the command line neither writes nor applies it.

### Local dictation by default, and installing it

With `voice.transcription` unset (`auto`), a configured `[media.transcription]` endpoint is used
(after the consent card); otherwise dictation stays on this computer. `hosted` and `local` are
explicit and no agent can change the setting. Nothing is downloaded by dictating, whatever
`voice.local.download` says: with no server or model, `voice.transcribe` fails with the name,
source and size, and the app asks before the first byte.

`imperium runtime whisper install|update|status` manages `whisper-server` from
github.com/ggml-org/whisper.cpp: the pinned release, or on update the newest one with a build for
this computer, checked against the release's SHA-256 before it is used, in one folder per release
under the data folder. The binary used is `voice.local.binary`, else that install, else `PATH`; a
change needs no restart. There is no release build for macOS: install it on `PATH` there. Install
and update are the user's own calls.

The Local models page lists the catalogue whisper models with their checksums, and one row per
voice server (whisper and Kokoro) with its state, memory and device. Both servers count their
memory beside the language models, never evict one, and stop when idle if a model needs the room.
Kokoro runs on the CPU; `voice.speak` uses it once `imperium media setup` has finished. The
real-GPU test `crates/imperium-local/tests/speech_gpu.rs` is ignored: run it by hand under the
`gpu` and `vram` hardware leases.

## Imperium Cloud host

The built-in host is defined once (`crates/imperium-api/src/cloud_host.rs`); CI
(`scripts/ci/check-cloud-hosts.py`) fails on the host named in other shipped code.

## Workflow runs and the hardware

Each agent of a workflow run on a local model takes a permit of that model's lane
([turn admission](plans/mcp-scheduling.md)) and then a share of GPU compute in the machine-wide
lease ledger, both given back when it ends, fails or is cancelled. A refused lease gives the permit
back while the agent waits, and the run shows `waiting for lease: <holder>`. The video memory is
the loaded model's own record. `scheduler.hardware_lock` applies: `off`, or no ledger, leaves lane
capacity alone. Hosted models take neither. An agent's own subagents run on its place.

Stopping or archiving a run cancels every agent of it; nothing of it goes on later.

## Workflow run commands

`imperium workflow` (also `workflows`) drives the `workflows.*` methods, locally or with `--remote`.

- `list [--json]`: the workflows that can be run.
- `run <name> [--arg k=v]... [--env e] [--budget tokens] [--wall 30m] [--max-agents n] [--detach]
  [--hosted-strong] [--read-only]`: unknown or missing arguments fail before the run starts.
  Without `--detach` the tree is printed as it goes; permission requests and questions are asked on
  a terminal and refused without one; Ctrl-C stops the run, which stays resumable. Without `--env`
  the environment holding the current folder is used. Hosted `strong` models stay off without
  `--hosted-strong`, and a run that states no limits gets the defaults.
- `status <id> [--json]`, `resume <id>`, `stop <id>`. A run that failed, was stopped or exceeded
  its budget exits non-zero.
- `resolve` shows a load manifest.

## Team repository

`imperium team join <url>` fetches a team's Git repository (`https`, `ssh` or `file` only, no
password in the URL, no prompts). Its root holds `team.toml` (`format = 1`, `name`, optional
`require_signed` and `allowed_signers`) and, optionally, `settings.toml`, `extensions.toml` and
`environments.toml`. It is fetched into a bare repository and nothing is checked out, so no hook,
filter or submodule runs; a link, a path outside the repository or a file over 1 MiB fails
validation. With `require_signed`,
every new commit must carry an SSH signature by a signer of the `allowed_signers` file (kept in
`<config>/signers`), or the pull keeps the earlier copy. A later commit that drops the requirement
or adds a signer is not trusted until you accept it in `imperium config proposals`. The last good copy is
kept in `<config>/team.toml`, so an unreachable remote or a damaged repository changes nothing;
`imperium team status` says so. The daemon pulls at start and every hour, and says when the copy is
over 30 days old. `imperium team leave` removes the copy and the repository.

`settings.toml` is laid over your settings entry by entry, never written into your files. An entry
that only narrows (a lower or new budget, a new deny or ask rule) applies at once. Everything else
waits in `imperium config proposals`, with the source `team:<name>@<commit>`; `imperium config
accept <id>` records it in `<config>/team.toml`, and it applies while the repository still holds that
value. Removing a key from the repository, or leaving, takes its effect away. `pets.*`, the
personality and `[desktop]` are not team settings and are warned about. `imperium config explain`
names the team and commit of a value the team set.

`imperium team status` and `imperium config explain permissions.allow|ask|deny` list each team rule
in both spellings, with whether it is in force, ignored or not accepted. `imperium team ignore
<rules|lists> <allow|ask|deny> <tool> [pattern]` turns one off on this computer (`unignore` turns it
back on); the mark matches the rule exactly and is dropped when a pull changes or removes it. A team
deny applies in every permission mode, and the safety floor is unchanged.

### Publishing to the team

`imperium team push -m <message>` shows what would change, then commits your team-scope settings
(`models.catalog`, `endpoints`, `budgets.limits`, `permissions.rules|allow|ask|deny`, from your own
and the app's settings file) to the repository's default branch; `--dry-run` only shows it. Entries
the team holds and you do not are kept; removing one is a hand edit in Git. A secret or a path of
this computer stops the push and names the key. The push is a plain fast-forward: if the remote
moved, pull and push again.

## Team extensions and environment templates

A team repository may hold `extensions.toml`, a lock list of `[[extension]]` entries with `kind`
(`skill`, `plugin` or `mod`), `url`, `commit` (all 40 characters) and an optional `subdir`, and
`environments.toml`, with `[[template]]` entries: `name`, `icon`, `color`, `runtime`
(`{ kind = "local" }` or `{ kind = "docker", image = "..." }`), `worktrees`, `pet`, `slots` (folder
names) and `rules`. No path, host or mount is read.

Each new entry waits as a proposal (`imperium config accept`); an extension's proposal names the
host it installs from. An accepted extension is installed like any download: skills and plugins stay
withheld until approved, a mod stays off until confirmed, an existing install of the same name is
not overwritten, and undo removes it. An accepted template becomes an environment only through
`imperium team bind <template> --folder <slot>=<path>`. Later template changes that can only take
rights away apply to the environments made from it; anything else is proposed again. Leaving the
team keeps what was installed or made.

## Limits per persistent agent

A `[[budgets.limits]]` row with `scope = "agent"` and the agent's id as `target` counts every model call of that agent: its own turns, its reviews, and the sessions and subagents it started. It is a hard stop with no share of the environment's budget; a blocking one pauses the agent and names the budget as the reason.

An agent without such a row has a default daily limit on unattended work on hosted models: `budgets.unattended_daily_tokens` (2,000,000) or `budgets.unattended_daily_cost_usd` (2.00), whichever is reached first; 0 turns one off. Local models and turns the user started are not counted. Reaching it pauses the agent and sends one notice.

The sessions an agent may run at once and start in a day are its `max_concurrent` and `max_per_day` settings (2 and 20 unless set). Only the user may raise them.
