# User journeys: Imperium desktop app

Written 2026-12-20 (UX-JOURNEYS/map-1) from the code on `origin/experimental` at `89f6d003e`, under the Imperium Doctrine user-journeys skill rules: one journey per file, `docs/journeys/<area>/<id>-<slug>.md`, ids stable. These journeys describe the UI as it is now, so a navigator agent can walk the running app, judge each step against the expected result, and say whether the UI needs rework. None has been walked yet: every status below is "written, not walked".

Counts: **84 journeys** (77 desktop-app journeys, 7 CLI journeys), **257 daemon settings** (every row of the registry table `crates/imperium-config/src/registry/table.rs`), **40 app settings** (`apps/desktop/src/settings/settings.ts`), and every other configuration group mapped (CLI-03). Settings unmapped: **0**.

## How to walk

### Launch the app

Pick the method that fits the journey. User-only settings, stated plainly: only the Tauri window (method A) can change them, because they go through the Tauri shell's own connection. Settings that only the user may change (200 of the 243 daemon keys, plus permissions, API, budgets, runtime installs, connectors, and plugin approvals) go through the Tauri shell's own connection, so they can only be walked in method A.

| Method | Commands | Use for | Limits |
| --- | --- | --- | --- |
| A. Desktop dev build (full) | `tauri dev` does not bundle `imperium-core` (the app only finds the daemon beside an installed app, otherwise it says "This install has no imperium-core to start; run `imperium-core` yourself."). So: (1) from the repo root `pnpm install` once; (2) in a shell where `IMPERIUM_HOME=<scratch folder>` is exported (the same value must be set in BOTH shells below, or the app attaches to your real data), start the daemon with `cargo run --bin imperium-core` and check it with `cargo run --bin imperium -- ping`; (3) in a second shell with the same `IMPERIUM_HOME`: `pnpm --filter @imperium/desktop tauri dev` (builds the mods, serves Vite on port 1420, opens the Tauri window, which finds the running daemon). Alternative: build `imperium-core` first (`cargo build --bin imperium-core`) so the binary sits in the shared `target/debug`, or walk an installed app (CLI-01) | Every journey | Needs Rust, Node 24, pnpm 10. Settings -> Daemon Start and Stop only work when the app finds a bundled daemon; with a separately run daemon, start and stop it in its own terminal (SHL-07 records this) |
| B. Browser preview against a real daemon | Start the daemon (`cargo run --bin imperium-core`), read its endpoint with `imperium daemon endpoint` (or `<data>/daemon.json`), run `pnpm --filter @imperium/desktop dev`, open <http://localhost:1420>, paste "Daemon URL" (ws://127.0.0.1:port/rpc) and "Token" into the banner once (kept in local storage) | Read-only and agent-settable flows: layout, appearance, chat, sessions, search, panels, Files | User-only settings cannot be set here: the app says "Open the Imperium desktop app to do this" instead of a raw error (S-01, fixed in UX-REWORK/shell-1); calls the daemon allows a browser (agent-settable settings, permission answers) work; some panel shortcuts collide with browser keys there (Ctrl+Shift+A tab search in Chrome, Ctrl+Shift+K, G, H, L in Firefox); the desktop app has none of these; no native pickers (folder and file choices become text prompts), no detached windows, no installer or updater |
| C. Browser against the fake daemon | `pnpm --filter @imperium/desktop build` then `pnpm exec vite preview --host 127.0.0.1 --port 4173` in `apps/desktop`; drive with Playwright (`pnpm --filter @imperium/desktop e2e`); the fake daemon and data are in `apps/desktop/e2e/` (`fake-daemon.ts`, `fake-data.ts`, `tauri-stand-in.ts`) | Repeatable states (approvals, queues, subagents, profiles) and automated a11y/glass checks; the stand-in answers the user-only calls | Not the real daemon; canned data |

### Fixtures

- **F-FRESH**: empty `IMPERIUM_HOME`, no config, no models, tour not taken, only the built-in Home environment.
- **F-DEV**: F-FRESH plus one environment "Proj" whose folder is a git repository, one usable hosted or local model set as default, Ratio profiles on, local models on when a journey needs them. Use dummy keys only; never real credentials in a recorded walk.

### Walking rules

1. Walk each journey in order on a fresh fixture; screenshots at each "Expected visible result"; read the accessibility tree rather than relying on screenshots for text.
2. Record per step: pass, fail or "differs" with what you saw, the accessible name you read, and for failures the viewport and theme.
3. Run each journey at the variants it lists (at least 1440x900 dark, 560x800 light, and one reduced-transparency or forced-colours pass for the shell journeys), and the accessibility checks in the table (keyboard only first).
4. Judge the UX, not only the pass/fail: label clarity, number of steps, recoverability, consistency with [docs/22-ui-design-principles.md](../22-ui-design-principles.md) (its "UI checklist" and "Reviewer checks" are the rubric), and whether anything in the "Suspected issues" list below is confirmed.
5. Update the index row (status, last walked revision) and add a dated "What changed" note when a step changes. Do not edit UI code during a walk; record findings.

### Settings row protocol (SRP)

Every daemon setting row in Settings (a "ConfigRow") works the same, so the settings journeys apply this protocol to each row of their table:

1. Open Settings (Ctrl+, or the titlebar "Settings"), pick the page in the left nav (groups App, Agents, Connections and System) or type the row label in "Search settings". Each row shows a label, a plain description (no key: search still finds a row by its key), a "Needs restart" badge when a change applies only after imperium-core restarts, and a control by kind: toggle (switch), select (choices shown humanised, the default marked "Default", "Default: <value>" when none is set), number (type=number), text/path/secret name (text field), list (a text area, one entry per line).
2. Change it. Toggles and selects save at once; number, text and list fields save on Enter, when focus leaves, or when Esc closes Settings. No Save button. (Permissions, Budgets and API are drafts with Save or Apply: a draft survives a change of pane, the pane shows "Unsaved" in the sidebar, and closing asks "Save changes?": POL-01 step 12.) Pages that hold several sections give each a sub-heading (General holds General and Chat). Notifications has its own page. Long sections group rows under further sub-headings. At its default a row says "Default: <value>".
3. Expected: no danger notice; a "Reset" button beside the row (source = your config file); a badge when another layer wins ("set by an environment variable", "set by the project", "set in the model configuration"); after a change to a row marked "Needs restart" a warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core; elsewhere it says to restart it from the desktop app or where it runs); when overridden a danger notice "<row label> is set by an environment variable, a project file, or the model configuration, which wins over this change."
4. Clearing a text/number field and leaving it removes the key (default applies). "Reset" does the same.
5. After "Restart now" and a reload, the value, source and reset link persist.
6. Invalid input: numbers that are not numbers revert at once; other invalid values give the daemon's message in a danger notice at the top of the window.
7. Whether an agent may also change the key is in the "Who may set" column of each settings table ("user or agent" keys can be changed by an agent with permission; all others only by you).

### Common accessibility baseline (applies to every journey)

Keyboard only: every control reachable by Tab in reading order with a visible focus ring; Esc closes the topmost dialog, menu, picker or tip and returns focus to its opener; dialogs trap focus. Screen reader: every control has a name (icon buttons have labels), state (switch on/off, pressed, expanded, selected) is exposed, status and error messages are announced once, tables have headers. Contrast: text 4.5:1, UI components and focus 3:1, in light, dark, every palette and accent; state never by colour alone. Reduced motion and reduced transparency honoured; forced colours keep boundaries. Each journey's accessibility table lists only what is specific to its steps.

## Index

| Id | Journey | Persona | Goal | Area | Status | Last walked revision |
| --- | --- | --- | --- | --- | --- | --- |
| [CLI-01](cli/CLI-01-install-first-run-and-update.md) | Install, first run, the daemon and updates (light pass) | desktop user who also opens a terminal now and then | install Imperium, confirm the app, the `imperium` command and the daemon work together, find the daemon endpoint, and update | CLI flows | written, not walked | - |
| [CLI-02](cli/CLI-02-imperium-config-and-secrets.md) | `imperium config` and `imperium secret` (light pass) | user who edits settings from a terminal or scripts them | read where a setting comes from, set and unset it, review and undo what agents changed, and store secrets that settings refer to | CLI flows | written, not walked | - |
| [CLI-03](cli/CLI-03-file-only-settings.md) | Settings that only the config file (or a dedicated screen or CLI command) edits (light pass) | advanced user maintaining `config | change the settings that `imperium config set` and the Settings rows do not offer, and confirm the daemon reports and honours them | CLI flows | written, not walked | - |
| [CLI-04](cli/CLI-04-prepare-permission-envelope.md) | Prepare a permission envelope | local operator | review and approve a one-use permission envelope for a specific project directory | CLI flows | written, not walked | - |
| [CLI-05](cli/CLI-05-share-a-session-bundle.md) | Share a session as a redacted bundle | user handing a session to a colleague | preview what is replaced, make the bundle and copy it to a file, also from a remote daemon | CLI flows | written, not walked | - |
| [CLI-06](cli/CLI-06-approve-a-pack-workflow.md) | Approve a workflow pack package | developer using bundled workflows | read the folder, hash and trust sites and approve it at a terminal | CLI flows | written, not walked | - |
| [CLI-06](cli/CLI-06-set-up-the-exact-calculator.md) | Set up and remove the exact calculator's environment | desktop user who also opens a terminal now and then | give the exact calculator its own Python, knowing what is downloaded and where it goes | CLI flows | written, not walked | - |
| [CLI-06](cli/CLI-06-review-harness-candidates.md) | Review harness candidates | user deciding about a model's proposed harness change | pin a suite, see the candidates and their evidence, ask for an evaluation | CLI flows | written, not walked | - |
| [CLI-07](cli/CLI-07-manage-the-lookup-packs.md) | Install and remove the offline lookup packs | desktop or headless user | put the reference packs on the daemon's computer and take them away again | CLI flows | written, not walked | - |
| [CLI-07](cli/CLI-07-run-a-workflow.md) | Run, watch, stop and resume a workflow | developer at a terminal or a program over MCP | start a run, follow it, stop and resume it | CLI flows | written, not walked | - |
| [CLI-06](cli/CLI-06-continue-on-a-server.md) | Continue a session on a server and bring it back | user with their own server | preview, hand over, bring back, keep or erase the other copy | CLI flows | written, not walked | - |
| [ENV-01](environments/ENV-01-create-and-edit-environment.md) | Create and edit an environment (name, colour, icon, pet, folders) | developer adding a project | create an environment for a project folder, personalise it, edit it later, and have unsaved edits protected | Environments | written, not walked | - |
| [ENV-02](environments/ENV-02-runtime-and-worktree-overrides.md) | Runtime (this machine, Docker, WSL, SSH) and per-environment worktree settings | developer whose tools must run in a container | point an environment at a runtime, prove it is reachable, and set its worktree behaviour | Environments | written, not walked | - |
| [ENV-03](environments/ENV-03-memory-working-folder-and-config-file.md) | Environment memory, working folder and the environment's configuration file | user curating what an environment's agents remember and how the project narrows settings | edit Memory.md, understand the working folder, and read which of the project's `.imperium/config.toml` lines are applied or refused | Environments | written, not walked | - |
| [ENV-04](environments/ENV-04-permissions-and-persistent-agents.md) | Environment permissions and persistent agents (with initiative) | user who wants a persistent agent in a project that may suggest work on its own | add path grants and rules for one environment, create a persistent agent with narrowed tools, set its initiative, and run it from its page (Pause, requests, notes, unattended) | Environments | written, not walked | - |
| [ENV-05](environments/ENV-05-delete-environment-and-home.md) | Delete an environment, and what Home is | user tidying projects | delete an environment safely (folders untouched), and understand that Home cannot be deleted and has no folders | Environments | written, not walked | - |
| [EXT-01](extensions/EXT-01-connectors-mcp-servers-and-skills.md) | Connectors: add, test, sign in to and remove MCP servers; skills; trusted projects | user adding GitHub | browse the directory, add a connector with secrets, add a custom server (command or URL), test it, sign in where needed, disable and remove it, and... | Connectors, plugins, mods | written, not walked | - |
| [EXT-02](extensions/EXT-02-plugins-marketplaces-and-trust.md) | Plugins: marketplaces, browse, install, approve (trust view), update, secrets, uninstall | user extending Imperium with plugins | add a marketplace, browse and install a plugin, review exactly what it will run before approving, supply its secrets, update and uninstall it | Connectors, plugins, mods | written, not walked | - |
| [EXT-03](extensions/EXT-03-mods-install-and-enable.md) | Mods: list, enable, install from git or a folder, and faults | tinkerer extending the UI with mods (panels | see installed and bundled mods, turn them on or off, install one from a Git URL or folder after seeing what it does, and understand a mod that fail... | Connectors, plugins, mods | written, not walked | - |
| [EXT-04](extensions/EXT-04-agent-files-and-skills.md) | Agent files (Connectors -> Agents): create, edit, delete, and project agents | user defining helper agents in files that the main agent can delegate to | write a helper agent, scope its tools, keep it per-project or per-user, and know when a project's agent files load | Connectors, plugins, mods | written, not walked | - |
| [EXT-05](extensions/EXT-05-lictor-spike.md) | Lictor spike: grant, confirm and stop control of one window | developer trying the spike | let Lictor act on one window and stop it | Connectors, plugins, mods | written, not walked | - |
| [FIL-01](files/FIL-01-files-panel-tree-search-and-viewer.md) | The Files panel: tree, quick open, viewer, find, go to line, header menu and every state | developer reading what an agent touched | browse the open session's folders, open a file by tree or by name, read it with search and go-to-line, copy its path, and understand each empty or ... | Files panel | written, not walked | - |
| [MOD-01](models/MOD-01-model-browser-and-downloads.md) | Find a model in the browser and download it (and the Hugging Face form) | user choosing a local model that fits their GPU | search Hugging Face, see what fits this machine, download a quantisation, watch and cancel downloads, and use the result | Models | written, not walked | - |
| [MOD-02](models/MOD-02-local-models-manager.md) | Local models: switch, folders, rescan, use, test, unload, remove | user managing GGUF files and what is loaded in memory | turn local models on, add and remove model folders, see each model's fit, make one the default, test it, free its memory, and delete its files | Models | partly walked | b0ff5314 (changed steps only: method C fake daemon, plain-browser mode for WT-02, Chromium 1440x900 and 560x800, light and dark; UX-REWORK/shell-1) |
| [MOD-03](models/MOD-03-llamacpp-runtime-install-and-update.md) | Install, update and choose the llama.cpp runtime | user who needs a working local runtime without surprises | install the official llama.cpp build for this machine, update it, or point at their own llama-server | Models | written, not walked | - |
| [MOD-04](models/MOD-04-per-model-configuration-and-moe-policy.md) | Per-model configuration dialog, mixture-of-experts placement and the MoE context policy | advanced user tuning how a local or hosted model runs | set every per-model option in the Configure models dialog, read the memory estimate, and control where a mixture-of-experts model puts its experts ... | Models | written, not walked | - |
| [MOD-05](models/MOD-05-endpoints-and-hosted-providers.md) | Hosted endpoints and providers: connect, pick models, price, and Imperium Cloud | user with an OpenRouter-style API key | connect a hosted endpoint, see its models in the model table with tier and price, and add Imperium Cloud models | Models | written, not walked | - |
| [MOD-06](models/MOD-06-default-model-suggestions-and-house-models.md) | Default model, download suggestions and the house-model card | user who wants the right model picked for new sessions and who decides about suggestions | set and change the default model, handle a "download this model" suggestion inside a session, and dismiss the house-model card | Models | written, not walked | - |
| [MOD-07](models/MOD-07-benchmark-resources-and-telemetry.md) | Benchmark local models and watch Resources and Telemetry | user comparing local models and watching the machine | run the local benchmark, read results per machine, and monitor CPU/RAM/GPU/VRAM, loaded models and endpoint health | Models | written, not walked | - |
| [ONB-01](onboarding/ONB-01-first-launch-and-connection.md) | First launch and connecting to the daemon | first-time desktop user on Windows 11 (also macOS | open Imperium for the first time and reach a connected main window with the daemon running | Onboarding | partly walked | b0ff5314 (changed steps only: method C fake daemon, plain-browser mode for WT-02, Chromium 1440x900 and 560x800, light and dark; UX-REWORK/shell-1) |
| [ONB-02](onboarding/ONB-02-model-setup-and-first-session.md) | Set up a model and run the first session | first-time user with either a folder of GGUF models | get one usable model and send the first message to an agent | Onboarding | written, not walked | - |
| [ONB-03](onboarding/ONB-03-tour-tips-and-help.md) | The first-run tour, first-use tips and the Help menu | new user who reads prompts | learn the main areas from the tour, dismiss tips, and be able to retake the tour | Onboarding | written, not walked | - |
| [POL-01](policy/POL-01-global-permission-rules-and-paths.md) | Global permission rules and path grants (Settings -> Permissions) | security-minded user who sets what is always allowed | grant folders outside the project, add allow/ask/deny rules, save, and see them take effect in a running session | Policy and permissions | changed steps walked on the fake daemon (e2e/settings.spec.ts) | 8bc4035c |
| [POL-02](policy/POL-02-permission-mode-auto-mode-and-safety-settings.md) | Permission defaults, auto mode and the other Permissions settings | user setting the default posture for all sessions and trying auto mode | set the default permission mode, auto-mode classifier and its fallbacks, redirect/read-only/accept-edits behaviours and subagent push policy, and s... | Policy and permissions | changed steps walked on the fake daemon (e2e/settings.spec.ts) | 8bc4035c |
| [POL-03](policy/POL-03-budgets-and-usage.md) | Budgets, alerts and the Usage panel | cost-conscious user capping spend and tokens | create budgets per scope and window, choose what happens when used up, get alerts, and read usage | Policy and permissions | changed steps walked on the fake daemon (e2e/settings.spec.ts) | 8bc4035c |
| [POL-04](policy/POL-04-changes-by-agents-and-undo.md) | Changes made by agents: review and undo | user who lets agents write model cards or install extensions and wants an audit trail | see what agents changed in the app config, and undo a change | Policy and permissions | written, not walked | - |
| [PRF-01](profiles/PRF-01-ratio-profile-picker.md) | The Ratio profile picker and the default profile | advanced user who runs sessions on Ratio profiles (Consul | pick the profile for one session, set the default profile for new sessions, and understand why a profile is not offered | Ratio profiles | written, not walked | - |
| [REM-01](remote/REM-01-connect-to-another-daemon-and-remote-runtimes.md) | Connect the desktop app to a server | developer with a self-hosted Imperium server | use the desktop workspace on the server and return to the local daemon | Remote, phone, API | written, not walked | - |
| [REM-02](remote/REM-02-phone-listener-and-pairing.md) | Phone listener settings and pairing a phone | user who wants to approve and follow sessions from a phone on their own network or tailnet | enable the phone listener safely, pair a phone with a one-time code, see paired devices, and revoke one | Remote, phone, API | written, not walked | - |
| [REM-03](remote/REM-03-openai-compatible-api.md) | Serve local models to other tools (Settings -> Self-hosting) | user pointing an editor or script at Imperium's models | turn the OpenAI-compatible API on, copy its base URL and key, choose which hosted models are exposed, change the port, optionally allow the network... | Remote, phone, API | written, not walked | - |
| [REM-04](remote/REM-04-phone-app.md) | The phone app | user who answers requests from a phone | pair, allow a request, read a session, switch computers, unpair | Remote, phone | written, not walked | - |
| [SES-01](sessions/SES-01-start-session-options.md) | Start a session with environment, model, profile, subfolder, read-only and worktree options | developer starting work in a git project | start a session scoped exactly as intended (right environment, model, profile, folder scope, optional worktree) | Sessions and chat | written, not walked | - |
| [SES-02](sessions/SES-02-composer-send-queue-steer-commands.md) | Composer: send, queue, steer, slash commands and file mentions | developer mid-task who types ahead while the agent works | send messages, queue and steer while a turn runs, run built-in slash commands, and mention files | Sessions and chat | written, not walked | - |
| [SES-03](sessions/SES-03-attachments-and-voice.md) | Attachments, paste, drag-and-drop and push-to-talk | user sharing a screenshot and dictating a prompt | attach files three ways, understand how the model will receive them, and dictate text into the composer | Sessions and chat | written, not walked | - |
| [SES-04](sessions/SES-04-tool-approvals-and-questions.md) | Tool approvals, permission prompts and questions from the agent | developer supervising an agent that edits files and runs commands | answer every permission request deliberately (allow once, deny, always) and answer the agent's questions | Sessions and chat | partly walked | b0ff5314 (changed steps only: method C fake daemon, plain-browser mode for WT-02, Chromium 1440x900 and 560x800, light and dark; UX-REWORK/shell-1) |
| [SES-05](sessions/SES-05-permission-mode-plan-mode-effort-model-switch.md) | Plan mode, permission modes, reasoning effort and switching model mid-session | developer who wants to plan first | use the footer controls to move between plan-only, ask, accept-edits, auto and full access, change reasoning effort, and hot-swap the model | Sessions and chat | written, not walked | - |
| [SES-06](sessions/SES-06-stop-resume-and-usage-limits.md) | Stop, resume and when usage runs out | user who needs to interrupt a long turn | stop a running session, resume it (button and shortcut), survive an app/daemon restart, and set what happens when usage runs out | Sessions and chat | written, not walked | - |
| [SES-07](sessions/SES-07-history-search-archive-pin-export.md) | Session history: list, sort, rename, pin, move, archive, search, export, delete | user with dozens of sessions across environments who needs to find | find an old session by what was said, organise the list, move a session to another project, archive and restore, export a transcript, and delete one for good | Sessions and chat | written, not walked | - |
| [SES-08](sessions/SES-08-branch-compare-merge.md) | Branch from a message, compare models side by side, and merge a branch back | developer trying two models or two approaches on the same prompt | branch a session from a past message, run the same message on several models, pick the winner, and merge its files back | Sessions and chat | written, not walked | - |
| [SES-09](sessions/SES-09-review-checkpoints-commit-and-pull-request.md) | Review changes, rewind to a checkpoint, commit, and manage the pull request | developer reviewing what an agent changed before keeping it | read each diff, accept or reject hunks and files, rewind if needed, commit, open or bind a pull request, and enable auto-fix or auto-merge | Sessions and chat | written, not walked | - |
| [SES-10](sessions/SES-10-subagents-context-and-outputs.md) | Subagents, the context drawer and knowledge agents | power user watching delegation and context use | follow subagents, open one, read the context window breakdown and totals, and keep a finished subagent as a knowledge agent | Sessions and chat | written, not walked | - |
| [SES-11](sessions/SES-11-chat-reading-settings.md) | Chat settings: send key, Markdown, code wrapping, follow output, push-to-talk key, text sizing | reader who tunes how conversations look and behave | set every Chat setting and see each take effect in a live session without reloading | Sessions and chat | partly walked | b0ff5314 (changed steps only: method C fake daemon, plain-browser mode for WT-02, Chromium 1440x900 and 560x800, light and dark; UX-REWORK/shell-1) |
| [SES-12](sessions/SES-12-reading-the-transcript.md) | Reading the transcript: thinking, tool calls, plan, failures and assumptions | developer following an agent's work | understand what the agent thought, which tools it ran with what result, its plan, and why a turn failed, without drowning in detail | Sessions and chat | written, not walked | - |
| [SES-13](sessions/SES-13-workflow-runs.md) | Run, watch, stop and resume a workflow | developer using bundled workflows | start a workflow by chat, follow its agents, stop and resume it | Sessions and chat | written, not walked | - |
| [SES-13](sessions/SES-13-continue-on-another-computer.md) | Continue a session on another computer and bring it back | desktop user with their own server | hand over, bring back, keep or erase the other copy | Session panel | written, not walked | - |
| [SES-14](sessions/SES-14-request-queue.md) | See and settle the requests of a session | user who asks for several things at once | see each request's state, correct, add, drop and settle them | Sessions and chat | written, not walked | - |
| [SET-01](settings/SET-01-agent-loop-context-and-escalation.md) | Agent turn limits, loop guard, resume window, auto-compaction and escalation | power user tuning how long agents run and when they stop themselves | set the step cap, loop guard, resume window, compaction point and escalation rules, and see each take effect in a session | Daemon settings panes | written, not walked | - |
| [SET-02](settings/SET-02-ratio-profiles-and-small-model-aids.md) | Ratio profiles and the small-model harness aids | power user of local small models who wants prompt rewriting | toggle Ratio profiles, pick the default profile, and set each harness aid (auto / on / off) and its limits | Daemon settings panes | written, not walked | - |
| [SET-03](settings/SET-03-resource-limits.md) | Resource caps for commands, MCP servers, hooks, browser, daemon tools, models and the watchdog | user on a small machine who wants runaway tools capped | set the cap mode and the per-class memory, process and CPU limits, model caps, session/total caps and the low-memory watchdog | Daemon settings panes | written, not walked | - |
| [SET-04](settings/SET-04-personality.md) | Agent personality | user choosing how the root agent talks | pick a personality, see replies change, and set it to none | Daemon settings panes | written, not walked | - |
| [SET-05](settings/SET-05-models-defaults-and-routing.md) | Model defaults, folders, downloads and routing | user steering which model runs and how work is routed | set the default model, model folders, download folder, reasoning effort, suggestions and agent model list, and the router preferences (cheapest, lo... | Daemon settings panes | written, not walked | - |
| [SET-06](settings/SET-06-runtimes-llamacpp-vllm-cursus.md) | Runtime settings: llama.cpp, vLLM and Cursus | user tuning the local inference runtimes | set backend, custom path, update policy, parallel slots, KV cache type, idle unload, GPU rebalance, RAM headroom and extra arguments for llama.cpp,... | Daemon settings panes | written, not walked | - |
| [SET-07](settings/SET-07-hardware-overrides-and-gpu-profiles.md) | Hardware overrides and GPU compute profiles | user with a GPU tool such as MSI Afterburner | override detected VRAM/RAM, and set the GPU compute profile switching (Afterburner path, profile numbers, clock warning) | Daemon settings panes | written, not walked | - |
| [SET-08](settings/SET-08-knowledge-agents.md) | Knowledge agents | user who keeps finished subagents as question-answering experts | enable knowledge agents and set their limits and the model they prefer | Daemon settings panes | written, not walked | - |
| [SET-09](settings/SET-09-memory.md) | Memory: what agents may save and recall | privacy-aware user controlling what agents remember | set memory on/off, write policy for global and environment memories, recall, token budgets, session search and the embedding model | Daemon settings panes | written, not walked | - |
| [SET-10](settings/SET-10-workflow-packs.md) | Workflow packs and enforcement | team lead enforcing instruction files | enable workflow packs, add folders, choose the bundled pack, and set enforcement | Daemon settings panes | written, not walked | - |
| [SET-11](settings/SET-11-media-image-and-voice.md) | Media (image generation) and voice (transcription) | user generating images and dictating prompts | choose the image backend (OpenAI-style or ComfyUI) and its model/endpoint/workflow, and set push-to-talk transcription (hosted or local whisper) wi... | Daemon settings panes | written, not walked | - |
| [SET-12](settings/SET-12-isolation.md) | Command isolation: tier, OS backend, container and network | security-minded user choosing how commands are sandboxed | choose the isolation tier (policy, os, container), the OS backend, container runtime/image and sandbox network | Daemon settings panes | written, not walked | - |
| [SET-13](settings/SET-13-github-autofix-and-automerge.md) | GitHub: auto-fix, auto-merge and gh login | developer letting an agent fix failing CI on a pull request | enable auto-fix with its limits, set push and comment policy, allow auto-merge with a preferred method, and control which environments keep the use... | Daemon settings panes | written, not walked | - |
| [SET-14](settings/SET-14-pets.md) | Pets (the Nursery) | user enjoying the Nursery pets | turn pets on, choose a pet, add pet folders, tune sleep and fidget behaviour, and open a pet's session | Daemon settings panes | written, not walked | - |
| [SET-15](settings/SET-15-sessions-resume-attachments-terminals.md) | Sessions: archiving, checkpoints, usage-limit resume, attachments and terminals | user tuning session housekeeping | set auto-archive, agent state keep, checkpoints, the default usage-limit behaviour, attachment limits and image description, and terminals | Daemon settings panes | written, not walked | - |
| [SET-16](settings/SET-16-exact-calculator.md) | Consent to, check and remove the exact calculator | user whose agents should compute exact results | answer the setup question, see state and reason, set up, retry and remove | Daemon settings panes | written, not walked | - |
| [SET-16](settings/SET-16-imperium-cloud.md) | Imperium Cloud balance, caps and alert | user tracking hosted inference | read the balance, set local caps, open the account dashboard and get a low-balance notice | Settings | written, not walked | - |
| [SET-16](settings/SET-16-team.md) | Team and moving settings | user sharing settings with a team | join a team, decide proposals, ignore rules, publish, export and import | Daemon settings panes | written, not walked | - |
| [SHL-01](shell/SHL-01-appearance-and-themes.md) | Appearance: themes, palettes, accent, transparency, scale, density and fonts | user personalising the look | change every Appearance setting, see each applied live, keep readable contrast, and make the window solid when needed | Shell: themes, notifications, keys, layout, daemon, updates | partly walked | b0ff5314 (changed steps only: method C fake daemon, plain-browser mode for WT-02, Chromium 1440x900 and 560x800, light and dark; UX-REWORK/shell-1) |
| [SHL-02](shell/SHL-02-notifications-and-sounds.md) | Notifications, sounds and the window-title mark | user running long sessions in the background | be told about approvals, finished turns, failures, budgets, downloads, updates and agent suggestions the way they prefer | Shell: themes, notifications, keys, layout, daemon, updates | written, not walked | - |
| [SHL-03](shell/SHL-03-keyboard-shortcuts-and-command-palette.md) | Keyboard shortcuts, rebinding and the command palette | keyboard-first user | drive the whole app from the keyboard, rebind shortcuts without conflicts, and find any action in the palette | Shell: themes, notifications, keys, layout, daemon, updates | partly walked | b0ff5314 (changed steps only: method C fake daemon, plain-browser mode for WT-02, Chromium 1440x900 and 560x800, light and dark; UX-REWORK/shell-1) |
| [SHL-04](shell/SHL-04-panels-layout-windows-and-project-layouts.md) | Panels, layout editing, detached windows, presets and project layouts | user arranging a workspace | show and hide panels, rearrange columns, pop a panel into its own window, export/import a layout, and keep a per-project layout | Shell: themes, notifications, keys, layout, daemon, updates | partly walked | b0ff5314 (changed steps only: method C fake daemon, plain-browser mode for WT-02, Chromium 1440x900 and 560x800, light and dark; UX-REWORK/shell-1) |
| [SHL-05](shell/SHL-05-accessibility-sweep.md) | Accessibility sweep: keyboard-only, screen reader, forced colours, scale and motion | keyboard-only user with a screen reader (NVDA/VoiceOver) and | complete the core loop (start session, send, approve, stop, open Settings, change a setting, close) without a mouse and without losing orientation | Shell: themes, notifications, keys, layout, daemon, updates | partly walked | b0ff5314 (changed steps only: method C fake daemon, plain-browser mode for WT-02, Chromium 1440x900 and 560x800, light and dark; UX-REWORK/shell-1) |
| [SHL-06](shell/SHL-06-settings-search-data-reset-and-about.md) | Settings window: sections, search, General, Data and storage (working folders), reset and About | user finding "that one setting" | navigate Settings by section and by search, set the startup behaviour, move the working-folders root, reset app settings, and read About | Shell: themes, notifications, keys, layout, daemon, updates | changed steps walked on the fake daemon (e2e/settings.spec.ts) | 8bc4035c |
| [SHL-07](shell/SHL-07-daemon-control-and-startup.md) | Daemon control and startup (Settings -> Daemon) | user who wants to know and control the background daemon | see whether imperium-core runs, start/stop/restart it, read its log, decide whether it outlives the app, and set its port and local socket | Shell: themes, notifications, keys, layout, daemon, updates | written, not walked | - |
| [SHL-08](shell/SHL-08-updates-and-channels.md) | Updates: check, install, channel switch and automatic checks | user who wants the app to stay current on the right channel | check for and install an update, switch between Main and Experimental, and set the automatic check schedule and startup check | Shell: themes, notifications, keys, layout, daemon, updates | written, not walked | - |
| [SHL-09](shell/SHL-09-toasts-failures-and-connection-loss.md) | Toasts, failure notices, the downloads card and losing the daemon | user who needs to notice problems without being interrupted by them | see failures as toasts that stay until read, act on them, keep downloads visible, and recover when the daemon goes away | Shell: themes, notifications, keys, layout, daemon, updates | partly walked | b0ff5314 (changed steps only: method C fake daemon, plain-browser mode for WT-02, Chromium 1440x900 and 560x800, light and dark; UX-REWORK/shell-1) |
| [SHL-10](shell/SHL-10-terminal-panel.md) | The Terminal panel: shells of the open session, links, paste and leaving by keyboard | developer running a command beside a session | open a terminal in the session's folder, run a command, keep it across a reload, open a link it printed and leave by keyboard | Terminal panel | written, not walked | - |
| [WEB-01](web/WEB-01-web-and-search-providers.md) | Web tools, search providers and the browser tools (Settings -> Web and search) | user giving agents web access on their terms | turn web tools on, choose and key a search provider (with fallbacks), set fetch, robots and cache rules, and set up the browser tools | Web and browser | written, not walked | - |
| [WEB-02](web/WEB-02-browser-and-preview-panels.md) | The Browser panel (take over, hand back) and the Preview panel | user watching and sometimes driving the agent's browser | see pages the agent opens, take over to sign in, hand control back, use tabs; show a local dev server in Preview | Web and browser | written, not walked | - |
| [WEB-03](web/WEB-03-local-search.md) | Local search on this computer (Settings -> Web and search, Local search) | user who wants agents to search without an account or a search service | install and use local search | Web and browser | written, not walked | - |
| [WT-01](worktrees/WT-01-worktree-settings-and-location.md) | Worktree settings: when sessions use worktrees, where they go, and cleanup | developer running parallel sessions on one repository | set the default worktree mode, location, branch naming, base, cleanup and limits, and migrate the older folder setting | Worktrees | written, not walked | - |
| [WT-02](worktrees/WT-02-worktrees-panel-sync-merge-remove.md) | The Worktrees panel: see, open, sync, merge and remove worktrees | developer cleaning up after parallel sessions | see every worktree of the repositories the environments use, who made them, how far they are from their base, and safely sync, merge or remove them | Worktrees | partly walked | b0ff5314 (changed steps only: method C fake daemon, plain-browser mode for WT-02, Chromium 1440x900 and 560x800, light and dark; UX-REWORK/shell-1) |
| [AUT-01](automation/AUT-01-schedules-panel.md) | The Schedules panel: create, approve, watch and stop scheduled tasks | someone running work unattended | make a task, see its grant, approve it, answer and stop its runs | Schedules | written, not walked | - |
| [SCHD-01](schedules/SCHD-01-nightly-task.md) | Create a nightly task and see it run | someone running work unattended | create a nightly task and see it run | Schedules | written, not walked | - |
| [SCHD-02](schedules/SCHD-02-run-now.md) | Run a task now and inspect the session | someone running work unattended | run a task now and inspect the session | Schedules | written, not walked | - |
| [SCHD-03](schedules/SCHD-03-permission.md) | A run needs permission: approve or deny | someone running work unattended | a run needs permission: approve or deny | Schedules | written, not walked | - |
| [SCHD-04](schedules/SCHD-04-missed-run.md) | A run missed while the computer was off | someone running work unattended | a run missed while the computer was off | Schedules | written, not walked | - |
| [SCHD-05](schedules/SCHD-05-pause-all.md) | Pause every schedule | someone running work unattended | pause every schedule | Schedules | written, not walked | - |
| [SCHD-06](schedules/SCHD-06-budget-stop.md) | A run stops at its budget | someone running work unattended | a run stops at its budget | Schedules | written, not walked | - |
| [SCHD-07](schedules/SCHD-07-agent-proposal.md) | An agent proposes a task and the user approves it | someone running work unattended | an agent proposes a task and the user approves it | Schedules | written, not walked | - |
| [SCHD-08](schedules/SCHD-08-cli-parity.md) | The same with `imperium schedule` | someone running work unattended | the same with `imperium schedule` | Schedules | written, not walked | - |
| [SCHD-09](schedules/SCHD-09-deferral.md) | A due run waits: do not disturb or a hardware lease | someone running work unattended | a due run waits: do not disturb or a hardware lease | Schedules | written, not walked | - |

Journeys already covered by coded end-to-end checks in `apps/desktop/e2e/journeys/` (they run the same flows against the fake daemon at 1440x900 dark and check axe, transparency and a screenshot matrix): J1 first run -> ONB-01..03; J2 create environment -> ENV-01; J3 send -> ONB-02, SES-01; J4 read while streaming -> SES-02, SES-11; J5 permissions and approval -> SES-04, POL-01; J6 queue and steer -> SES-02; J7 model, effort, mode, context -> SES-05, SES-10; J8 attach, paste, mention, slash, voice -> SES-02, SES-03; J9 review -> SES-09; J10 settings search, theme, accent, density -> SHL-06, SHL-01; J11 local models -> MOD-02, MOD-03, MOD-01; J12 connector and J12b plugin -> EXT-01, EXT-02; J13 layout -> SHL-04; J14 keyboard only -> SHL-03, SHL-05; J15 daemon away -> ONB-01, SHL-07; J16 subagent -> SES-10; J19 search, export, archive, delete -> SES-07; J20 Ratio profile -> PRF-01; J22 personality voice -> SET-04; J23 dictation, consent and refused microphone and J24 read aloud and auto-read -> SES-03; the `files.spec.ts`, `comments.spec.ts`, `markdown.spec.ts` and `slides.spec.ts` specs -> FIL-01. Those checks do not read these files; a changed step here should be mirrored there.

## Coverage

### Daemon settings (registry): 258 keys, each mapped to one journey

Per journey: SCHD-03: 1, SCHD-07: 1, SCHD-09: 3, EXT-01: 5, POL-02: 10, REM-02: 3, REM-03: 6, SET-01: 9, SET-02: 26, SET-03: 27, SET-04: 2, SET-05: 17, SET-06: 25, SET-07: 8, SET-08: 9, SET-09: 9, SET-10: 4, SET-11: 18, SET-12: 5, SET-13: 12, SET-14: 5, SET-15: 18, SHL-06: 1, SHL-07: 3, WEB-01: 24, WT-01: 10. The Settings pane is the one that shows the row (`SECTION_PANES` in `settings/sections.ts`); `sessions.worktree_dir` is hidden (deprecated; migrated through the Worktrees pane notice, WT-01). The per-key controls, value choices, and who may set each key are in the "Settings in this journey" table of the owning journey.

| Daemon setting key | Settings pane | Journey |
| --- | --- | --- |
| `daemon.port` | Daemon | SHL-07 |
| `daemon.server` | Daemon | SHL-07 |
| `daemon.socket` | Daemon | SHL-07 |
| `agents.max_steps` | Agents | SET-01 |
| `agents.loop_detection` | Agents | SET-01 |
| `agents.loop_repeat_limit` | Agents | SET-01 |
| `agents.loop_window` | Agents | SET-01 |
| `agents.resume_days` | Agents | SET-01 |
| `sessions.worktree_dir` | (hidden) | WT-01 |
| `worktrees.mode` | Worktrees | WT-01 |
| `worktrees.location` | Worktrees | WT-01 |
| `worktrees.custom_path` | Worktrees | WT-01 |
| `worktrees.branch_prefix` | Worktrees | WT-01 |
| `worktrees.base` | Worktrees | WT-01 |
| `worktrees.cleanup` | Worktrees | WT-01 |
| `worktrees.keep_unmerged` | Worktrees | WT-01 |
| `worktrees.max_worktrees` | Worktrees | WT-01 |
| `worktrees.max_disk_gb` | Worktrees | WT-01 |
| `workspaces.root` | Data and storage | SHL-06 |
| `models.default` | Models | SET-05 |
| `models.folders` | Models | SET-05 |
| `models.local.enabled` | Models | SET-05 |
| `models.local.tuned_profiles` | Models | SET-05 |
| `models.download_dir` | Models | SET-05 |
| `models.effort` | Models | SET-05 |
| `models.suggest_downloads` | Models | SET-05 |
| `models.list_models` | Models | SET-05 |
| `routing.prefer` | Models | SET-05 |
| `routing.builtin_cpu_lane` | Models | SET-05 |
| `routing.max_queue_wait_s` | Models | SET-05 |
| `routing.cost_score` | Models | SET-05 |
| `routing.score_mtok` | Models | SET-05 |
| `routing.wait_usd_per_min` | Models | SET-05 |
| `routing.deadline_tokens` | Models | SET-05 |
| `routing.long_context_tokens` | Models | SET-05 |
| `routing.escalation_attempts` | Models | SET-05 |
| `routing.knowledge_model` | Knowledge | SET-08 |
| `escalation.profile` | Agents | SET-01 |
| `escalation.kinds` | Agents | SET-01 |
| `escalation.threshold` | Agents | SET-01 |
| `knowledge.enabled` | Knowledge | SET-08 |
| `knowledge.max_per_session` | Knowledge | SET-08 |
| `knowledge.parallel_answers` | Knowledge | SET-08 |
| `knowledge.answer_max_steps` | Knowledge | SET-08 |
| `knowledge.max_questions_per_turn` | Knowledge | SET-08 |
| `knowledge.answer_reserve` | Knowledge | SET-08 |
| `knowledge.stale_threshold` | Knowledge | SET-08 |
| `knowledge.default_timeout_s` | Knowledge | SET-08 |
| `runtime.llamacpp.backend` | Models | SET-06 |
| `runtime.llamacpp.custom_path` | Models | SET-06 |
| `runtime.llamacpp.find_existing` | Models | SET-06 |
| `runtime.llamacpp.context` | Models | SET-06 |
| `runtime.llamacpp.initial_pool` | Models | SET-06 |
| `runtime.llamacpp.auto_install` | Models | SET-06 |
| `runtime.llamacpp.update_external` | Models | SET-06 |
| `runtime.llamacpp.check_updates` | Models | SET-06 |
| `runtime.llamacpp.prefer_user_build` | Models | SET-06 |
| `runtime.llamacpp.parallel` | Models | SET-06 |
| `runtime.llamacpp.cache_type` | Models | SET-06 |
| `runtime.llamacpp.idle_unload_s` | Models | SET-06 |
| `runtime.llamacpp.gpu_rebalance` | Models | SET-06 |
| `runtime.llamacpp.max_thinking_tokens` | Models | SET-06 |
| `runtime.llamacpp.ram_headroom_mb` | Models | SET-06 |
| `runtime.llamacpp.extra_args` | Models | SET-06 |
| `runtime.vllm.command` | Models | SET-06 |
| `runtime.vllm.max_gpu_memory_utilization` | Models | SET-06 |
| `runtime.vllm.extra_args` | Models | SET-06 |
| `runtime.vllm.version` | Models | SET-06 |
| `runtime.vllm.docker_image` | Models | SET-06 |
| `runtime.vllm.wsl_distro` | Models | SET-06 |
| `runtime.cursus.custom_path` | Models | SET-06 |
| `runtime.cursus.device` | Models | SET-06 |
| `runtime.cursus.context` | Models | SET-06 |
| `runtime.cursus.extra_args` | Models | SET-06 |
| `limits.mode` | Agents | SET-03 |
| `limits.commands.memory_mb` | Agents | SET-03 |
| `limits.commands.processes` | Agents | SET-03 |
| `limits.commands.cpu_percent` | Agents | SET-03 |
| `limits.mcp.memory_mb` | Agents | SET-03 |
| `limits.mcp.processes` | Agents | SET-03 |
| `limits.mcp.cpu_percent` | Agents | SET-03 |
| `limits.hooks.memory_mb` | Agents | SET-03 |
| `limits.hooks.processes` | Agents | SET-03 |
| `limits.hooks.cpu_percent` | Agents | SET-03 |
| `limits.browser.memory_mb` | Agents | SET-03 |
| `limits.browser.processes` | Agents | SET-03 |
| `limits.browser.cpu_percent` | Agents | SET-03 |
| `limits.internal.memory_mb` | Agents | SET-03 |
| `limits.internal.processes` | Agents | SET-03 |
| `limits.internal.cpu_percent` | Agents | SET-03 |
| `limits.lookup.memory_mb` | Agents | SET-03 |
| `limits.lookup.processes` | Agents | SET-03 |
| `limits.lookup.cpu_percent` | Agents | SET-03 |
| `limits.models.mode` | Agents | SET-03 |
| `limits.models.margin_mb` | Agents | SET-03 |
| `limits.session.memory_mb` | Agents | SET-03 |
| `limits.session.processes` | Agents | SET-03 |
| `limits.total.memory_mb` | Agents | SET-03 |
| `limits.total.processes` | Agents | SET-03 |
| `limits.watchdog.enabled` | Agents | SET-03 |
| `limits.watchdog.reserve_mb` | Agents | SET-03 |
| `hardware.vram_mb` | Models | SET-07 |
| `hardware.ram_mb` | Models | SET-07 |
| `gpu.enabled` | Models | SET-07 |
| `gpu.backend` | Models | SET-07 |
| `gpu.afterburner_path` | Models | SET-07 |
| `gpu.compute_profile` | Models | SET-07 |
| `gpu.restore_profile` | Models | SET-07 |
| `gpu.max_clock_mhz` | Models | SET-07 |
| `mcp.trusted_projects` | Connectors | EXT-01 |
| `extensions.plugin_dirs` | Connectors | EXT-01 |
| `extensions.disabled_plugins` | Connectors | EXT-01 |
| `extensions.lazy` | Connectors | EXT-01 |
| `extensions.eager` | Connectors | EXT-01 |
| `memory.enabled` | Memory | SET-09 |
| `memory.write.global` | Memory | SET-09 |
| `memory.write.environment` | Memory | SET-09 |
| `memory.recall` | Memory | SET-09 |
| `memory.max_index_tokens` | Memory | SET-09 |
| `memory.max_recall_tokens` | Memory | SET-09 |
| `memory.session_search` | Memory | SET-09 |
| `memory.session_search_scope` | Memory | SET-09 |
| `memory.embedding_model` | Memory | SET-09 |
| `policy.personality` | Personality | SET-04 |
| `policy.voice_strength` | Personality | SET-04 |
| `workflow.enabled` | Workflow | SET-10 |
| `workflow.packs` | Workflow | SET-10 |
| `workflow.default_pack` | Workflow | SET-10 |
| `workflow.enforce` | Workflow | SET-10 |
| `github.autofix.enabled` | GitHub | SET-13 |
| `github.autofix.push` | GitHub | SET-13 |
| `github.autofix.max_attempts_per_pr` | GitHub | SET-13 |
| `github.automerge.allowed` | GitHub | SET-13 |
| `github.automerge.default_method` | GitHub | SET-13 |
| `github.session_gh` | GitHub | SET-13 |
| `github.autofix.poll_s` | GitHub | SET-13 |
| `github.autofix.responders` | GitHub | SET-13 |
| `github.autofix.model` | GitHub | SET-13 |
| `github.autofix.comment` | GitHub | SET-13 |
| `github.autofix.comment_replies_per_hour` | GitHub | SET-13 |
| `github.autofix.budget_usd_per_day` | GitHub | SET-13 |
| `permissions.mode` | Permissions | POL-02 |
| `permissions.subagent_push` | Permissions | POL-02 |
| `permissions.read_only_commands` | Permissions | POL-02 |
| `permissions.check_redirect_targets` | Permissions | POL-02 |
| `permissions.accept_edits_commands` | Permissions | POL-02 |
| `permissions.auto.classifier` | Permissions | POL-02 |
| `permissions.auto.classify_all_shell` | Permissions | POL-02 |
| `permissions.auto.model` | Permissions | POL-02 |
| `permissions.auto.flagged_model` | Permissions | POL-02 |
| `permissions.auto.timeout_s` | Permissions | POL-02 |
| `permissions.auto.max_fallbacks` | Permissions | POL-02 |
| `permissions.auto.cooldown_s` | Permissions | POL-02 |
| `isolation.tier` | Isolation | SET-12 |
| `isolation.os_backend` | Isolation | SET-12 |
| `isolation.container_runtime` | Isolation | SET-12 |
| `isolation.container_image` | Isolation | SET-12 |
| `isolation.network` | Isolation | SET-12 |
| `web.enabled` | Web and search | WEB-01 |
| `web.search` | Web and search | WEB-01 |
| `web.searxng_url` | Web and search | WEB-01 |
| `web.api_key` | Web and search | WEB-01 |
| `web.search_fallback` | Web and search | WEB-01 |
| `web.local.engines` | Web and search | WEB-01 |
| `web.local.safe_search` | Web and search | WEB-01 |
| `web.local.timeout_s` | Web and search | WEB-01 |
| `web.local.idle_stop_s` | Web and search | WEB-01 |
| `web.brave_key` | Web and search | WEB-01 |
| `web.tavily_key` | Web and search | WEB-01 |
| `web.kagi_key` | Web and search | WEB-01 |
| `web.exa_key` | Web and search | WEB-01 |
| `web.archive_fallback` | Web and search | WEB-01 |
| `web.allow_domains` | Web and search | WEB-01 |
| `web.cache_ttl_s` | Web and search | WEB-01 |
| `web.cache_max_mb` | Web and search | WEB-01 |
| `web.robots` | Web and search | WEB-01 |
| `web.robots_unreachable` | Web and search | WEB-01 |
| `web.browser` | Web and search | WEB-01 |
| `web.browser_path` | Web and search | WEB-01 |
| `web.headless` | Web and search | WEB-01 |
| `web.download_dir` | Web and search | WEB-01 |
| `web.download_max_mb` | Web and search | WEB-01 |
| `media.image.backend` | Images and video | SET-11 |
| `media.image.endpoint` | Images and video | SET-11 |
| `media.image.model` | Images and video | SET-11 |
| `media.image.comfyui_url` | Images and video | SET-11 |
| `media.image.workflow` | Images and video | SET-11 |
| `voice.transcription` | Speech | SET-11 |
| `voice.local.binary` | Speech | SET-11 |
| `voice.local.model` | Speech | SET-11 |
| `voice.local.download` | Speech | SET-11 |
| `voice.local.model_repo` | Speech | SET-11 |
| `voice.local.model_file` | Speech | SET-11 |
| `voice.local.gpu` | Speech | SET-11 |
| `voice.local.threads` | Speech | SET-11 |
| `voice.local.language` | Speech | SET-11 |
| `voice.local.idle_stop_s` | Speech | SET-11 |
| `voice.local.start_timeout_s` | Speech | SET-11 |
| `voice.local.convert` | Speech | SET-11 |
| `voice.local.extra_args` | Speech | SET-11 |
| `phone.bind` | Phone | REM-02 |
| `phone.allow_lan` | Phone | REM-02 |
| `phone.public_url` | Phone | REM-02 |
| `api.openai_compatible.enabled` | API | REM-03 |
| `api.openai_compatible.port` | API | REM-03 |
| `api.openai_compatible.bind` | API | REM-03 |
| `api.openai_compatible.allow_lan` | API | REM-03 |
| `api.openai_compatible.max_concurrent` | API | REM-03 |
| `api.openai_compatible.expose` | API | REM-03 |
| `pets.enabled` | Pets | SET-14 |
| `pets.pet` | Pets | SET-14 |
| `pets.folders` | Pets | SET-14 |
| `pets.sleep_after_minutes` | Pets | SET-14 |
| `pets.fidget` | Pets | SET-14 |
| `pets.behaviours` | Pets | SET-14 |
| `resume.mode` | Sessions | SET-15 |
| `resume.at_time` | Sessions | SET-15 |
| `resume.retry_every_minutes` | Sessions | SET-15 |
| `resume.max_wait_hours` | Sessions | SET-15 |
| `context.auto_compact_at` | Agents | SET-01 |
| `harness.dereference` | Agents | SET-02 |
| `harness.dereference_max_tokens` | Agents | SET-02 |
| `harness.dereference_timeout_s` | Agents | SET-02 |
| `harness.dereference_history_chars` | Agents | SET-02 |
| `harness.state` | Agents | SET-02 |
| `harness.state_max_chars` | Agents | SET-02 |
| `harness.state_reemit_turns` | Agents | SET-02 |
| `harness.hints` | Agents | SET-02 |
| `harness.clarify` | Agents | SET-02 |
| `harness.clarify_below` | Agents | SET-02 |
| `harness.adaptive_effort` | Agents | SET-02 |
| `harness.tool_loading` | Agents | SET-02 |
| `harness.workflow_core` | Agents | SET-02 |
| `harness.task_scope` | Agents | SET-02 |
| `harness.task_scope_summary_tokens` | Agents | SET-02 |
| `harness.task_scope_min_tokens` | Agents | SET-02 |
| `harness.task_scope_store_mib` | Agents | SET-02 |
| `harness.task_scope_max_mib` | Agents | SET-02 |
| `harness.commit_coauthors` | Agents | SET-02 |
| `harness.result_spill` | Agents | SET-02 |
| `harness.result_spill_min_chars` | Agents | SET-02 |
| `harness.clear_stale_results` | Agents | SET-02 |
| `harness.parallel_reads` | Agents | SET-02 |
| `harness.clear_after_turns` | Agents | SET-02 |
| `harness.summary_timeout_s` | Agents | SET-02 |
| `ratio.enabled` | Agents | SET-02 |
| `harness.code_mode` | Agents | SET-02 |
| `harness.select` | Agents | SET-02 |
| `sessions.auto_archive_after_days` | Sessions | SET-15 |
| `sessions.auto_archive_on_pr_close` | Sessions | SET-15 |
| `sessions.agent_state_keep` | Sessions | SET-15 |
| `sessions.checkpoints` | Sessions | SET-15 |
| `attachments.describe` | Sessions | SET-15 |
| `attachments.describe_with` | Sessions | SET-15 |
| `attachments.describe_max_tokens` | Sessions | SET-15 |
| `attachments.describe_timeout_s` | Sessions | SET-15 |
| `attachments.describe_max_images` | Sessions | SET-15 |
| `attachments.describe_max_chars` | Sessions | SET-15 |
| `terminal.enabled` | Sessions | SET-15 |
| `terminal.shell` | Sessions | SET-15 |
| `files.write_enabled` | Sessions | SET-15 |
| `sessions.attachment_max_mib` | Sessions | SET-15 |
| `scheduler.hardware_lock` | Agents and workflow | SCHD-09 |
| `scheduler.max_running` | Agents and workflow | SCHD-09 |
| `scheduler.dnd` | Agents and workflow | SCHD-09 |
| `scheduler.pause_limit` | Agents and workflow | SCHD-03 |
| `scheduler.agent_max_budget_usd` | Agents and workflow | SCHD-07 |

### App settings: 40 keys

| App setting (settings document) | Section | Journey |
| --- | --- | --- |
| `theme` | Appearance | SHL-01 |
| `darkPalette` | Appearance | SHL-01 |
| `lightPalette` | Appearance | SHL-01 |
| `accent` | Appearance | SHL-01 |
| `transparency` | Appearance | SHL-01 |
| `windowTransparency` | Appearance | SHL-01 |
| `glassTransparency` | Appearance | SHL-01 |
| `uiScale` | Appearance | SHL-01 |
| `proseScale` | Appearance | SHL-01 |
| `codeScale` | Appearance | SHL-01 |
| `maxProseCh` | Appearance | SHL-01 |
| `density` | Appearance | SHL-01 |
| `proseFont` | Appearance | SHL-01 |
| `reduceMotion` | Appearance | SHL-01 |
| `sendKey` | Chat | SES-11 |
| `renderMarkdown` | Chat | SES-11 |
| `wrapCode` | Chat | SES-11 |
| `autoScroll` | Chat | SES-11 |
| `pushToTalkKey` | Chat | SES-11, SES-03 |
| `soundOnApproval` | Notifications | SHL-02 |
| `soundOnFinish` | Notifications | SHL-02 |
| `titleBadge` | Notifications | SHL-02 |
| `notifyOnlyInBackground` | Notifications | SHL-02 |
| `notifyApproval` | Notifications | SHL-02 |
| `notifyFinished` | Notifications | SHL-02 |
| `notifyFailed` | Notifications | SHL-02 |
| `notifyBudget` | Notifications | SHL-02 |
| `notifyDownload` | Notifications | SHL-02 |
| `notifyUpdate` | Notifications | SHL-02 |
| `notifyInitiative` | Notifications | SHL-02 |
| `restoreSession` | General | SHL-06, ONB-01 |
| `autoStartDaemon` | Daemon | SHL-07 |
| `updateIntervalDays` | Updates | SHL-08 |
| `checkUpdatesAtLogin` | Updates | SHL-08 |
| `enabledMods` | Mods | EXT-03 |
| `modelMarks` | Models panel (Favourite/Hide) | MOD-05 |
| `houseModelsDismissed` | New session card | MOD-06 |
| `tour` | Tour | ONB-03 |
| `tipsSeen` | First-use tips | ONB-03 |
| `shortcuts` | Keyboard | SHL-03 |

### Everything that is not a registry row

Budgets, path grants and rules, MCP servers, plugin marketplaces, endpoints, the model table and per-model options, global runtime tunables, routing rules, Ratio and harness keys, initiative, load, secrets, remote TLS, projects, schedules, hooks, and the structured media keys are listed with the screen or command that edits them and their journey in [CLI-03](cli/CLI-03-file-only-settings.md). Keys that the config schema holds but the desktop has no control for (gaps): see G-1 to G-6 below.

## Suspected issues (to confirm or reject during the walk)

Found while reading the code; none has been seen in the running app. Each says where to look. Severity is a guess for ordering only.

| Id | Where | What looks wrong | Confirm by |
| --- | --- | --- | --- |
| S-01 | `apps/desktop/src/daemon/userCall.ts`, used by `SettingsWindow`, `PermissionsSection`, `ApiSection`, `BudgetsEditor`, `RuntimeCard`, connectors, plugins | `userCaller.call` calls the Tauri `invoke` directly, with no browser fallback, although the file's header says a browser preview makes these calls as ordinary ones (that is `callAsUser`, which only some screens use). In method B every user-only setting (200 of 243 keys), permission save, API change, budget save, runtime install and connector edit would fail with a bridge error. When attached to a non-local daemon the app also refuses them by design, with an unseen message | Change `Port`, a permission rule and a budget in method B and A; record the error text |
| S-02 | `ConfigRow`, `SettingsWindow.setConfigValue` | After a failed save the typed text stays in the field and the only cue is a danger notice at the top of the window, possibly scrolled out of view; the row does not revert | Enter an invalid path in a long pane and scroll |
| S-03 | `panels/Composer.tsx` send button tooltip | The tooltip always says "(Enter)" even when Settings -> General "Send with" is Ctrl+Enter | Set Ctrl+Enter and hover Send |
| S-04 | `panels/Composer.tsx` mic button | The microphone button is always drawn, even with no speech-to-text configured (`voice.transcription`), so first use ends in an error strip | Fresh install, click the mic |
| S-05 | White default accent (`settings.ts`) | White accent on the light themes may fail 3:1 for buttons, focus rings and the connection light | Contrast-check primary buttons and focus ring on Lilac, Peach, Mint |
| S-06 | `PermissionsSection`, `BudgetsSection` | Unsaved edits may be lost silently when you switch Settings sections | Edit a rule, switch pane, come back. Fixed in UX-REWORK/settings-1: drafts survive a change of pane and closing asks Save changes? (POL-01 steps 11-12). |
| S-07 | `panels/ProfileSelect.tsx` | When `harnesses.list` fails the picker is not drawn at all, with no hint why | Fake daemon failing `harnesses.list` |
| S-08 | `settings/DataSection.tsx` | "Reset app settings" resets everything except tour and tips at once, with no confirmation or undo | Click Reset after changing many settings. Fixed in UX-REWORK/settings-1: Reset asks first and offers Undo (SHL-06 step 8). |
| S-09 | Environment "Memory & working folder" | Editing Memory.md is possible when `memory.enabled` is off, with no hint that agents will ignore it | Turn memory off, open the section |
| S-10 | `settings/ModsSection.tsx` | Empty state still says "Connect to imperiumd" (old daemon name; the daemon is imperium-core) | Open Mods with no daemon |
| S-11 | `panels/HouseModelCard.tsx`, `settings/settings.ts` comment | Text says "Emperor and Consul are the models Imperium is built around"; under the current terminology Princeps is the model and Emperor and Consul are Ratio profiles | Read the first-run card |
| S-12 | `panels/NewSessionPanel.tsx` | The "Start in a new worktree" switch always starts off, whatever `worktrees.mode` says (per-session should mean on) | Set mode per-session and open New session |
| S-13 | `settings/AboutSection.tsx` | "Source" shows the repository address as plain text, not a link | Click it |
| S-14 | Connection banner | A plain ws:// URL to a non-loopback host is accepted with no warning | Connect to a LAN host |
| S-15 | Config file | Unknown or misspelt keys may be accepted silently | Add `[daemon] prot = 1` and restart |
| S-16 | `tour/tips.ts` "Writing to an agent" | The tip says the send key is chosen in Settings -> Appearance; it is in Settings -> General | Read the first-use tip |
| S-17 | `panels/SessionEntries.tsx` | An answered inline permission request shows only "Answered", while the Approvals card says "Allowed once", "Always allowed" or "Denied"; the history does not say what was decided | Answer one, scroll back |
| S-18 | Settings -> Permissions vs session footer | Same setting, two vocabularies: the row offers "Ask", "Default", "Auto", "Accept edits", "Plan", "Full"; the session select offers "Ask every time", "Ask by rules", "Auto", "Accept edits", "Plan only", "Full access" | Compare the two lists. Fixed in UX-REWORK/settings-1: Settings and the footer share one list of names, order and descriptions (POL-02 step 2). |
| S-19 | `SECTION_PANES` | The Agents pane holds 57 rows (agent loop, harness aids, Ratio, resource limits) and the Models pane 48, with no sub-grouping; only search helps | Scroll both panes. Fixed in UX-REWORK/settings-1: sub-headings in Agents, Models and the other long panes (SRP step 2). |
| S-20 | `ConfigRow` | Every description ends with the raw key in brackets ("(web.cache_ttl_s)"), which is developer wording in a user pane (docs/22 "Copy and tone") | Read any row. Fixed in UX-REWORK/settings-1: no key in descriptions (SRP step 1). |
| S-21 | Settings -> Panels and Data and storage | "Reset layout" appears twice with the same text | Open both |
| S-22 | `settings/shortcuts.ts` | Only 6 panels have toggle shortcuts (no Approvals, Agents, Worktrees, Resources, Telemetry, Preview, Browser); approvals are the most urgent panel | Open Keyboard |
| S-23 | Composer | The hover-only actions ("Branch from here") may not appear on keyboard focus | Tab through a transcript |

### Gaps: config the desktop cannot edit

- G-1: `runtime.llamacpp.models."<id>".moe_context_policy` (speed, context or balanced) has a daemon and protocol field (`LocalLaunchSettings.moe_context_policy`) and docs (docs/04) but no control in the Model configuration dialog (`modelSettingsTable.ts` has "Experts in RAM" only). MOD-04 step 7.
- G-2: no in-app way to remove or edit a hosted endpoint (`endpoints.<id>`) or its secret. MOD-05 step 10.
- G-3: no pairing button, QR code or paired-device list for the phone; pairing is `imperium phone pair` only. REM-02.
- G-4: `api.openai_compatible.max_concurrent` has no row: the API pane draws only its own controls and hides the generic rows. REM-03 step 10.
- G-5: no memory browser or editor for global memories (only the environment Memory.md); `imperium memory` only. SET-09.
- G-6: no per-session workflow pack choice or manifest viewer. SET-10.

### Documentation defects found while writing

- docs/10-configuration.md "Implemented settings" lacks 75 of the registry's keys: `extensions.disabled_plugins`, `gpu.afterburner_path`, `gpu.backend`, `gpu.compute_profile`, `gpu.max_clock_mhz`, `gpu.restore_profile`, `hardware.ram_mb`, `harness.clear_after_turns`, `harness.dereference_history_chars`, `harness.dereference_timeout_s`, `harness.task_scope_max_mib`, `harness.task_scope_min_tokens`, `harness.task_scope_store_mib`, `isolation.container_image`, `isolation.network`, `knowledge.answer_max_steps`, `knowledge.answer_reserve`, `knowledge.default_timeout_s`, `knowledge.enabled`, `knowledge.max_per_session`, `knowledge.max_questions_per_turn`, `knowledge.parallel_answers`, `knowledge.stale_threshold`, `limits.browser.cpu_percent`, `limits.browser.memory_mb`, `limits.browser.processes`, `limits.commands.cpu_percent`, `limits.commands.memory_mb`, `limits.commands.processes`, `limits.hooks.cpu_percent`, `limits.hooks.memory_mb`, `limits.hooks.processes`, `limits.internal.cpu_percent`, `limits.internal.memory_mb`, `limits.internal.processes`, `limits.mcp.cpu_percent`, `limits.mcp.memory_mb`, `limits.mcp.processes`, `limits.models.margin_mb`, `limits.session.processes`, `limits.total.memory_mb`, `limits.total.processes`, `limits.watchdog.reserve_mb`, `media.image.backend`, `media.image.comfyui_url`, `media.image.endpoint`, `media.image.model`, `media.image.workflow`, `memory.max_recall_tokens`, `permissions.auto.cooldown_s`, `permissions.auto.max_fallbacks`, `permissions.auto.timeout_s`, `pets.fidget`, `pets.pet`, `pets.sleep_after_minutes`, `resume.max_wait_hours`, `resume.retry_every_minutes`, `runtime.vllm.docker_image`, `runtime.vllm.extra_args`, `voice.local.extra_args`, `voice.local.language`, `voice.local.model`, `voice.local.model_file`, `voice.local.model_repo`, `voice.local.start_timeout_s`, `web.api_key`, `web.browser_path`, `web.cache_max_mb`, `web.download_max_mb`, `web.exa_key`, `web.headless`, `web.kagi_key`, `web.robots_unreachable`, `web.searxng_url`, `web.tavily_key`. The registry (`crates/imperium-config/src/registry/table.rs`) is the authority; a doc update is needed (owner: documenter in a separate change; not done here because this task writes only under docs/journeys).
- docs/10 says `config.describe` sources are "default, user, project, or env"; the app also shows "app" (models.toml); the ConfigRow badge "set in the model configuration" covers it.
- The tips and the e2e README refer to "Settings -> Appearance" for the send key (S-16).

## Adding or changing a journey

Follow the user-journeys skill: ids are stable (`<AREA>-<nn>-<slug>`), keep the "Replaces" line when you rename, one journey per file under about 100 lines of steps (the settings tables are generated from the registry and may run longer), add a dated "What changed" entry, and update the index row and the coverage tables in the same commit as the UI change. The settings tables were produced by script from `table.rs`; if a key is added there it must be added to the owning journey's table and to the coverage table.

Lint: the `docs` CI job runs markdownlint over this folder. The journey template puts a table or list directly under a label line ("Steps", "Success criteria", "Settings in this journey"); write a blank line before and after every table and list, and wrap bare URLs in angle brackets or backticks. Check with `npx --yes markdownlint-cli2 "docs/journeys/**/*.md"` (add `--fix` for the blank lines) and `python scripts/ci/check-links.py .`.
