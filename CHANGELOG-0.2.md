# Changelog 0.2

## Releases

### 0.2.550 (unreleased)

#### What you will notice

- **Effort in code sessions.** The effort setting now also applies to cloud models and to servers you configure, as it already did in chat. **A higher level can cost more** on those models, and medium, the default, can cost more than before on some of them. Some Claude models ignore the setting: on Anthropic's own endpoint, Claude 4.7 and later, and Mythos Preview, decide how much to think themselves, so the levels make no difference there, and the selector says *sent as the model's default*.
- **Stop and search.** Stop ends a running file search at once, and a stopped turn shows as stopped instead of failed.
- **Ratio and review gates.** Ratio sessions no longer fill the Windows credential store, and a review gate keeps every unresolved finding, so a blocker cannot stay hidden.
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
- The effort selector says *sent as the model's default* for Claude 4.7 and later, and Mythos Preview, on
  Anthropic's own endpoint, which ignores the effort there: the model decides how much to think itself. The request
  is unchanged (#893).
- The effort of a code session now applies to hosted models and configured servers too, as a chat
  session's already did; until now only Imperium's own local models got it, and the others thought
  as their provider has it by default. **Higher levels cost more on hosted models**, and the default,
  medium, can also cost more than before on a model that did not think unless asked, such as Claude 4.5 to
  4.8. On Anthropic's own endpoint Claude 4.7 and later decide themselves how much to think, so there
  the levels make no difference between them.
  An effort a Ratio program asks for still wins. Set it per session beside the model, or for new
  sessions with `models.effort`.
- The effort selector shows the level really sent in code sessions as well, such as *Medium effort
  (sent as high)* (#885).
- A server that refuses a request because of its reasoning effort is sent it once more without it,
  instead of failing the turn.
- A reply of a Claude model on Anthropic's own endpoint is no longer cut at 9,000 to 32,000 tokens,
  thinking included, when an effort is sent, in chat and code sessions: it may be as long as the
  model allows, or the thinking budget plus 32,000 tokens for a model Imperium does not know. A
  reply limit a program sets still holds.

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
- Stop now ends a running file search (`glob` and `grep`) at once, and a turn you stop is shown as stopped instead of failed; a turn a time limit or Imperium itself stops says so (#877).
- Ratio sessions no longer fill the system's credential store, which made saving their state fail with
  "Windows error code 8". They made at least one entry for each session; now two entries serve all sessions, and
  the rest is in sealed files in the data folder. Entries of older versions are moved there, and those of
  deleted sessions are removed, at the first start (#880).
- When the credential store is full, a session says so once, in clear words, instead of after every restart.
- A remark, question or refusal from the model that names sessions is no longer used as a session title; the title is then the start of your first message (#881).
- Consul keeps every unresolved finding through all review rounds. It no longer merges different failing inputs that share a location and wording, or cuts a new blocking finding when twelve already stand, so a review gate cannot stop or converge with a blocker hidden. Only what is shown is limited, and it says how many findings were left out (#891).
- Agents are told to read the bundled workflow pack's text by reference, and are given only its Node
  tools meant for agents, each as a whole command, instead of the folder of all its scripts. A file
  tool given a path in the pack's folder is still refused, without asking, and the refusal names the
  reference to load or says that the file is not served (#878).
- Workflow pack text no longer links to `workflows/*.js` scripts that only another host can run
  (those with an `export const meta` header). The link names the pack's Ratio orchestration of the
  same name, or says that the script cannot run here (#879).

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
