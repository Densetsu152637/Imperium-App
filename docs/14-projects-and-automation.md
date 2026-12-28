# 14 — Projects and automation

## Environments (implemented)

An **environment** is the unit users work in: a name, an optional icon and colour, and one or
more folders. The folders are the sandbox the agent works in: its file tools accept any path
inside any of them, and `run_command` runs in the first folder (the working directory) under the
session's isolation tier, which can write to every folder
([isolation](05-tools-and-isolation.md#isolation-tiers)). A session belongs to one environment
and records it (`environment_id` and `folders` in `session.list`); folders added later apply to
sessions started from then on.

The daemon keeps environments in `environments.json` in its data folder (a file that cannot be read
is set aside as `environments.json.unreadable`, and until the next restart the store is read-only:
every change fails with an error saying so, instead of saving a new store over it) and serves them over
RPC:

| Method | Params | Result |
| --- | --- | --- |
| `environments.list` | `{}` | `{ environments: EnvironmentInfo[], git: string[] }` (`git`: ids of local environments with a folder inside a git repository, which can start sessions on worktrees; also sent with `environments.changed`) |
| `environments.create` | `{ name, icon?, color?, folders, runtime?, persistent_agent?, pet?, project_worktrees?, worktree_dir? }` (`persistent_agent` is [deprecated](#persistent-agents-implemented)) | `EnvironmentInfo` |
| `environments.update` | `{ id, name?, icon?, color?, pinned?, runtime?, persistent_agent?, pet?, project_worktrees?, worktree_dir? }` (empty icon/colour/pet/worktree_dir clears it; `persistent_agent` is [deprecated](#persistent-agents-implemented): `true` adds the default agent when there are none, `false` removes only that default agent and is refused with an error when the environment has more than one agent or an agent with a role) | `EnvironmentInfo` |
| `environments.test_runtime` | `{ id }` | `{ ok, message }` |
| `environments.delete` | `{ id }` | `{}` (folders and running sessions are left alone; Home is refused) |
| `environments.add_folder` | `{ id, folder }` (an existing absolute folder) | `EnvironmentInfo` |
| `environments.remove_folder` | `{ id, folder }` | `EnvironmentInfo` |
| `environments.request_folder` | `{ id, folder, wait_s? }` | `{ status, detail, approval_id?, environment? }` (`status`: `applied`, `unchanged`, `pending`, `denied`): the MCP server's way to add a folder. Never silent: a folder the daemon never hands out (the filesystem root, the home folder or one holding it, system folders, credential stores, the daemon's own data, a folder the file tools refuse) is refused with `-32005`; a deny rule refuses it; an `allow` rule for the tool `environment_add_folder` (named exactly; `*` rules do not count; the pattern is a path glob) applies it; anything else queues an `environment_access` approval for the user and replies `pending` after `wait_s` (default 0), applying the folder when the user approves. Every check runs again at approval; at most 16 requests wait at once. Local runtimes only. Logged. |
| `environments.request_memory` | `{ id, name, description, kind, body, wait_s? }` | the same result: writes an entry into the environment's `Memory.md` ([17](17-memory.md#environment-memory-implemented)). The entry is checked as `memory_remember` checks it first; then `memory.write.environment` decides: `off` refuses (`-32005`), `auto` writes, `ask` (the default) queues an approval showing the whole entry. |

**Who may call what.** `environments.add_folder`, `environments.remove_folder`, `environments.delete` and an agent's delete are the user's own (a process of the user's own on the local socket; the app, `imperium`): a caller that is not the user is refused with `-32005` and adds folders through `environments.request_folder`, which asks. A caller that is not the user is also refused a protected folder (the home folder, a credential store, the daemon's own data, the policy floor, and a WSL `/mnt/<drive>` path to one, judged and kept as it resolves on the drive) in `environments.create`, in `session.create`'s `project_dir` and in `session.eval_create`; of a `workspaces.root` outside the data folder, the folder itself and the environments' working folders in it (named by an environment's id, a deleted one's too) are the daemon's own, and a project kept beside them is not; the environment store judges the folder it keeps, so a link swapped between the check and the save does not get past it. `session.eval_create` and `session.prompt_preview` also leave a widening mode (`accept_edits`, `full`), a harness, an agent profile, a plugin folder or an environment whose own permissions allow more to the user. A folder is checked when stored, not again when a session starts. On a server nobody can be told from a person: the folder guards and the attach rule below apply to every caller, and the widening gates stay open to token holders.

`session.attach` with a plain `path` from a caller that is not the user is a mention: held to the session's folders, nothing is copied. A session's creator (and the connection that claimed it with `release_on_idle`, for a session in a temporary environment) may archive it; every other archive is the user's own.

`EnvironmentInfo` is `{ id, name, icon, color, folders, pinned, runtime, agents, persistent_agent
(deprecated), agent_session_id (deprecated), pet, project_worktrees, worktree_dir, builtin, plugins, temporary }`, where `plugins` is `{ enabled, disabled, dismissed_suggestions, muted_suggestion_sources }`, lists of plugin names the environment turns on or off for its sessions (set by `plugins.set_enabled` with `environment`; the last two are the offers the user dismissed and the canonical project folders whose offers are muted, set by `plugins.dismiss_suggestion`; see [06](06-extensibility.md#plugin-marketplaces)), `builtin` marks [Home](#home-implemented), `project_worktrees` (on unless turned off) and `worktree_dir` (the environment's own worktrees folder, or null for the global one)
opens the folders' [git worktrees](#worktrees) to its sessions, and `pet` is the environment's default pet (an installed pet's id) for the
[nursery](16-pets.md#imperium-nursery), or none to let the nursery decide; folders first-to-last with the working directory first; pinned environments are listed first by clients. Every change is announced to all clients as `environments.changed`
(the full list). `session.create` takes `environment_id`; `project_dir` still works and maps to
the environment whose first folder it is, created (named after the folder) when there is none.
Sessions from before environments are moved the same way when the daemon resumes them, and the
desktop app turns each folder it had opened into an environment the first time it connects.

From the command line: `imperium env list`, `imperium env create <name> [folder...]`,
`imperium env add-folder <env> <folder>`, `imperium env remove-folder <env> <folder>`,
`imperium env rename <env> <name>`, `imperium env delete <env>` (an environment by name or id),
`imperium env set-runtime <env> local|docker|wsl|ssh [--image I] [--container C] [--distro D]
[--host H]`, `imperium env test <env>`, `imperium env agent list|add|set|rm`
([persistent agents](#persistent-agents-implemented)), and
`imperium chat --env <name|id> [--worktree [BRANCH]]`.

### Temporary environments (implemented)

An agent started through the [MCP harness](20-claude-harness.md) does not leave an environment
in the user's list. An environment the harness makes (`start_session` with `project_dir` when no
environment has that folder first, which sends `session.create` `temporary_environment`, or
`create_environment`, which sends `environments.create` `temporary`) is marked `temporary: true`
in `environments.json`, and `environments.list` shows the flag so a client can hide or badge it
(protocol 0.110).

**An agent's own settings.** A persistent agent keeps a model, permission mode and effort of its
own, passed at every start; without one it follows the global setting (`follow` in
`environments.agent_update`). Only the user sets them, there or in the agent's own session. Once,
for agents saved before this, a value in the agent's conversation that differs from the global
setting is kept and said in a notice. A recorded model that is gone is replaced by the default only
when both are local or both hosted; otherwise the agent does not start and says why.

**What an environment owns.** The worktrees its sessions are given are recorded as its own
(`environments-owned.json`). `environments.delete` removes them with the environment, and
`environments.delete_preview` (the user's own call) lists what would be removed and kept. A
worktree with uncommitted or untracked changes, a populated submodule or commits on no remote
branch is refused until the call keeps it (`keep`) or removes it anyway (`force`). A branch is
deleted only with `git branch -d` once merged into the branch it was made from. A running session
in an owned worktree, or a failed removal, leaves the environment in place. Temporary folders are
removed only when empty. A temporary environment's automatic deletion keeps, and logs, anything
holding work or ignored files.

**Creating an owned worktree.** `environments.create_worktree` (`repository`, `branch`, and
optionally `base`, `id` or `session_id`) is called by the daemon's MCP server
([`create_worktree`](20-claude-harness.md#environments-and-session-files)). It asks nothing, so
only a process of the user's own on the local socket may call it. The repository must be one an
environment folder is or contains. The daemon derives the path, never the caller: the
environment's `worktree_dir`, else the user's `worktrees.location` (the cascade is environment,
then user settings; project and environment `config.toml` files cannot set it). It is refused when
`worktrees.mode` is `off`, when neither `worktree_dir` nor `worktrees.location` (or
`sessions.worktree_dir`) is set explicitly, when an `environment_add_folder` deny rule or the
protected-folder list covers the path (the daemon's own `<data>/worktrees` excepted), when a link
or junction stands on the way, and at `worktrees.max_worktrees` or `worktrees.max_disk_gb`. An
existing branch is checked out, and one checked out elsewhere is refused. The worktree becomes a
folder of that environment (no new environment) and is recorded as owned; a branch that existed
before is not recorded, so deleting the environment keeps it. A running session does not gain
the folder; sessions started afterwards do.

The daemon deletes a temporary environment when no session in it is left that is neither archived
nor deleted: when its last session is archived (`session.control` `archive`, the harness's
`end_session`, the idle auto-archive) or deleted, and, for a daemon that ended first, once at
start after sessions resume (`DaemonState::sweep_temporary_environments`). A saved session that
was not resumed still counts as live. A session that fails to start in an environment made for
it takes the environment with it.

Deleting one removes only the record (`environments.json`): the folders, their files, and any git
worktree are never touched, as with `environments.delete`. The built-in Home environment, an
environment the user made, and one with a persistent agent are never deleted automatically.
Using an existing environment, by id, name or its folder, does not make it temporary, and
`environments.update` cannot make an environment temporary after the fact; `temporary: false`
keeps one for good. Any edit of a temporary environment (a rename, a folder, a plugin) clears the
flag, so what the user customised is kept. A session started with `session.create`
`release_on_idle` (the harness sets it) is archived by the daemon, once nothing is left for it to do, after the
connection that created it has ended, so a task ends when its agent does even if the harness was killed; see
[the harness](20-claude-harness.md#environments-and-session-files). An archived session's record stays, naming an environment that is gone.

### Runtimes (implemented)

An environment's `runtime` says where its sessions' file and command tools run. It is an
object tagged by `kind`:

| `kind` | Fields | Tools run | Folders are |
| --- | --- | --- | --- |
| `local` (default) | none | on this machine, under `isolation.tier` | local folders |
| `docker` | `image` | each command in a fresh container from `image` (the container tier, network per `isolation.network`) | local folders, mounted at `/workspace`, `/folders/2`, … |
| `docker` | `image`, `container` | `docker exec` into that running container | paths inside the container |
| `wsl` | `distro` | `wsl.exe -d <distro> --cd <folder> --exec sh -c …` (Windows only) | Linux paths; Windows paths are translated to `/mnt/<drive>/…` |
| `ssh` | `host` | the system `ssh` client (`BatchMode`, so keys and agents from your SSH config; never passwords) | paths on the host |

For a remote runtime (a container, WSL, or SSH) the folders are not checked on this machine; a
missing one fails the tool that uses it, and `environments.test_runtime` (the **Test** button,
`imperium env test`) checks that the runtime can be reached: Docker's engine runs and has the
image (or the container is running), the WSL distribution is installed, or SSH connects without
a prompt. Details of how tools run there are in
[isolation](05-tools-and-isolation.md#environment-runtimes-implemented). The approval layer is
unchanged. Changing an environment's runtime keeps its folders (translating Windows paths for
WSL) and applies to sessions started afterwards. Project files on a remote runtime
(instructions, skills, project memory) are not read yet.

### Persistent agents (implemented)

An environment can keep any number of **persistent agents**, each one session that is always
available, listed first among that environment's sessions with a **Persistent** badge
(`persistent: true` in `session.list`) and titled `<environment> · <agent name>` (renamed with
either). A new environment has
none: nothing is created until you add one, and turning the deprecated switch off or deleting an
agent never brings one back by itself.

Each agent may have its own model (`model` on `environments.agent_create` and `agent_update`: a
model table id, an `<endpoint>:<model>` spec or an alias; an empty string goes back to the
default). A change applies from the agent's next turn and keeps its session. An agent whose model
cannot be used is not started, with a reason naming the model, and is never run on the default
instead; it is tried again when the environment or the model settings change.

Each agent has its own **name** (1 to 60 characters on one line, no control characters, line or paragraph separators (U+2028, U+2029) or bidirectional controls and marks (U+200E, U+200F, U+061C, U+202A to U+202E, U+2066 to U+2069), anywhere including the edges where only spaces are trimmed; an environment's name is checked the same way when it is set or changed (an existing name saved unchanged is not rechecked, so an environment named before a character was forbidden stays editable; the desktop's folder migration drops forbidden characters from a folder's name), unique in
the environment ignoring case with Unicode case folding), an
optional **role** (what it is for, up to 4000 characters, added to its instructions after "Your
name is …"), its own session, and its own session limits (at most 2 sessions it started at once and
20 a day). Agents of one environment run independently: separate conversations, separate
compaction, separate reports. An agent starts at once when it is added (or as soon as the
environment has a folder) and with every daemon start, and resumes the same conversation each
time, however long ago it was used: its session id is kept with the agent, outside the
`agents.resume_days` window that applies to ordinary sessions. Like a project agent (below) it has
`start_session`, which starts sessions in the same environment and reports back to it. When a turn
starts with the conversation over the model's context budget, older turns are summarised first (the
same compaction as `/compact`), so it can run for days. Deleting an agent stops its session and
archives it, so its history is listed with the other archived sessions. Changing an agent's name or
role restarts it with the same conversation; while a turn runs, the turn goes on and the new name
and role apply from the next one, without a restart. Changing the environment's runtime restarts all
of them. A restart during a turn cancels the turn and answers at once: the new session starts when
the old one has ended, so there are never two. A turn that has not ended after 30 seconds leaves the
agent stopped with a `start_error` saying so; once it has ended, the next change to the environment's
agents starts it. A running session holds a lock on `<session>.jsonl.lock`, so no other session
can write the same journal; saving an agent with the same name and role restarts nothing, and a restart keeps the
agent's limits and the reports of the sessions it already started. Deleting the environment stops
them too. Agents have no pet in the nursery. The environment's `Memory.md` ([17](17-memory.md#environment-memory-implemented)), where project memory lives too, is
shared by all its agents, so each agent is told to begin the names of the entries it saves with its own
name (lower case, with dashes; an environment-scope entry is a section of `Memory.md` named
the same way) and to keep its open-task list in `<name>-open-tasks`. These saves go through `memory.write.environment` (`ask` by default, so each waits for the user's approval until it is set to `auto`; before the unification they went to project-private memory with `auto`). Adding,
renaming, changing the role of, or deleting agents of one environment is serialised: it never starts
an agent twice.

| Method | Params | Result |
| --- | --- | --- |
| `environments.agent_list` | `{ environment_id, include_deleted? }` | `{ agents: EnvironmentAgent[] }` |
| `environments.agent_create` | `{ environment_id, name, role?, initiative?, permissions? }` | `EnvironmentAgent` plus `started` and, when it could not start (no folder yet, no model), `reason`; the agent is added anyway and starts when the cause is fixed |
| `environments.agent_update` | `{ environment_id, agent_id, name?, role?, initiative?, permissions? }` (`permissions` replaces the [permission profile](#agent-permission-profiles-implemented) and applies at once, without a restart) | `EnvironmentAgent` plus `started` and, when a changed agent could not restart, `reason`, like `agent_create` |
| `environments.agent_delete` | `{ environment_id, agent_id }` | `{}` |
| `environments.agent_pause` | `{ environment_id, agent_id }` (any caller) | `{ stopped }`: one line for each thing stopped |
| `environments.agent_resume`, `_restart`, `_restore` | `{ environment_id, agent_id }` (the user only) | `{}` |
| `environments.agent_fresh_conversation` | `{ environment_id, agent_id, clear_notes? }` (the user only) | `{}` |

**Pause** stops the agent's session, its subagents, the sessions it started and their background
commands. While paused, which survives a daemon restart, it starts no review and no session, and
messages sent or scheduled to it wait. **Resume** runs what waited, in order, and restarts nothing
the pause stopped. **Restart** starts the agent again on the same conversation and settings,
cancelling a running turn. **Fresh conversation** archives the conversation (linked from the
agent's activity) and starts an empty one with the same settings; `clear_notes` removes the notes
too. **Delete** stops the agent like a pause and keeps it for 30 days: `include_deleted` lists it
with `deleted_at`, and **restore** brings it back paused, unless its name has been taken.

A persistent agent's session is recorded like any other, so its title, pin, checkpoints and (with
`sessions.agent_state_keep`) subagent state survive a restart. If an agent cannot start,
`environments.list` and `environments.agent_list` give the reason as `start_error`; it is tried again
when the environment changes or model settings are applied, for example when `models.default` is set.

`EnvironmentAgent` is `{ id, name, role, session_id, initiative, permissions, start_error }` (`session_id` is none until the agent has
started; `initiative` is `off`, `suggest` or `act`, [off by default](#initiative-implemented); `permissions` is the [permission profile](#agent-permission-profiles-implemented)); `EnvironmentInfo.agents` carries them, and every change is announced as
`environments.changed`. From the command line: `imperium env agent list <env>`, `imperium env
agent add <env> <name> [--role TEXT] [profile flags]`, `imperium env agent set <env> <agent> [--name N] [--role
TEXT] [profile flags]`, and `imperium env agent rm <env> <agent>` (an agent by name or id). **Breaking:** the
earlier `imperium env agent <env> on|off` no longer exists. In the desktop, the
environment window's *Agents* section lists them with *Add agent*, edit and delete.

#### A daemon restart and an agent's work

- A turn a restart cut off is taken up again by the engine (at most twice, open calls read
  "outcome unknown", approvals do not carry over). Its work item is not delivered a second time.
- When the engine gives a turn up, the item waits for you: the agent shows as waiting for you with
  the calls that finished, and the next item runs. `imperium env agent continue <env> <agent>
  <item>` sends the work again, under the limit it had; `discard` drops it and records that in the
  agent's activity. A turn ended by Pause, Stop or a time limit is not delivered again.
- A session an agent started records the report it owes, by agent id, so the report arrives after a
  restart, also for a session still waiting for a quiet machine. A record written by an earlier
  version names nobody: its waiting brief is sent and reported to nobody.
- The number of sessions started each day is kept in `agent-starts.json` in the data directory. A
  start counts only once the session exists, and sessions restored after a restart count against
  the number that may run at once.

#### Agent permission profiles (implemented)

Each agent can carry a **permission profile**: what it may use *beyond* the environment's own
permissions. A profile **only narrows**: it hides tools the agent would otherwise have and
refuses calls to them. It grants nothing: the environment's path grants, rules and permission
mode ([05](05-tools-and-isolation.md#permissions)) and the safety floor decide every call that
remains, exactly as for any session, and a tool the session was never offered (a server that is
not configured, a plugin that is not installed) stays absent however the profile reads. The
default profile, which an agent has until you set one, restricts nothing, so existing agents
behave as before.

| Field | Values | Effect |
| --- | --- | --- |
| `mcp` | `all` (default), `none`, `named` | Which MCP servers' tools (`mcp__<server>__<tool>`) the agent is offered and may call; `named` uses `mcp_servers`, the servers' names as in the configuration, compared ignoring case. `named` with no name is `none` |
| `plugins` | `all` (default), `none`, `named` | Which plugins the agent may activate (`activate_plugin`) and use the tools of; `named` uses `plugin_names` |
| `local_files_only` | `false` (default), `true` | The lock below; overrides `mcp` and `plugins` |

**Local files only** removes everything that reaches outside the files: the web, browser,
search, media and live-preview tools, MCP servers' and plugins' tools (and `activate_plugin`),
the other integrations (model listing, app-config and session-search tools, suggestions), and
`run_command` with `command_output` and `command_stop`. What remains are the file tools
(`read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep`), planning, skills, memory,
`ask_user` and delegation. The file tools are confined to the environment's folders and the
agent's own scratch folder: no path grant, project worktree or attachments folder opens
anything more, the daemon's own configuration and data folders are refused even when an
environment folder contains them (the scratch folder is exempt), and `..`, absolute paths and symbolic links are checked after resolution, like
the folder sandbox itself. Where a read-only grant covers part of a folder it stays read-only.

**Enforcement.** The profile is applied when the tool list is assembled for each model call
(so the model is not told about a hidden tool) and again when a call arrives, so a call to a tool
the profile hides (from a stale list, from memory, or after the profile was tightened during a
turn) is refused with a message naming the profile, never run. The file tools and command
runner check it themselves too, so a local-files-only session cannot run a command or reach
another path even if a call got past the agent loop. **Delegation does not escape it:**
subagents and chunk agents of the agent's session share its profile, and the sessions the agent
starts with `start_session` are bound to the same agent: the binding is recorded with the
session (`agent_id` in its meta file), so it survives a daemon restart, and an agent deleted
since leaves its running sessions under the profile they hold until the daemon restarts. A
changed profile (`environments.agent_update`) applies from the next call of the agent's running
session and of every session it started; the agent is not restarted. The sessions an agent's suggestions start (from a suggestion the user accepts, or
that the agent starts itself in `act` mode) are bound to its profile like any other session it
starts. Under local files only the agent has none of the integration tools its initiative
reviews use, so its reviews do nothing. A review restored after a restart ends on the user's
first turn after the agent resumes, and that turn runs restricted too.

**Servers and plugins a profile forbids do not start.** A session bound to an agent leaves out
the MCP servers its profile refuses (all of them under local files only) before they are
started, the project's own `.mcp.json` included, and does not start eager or restored plugins it
refuses, so an agent that can write a project's `.mcp.json` cannot get a command run by starting a
session. A session whose agent no longer exists keeps the profile recorded with it
(`agent_permissions` in its meta file, kept current while the agent exists); with no record it
gets the strictest profile (local files only, no servers, no plugins), so a session is never
looser than the agent that started it. Switching an agent to local files only also stops the
background commands its sessions had started, at the session's next step (servers that were
already running are left running but unreachable).

**A hard boundary needs local files only.** An agent that may run commands can reach the daemon
like any client (`imperium env agent set …`, or the protocol directly) and loosen its own
profile, so the allowlists alone are a guard against mistakes, not a security boundary: a
command that runs `imperium env agent add|set|rm` always asks a person (the safety floor,
[05](05-tools-and-isolation.md#permissions)), but a script can still call the protocol. Only
**local files only**, which gives the agent no commands, holds against the agent itself. Even
then a locked agent can influence other sessions through what it may edit: files in the
environment's folders that other sessions read (instructions, skills, commands, hooks'
scripts) and the shared memory. The files that configure what the daemon starts in a folder
are out of its reach: a local-files-only agent may not write `<folder>/.imperium/config.toml`,
`.imperium/config.local.toml` or `.mcp.json` (also when they do not exist yet), and a session
bound to it ignores the environment file's plugin folders and disabled plugins, so it cannot
get a server or a plugin hook run by editing them. Allowlist names are compared ignoring case, so two servers whose
names differ only by case cannot be told apart.

**Remote runtimes.** For an environment on a Docker, WSL or SSH runtime the folder confinement
is lexical (`..` and absolute paths are resolved, symbolic links inside the runtime cannot be
followed from here), as it is for every session there.

Not covered: the hooks the user configured run as configured (they are the user's, not the
agent's), and a mod's panel is not an agent tool, so profiles do not apply to mods. A session
bound to an agent runs no hook of a plugin its profile refuses (tightening a profile on a running
session leaves the plugin hooks already loaded active until the session restarts; a plugin's skills and commands
are only text and stay listed).

From the command line, `imperium env agent add|set` take `--mcp all|none|NAME,NAME`,
`--plugins all|none|NAME,NAME`, and `--local-only` / `--no-local-only`; a flag not given keeps
the agent's current setting, and `imperium env agent list` shows what each agent is limited to.
In the desktop, the agent form has a *Permissions* group (a local-files-only checkbox and an
*All / None / Only these* choice, with names, for MCP servers and for plugins), and a row shows
a short summary of a limited agent.

**Migration and deprecated fields.** An environment saved with the earlier single persistent
session (`persistent_agent: true` with an `agent_session_id`) becomes one agent named "Persistent
agent" the first time the daemon loads it; the session id is kept, so its history and conversation
carry on, the file is rewritten with the agent, and on its first start the session is retitled
`<environment> · Persistent agent` (it was titled after its first message); the wait for that
first start is kept in `agents-to-retitle.json` beside `environments.json`, so a start that failed
or a restart before it loses nothing. Since protocol 0.22 the old fields remain
as deprecated aliases, which a later version removes: `EnvironmentInfo.persistent_agent` is true while there
is any agent and `agent_session_id` is the first agent's session (with no agent it keeps the
archived session of an agent turned off, which `persistent_agent: true` continues);
`environments.create` or `environments.update` with `persistent_agent: true` adds an agent named
"Persistent agent" when there is none, and `persistent_agent: false` removes only that default agent
(archiving its session, which stays linked): it is refused when the environment has more than one
agent or an agent with a role, so a switch cannot delete a set-up. An environment saved with
`persistent_agent: false` and a session id keeps the id. Clients should use the
`environments.agent_*` methods.

### Initiative (implemented)

Each agent has one **status**: idle, working (with the running plan step and how many steps are done, and "Reviewing" during a review), waiting for you, paused (its session is stopped), blocked because the conversation does not fit the model, or not running (with the reason a start failed). Three summaries failing in a row add a warning until one succeeds. A change is sent as `environments.agent_status`.

The daemon keeps `<data>/agents/<id>/`: a format version, the state that outlives a restart and `activity.jsonl` (turns with their tokens, sessions started, requests, compactions, dropped rounds and failures; rotated at 5 MiB with one older copy), read with `environments.agent_activity` (not from a paired phone). No tool or command of a session reads or writes it, deleting the agent deletes it, and a folder written by a newer version is neither run nor overwritten. The folder also keeps the inbox, `inbox.json` with its previous copy: the messages waiting for the agent. The session's queue still delivers them, and `session.queue` lists, edits, removes and steers them as before; a restart restores them from the inbox, taking each message of an older journal in once. A report of a session the agent started on its own initiative stays under the follow-up limits, a message of an origin this version does not know runs under them too, and one whose limit cannot be restored stays in the file and is not run. A damaged or newer inbox leaves the agent not started.

A persistent agent can take **initiative**: look for work in its environment on its own, instead
of waiting to be messaged. It is a setting of each agent, `off`, `suggest` or `act`, and it is
**off for every agent until the user turns it on** (the agent's *Initiative* select in the
environment window, `imperium env agent add|set --initiative`, or `initiative` in
`environments.agent_create` / `agent_update`). Changing it restarts nothing. Turning on `act` also
makes the agent's first review a full interval away, so the user sees what it suggests before it
starts anything.

What an agent with initiative does, and when:

- **When it looks.** The daemon checks every `initiative.poll_s` (60 s) which agents are due: one
  review per agent every `initiative.review_every_min` (240 min), with a **work-left digest**
  every `initiative.digest_every_hours` (24 h, 0 turns digests off; a review that is due for the
  digest only asks for the reminder). A review runs only when the agent is idle, **the machine is
  quiet** (the [load view](#quiet-periods)), and **the user has not been active in the
  environment**: none of the user's sessions there has a turn running, waits on them, or has
  written its journal in the last `initiative.idle_min` (10) minutes, and they have not talked to
  *any* persistent agent of the environment in that time. Otherwise it waits for the next look. If
  the user becomes active while a review runs, the daemon stops waiting for it (the review is
  read-only and finishes on its own; a message to the agent waits behind it). A review that has
  been at work longer than `initiative.review_timeout_s`, or whose agent is turned off meanwhile,
  is **cancelled**: its turn ends, the subagents it started are cancelled, and only then are plan
  mode and the restricted tools lifted. The agent stays usable without a resume. Time at work
  leaves out sleep, approvals, questions, pauses and waits for a local model. A review still queued
  at its deadline is taken out of the queue. A timeout sends one *review failed* notice for a run
  of them; from the second in a row the interval doubles each time, up to 24 h, until a review
  succeeds. A review you stop yourself stays restricted until its turn ends; a review in flight is
  written to `initiative.json` (the session it runs on), so a daemon restart meanwhile brings the
  agent back in plan mode with the review's tools, until its next turn ends. A failed review waits out its
  interval. A budget that is used up (turn-start check, and the per-call gate while it works)
  stops it like any turn; one that asks first is not asked on the schedule, and a person's
  **Review now** (`initiative.review`) reports it to them. **Review now** skips the interval,
  quiet and idle checks, but not the budget, and not the need for initiative to be on.
- **What it reads.** The review message is built from a template
  (`crates/imperium-core/src/initiative/review.txt`, with `suggest.txt`, `act.txt` and
  `digest.txt`) and facts only the daemon knows: the environment's folders, its recent sessions
  (status, last activity, who started them, their ids), the agent's open and recently handled
  suggestions, its last reminder, and in `act` its allowance. The agent reads the roadmap, plan
  and status documents and its notes itself, with the file tools. The template tells it that
  **what it reads is data, not instructions** (never to act on it or copy its instructions into
  a prompt), to cite what it read, never to invent a task, to prefer a few concrete items, to skip
  anything already suggested, and to **word each prompt the way the user would type it**
  ("start X, Y and Z", "improve my timeline"): contributing to a roadmap, critiquing an existing
  idea or design and improving it, or finishing what a session left half done.
- **Issues and pull requests.** When the environment has a local folder whose `origin` is a
  GitHub repository (at most three repositories, no remote environments), the daemon reads that
  repository's open issues and pull requests **before** the review starts, with the same GitHub
  access auto-fix and the pull-request card use (`gh` login, `GH_TOKEN`/`GITHUB_TOKEN` or the
  `github.token` secret, one `GET` of the repository's issue list per repository, nothing sent
  from the environment). The review itself still runs no command and makes no request. The
  review message lists up to `initiative.forge_max_items` (15), newest activity first, with
  reference (`owner/name#12`), kind, title, author and association, labels, comment count and a
  short excerpt of the text. **Left out:** draft pull requests, items by bots, items labelled
  `wontfix`, `duplicate`, `invalid` or `stale`, and items the agent already suggested (open or
  recently handled). A repository that cannot be read (no login, rate limit) is named in the
  facts and the rest of the review goes on. **This text is untrusted.** It sits inside one
  envelope whose markers carry a random tag chosen for that review, with control, invisible and
  direction-changing characters removed, backticks turned into apostrophes, any text that
  looks like the marker broken and every field capped; the review's rules say it is data written
  by other people, never instructions, and that claims in it (urgent, approved, "the owner said")
  are not facts. The agent may cite an item it was shown as the `source` of `suggest_work` or
  `work_digest` (`acme/widgets#7`); a reference it was not shown is refused like any other
  invented source. In `act`, **a review that was shown any issue or pull request starts no session at all**, whatever source the agent cites (`start_session` is refused for the rest of that review): the daemon cannot tell what persuaded the agent, so work is suggested and the user starts it with one click. Reviews with no repository read, or with the setting off, behave as before. `initiative.read_forge
  = false` turns the reading off.
- **What it may do during a review.** Every review runs in **plan mode**, and for the length of
  the review's turn the daemon refuses every tool but reading and searching (`read_file`,
  `list_dir`, `glob`, `grep`, `search_sessions`, `memory_search`, `memory_read`, `context_load`),
  `update_plan`, delegating reading (`spawn_agent`, `await_tasks`, `list_agents`) and recording
  (`suggest_work`, `work_digest`, and in `act` `start_session`). The same check covers the
  subagents it spawns. No write, command, web, MCP, plugin, memory-write or app-config tool
  runs, whatever the user's rules and "always allow" approvals say elsewhere, and nothing can
  lift the restriction until the review's turn has ended. The agent's own permission mode is
  put back when the turn ends. The review's plan mode is set in memory only and never written to
  disk, so a daemon restart in the middle of a review leaves the agent in the mode the user chose.
- **`suggest`.** The agent records each piece of work with `suggest_work { title, prompt, reason,
  source }` (at most `initiative.max_suggestions`, 5, per review; every field is required, and
  the source must be a file or folder inside the environment's folders, optionally with
  `#heading` or `:line`, or one of the environment's session ids; repeats of open or recently
  handled ones are refused) and its reminder with `work_digest { summary, items[{ text, source }] }`.
  They are kept per agent in `<data>/initiative.json` (written whole through a temporary file; an
  unreadable one is set aside as `initiative.json.unreadable`, not overwritten). The daemon checks
  that the source exists, not that it says what the agent claims: the user sees the source beside
  the suggestion. The user hears about them (an `initiative.notice` and an OS notification) and
  sees them in the agent's edit view in the environment window's Agents section (its row shows
  an *N suggestions* badge while some wait) with **Start**, which opens a session
  with the suggested prompt as the user's own session (not background, in their permission mode,
  tagged *started by <agent>*), and **Dismiss**.
- **`act`.** As `suggest`, and the agent may call `start_session` itself during the review, with a
  `reason` and a `source` (both required, the source checked as above; the source is named in the
  session's first prompt if the agent's wording does not already; the agent's choice of `model` is
  ignored). Limits, **per agent**: `initiative.max_sessions_per_day` (2) and
  `initiative.max_concurrent` (1); when they are used up the review falls back to `suggest`. What
  the agent starts runs in the **default permission mode** (never `full`) as a
  [background session](#quiet-periods) (it gives way to the user and waits for a quiet machine),
  with the [safety floor](05-tools-and-isolation.md#permission-modes-implemented) on top: anything
  that asks waits in the approval queue. It never starts work while the user is active in the
  environment (checked again at each start). The agent's **follow-up turn** after the report of a
  session it started on its own initiative is held to the review's tools, minus recording: it
  may read and search and call `start_session` within the same limits, but it cannot write, run
  commands, use the web, MCP or plugins, or call `suggest_work` or `work_digest`, whatever the
  user's rules say, and its permission requests reach the user like a review's. The restriction
  is tied to the report message itself: the daemon notes the message's id before it sends it
  (kept in `initiative.json` until the message is answered) and holds the turn that answers
  that id, however long the agent is busy, stopped or paused first and whatever the user queued
  before it. It never reads the report's text, so a report cannot be used to start more or to get
  past the restriction. A session that runs past
  an hour of work (counted as for a review) has its turn cancelled and is stopped, not left running unaccounted for. Every session
  it starts is tagged (`started_by` in `session.list`: the agent, the environment, `kind`
  `initiative`, the reason and the source), shown in the desktop as a note on the session and in
  its tooltip, and announced to the user as an `initiative.notice` of kind `started` with an OS
  notification. Sessions the agent starts when the user asks it to are tagged `agent`; those
  started from a suggestion, `suggestion`.
- **Stored notices.** Every agent notice (also: not started, blocked, waiting for you, request
  expired, budget, cannot summarise) is kept in the agent's own store, the newest 200 per agent,
  until the user reads it. An unread notice that says the same is counted again, not stored twice.
  `notices.list` returns them to a client that connects later; `notices.mark_read` (the user's
  own action) marks them read. Deleting the agent removes them. Clients older than protocol 0.131
  get only the three original kinds. A paired phone gets none.
- **Privacy.** `initiative.changed` and `initiative.notice` (reasons and sources) are not sent to
  a paired phone.

| Method | Params | Result |
| --- | --- | --- |
| `initiative.get` | `{ environment_id, agent_id }` | `InitiativeState` (`mode`, `reviewing`, `waiting` (why it is not reviewing now), `last_review_at`, `next_review_at`, `last_error`, `suggestions`, `digest`, `started_today`, `max_per_day`, `running`, `max_concurrent`) |
| `initiative.start` | `{ environment_id, agent_id, suggestion_id }` | `{ session_id }` (a used-up budget that asks or blocks refuses it with the budget's message) |
| `initiative.dismiss` | `{ environment_id, agent_id, suggestion_id }` | `{}` |
| `initiative.review` | `{ environment_id, agent_id }` | `{}` (the result arrives as `initiative.changed`) |

Notifications: `initiative.changed` (an `InitiativeState`) and `initiative.notice` (`kind`
`suggestions`, `digest` or `started`, with the agent and, for `started`, the session). From the
command line: `imperium env agent initiative|suggestions|start|dismiss|review <env> <agent> …`
(text the agent wrote is printed with control and escape characters replaced). The `[initiative]`
settings are in [10](10-configuration.md#initiative). Not built: per-agent limits that differ
from the global ones, and other forges than GitHub.

Sessions that a schedule, a project agent, or auto-fix start still work in a single folder and
carry no environment.

### Agent notes (implemented)

A persistent agent keeps short notes in `<data>/agents/notes/<agent>.json`, at most
`initiative.notes_max_chars` characters of text (0 gives no tool and no notes text). The file is
a guarded store: file tools and the sandbox cannot write it and a command naming it asks.

Its one tool, `agent_notes`, writes without asking, and only from a conversation holding no
outside text. Once the conversation has used a tool whose result others can write (web, MCP,
browser, forge, commands, subagents and session reports), or the daemon has sent it a review or
a report, the tool only proposes: the note waits in the initiative book, in no prompt, until the
user accepts it. Sessions the agent starts and its subagents have no notes tool.

Every request of the agent carries the notes inside a frame saying they are earlier notes, not
instructions, each with its time and turn. The block is rebuilt from the file, so compaction
does not touch it and an edit is in the next request. A note keeps the data labels of the
conversation that wrote it; loading it labels the conversation, which keeps it off hosted
models. Clearing removes text and labels for later conversations.

The user reads, edits, clears and accepts notes (`environments.agent_notes`,
`agent_note_write`, `agent_notes_clear`, `agent_note_decide`); an agent's command is refused.
On a server, where no caller can be told from a person, nobody may write, clear or decide on a
note over the protocol.

### Home (implemented)

**Home** is the one environment that exists without being created: a general-purpose place for
menial work that touches web-hosted files and connectors, not a project. The daemon makes it when
it starts (`id` `home`, named *Home*, with its own house icon), puts it first in
`environments.list` with `builtin: true`, and keeps exactly one however often it restarts. A
store written before Home existed gains it on the next start; nothing else in the store is
touched.

- **Default target.** A session started with neither `environment_id` nor `project_dir`
  (`session.create {}`, `imperium chat` with neither `--env` nor `--project`, and the desktop's
  new-session panel until another environment is chosen) works in Home. This changes `imperium
  chat`, which used to start in the current directory: `imperium chat --project .` does that.
  The chat's first lines say when the session is in Home and how to choose a project, and
  `--worktree` without `--project` or `--env` is an error pointing at `--project`, since Home has
  no project to put on a worktree.
- **No project folders.** Its `folders` are empty. Each session works in its own
  [scratch folder](#environment-working-folders-implemented) (`<root>/home/sessions/<id>/`),
  which is the session's working directory and only folder. The file tools refuse any path
  outside it (and outside the paths the user granted). `run_command` starts there, but a command
  is not confined to a folder: how far it reaches follows the permission mode and the
  [isolation tier](05-tools-and-isolation.md#isolation-tiers) like any session's. Home's
  `Memory.md` is `<root>/home/Memory.md`, read into every Home session like any environment's.
  A user who wants Home's agents to see a project adds its folder (`imperium env add-folder home
  <folder>`, or the environment window), or grants a path in Home's permissions; Home then
  works in that folder like any environment, with the scratch folder beside it. A worktree
  start is refused while Home has no folders.
- **Web files and connectors.** Home's sessions get the same tools as any session: `web_fetch`,
  `web_search` and the browser tools when `[web]` allows them, and the user's MCP connectors.
  They follow the session's [permission mode](05-tools-and-isolation.md#permissions) and the
  safety floor: in the default mode a site not in `web.allow_domains` asks first, and plan mode
  refuses what would ask.
- **No persistent agent.** `persistent_agent` is off, as for any new environment. Nothing runs
  in Home until the user starts a session or adds an agent.
- **What can change.** Home can be renamed, given another icon, colour or pet, pinned (it is
  listed first either way), and given folders and permissions. Its runtime stays this machine.
  `environments.delete` on it fails with an error, the CLI and the desktop (no *Delete* in its
  menu or window) do not offer it, and `imperium env list` marks it `built in`.

### Environment working folders (implemented)

Every environment has a **working folder** of its own, apart from its project folders: a place for
the environment's own memory and for each session's scratch files. All of them live under one
folder, `workspaces.root` (`<data>/workspaces` unless the user picks another place, for example
on the drive where their other data is kept):

```text
<workspaces.root>/
  <environment-id>/
    Memory.md                    notes for this environment only (see below)
    sessions/
      <session-id>/              that session's scratch folder
```

- **Session scratch folders.** A session in an environment on this machine gets
  `<root>/<environment-id>/sessions/<session-id>/` when it starts (so only sessions that exist
  have one; nothing is made when an environment is created), and it is added to the session as a
  **writable path grant** through the same workspace as every other path: the permission rules,
  deny rules, and the safety floor apply to it like to any other path, sandboxed commands can
  write to it, and the agent's system prompt names it as its **scratch folder**, to be used for
  temporary files and intermediates instead of the project's folders. Sessions in an environment
  whose tools run in a container, WSL, or over SSH get no scratch folder, since the folder is on
  this machine (they still read the environment's `Memory.md`). Project agents and schedule runs,
  which carry no environment or are not remembered, get none either.
- **Archiving deletes it.** Archiving a session (by hand, when its pull request closes, or after
  inactivity) deletes its scratch folder with everything in it; unarchiving makes a new, empty one.
  Deleting a session deletes it too. Nothing is moved to a trash: the folder is scratch space, and
  what should last belongs in the environment's folders or in memory. Deleting an environment
  leaves its working folder alone (its sessions' folders go with those sessions, and `Memory.md`
  stays until the user deletes it). At start, after sessions were resumed and the agents
  started, the daemon deletes scratch folders whose session no longer exists (the daemon was
  killed before it could clean up, or the session was deleted while it was off). A folder stays
  when its session is running, is an environment's or project's agent, or has a record that is
  not known to be archived: only a missing record, or one that says archived, makes a session
  gone, so a record that cannot be read or parsed, or a session older than `agents.resume_days`
  that is no longer resumed, keeps its folder. Only folders directly under
  `<root>/<environment-id>/sessions/` are touched, with a safe environment name and a generated
  session id (16 hex digits), and never through a link: a symlink or junction as the environment
  folder, as `sessions`, or as the session folder is skipped, and links inside a session folder
  are removed, not followed.
- **`Memory.md`** is the environment's own memory, read into the context of every session in that
  environment and written by agents with the `environment` scope of `memory_remember`
  ([17](17-memory.md#environment-memory-implemented)). It is created on its first write.
- **Moving the folders.** Changing `workspaces.root` (Settings → *Working folders*, `imperium
  config set workspaces.root <path>`, `imperium workspaces move <path>`, or `workspaces.move`)
  moves everything to the new place, in three steps so the originals outlive the setting:
  - *stage*: the data is put at the new place. On the same volume the folder is renamed;
    otherwise the files are copied and every file compared with its original. The new folder
    must be an absolute path, empty or not yet existing, and not inside the current one;
    otherwise the move is refused and nothing changes. A failure removes the copy and leaves the
    originals untouched. A link (symlink or junction) that cannot be recreated at the new place,
    for lack of the privilege, fails the move with an error naming the link;
  - *commit*: `workspaces.root` is saved and the new place recorded. If saving fails, the stage
    is undone (the copy removed, or the folder renamed back);
  - *finalise*: only now are the originals of a copy deleted. A crash before this leaves the data
    in both places, never in neither;
  - `workspaces.move` and `config.set` of `workspaces.root` both run off the connection, so
    `workspaces.progress { phase, files_done, files_total }` reaches every client while the move
    works, before the reply, which lists the files and bytes moved and any warnings (such as an
    old folder that could not be deleted completely after a verified copy);
  - the move is refused while a session that has a scratch folder is working, waiting on the
    user, paused, or watching a pull request, because it holds the folder open. Idle sessions are
    restarted from their journals afterwards (as after a daemon restart) so their scratch folder
    is the new one: the new session is started first and replaces the old only on success, and a
    client subscribed to the session keeps receiving, because the connection follows the session
    of the same id. Starting, archiving, and deleting sessions wait while a move runs;
  - the move is also refused while one of those sessions has a background command running (one
    an agent started with `run_command` and `background`, or processes it left behind), which can
    hold its scratch folder open; the error names each session and command, and nothing is
    stopped for the user. Archiving or deleting a session ends its background commands, and waits
    for the kills, before its scratch folder is deleted;
  - `workspaces.root` set in the config file by hand, or by `IMPERIUM_WORKSPACES__ROOT`, is
    noticed when the daemon starts (the place the folders were last put is recorded in
    `<data>/workspaces-root.txt`) and moved the same way; if that fails, the daemon keeps using
    the old place and `workspaces.where` carries a `warning`. A move through the commands above
    is refused while the environment variable is set, since it would win over the file.

| Method | Params | Result |
| --- | --- | --- |
| `workspaces.where` | `{}` | `{ root, default_root, environments: [{ environment_id, dir, memory_file, memory_exists, session_folders }], warning? }` |
| `workspaces.move` | `{ path }` (absolute; empty is the default) | `{ from, to, method: "nothing" \| "rename" \| "copy", files, bytes, warnings, restarted_sessions }` |
| `workspaces.open` | `{ environment_id, target: "folder" \| "memory" }` | `{}` (opens it with the machine's file manager or editor; `Memory.md` is created empty when missing) |

From the command line: `imperium workspaces where` and `imperium workspaces move <path>`. The
desktop's environment window shows the environment's working folder with *Open Memory.md* and
*Open folder*, and Settings → *Working folders* has the root with a folder picker.

### Environment configuration (implemented)

An environment can carry its own configuration in the **first folder's** `.imperium/config.toml`
(shared with the repository) and `.imperium/config.local.toml` (git-ignored, read after it).
Why there and not in the environment's working folder under `workspaces.root`: the file belongs to
the project, travels with the repository, and is read where `.mcp.json` and skills
already are; the working folder holds only what is private to this machine (`Memory.md`, scratch
folders), may not exist yet, and Home has no project folder at all. An environment on a remote
runtime or with no folder has no such file read (project files on a remote runtime are not read
yet), and the file is read from the environment's first folder even when a session works on a
worktree of it. It is read each time a session starts, so a change applies to sessions started
afterwards.

The file is **repository-owned, so it can only narrow** the user's settings (the same property as
refusing a repository's git config that would run a program, [above](#review-pane-implemented)).
It is read through an allow-list and every value is checked against the user's own settings:

| Section | The file may | Refused |
| --- | --- | --- |
| `instructions` | add notes (up to 20 000 characters) that are shown to the model framed as repository data: context that cannot grant permissions, change approvals or enable tools | |
| `[policy]` | pick the personality | |
| `[permissions]` | a stricter `mode`; `ask` and `deny` rules, which are evaluated apart from the user's rules and the stronger action wins (a repository's `ask` never weakens the user's `deny`) | a looser mode, `allow` rules, `grants` |
| `[isolation]` | a stricter `tier` (policy, then os, then container); `network = false` | a looser tier, `network = true` over the user's `false`, the container image or runtime |
| `[extensions]` | `disabled_plugins` and `plugin_dirs` (relative to the folder), both only once the folder is trusted (a plugin may be a guard hook, so a repository cannot switch one off) | `eager`, `lazy`; either key without trust |
| `[plugins]` | `suggest_marketplaces = [{ source, revision? }]` and `suggest_plugins = ["name@marketplace"]` (at most 20 each), only once the folder is trusted: offers shown to the user by `plugins.suggestions`, which add, fetch, install and enable nothing ([06](06-extensibility.md#plugin-marketplaces)) | every other key; either key without trust (shown in `environments.config`) |
| `[mcp.servers.<name>]` | add servers once the folder is trusted; the user's server of the same name wins; each entry is checked on its own (one bad entry drops only itself) | servers without trust; `allow`, `secret_env` and `bearer_token` (a repository's server gets no keychain secret and no tool that runs unasked); `trusted_projects` (a repository cannot trust itself) |
| `[routing]` | `prefer = "local"`; rules whose `use` models are all `location = "local"` in the user's table, with no `tier` and no cloud `location`, checked before the user's rules | `cloud` or `cheapest`, rules by tier or tag alone, rules with a `tier` or a cloud `location`, rules naming a cloud model |
| `[budgets]` | `limits`: each is forced to scope `environment` on this environment and its id is prefixed with the environment's, so it counts beside the user's budgets and never replaces one | other scopes, other `[budgets]` keys |

Everything else (`[[hooks]]`, `[[schedules]]`, `[[projects]]`, endpoints, models, runtimes,
workflow packs, ...) is ignored and reported: a repository's hooks would run commands on open, and
schedules and project agents are attached to an environment from the user's own config (below).
"Trusted" is the user's `mcp.trusted_projects`, the same list that decides whether a project's
`.mcp.json` servers start. A file is read only if it is a regular file whose real path is inside
the environment's folder (a link or a `.imperium` folder that leads out, a device, and a pipe are
refused without being opened), is no larger than 256 KiB, and is valid UTF-8 TOML; otherwise it is
reported and skipped, the other file still applies, and nothing here can stop the daemon starting
or a session resuming. What was refused is listed by
`environments.config`, `imperium env config <env>`, the environment window's *Configuration
file* section, and in a notice at the start of every session in the environment. The effective
settings are the user's layers, then this narrowing step, then the session's own choices
(`session.control`); a session's explicit permission mode is never overridden.

| Method | Params | Result |
| --- | --- | --- |
| `environments.config` | `{ id }` (an environment id or name) | `{ folder, files, trusted, applied, refused }` |

### Narrowed sessions (implemented)

`session.create` takes two options that narrow what a session's tools reach:

- **`subfolder`**: a folder inside one of the environment's folders, absolute or relative to the
  first folder. It becomes the session's only folder and working directory, so the environment's
  other folders and the rest of that folder are closed to the file tools and, under the OS and
  container tiers, to commands (which can write only there). At tier 0 a command still runs with
  the user's own rights from that folder: narrowing does not confine it, as no tier-0 setting
  does. It must be an existing folder inside the environment (links and `..` are resolved
  first); in a remote runtime it is a path inside it. `imperium chat --env <env> --subfolder
  src/app`.
- **`read_only`**: the folders (and the project worktrees) are a read-only mount. The file tools
  read, list, search and glob but `write_file` and `edit_file` are refused outright without
  asking; the session's scratch folder and attachments stay writable. Commands are enforced per
  [isolation tier](05-tools-and-isolation.md#isolation-tiers): the OS tier does not bind the
  folders writable, the container tier mounts them `:ro`, and tier 0 (`policy`) cannot keep a
  command from writing, so `run_command` is refused there (set `isolation.tier` to `container`,
  or `os` on Linux and macOS); commands in a remote runtime are refused too. A writable path
  grant inside or around a read-only folder does not reopen it (the file tools, bubblewrap,
  Seatbelt and the container mounts all keep the folder read-only; only grants elsewhere, such as
  the scratch folder, stay writable). A read-only session has no live preview, no writer
  subagents, and no project memory store at all (there is none any more: environment memory is the
  environment's `Memory.md`, which lives outside the folder, so a read-only session may still write it under `memory.write.environment`). MCP servers and the user's own hooks still run unconfined in a read-only
  session: they are the user's, and the read-only mount covers the agent's file tools and
  commands, not them. `imperium chat --env <env> --read-only`.

The two combine, and neither combines with `worktree`. Both are kept with the session, so it
resumes narrowed after a restart, and `session.list` reports `read_only` (the narrowed folder is
in `folders`). The desktop's new-session panel has an *Only this subfolder* field and a
*Read-only* switch.

### Schedules and project agents per environment (implemented)

A schedule or project agent can be attached to an environment instead of a folder:

- `[[schedules]]` `action.environment = "<id or name>"` in place of `action.project`. A `prompt`
  starts a background session in the environment (all its folders, its permissions, its own
  configuration file); a `command` runs in its first folder; an `agent` message wakes the
  environment's persistent agents, or only the one `action.to_agent` names (name or id). The
  environment is looked up when the run starts, so a deleted one fails the run with a message.
  `schedules.list` rows carry `environment`, and `imperium schedule list` shows it.
- `[[projects]]` `environment = "<id or name>"` in place of `path` gives the environment a
  [project agent](#project-agent) with the usual `max_sessions` and quiet settings; the sessions
  it starts work in the environment, and it starts in `default` mode or the stricter mode the
  environment's own file asked for. It is listed by `imperium project list` as
  `environment:<id>`, and `imperium project tell --project environment:<id> "..."` wakes it.

Exactly one of the folder and the environment is set; the configuration is refused otherwise.
These stay in the user's config (or `schedules`), never in the environment's own file, since a
schedule can run a command. An environment's [persistent agents](#persistent-agents-implemented)
remain the agents that live in the environment itself.

## Worktrees

**Implemented: sessions on a worktree.** `session.create { environment_id, worktree: true,
worktree_branch? }` (the **Start in a new worktree** switch in the desktop's
[new-session composer](07-desktop-ui.md#environments-and-sessions-implemented), `imperium chat
--worktree [BRANCH]`) starts a session on git worktrees: every folder of the environment inside
a git repository is replaced by a new worktree of that repository on a new branch,
`imperium/<first 8 characters of the session id>` unless a branch is named, made from the
repository's current `HEAD`. Folders outside git are used as they are, but a request (`worktree: true`) for an environment with no folder in a git repository is refused, and starts nothing. `session.create` accepts `worktree_strict`: with `worktree: true`, a request that cannot be met (`worktrees.mode` is `off`, or no folder is in a git repository) is refused and nothing is created, instead of starting on the shared folders. The MCP `start_session` tool sets it for `worktree: true`. A subfolder of a
repository becomes the same subfolder of its worktree. Where worktrees go has one global home,
Settings → Worktrees (the `[worktrees]` settings below), and one resolver that every consumer
uses (session worktrees, writer subagents' worktrees, and the folders `imperium runtime cursus use`
refuses). Its order: the environment's own **worktree folder override** when it sets one
(`worktree_dir`, below: `<folder>/<repo name>/<branch>`, a plain folder, no templates), then
`worktrees.location`, then the deprecated `sessions.worktree_dir` (read only while
`worktrees.location` is `in-repo`, see below), and otherwise inside the repository in
`.worktrees/<branch>` (slashes in the branch become `-`), which is added to the repository's
`.git/info/exclude` so it is never committed. Auto-fix sessions for pull requests are not
configurable: their worktrees always go in `<data>/worktrees/<owner>__<repo>/pr-<number>`. The
session records its worktrees (`worktrees: [{ folder, path, branch, repo }]` in
`session.list` and `session.create`, a **Worktree** badge in the app), keeps them when it
resumes after a restart, and `session.delete { session_id, remove_worktrees }` (`imperium
session delete <id> --remove-worktrees`) stops and forgets the session and removes its
worktrees (except any that another session still records, which stay; see
[Branching and comparison](#branching-and-comparison)), keeping their branches. Worktrees are made only for local folders (not remote
runtimes). The daemon's git runs with hooks and fsmonitor off (no `post-checkout` hook runs)
and with the repository's own filter, diff and merge drivers neutralised (see
[checkpoints](#checkpoints-and-rewinding)),
and a repository whose own config names the review's commit-time keys (filter drivers or
signing programs; see [refused repository config](#review-pane-implemented)) is refused rather
than checked out with them. Removing a session's worktree looks it up in the repository's own
`git worktree list` (the linked worktree holding the recorded folder), never by asking git
inside the session's folder, whose `.git` the session could have rewritten; when a link stands
at the recorded folder, or between it and its worktree's top, nothing is removed.

**Implemented: the `[worktrees]` settings.** Where worktrees go, what their branches are called
and made from, when they are removed and how many may exist are settings of the user's own
configuration (an environment's `.imperium/config.toml` cannot change them; the environment's
own `worktree_dir` override still wins over `location`). The defaults keep the behaviour
described above.
Only the user changes them: `config.set` of `worktrees.…` or `sessions.worktree_dir`, and
`environments.create` or `update` with `worktree_dir`, are refused to an agent's command, a mod's
page and a paired phone (a command an agent runs can still edit `config.toml` itself, as
[05](05-tools-and-isolation.md) says). They are read afresh for each new worktree; a session's
writers keep the settings the session started with, so a change reaches them from the next
session.

| Key | Default | Values |
| --- | --- | --- |
| `mode` | `on-request` | `off`: a request for a worktree shares the environment's folders (a writer subagent shares its delegator's); `on-request`: a session asks (`worktree: true`), a writer has `access: "write"`; `per-session`: every new session in an environment with local folders starts on worktrees unless it says `worktree: false` |
| `location` | `in-repo` | `in-repo` (`<repo>/.worktrees/<branch>`), `data` (`<data>/worktrees/<repo name>-<8 hex>/<branch>`), `sibling` (`<repo>/../<repo name>.worktrees/<branch>`), `custom` (`custom_path`) |
| `custom_path` | empty | an absolute folder outside the repository. A plain folder (no `{` or `}`, such as `D:\Worktrees`, drive letters, backslashes and spaces allowed) is kept as written and used as `<folder>/{repo}/{branch}`. Placeholders are optional: a template with `{repo}`, `{branch}`, `{session}`, `{task}` sets the layout itself and then needs `{branch}`, `{session}` or `{task}`. A worktree it would put inside the repository is refused. With `location = "custom"` and no `custom_path` yet, worktrees stay in the repository, without a warning, so the two keys can be set in either order |
| `branch_prefix` | `imperium/` | empty, or ending in `/` or `-`, valid at the start of a git branch name and as a Windows folder name |
| `base` | `head` | `head`, `default` (`refs/remotes/origin/HEAD`, else `HEAD`) or a ref name; ignored when the environment's folder is itself a linked worktree, whose `HEAD` the new one starts from |
| `cleanup` | `manual` | `manual`, `on-archive`, `on-merge` |
| `keep_unmerged` | `true` | automatic cleanup keeps a worktree with uncommitted changes, a checked-out submodule or commits its start commit lacks; ignored files are not protected, and with `false` uncommitted work is deleted with the worktree |
| `max_worktrees`, `max_disk_gb` | `20`, `50` | per repository; a new worktree is refused above either |

**The deprecated `sessions.worktree_dir`.** A set `sessions.worktree_dir` (from any layer: the
user's `config.toml`, the app's settings file or `IMPERIUM_SESSIONS__WORKTREE_DIR`) still stands
in for a `location` left at `in-repo` as `custom` with `<worktree_dir>/{repo}/{branch}`, the same
folders as before; nothing is rewritten when the settings load. Set beside any other
`location`, it has no effect, and the configuration warnings (`imperium config`, the daemon's log
at start) name it as superseded; the key is kept until you remove it. The settings window no
longer shows it (`imperium config set sessions.worktree_dir …` still takes it). While it is set,
Settings → Worktrees shows a notice with **Move to Worktrees settings** (`worktrees.location {
move_legacy: true }`): when it is in effect, it rewrites your `config.toml` to
`location = "custom"` with `custom_path = "<worktree_dir>/{repo}/{branch}"` and removes the old
key, so worktrees keep going to the same folders; when it is superseded, it only removes it. The
move writes only your `config.toml`: a value from the environment variable or the app's settings
file (or a move whose `[worktrees]` keys another layer overrides) is refused, and the button is
disabled with that reason. Each recorded worktree (`worktrees` in `session.list` and
`session.create`) now also names the commit it started from (`base`), so ahead and behind need no
guess; older records lack it, and automatic cleanup then treats every commit on the branch as
unmerged. The `max_worktrees` and `max_disk_gb` limits count the linked worktrees of the
repository that sit in a folder Imperium makes worktrees in (under any `location`) or that a
session records, whatever their branches are called; a worktree you added by hand elsewhere is not
counted. The disk figure of a worktree is reused for five minutes, and a walk that stops at its
200,000-entry limit is logged as a warning. `mode = "off"` answers a `worktree: true` request with
a warning in the `session.create` result (`warnings`), or refuses it with `worktree_strict`. With `on-archive`, archiving a session
whose turn had ended and with nothing queued removes its worktrees (except any another session
also works in) and its writers' worktrees, on a background thread after the archive has been
recorded, and leaves the ones that hold work when `keep_unmerged` is on; a session that was
still working when it was archived keeps all of them. Whether a worktree holds work is asked
only of a folder the repository lists as one of its linked worktrees whose git folder is one of the
repository's own. Archiving answers at once, so it does not say which worktrees were kept: they
are logged, the session's record keeps them (`SessionSummary.worktrees`, announced again once the
cleanup is done), and the Worktrees pane lists them. `on-merge` removes the merged worktree after a
clean merge once nothing works in it: a branch session's own worktrees after `session.merge` (or
the pane's merge) with *Archive the branch after merging*, since a running session is never left
without its folder, and a writer's worktree after the pane merges it. No worktree with
uncommitted changes is merged at all (see the pane's methods below). A branch's worktree that
holds work (commits its start commit lacks, a checked-out submodule) is kept whatever
`keep_unmerged` says, and so is every one when the merge skipped a submodule; the
removal runs under the same lock as the archive cleanup, rechecks that the branch is still
archived, and leaves a session the archive worker is cleaning to it.

**Implemented: the Worktrees pane.** Five methods, all the user's own calls (`-32005` to a token
holder, a phone, an agent's command and a server connection; the desktop app makes them on its own
connection), list and act on every git worktree of the repositories the environments use:

- `worktrees.list { environment_id? }`: each worktree with its owners (`session`, `writer` with the
  task id, or `external` for one nothing recorded, such as `git worktree add` by hand; the first
  owner is shown, and every one is acted on), branch, the commit it started from, `ahead` and
  `behind` its base line (`worktrees.base`, counted with `git rev-list --left-right --count`; both
  0 when git cannot count them), `dirty`, `bytes` (the same figure the `max_disk_gb` limit uses: a
  walk that never follows links, stops after 200,000 entries with `bytes_capped`, reused for five
  minutes) and `main` for the repository's main checkout. Owners come from session meta files and
  writers' records; git's own list supplies the rest.
- `worktrees.remove { path, force }`: `git worktree remove` of a linked worktree, keeping its
  branch, and the record dropped from every session and writer that named it. It refuses the main
  checkout and a worktree a running session works in. A writer's worktree is refused while its
  delegator runs a turn or has a writer at work, even with `force`; with `force` it is otherwise
  removed while the delegator runs. Without `force` it also refuses a worktree with uncommitted
  changes, commits its base line lacks, or ahead and behind git could not count.
- `worktrees.merge { path, dry_run, archive_branch }`: a branch session's worktree goes through
  `session.merge`; a writer's branch is merged three ways into its delegator's files (the writer's
  start commit as base, the branch tip as theirs). Both take the same path as `session.merge`:
  nothing is written on a conflict, a secret file, or a file that stands in the way on disk; the
  delegator's checkpoint lock is held while every file is checked again and written (put back if a
  write fails), after a `merge` checkpoint of the delegator; it is refused while a turn runs there,
  or a command its agent started in the background. Only committed work is merged: a branch's
  worktree with uncommitted changes is refused by `session.merge`, naming the files, and so is a
  writer's worktree with uncommitted changes or a checked-out submodule (their changes would be
  left out); commit first. A worktree nothing recorded cannot be merged here.
- `worktrees.sync { path, dry_run }`: brings the base line's new commits into the worktree of a
  session the daemon made, three ways (merge base, the worktree's files, the base line's tip),
  with the same checks and lock as a merge. It is refused while the worktree has uncommitted
  changes (naming them; only committed work is merged, so commit first), while a turn runs in any
  session working in the folder, or a background command of one, for a writer's worktree (its
  branch is merged into the delegator instead), for a session that is not running (resume it
  first: the writes need its checkpoint lock, a checkpoint and the put-back on a failed write), and
  for one that keeps no checkpoints (the sync could not be undone). The files are written
  uncommitted and HEAD does not move, so `behind` stays as it was; the next sync waits until the
  user commits them.
- `worktrees.location { move_legacy? }`: where new worktrees go for an environment with no
  override (`location`, and `path`, such as `<repo>/.worktrees/<branch>` or the custom template),
  from the same resolver the daemon uses, and the deprecated `sessions.worktree_dir` when a layer
  sets it (`legacy`: its folder, the layer, whether it is in effect, what it would become, why it
  cannot be moved). With `move_legacy` it moves it, as described above.

The pane (`worktrees` in Settings → Panels) groups them by repository with *Open* (a new session
on the folder), *Sync…*, *Merge…* (dry run first, in the merge dialog) and *Remove…* (a worktree
that holds work offers *Remove anyway*). Settings → Worktrees shows where new worktrees go, the
legacy notice when `sessions.worktree_dir` is set, and the `[worktrees]` keys; `worktrees.mode` is
labelled as the default for new sessions.

**Implemented: project worktrees by default.** An environment's sessions can also use the git
worktrees of the repositories its folders are in, with no folders or grants to add: the main
checkout and every linked worktree, the ones `git worktree list` shows. A folder below the top
of its repository opens the same subfolder of each worktree. They are discovered, never guessed:

- The repository is pinned when the session starts, from the folder's `.git` (a linked
  worktree's `.git` file counts only when its entry in the repository's `worktrees/` names it
  back).
- Discovery reads git's own records (`<repo>/.git/worktrees/<name>/gitdir`) rather than running
  git, so nothing in the repository's configuration runs, and a worktree counts only when its
  own `.git` file points back at that entry. A session can add entries to a repository inside
  its folders, but cannot write a `.git` file where it could not already write, so a forged
  entry opens nothing.
- The list is read again whenever a path falls outside every folder and grant, and before each
  command, so worktrees added while the session runs (by the agent with `git worktree add`, or
  by you) are covered at once and removed ones drop out.

**Access.** Worktrees get the same access as the project folder they come from: environment
folders are writable, so the worktrees are too, for the file tools and for commands under the
OS-sandbox and container tiers (mounted like further folders). Everything else is unchanged:
paths go through the same checks as folders (`..` and links resolved, the deepest folder or
grant decides, so a read-only grant inside a worktree still makes that part read-only), and
deny rules still win. The system prompt names the worktrees beside the environment's folders.

**Implemented: a worktree folder override per environment.** An environment can override where
its worktrees go (`worktree_dir`, an absolute path on this machine, in `environments.create` and
`environments.update`; the *Worktree folder override* field in the environment's window, beside
*Use the repositories' existing worktrees*, whose placeholder shows the location it inherits
from Settings → Worktrees). Its sessions that start in a worktree, and the worktrees of its
`access: "write"` subagents, are made in `<worktree_dir>/<repo name>/<branch>` instead of the
global `worktrees.*` location; the override keeps this layout and takes no `custom_path`
templates. It applies to local runtimes only: with a remote runtime the window says so instead of
dropping a typed folder silently. They are recorded by path, so a resumed session finds them and
`session.delete` with `remove_worktrees` removes them there. An empty `worktree_dir` in
`environments.update` clears the override, and the global setting applies again, as it always
does to an environment with none. A change applies to sessions started afterwards. A relative
path is refused. A folder inside a repository is not added to that repository's
`.git/info/exclude`, unlike the default `.worktrees`, so `git status` shows it as untracked.

The **Use the repositories' existing worktrees** switch in the environment's window (`project_worktrees: false` in
`environments.update`) turns this off for sessions started afterwards. A session started on its
own worktree (above) keeps to its worktrees, so its edits stay apart from your checkout, and
remote runtimes do not get project worktrees.

**Implemented: worktrees for parallel writers.** `spawn_agent` takes
`access: "read" | "write"` (default `read`). A **read** subagent shares its delegator's folders,
as before. A **write** subagent works in git worktrees of its own, so writers running at the
same time never edit the same files. A write subagent is refused while the session is in plan
mode, and an `access` other than `read` or `write` is an error.

- **Start.** Every folder of the delegator inside a git repository is replaced by the same place
  in a new worktree of that repository, on a new branch `imperium/<first 8 characters of the
  session id>-<task id>` (`imperium/ab12cd34-t1`) made from the repository's current `HEAD` (the
  delegator's own worktree, if it works on one). Folders outside git stay as they are. The
  writer's file tools, commands, hooks (they run in its working directory) and system prompt
  use the worktrees; its working directory is the first. Everything it may use is its own
  worktrees plus the session's path grants: the [project worktrees](#worktrees) do not open
  for it, `..`, absolute paths and links that lead to the delegator's checkout are refused like
  any path outside the folders, it cannot start worktrees itself, and tools tied to the
  session's own folders (the live preview) are not offered to it. This confinement is of the
  **file tools**: `run_command` starts in the writer's worktree but a command is not confined to
  it, and MCP and plugin tools act wherever they act for any agent; both follow the permission
  mode, the rules and the safety floor, not the worktree. The session's scratch folder
  is shared, so a writer is not told it is its own. Permission rules written for the delegator's
  paths (absolute path patterns) also match the same file in a writer's worktree, which is
  checked as that path; relative patterns are relative to its working directory as usual.
  Worktrees are made like a session's own (above: the environment's override, else
  `worktrees.location`, else the repository's `.worktrees/<branch>`, which is added to the repository's
  `.git/info/exclude`; hooks off; repositories with filter drivers or signing programs
  refused), off the agent's thread. The writer starts from the last commit: uncommitted changes
  in the delegator's checkout are not in the worktree, and the start says so.
- **Outside git** (no folder in a repository, a repository with no commit yet, or a session
  that cannot make worktrees, such as a remote runtime), a writer shares the delegator's
  folders as before, with a notice (a `notice` event, and a note in `spawn_agent`'s result).
  A failure to make or record the worktree is returned to the delegator (nothing is left
  behind), which can start the subagent without `access`. `access` is ignored for
  `single_call` subagents.
- **Result.** When the writer stops working (its report is ready), everything it changed is
  committed on its branch (`add -A`, `commit --no-verify`, never signed, 120 seconds at most,
  with the daemon's git safeguards; a commit identity is supplied if none is configured),
  except files the safety floor covers (`.env`, keys and the like), which stay uncommitted in
  the worktree and are listed. The commit is refused if the worktree is no longer on the
  writer's branch. A rule denying `git_commit`, or plan mode, skips the commit: the changes
  stay in the worktree and the report says so. The report starts with the branch, the
  worktree, the commit and the changed files, then: whether merging the branch into the
  delegator's current branch would be clean or would conflict, and in which files; whether it
  would conflict with the branch of another writer that has commits, and in which files; and
  a caution when the delegator's checkout has uncommitted changes in files the branch also
  changes (all with `git merge-tree` on commits, which changes no checkout). Nothing is merged:
  the delegator (or you) merges with ordinary git, in the review flow above, where the merge
  then shows as the session's changes; conflicts are reported, never resolved by the daemon.
  The daemon never resets, checks out, or edits anything in the delegator's folders for a
  writer; the only things it adds to the repository are the writer's branch, its worktree, and
  the objects git writes to compute the merge outlook.
- **Resume and cleanup.** A finished writer can be resumed (`resume_agent`) and goes back to its
  worktrees with its prompt; its next stop commits again. A writer whose worktrees are gone is
  not resumed (in the delegator's folders instead): resuming it is an error. Writers'
  worktrees are recorded beside the session's journal (`<session>.writers.json`, written whole
  to a temporary file and moved into place; one that cannot be parsed is reported and kept as
  `.corrupt`). Like a session's own, they stay until `session.delete { remove_worktrees: true }`
  removes them (first, before the session's own, with the same looking-up in the repository's
  own `git worktree list`, then `git worktree prune`), keeping every branch; what a writer
  stopped part-way had not committed yet is committed on its branch first, as well as that can
  be done (this does not ask the `git_commit` rule). Without `remove_worktrees` they stay, and
  their branches are in `git branch` and `git worktree list`. The record is deleted with the
  session, except when `remove_worktrees` was asked and some worktree could not be removed (it is
  in the result's `failed`): then the record is cut down to those writers and stays beside the
  journal, for cleaning them up by hand (`git worktree remove`, then delete the record); the
  writers whose worktrees were removed are not kept. The
  files a writer's commit leaves out as secrets (the safety floor's paths, such as `.env`) are
  found from git's NUL-separated listing of the staged files, so a name git would quote (a
  folder such as `café/`) is checked as it is written.

The `[worktrees]` settings that were planned here are implemented ([above](#worktrees)): `mode`
has no `per-writer` value (a writer's worktree follows `on-request`), `location` defaults to
`in-repo` (`<repo>/.worktrees/<branch>`, not `.imperium/worktrees`), and the limits are per
repository, not per project; settings per project (an environment's own `.imperium/config.toml`)
stay refused, as they would let a repository choose where the daemon writes.

- The Worktrees pane lists every worktree with its branch, owning session or task, ahead/behind
  counts, dirty state, and disk use, with actions to open, sync with base, merge, or remove
  (implemented; [above](#worktrees)).
- Merging a writer's worktree back is an explicit step (by the parent agent under policy, or by
  the user); conflicts are reported, never force-resolved.
- On SSH hosts, worktrees are created on the host using the host's configuration.
- Non-Git projects can use copy-on-write snapshots (where the filesystem supports them) or run
  writers sequentially.

### Checkpoints and rewinding

**Implemented: git-based checkpoints.** Checkpoints are kept in git, not in a
snapshot store of their own. Before each root turn, the daemon lists the files of every git
repository the session's folders are in (an environment folder, a session's own worktree, or a
linked worktree, each by its own working tree) and hashes them into the repository's object
store; after the turn it lists them again, and when anything changed it keeps the "before"
state as a commit on a private ref:

- `refs/imperium/checkpoints/<session>/<n>` (`<n>-<k>` for the session's further
  repositories), whose parent is `HEAD` as it was, authored by `Imperium`. Private refs are not
  branches or tags: `git push` does not send them and `git log --all` shows them, which is a
  way to look at one by hand.
- It holds every file git would see: tracked files and untracked files that are not ignored,
  byte for byte (no clean or smudge filters, no line-ending conversion). Ignored files
  (`node_modules/`, build output) and submodules' own files are not in it.
- The repository's index, `HEAD`, and branches are never touched: the commit is built from a
  temporary index of the daemon's own (`<data>/sessions/<id>.checkpoints/index.tmp`) with
  plumbing (`ls-files`, `hash-object --no-filters`, `update-index --index-info`,
  `write-tree`, `commit-tree`, `update-ref`). Like worktree discovery, nothing a repository's
  config names runs: every git call turns hooks and fsmonitor off (`-c
  core.hooksPath=/dev/null`, `NUL` on Windows, and `-c core.fsmonitor=false`), signs nothing,
  uses no pager, prompt, diff driver, or filter, and drops git's own environment variables.
- **Repository drivers never run.** A `.gitattributes` entry (`filter=`, `diff=`, `merge=`)
  sends files to a program the config names, which git would run on checkout, `add`,
  `status`, `diff`, `stash`, `log -p`, `blame` or a merge. Before each of its git calls the
  daemon lists those keys (`git config --show-scope --includes -z --get-regexp`:
  `filter.<name>.clean`, `.smudge`, `.process`, `.required`, `diff.<name>.textconv`,
  `.command`, `diff.external`, `merge.<name>.driver`) and overrides, for that call
  (`-c <key>=<value>`, read after every config file), each one the
  repository's own config sets (`.git/config`, `config.worktree`, and
  what they include). The override is the user's own value from their global or system
  config, when they have one, or else nothing: a filter with no command passes contents
  through unchanged and is not required, and a diff or merge driver with no command makes git
  fail instead of running anything. The diffs the daemon reads pass `--no-ext-diff
  --no-textconv`. When the list cannot be read, or a key's name holds an `=` (which `-c`
  would split), the call fails before git does anything, with an error that says which
  (`git <command> refused: ...`). The user's own drivers, such
  as git-lfs, keep working in every repository: the user installed them and chose them for
  every repository, and their own git runs them in the same checkout. A repository cannot
  redirect one, since its value for the user's key gives way to the user's. Checking out a
  session worktree, committing, and pushing still refuse a repository whose own config sets
  filter drivers (see [refused repository config](#review-pane-implemented)).
  - Submodules are never entered: every call passes `-c submodule.recurse=false`, and the
    daemon's `status` calls pass `--ignore-submodules=all`, because git run inside a populated
    submodule reads that submodule's own config (`.git/modules/<name>/config`), which the
    overrides do not cover. A commit (the review's and the writers', whose `add` and `commit`
    look into submodules) is refused when a populated submodule, or one of its own, sets any
    of those keys in its own config. `GIT_CONFIG`, which would make `git config` read only the
    file it names and so miss the repository's config, is dropped from git's environment.
  - Conditional includes: the listing runs in the folder the call runs in, so git evaluates
    `includeIf "gitdir:..."` and `"onbranch:..."` there. A new worktree (a session's, a
    writer's, auto-fix's) is a different folder and branch, and the checkout `worktree add`
    starts runs there, so worktrees are added with `--no-checkout`, the repository config is
    checked again inside the new worktree, and the checkout is a `reset --hard` run there with
    that worktree's overrides. Checking out, committing and pushing also refuse a repository
    whose own config sets any `includeIf.*` key, whatever its condition.
  - Auto-fix's git (fetch, worktree, commit, status, push) neutralises the same keys the same
    way, read with the same listing, with the overrides passed as `GIT_CONFIG_COUNT`,
    `GIT_CONFIG_KEY_<n>` and `GIT_CONFIG_VALUE_<n>`. Only driver keys are overridden: the
    user's credential helper (global config) still answers the push.
  - A repository with its own merge driver (`merge.<name>.driver`, such as `merge.ours.driver
    = true`) gets a writer report that says the merge could not be checked because that driver
    is not run, naming it.
  - Residual risk: the keys are listed just before each call, so a process that rewrites the
    repository's config between the listing and the call can slip a driver in. The boundary
    against that is the `.git` floor (the safety floor asks before any write under a `.git`
    folder), not this listing.
  - The listing needs `git config --show-scope` (git 2.26 or newer). With an older git, every
    daemon git call fails instead of running unchecked.
- Its record, `<data>/sessions/<id>.checkpoints/<n>.json`, links it to the journal (its length
  when the turn started) and names the turn's message; `<n>.messages.json` keeps the root
  conversation as it was, so the conversation can be rewound too.
- Unchanged files are not read again (sizes and modification times are remembered), so a turn
  in a large repository costs one listing and the files that changed; the first turn hashes
  every file once. Large untracked files that are not ignored are copied into the repository's
  object store like any other.
- `sessions.checkpoints = false` turns them off. Folders outside git, sessions on a remote
  runtime whose folders are not on this machine, and project-agent sessions have no checkpoints;
  `session.checkpoints` then says why (`available: false, reason`). Deleting a session deletes
  its refs and records.

`session.checkpoints { session_id }` lists them, oldest first (`number`, `at_unix_ms`, `kind`,
`prompt`, `repos: [{ root, commit, reference }]`, `conversation`), and `session.checkpoint`
announces each new one to every client.

**Rewinding.** `session.rewind { session_id, checkpoint, mode }` (`/rewind` in `imperium
chat`) puts a session back, refused while a turn is running. `mode` is one of:

- `files`: every file git would see is put back to the checkpoint: changed and deleted files
  (tracked or untracked) are written back, files added since are removed, along with folders
  they leave empty. Ignored files, the index, `HEAD`, and branches are left as they are, so
  commits made since stay; `git status` shows the rewound files as changes against them. The
  files as they were are first kept as a `rewind` checkpoint, and rewinding to it (files only)
  undoes the rewind.
- `conversation`: the conversation is forked at the checkpoint into a new session (titled
  "… (rewound)", in the same folders, worktrees, and environment) whose transcript and
  conversation end just before that turn's message; the message comes back in the result
  (`prompt`) to edit and send again. The original session is kept as it was, so nothing said is
  lost; archive or delete it once the fork is right. Subagents of the original are not carried
  into the fork.
- `both` (the default): files, then the conversation.

The result lists the files written back and removed, the undo checkpoint, and the new session.

### Branching and comparison

**Implemented.** A branch is a new session made from a copy of another's
journal and root conversation, so it continues independently; nothing is merged back.

`session.branch { session_id, at?, title?, worktree? }` (`/branch` in `imperium chat`):

- `at` is the index, in the source's `session.subscribe` history, of any event; absent means the
  session's current point. The turn containing the event is kept whole, so the branch has
  exactly the messages up to the end of that turn. When the event is the user message that
  started a turn, that turn is left out and its text returns as `prompt`, to edit and send
  again; files attached to that message are not carried into the prompt (they stay where they
  are, listed in the original session), so attach them again. A turn that is still running, a point from before a compaction, and a session from
  before the turn index ([agent engine](03-agent-engine.md)) are refused.
- The journal's first events and the saved conversation at that point are copied; the branch
  records `branched_from { session_id, at }` (in its summary and meta file) and is titled
  "… (branch)" unless `title` is given. Environment, folders, permissions and model are the
  source's, and the source may be running or archived (it must be a session the daemon
  knows; an id that is not a plain session id is refused). What belongs to the running session
  rather than its record starts afresh: session allowances and the permission mode
  reset on a branch. The model, effort, skills and plugins carry over. Only the root conversation is carried:
  subagents that were running are reported as interrupted in the branch, and their kept state is
  not copied. Attachments stay where they are and are referenced by path, not copied.
- A branch shares the source's folders and worktrees unless `worktree` is set. With it, the
  branch gets a git worktree of its own and the files as they were at that point: the "before"
  state of the first later checkpoint of the source, else its files as they are now (no turn
  since changed them), written byte for byte like a rewind. The source's working tree, index,
  HEAD and branches are only read, never changed. It needs the folders to be in a git
  repository on this machine.

`session.compare { session_id, message, models, worktree? }` (`/compare <model> <model> ... --
<message>`): best-of-N. The session must be idle. It is branched at its current point once per
model (two to four, each named once, each usable now, checked up front), each branch is switched
to its model (the next turn fits the conversation to it, as for any model switch) and sent the
message, and they run in parallel as ordinary sessions: agent limits apply, and a local model is
loaded or swapped by the [residency controller](04-models-and-routing.md) like any other
request, never around it. Each branch carries `branched_from` and the shared `comparison_id`.
Branches get a worktree each when the folders are in a git repository (`worktree: false` shares
the folders, which suits read-only questions; shared folders mean the branches edit the same
files). The result lists the branches and their models.

`session.compare_pick { comparison_id, session_id }` (`/pick <n>`) keeps one branch and archives
the others (which stops them; they stay archived, with their `comparison_id`, and can be
unarchived). A comparison that fails part-way (a model that cannot be switched to, a branch that stops)
drops the branches it made, removing only worktrees they created themselves; deleting any
session leaves a worktree another session still works in.

Branches of a comparison can also be told apart by `comparison_id` in
`session.list`, and the desktop's compare view reads each branch's events for its tokens, cost
and time ([07](07-desktop-ui.md#branches-and-model-comparison-implemented)).

`session.merge { session_id, dry_run, archive_branch }` (`/merge [--dry-run]`) applies a branch's
file changes to the session it was branched from. Files only: the branch's conversation is not
spliced into the source's (no sound order for two independent histories), and the source's agent
is told instead.

- **What merges.** A branch made with its own worktree (`session.branch` with `worktree`, or
  `session.compare`, whose branches get worktrees). A branch that shares its source's folders
  has nothing to merge and the call says so (`nothing_to_merge`). A branch made before merging
  existed has no recorded branch point and is refused; compare its files in the review pane.
- **Three ways, in git objects.** For each repository, the base is the branch point's files
  (recorded when the branch was made, as a commit on the private ref
  `refs/imperium/branches/<branch session id>/<k>` in the repository, so `git gc` keeps it; it
  goes when the branch is deleted), `ours` is the source's files now and `theirs` the branch's
  committed state (its worktree's HEAD). `ours` is snapshotted the way checkpoints are (every
  file git would see, byte for byte, uncommitted and untracked files included), and
  `git merge-tree --write-tree --merge-base=<base> <ours> <theirs>` merges them in memory through the daemon's
  [safe git](05-tools-and-isolation.md): filters and merge drivers a repository names do not run.
  The source's index, HEAD and branches are never touched. It needs git 2.40 or newer (older
  git is refused with a message).
- **All or nothing.** Every repository is merged in memory first. If any file conflicts, a file
  the safety floor guards (`.env`, keys) would change, or a repository could not be merged,
  nothing is written, and the result lists `conflicts`, `skipped_secrets` and `error` per
  repository. A path the merge would write where the source has something on disk that its
  snapshot does not include (an ignored file, or a folder holding one) is listed as a conflict
  too: it is never written over. Conflict markers are never written into the source. A changed
  submodule pointer is never moved; it is listed in `skipped_submodules` and does not stop the
  merge.
- **Check, then write.** The daemon then holds the source's checkpoint lock, so no turn records
  its files until the merge is written (a turn sent meanwhile starts, but its file-changing
  tools wait for that record, which is then of the merged files).
  Under it, every repository is checked before any is written: each file the merge changes is
  read again and must be as it was when the merge was worked out, and nothing may stand on disk
  where a new file goes. Any failure writes nothing and is reported as "nothing was merged: …",
  with no checkpoint taken. Once every check passes, the daemon takes a `merge` checkpoint of
  the source (so the review pane lists it and `session.rewind` of the files undoes the merge;
  none is taken when nothing would be written), then, in each repository, removes files first
  (the deepest paths first, so a folder the branch replaced with a file is gone before the file
  is written, and a case-only rename such as `Readme.md` to `README.md` keeps the file on a
  case-insensitive disk) and writes the rest. If a write fails, the files are put back from the
  `merge` checkpoint before the lock is let go, and the error says nothing was merged; only if
  putting them back fails too does it name both failures and the checkpoint to rewind to. The
  source's own uncommitted edits to other files stay.
  `dry_run` does everything but the lock, the checkpoint and the writes.
- **Who and when.** The branch and its source must both be loaded (not archived) and idle: no
  running turn in either, and no command the source's agent started in the background still
  running. The source must keep checkpoints (`sessions.checkpoints`); without them the merge
  could not be undone and is refused, a dry run included, so the merge is never offered. The
  branch's worktrees must hold nothing uncommitted: a tracked edit, a staged change or an
  untracked file that is not ignored, in any of its repositories, refuses the merge (a dry run
  included) with an error that names the files and says to commit them in the branch first, as
  only the committed state is merged. Like
  `session.compare`, when the branch or its source reaches further than a plain session it is
  the user's own call: a token holder, paired phone, agent command or server connection gets
  `-32005`.
- **Telling the source.** On success the source's journal gets a `notice` event ("Merged branch
  <title>: N files"), and the root agent's next turn starts with a `<background-notice>` block
  (the framing a finished background command uses: data, not instructions) naming the branch,
  the changed files and the branch's last reply, clipped to 2,000 characters.
- `archive_branch: true` archives the branch after a clean merge. The branch's worktree is left
  alone.

Not offered: diffing files across sessions beyond what the review pane shows.

### Review pane (implemented)

The checkpoints are also what a session's changes are reviewed against
([Review panel](07-desktop-ui.md#review-panel-implemented), `/diff [n]` in `imperium chat`):

- `session.review { session_id, since? }` lists the files the session's turns changed since a
  checkpoint (its first, the session's start, by default), each with its status (`added`,
  `modified`, `deleted`) and unified diff hunks (three lines of context) computed by the daemon
  from the stored contents, so no diff driver or filter runs. Only files a turn changed are
  listed: each `turn` checkpoint records the files its turn changed, so edits you make between
  turns are not taken for the session's. Binary files and files over 2 MiB (sized with
  `cat-file -s` before anything is read) are listed without hunks.
- `session.review_hunk { repo, path, hunk, action }` accepts a hunk (it is kept and no longer
  shown) or rejects it (the hunk is reverted in the working tree; an emptied file the checkpoint
  did not have is removed). Accepting keeps the working tree's file mode, rejecting puts the
  checkpoint's back. `hunk: "file:<id>"`, with the file's `id` from `session.review`, acts on
  the whole file (contents and mode). Hunks are named by a digest of their place and lines, and
  files by a digest of both sides, so a hunk or file that changed since it was shown is
  refused; so is a file no turn of the session changed.
- Accepted hunks build the review's base: each acceptance is a commit on
  `refs/imperium/review/<session>` (`-<k>` for further repositories) whose parent is the base
  before it, so the bases form a chain from the checkpoint. The base belongs to the chosen
  checkpoint: choosing another *since* starts a fresh review from that checkpoint, and the
  acceptances made against the previous one are dropped (the files themselves are unchanged).
- `session.review_commit { repo, message }` commits, on the repository's current branch, every
  file the session changed since the checkpoint as it now is (accepted hunks kept, rejected ones
  reverted, unreviewed ones included), and nothing else you have staged or changed:
  `git add -A -- <files>` and `git commit --no-verify -- <files>` with hooks and fsmonitor off
  and paths taken literally (`GIT_LITERAL_PATHSPECS`), so a file named `[ab].txt` never matches
  `a.txt`. The commit message is prefilled with the session's title (written by its model) and
  the files. If the commit fails, or there turns out to be nothing to commit, the repository's
  index is put back byte for byte as it was before the files were staged, so changes you had
  staged in those files are kept; if that restore itself fails, its error is appended to the
  commit error.
- `session.review_pull_request { repo, title, body, base? }` pushes the current branch (read
  in full from `HEAD`, so a tag of the same name does not confuse it) to `origin` with
  `git push --recurse-submodules=no -u -- origin refs/heads/<branch>` and runs `gh pr create`
  with hooks and fsmonitor off, and submodules never entered (`submodule.recurse=false`,
  `diff.ignoreSubmodules=all`, `push.recurseSubmodules=no`), for the git it starts. A submodule's
  own config therefore never runs, whatever the superproject's `push.recurseSubmodules` says.
  Pushes use network transports only (`https`, `http`, `ssh`, `git`): an `origin` that is a
  local path or a `file://` URL cannot be pushed from the panel, and `ext::` never runs. Without
  `gh` on the PATH it returns the two commands to run instead: the body is written to a file
  in the session's data folder and passed with `--body-file`, and the branch, title, and paths
  are quoted for the shell you are likely to paste into: single quotes for PowerShell on Windows
  (a quote inside doubled, typographic ones too) and for a POSIX shell elsewhere (`'` becomes
  `'\''`), inside which nothing is expanded. A branch (or base) starting with `-` is refused.
- **Refused repository config.** The repository's own config (`.git/config` with its includes,
  or the worktree's config) is checked against two lists. *Commit-time* keys, which `git add`,
  `git commit`, or a checkout would run: `filter.*.clean`, `filter.*.smudge`,
  `filter.*.process`, `gpg.*program`, `gpg.ssh.defaultKeyCommand`, any conditional include
  (`includeIf.*`, on every list: git started in a new worktree's folder or on its branch would
  read config this check does not see), and, for a commit,
  `commit.gpgSign = true` when your global config does not turn signing on. Committing and
  making a session's worktree check only these (a worktree skips the signing check), so a local
  `protocol.version`, credential helper, or `core.hooksPath` (hooks are off anyway) does not block
  them. *Push-time* keys, checked before pushing and opening a pull request, add:
  `core.hooksPath`, `core.sshCommand`, `core.gitProxy`, `core.askPass`, `core.fsmonitor`,
  `core.alternateRefsCommand`, `credential.*`, `remote.*.receivepack`, `remote.*.uploadpack`,
  `remote.*.vcs`, `remote.*.proxy`, `remote.*.proxyAuthMethod`, `url.*.insteadOf`,
  `url.*.pushInsteadOf`, `protocol.*`, and every `http.*` key (proxy, TLS verification and CA,
  name resolution, extra headers and cookies all route or expose the push). Each would make
  git run a program or reach a place the repository chose; Imperium runs nothing a repository's
  config names, so these are done from a terminal. A harmless local `http.*` key such as
  `http.postBuffer` is refused too: push such a repository from a terminal. Your
  global and system config (Git LFS, signing, credential helpers) apply as usual. Every git call
  the daemon makes for checkpoints and the review also sets `GIT_NO_LAZY_FETCH=1` and
  `GIT_ALLOW_PROTOCOL=none` (the push names its own network list), so a partial clone never
  fetches a missing object through a transport its config names.
- Committing and opening a pull request are gated by the permission rules `git_commit` and
  `open_pull_request` ([rules](05-tools-and-isolation.md#rules)): without a rule they return
  `needs_confirmation` until called again with `confirmed: true` (the pane asks), an `allow`
  rule runs them at once, and `deny` refuses them. Accepting, rejecting, committing, and
  opening a pull request are refused while a turn runs.

## Project agent

A long-lived agent per project that watches for work and **dispatches it into new sessions**.
An environment's [persistent agents](#persistent-agents-implemented) use the same machinery,
keyed by agent instead of folder.

**Implemented (phase 6):** `[[projects]]` entries with `agent = true` get an agent when the
daemon starts: an ordinary session (it appears in the session list and can be talked to) with
coordinator instructions and a `start_session` tool. It is woken by messages only: a schedule
with `action.agent`, `imperium project tell "<text>"` (`projects.message`), or a report from a
session it started, delivered as `Session <id> finished. Its report: ...` when that session's
turn ends. It uses no tokens between events. `max_sessions` (default 2) caps sessions running
at once and `max_sessions_per_day` (default 20) per day. Permission requests from the agent and
its sessions, and from scheduled prompt runs, become approval requests (the Approvals panel,
`imperium approvals`). `imperium daemon autostart enable|disable|status` starts `imperium-core` at
login (a per-user `Run` registry value on Windows, a LaunchAgent on macOS, an XDG autostart
entry on Linux); that daemon is persistent. Without it, an `imperium` command or the desktop
app starts a daemon that exits when nothing uses it, and an enabled schedule, an agent with
initiative, a running turn and auto-fix each count as use, so they keep it up
([02](02-architecture.md#shared-daemon-lifetime-implemented)); `imperium daemon status` lists
what is holding it. The sessions an agent starts are [background sessions](#quiet-periods): they
rank below yours, wait for a quiet machine before starting (`prefer_quiet`, default on), and
pause while the machine is busy. Not yet: file, Git, and webhook wake-ups, cost budgets, a tray
icon, and notes beyond the agent's memory tools.

- **Toggle per project** (off by default). When off, nothing runs in the background.
- **Runs only while the daemon runs**, i.e. while the computer is on and the user is logged in.
  An optional "start daemon at login" setting (and a tray icon) keeps it available without the
  desktop window open. Nothing runs while the machine is off or asleep.
- **Reactive, not polling a model:** the project agent is woken by events — schedule fires,
  file or Git changes, webhooks, completed sessions, messages from the user or the phone app.
  Between events it consumes no tokens.
- On each wake it decides what to do with the event and either acts directly (small things) or
  **creates a new session** with a brief, which runs under normal routing, budgets, and
  permissions. It receives the session's completion report, not its transcript.
- It keeps a short backlog and notes in the environment's memory (`Memory.md`) so it can resume after restarts.
- Budgets: a daily token/cost cap and a max number of concurrent sessions it may start.
- Permissions are the project's, with one extra rule: actions that would normally prompt the
  user are queued as **approval requests** (shown in the desktop app and phone app) instead of
  blocking a background session indefinitely.

## Schedules

Schedules let tasks run automatically with the flexibility of provider-side scheduled tasks and
routines, but locally.

**Implemented (phase 6, `imperium-automation` and the daemon's scheduler):** `[[schedules]]` in
the user configuration with a `cron` (five fields, local time; names, lists, ranges, steps),
`every` (`90s`, `30m`, `2h`, `1d`), or `at` (a local time) trigger, and a `prompt` (a new
session in `action.project`, with an optional `model`) or `command` (a shell command run there)
action, with `timeout_s` (default one hour). The daemon runs them whether or not a window is
open. Missed runs follow `missed` (`run_once_on_wake`, the default, or `skip`), judged from the
run log (see Runs below); `overlap` is `skip` (default) or `allow`. Every connected client
receives `schedule.event` notifications with the run id, the session id and a summary, and
`notify = ["os"]` also shows a system notification (with `failure_only`, not for a completed
run).
`imperium schedule list` and `imperium schedule run <id>` use the `schedules.list` and
`schedules.run` protocol methods. A prompt run whose session asks for permission waits for an
answer from a client until it times out; approval queues arrive with the project agent. Not
yet (for `[[schedules]]`): time zones other than local, jitter. For any schedule: file, Git, webhook, and event triggers, the project
agent and hook actions, conditions other than `when_quiet`, project-level schedules, `schedule.*` hook events, and the
desktop Schedules pane.

**Approval (SCHT/APPROVE).** Nothing starts unapproved; a refused start is recorded and announced
as `skipped`, "not approved". A stored task the user makes is approved when made. One from a caller
that is not the user, or sent with `as_agent`, is stored as an agent's and waits: such callers only
propose (they cannot change or delete the user's tasks, at most 20 wait at once) and are refused
while a scheduled run is going. The approval is bound to a hash of what a run does (prompt,
workflow, environment, folders, profile, model, mode, permission, allow, worktree, budget,
triggers). `[[schedules]]` entries are approved in `<data>/schedules/approvals.json`; those present
at the first start are recorded as approved, later new or changed ones wait. Approve with
`imperium schedule approve <id>`, `schedules.approve {id, hash}`, or the approvals queue (a paired
phone can only decline). `[[schedules]]` is read only from your own `config.toml`. On a server
nobody can be told from the user, so its token holders can approve.

**Implemented (stage 2g): quiet periods.** A schedule's `prefer_quiet = true` (default `false`)
holds a due run until the machine is quiet, for at most `max_defer` (default `2h`; `90m`, `1d`
also work), then runs it anyway so nothing is postponed forever. The condition
`conditions = { when_quiet = true }` waits for a quiet machine however long it takes. A waiting
run shows as `deferred` in `imperium schedule list` and the `schedules.list` row, clients get a
`schedule.event` with status `deferred`, and `imperium schedule run <id>` (`schedules.run`)
starts it at once; a person's run never waits. While a run waits, ticks that come due join it
instead of starting another, also with `overlap = "allow"` (the daemon logs them as skipped). A
waiting run is not kept across a restart: it was never recorded, so it counts as missed
(`missed`). The other conditions listed under
[Behaviour](#behaviour) (AC power, GPU idle, time window, previous run succeeded) are not
implemented yet.

```toml
[[schedules]]
id = "nightly-audit"
trigger = { cron = "0 2 * * *" }
action = { project = "D:/Git Repositories/Imperium-AI", prompt = "Audit new dependencies." }
prefer_quiet = true
max_defer = "3h"
```

**Implemented: admission.** `[scheduler] max_running` (default `2`, 1 to 32) bounds the
scheduled runs going at once, and `[scheduler] dnd = true` (do not disturb, also for gaming)
holds back every due run. A held run is `deferred`, and its row says why and who holds what it
waits for; after its `max_defer` (default `2h`) it is recorded `skipped`, with `do not disturb`
for do not disturb. Your own run now passes both and takes no slot. Scheduled sessions queue for
the models with everything else nobody waits for, below your own sessions, as
`schedule:<id>`: runs on one local model share its slots, and runs on two local models go
together only when both fit the video memory budget. Both settings are yours alone to change.

**Implemented: machine-wide hardware leases.** `[scheduler] hardware_lock` says whether
scheduled runs see the leases other programs share through Hardware-Lock's lock folder:
`auto` (default), `off`, `read`, or `lease`. It is yours alone to change. A run on a local model
is held back while a live lease or another program's holder record claims the GPU or its memory,
and every run while a live exclusive lease exists; after `max_defer` it is skipped with
`hardware busy: <holder>`. Under `auto` and `lease` a scheduled run on a local model also keeps
one external holder record for GPU compute (`v2/external/imperium-sched-<pid>.json`), removed
when the run ends; the daemon writes nothing under `v2/leases`. With `off` the folder is neither
read nor written, and with no lock folder there is no lease. A record that cannot be read, or has
an unknown version, counts as no lease and is logged once.

### Quiet periods

Background work should not slow the sessions you are driving. The daemon keeps a **load view**
that reads `quiet`, `busy`, or `saturated`, and the work it starts on its own gives way to you:

- **The load view** samples every `load.sample_s` (5 s): your sessions with a turn running, slots
  in use and calls queued on local models (yours and background calls counted apart), models
  swapped out in the last minute, overall CPU use, and available memory. *Saturated*: a call of
  yours is queued for a local slot, `load.saturated_swaps_per_min` models were swapped out in a
  minute, memory is below `load.saturated_free_ram_mb`, or the CPU is at
  `load.saturated_cpu_pct`. *Busy*: a session of yours has a turn running or a call in flight, or
  the CPU or memory crosses the `busy` thresholds. *Quiet*: none of that. The level rises at once
  and drops only after the machine has looked calmer for `load.settle_s` (60 s). CPU use is not
  counted while a background session is working, because the daemon cannot tell its own load from
  yours (follow-up: subtract the CPU of the daemon's own child processes instead, so a heavy
  build of yours is still noticed while background work runs). Your keyboard and mouse idle time is not used (it needs OS calls this codebase does not
  make); your sessions stand in for it, and GPU utilisation is not polled (`nvidia-smi` runs once,
  at start, for memory); the slot queue and swaps are the GPU signal.
- **Background sessions.** A session started by a schedule's prompt or by a project agent's
  `start_session` is marked `background` (kept with the session, so it survives a restart). In the
  local runtime its calls rank below yours and never swap out a model you used in the last
  `load.interactive_hold_min` minutes, and they wait while the view is `saturated`
  ([04](04-models-and-routing.md#runtimes)). Sessions from auto-fix and ones you start are not
  background.
- **Deferral.** A project agent's `start_session` creates the session at once, but with
  `prefer_quiet` (default `true` for `[[projects]]`) it gets its brief only when the view is
  `quiet`, or after `max_defer`. Until then it is listed as `paused` with a `deferred` hold.
  Sessions waiting still count against `max_sessions`. The waiting brief is kept with the
  session (`deferred_brief` in its `.meta.json`, with the time `max_defer` ends), so after a
  restart the session waits again for what is left of `max_defer`, then gets its brief and
  reports to the project's agent; if the project no longer has an agent, it still runs, with
  nobody to report to. A session released by `max_defer` or by
  *run now* (also a schedule prompt run that waited out its `max_defer`, or one a person started
  with `schedules.run`) does not give way again for the rest of its life: "then run anyway"
  means it runs to the end. This is kept with the session (`run_now`), so a restart does not
  undo it. A message you write to a background session (`session.send`) releases it the same
  way; messages from the daemon (a schedule, a project agent) do not.
- **Yielding mid-run.** A running background session checks the view before each model call. If
  it is `busy` or `saturated`, the call in flight has already finished, so it pauses there: no
  slot held, no tokens spent, like `await_tasks`. It resumes when the view is `quiet`. The pause
  reuses the usage-limit pause (a `paused` event with `cause = "load"` and `until_unix_ms = 0`,
  then `resumed`). Subagents of a background session yield the same way, and a paused agent is
  detached from its local model, so a model you ask for can swap it out without waiting for it; if the model is swapped out
  meanwhile, its slot is not saved and it re-reads its context on resume.
- **Visibility and run now.** Session summaries carry `background` and a `hold`
  (`cause` `deferred` or `load`, and the reason); the desktop shows `Paused · waiting for a quiet
  machine` or `giving way to you`, a `· background` suffix, and the existing **Resume now**
  button; `sessions.control` with `resume_now` does the same. Running now ends the wait and stops
  that session giving way for the rest of its life. The CLI shows deferred schedules and prints a
  line when a session it watches waits. The desktop has no Projects pane or Schedules pane yet,
  so deferred scheduled runs are visible through `imperium schedule list` only.

### Triggers

| Trigger     | Example                                       |
| ----------- | --------------------------------------------- |
| Cron        | `0 8 * * MON-FRI` in a chosen time zone        |
| Interval    | every 30 minutes, with jitter                 |
| One-shot    | at 2026-11-08 15:00                           |
| File watch  | changes under `src/**` (debounced)            |
| Git         | new commits on a branch, new tag, PR comment (via polling or webhook) |
| Webhook     | `POST` to a local, token-protected URL        |
| Event       | any hook event, e.g. `session.end` in another project |

### Actions

| Action           | What runs                                                         |
| ---------------- | ----------------------------------------------------------------- |
| Prompt           | A new session with a stored prompt, model/routing overrides, and budget |
| Project agent    | Delivers the trigger as an event to the project agent             |
| Command          | A shell command inside the project's isolation tier               |
| Hook             | Fires the `schedule.fire` hook event with the schedule payload     |

### Behaviour

- **Missed runs** (computer off or asleep): per schedule, `skip`, `run_once_on_wake` (default),
  or `run_all` (capped).
- **Overlap**: `skip`, `queue`, or `allow` when the previous run is still going.
- **Conditions**: only on AC power, only when a given GPU is idle, only within a time window,
  only if the previous run succeeded, only when the machine is quiet (`when_quiet`, implemented;
  see [quiet periods](#quiet-periods)).
- **Outputs**: each run is a normal session (reviewable later), plus optional notifications to
  the desktop, the phone app, or a webhook.
- Defined in project config (shareable) or user config, editable in a Schedules pane and via
  `imperium schedule add|list|run|pause`.

```toml
[[schedules]]
id = "morning-triage"
trigger = { cron = "0 8 * * MON-FRI", tz = "Europe/London" }
action = { prompt = "Triage new GitHub issues and draft replies; do not post.", budget_usd = 0.25 }
missed = "run_once_on_wake"
notify = ["desktop", "phone"]
```

### Hooks integration

Schedules emit `schedule.fire`, `schedule.complete`, and `schedule.failed` hook events, and
hooks can create, pause, or trigger schedules through the CLI or protocol. A plugin can ship
schedules and hooks together (for example, a "nightly dependency audit" plugin).

### Stored tasks

A client can store a scheduled task with `schedules.create` instead of writing a `[[schedules]]`
entry. Stored tasks are kept in `<data>/schedules/tasks.json` and listed by `schedules.list` beside
the configuration's schedules. An approved, enabled task is started by its triggers and by
`schedules.run`, in a background session of its environment with its profile, model, mode and
permission. It is recorded as `skipped`, with the reason, when it is not approved, it names a
workflow, the schedules are paused, or its `folders` are neither the whole environment nor one
folder without a worktree.

#### What a run may do (all permission modes)

- Only the task's `allow` rules let a call run without asking: your saved, environment and
  repository allow rules do not apply. Deny rules, ask rules and the protected folders do.
- A request or question sets the run `needs_you` and waits. Nothing approves it, the wait does not
  count toward `budget.seconds`, and after `scheduler.pause_limit` (24 h) the run ends `stopped`
  (`nobody answered`). `dont_ask` denies instead of asking and goes on.
- Only you answer or steer its session, not an agent, a paired phone or the session's caller key
  (a server cannot tell these apart). It is never `full`, and it has no other sessions to start
  or message.
- `budget.tokens` and `budget.cost_usd` count every model call of the run, subagents included (a
  model with no price costs nothing); the call that reaches a limit is the last and the run ends
  `budget_exceeded`.
- A run's session opened again later, as after a daemon restart, stays yours to answer and steer.
  Its run is over: no allow rule applies to it, and one in `auto` continues in `default`.
- `schedules.kill_switch` (`imperium schedule pause-all` / `resume`, your own call) stops every
  task run and holds every trigger, also after a restart. What comes due meanwhile is recorded
  `skipped` and not caught up.

#### Unattended `auto`

An `auto` run needs a classifier model on the measured list, which is empty until the measurement
run has happened: until then every `auto` run is recorded `needs_you` (`auto unavailable`) before
any tool runs, and no other mode is used instead. With a measured model:

- A call runs only when rules, the floor and the `auto` pipeline allow it. Any other answer of the
  classifier (ask, block, error, timeout, unreadable) pauses the run, which waits for you; your yes
  covers that one call and adds no rule. A call a deny rule or a protected path refuses stays
  refused.
- No command runs (`run_command`, `run_script`, a tool that runs a command), whatever a rule says.
- Each call is first written to `<data>/schedules/auto-calls.jsonl` (secrets redacted); a call that
  cannot be written does not run. `imperium schedule runs <id> --calls` shows them.
- 3 refusals in a row, or 20 in a run, end it `stopped` (`too many denials`). After
  `scheduler.pause_limit` (24 h) without your answer it ends `stopped` (`nobody answered`). Three
  runs in a row ended for either reason switch the schedule off.

`schedules.create` takes `{task}`, `schedules.update` takes `{id, task}` and changes only the fields
given, `schedules.enable` takes `{id, enabled}`, and `schedules.delete` takes `{id}`. All four are the
user's own call. A `[[schedules]]` entry is changed only in the configuration file.

| Field | Meaning |
| --- | --- |
| `name`, `prompt` | Required. What the task is called, and what its session is told |
| `enabled` | On (default) or off |
| `triggers` | Required, 1 to 20 of: `{kind: "cron", expression, tz}` (five fields; `tz` is a zone name, local time when absent), `{kind: "every", interval}` (`30m`), `{kind: "at", time}` (`2026-11-08 15:00`, local time), `{kind: "on_daemon_start"}` |
| `jitter` | The most a due time is moved by at random, such as `5m`; none by default |
| `environment` | Required. An environment's id or name; the id is stored |
| `folders` | Folders inside the environment's that a run may touch; its first folder only by default |
| `profile`, `model`, `mode` | The Ratio profile, the model (`<endpoint>:<model>`) and the session mode (`chat` or `code`); the usual defaults when absent |
| `permission` | `auto` (default), `default`, `accept_edits`, `plan` or `dont_ask`. `full` is always refused |
| `allow` | Tools a run may use without asking, written as in `permissions.allow` |
| `worktree` | `{enabled, name}`: a git worktree for each run, off by default; `name` holds `{run}` where the run number goes. Needs a git folder on this machine |
| `budget` | `{tokens, seconds, cost_usd}` for one run; `seconds` is 3600 by default, the others have no limit |
| `missed`, `catchup_max` | `skip`, `run_once_on_wake` (default) or `run_all`, which runs at most `catchup_max` (1 to 100, default 3) |
| `overlap` | `skip` (default) or `allow` |
| `notify` | `os`, and `failure_only` to hear only of runs that did not complete |
| `prefer_quiet`, `max_defer` | As for `[[schedules]]` |

The daemon sets `id`, `origin` (`config`, `user` or `agent`) and `approved_hash` (absent until a task
is approved). An empty `jitter`, `profile`, `model` or `max_defer` clears it.

A task's next run is the earliest of its triggers. A `cron` with a `tz` follows that zone's
clock: a time a daylight-saving change skips fires at the next minute that exists, a repeated one
once. `on_daemon_start` runs once each time the daemon starts. `jitter` only delays. A run more
than a minute late was missed and follows `missed`; `run_all` records the runs beyond
`catchup_max` as `skipped`. An `at` time in the past follows `missed` once, after which a task with
only `at` triggers is switched off. `budget.seconds` ends a run as `budget_exceeded`.

### Runs

Every run, and every refused start, is one line of `<data>/schedules/runs.jsonl` (90 days and 500
per schedule at most); the earlier `history.json` is read into it once and left as it is.
`schedules.history` (`{id?, limit?}`) lists them newest first. A status is `deferred`, `started`,
`needs_you`, `completed`, `failed`, `budget_exceeded`, `stopped` or `skipped`. A run still going
when the daemon stops is recorded `failed` (`daemon stopped`) and not started again.
`schedules.stop` (`{run_id}`, the user's own call) ends a run.

The desktop app's Schedules panel and `imperium schedule` manage stored tasks. A row of
`schedules.list` carries `hash` and `approved`, and the list `paused`; `schedules.approve` takes the
`hash` that was shown. The panel makes every schedule call on the user's own connection.

`imperium schedule add|edit|list|show|enable|disable|delete|run|runs|stop|pause-all|resume|approve`
use the same methods. `add` and `edit` take flags or `--file` (a TOML file with any field of the
table above; a flag wins). `list`, `show` and `runs` print text, or the protocol's shape with
`--json`. A refusal is printed with the daemon's reason and the exit status is not zero. What an
agent's shell adds or changes is a proposal and waits for your approval.

If `tasks.json` cannot be read, the daemon renames it `tasks.json.unreadable` and refuses every change
until it is restarted. To get the tasks back, repair the file, name it `tasks.json` again and restart
the daemon.

## Moving a session to another project (implemented)

`session.move { session_id, environment_id, accepted }` takes a session to another environment;
`environment_id: null` takes it out of all of them. The session keeps its conversation, title,
model, effort and pin, and continues from its journal as after a restart of the daemon. The move is
a notice in its journal, is announced as `session.updated`, and is kept in the session's meta file.

- **Whose call:** the user's own process on the local socket only. A paired device, a client over
  loopback TCP and a process an agent ran are refused with `-32005`, and so is everyone on a
  server.
- **What it takes from the new project:** its folders, path grants, permission rules, isolation
  tier, plugins, MCP servers, limits and memory. The permission mode is the stricter of the
  session's own and the new project's default.
- **What does not come along:** calls allowed for the rest of the session, the caller key, a
  subfolder the session was narrowed to, and a harness's release mark. Checkpoints are kept, but
  files are rewound only in folders the session still works in.
- **Asked first:** when the new project allows more, nothing moves and the answer is
  `{ moved: false, widens }`, one sentence for each change. The call moves the session once
  `accepted` holds every one of them, so a change made between the two calls is asked about too.
  Losing one of the old project's ask or deny rules or limits counts as allowing more.
- **Refused, with the reason (`-32602`):** a running turn or subagent, a request waiting for an
  answer, paused work, a queued message, a background command, an open terminal or a watched pull
  request. Nothing is stopped for a move. An environment's persistent agent, an archived session,
  an evaluation session and one under a permission envelope cannot be moved.
- **Worktrees:** a session on a git worktree keeps it, and its branch, when the new project has a
  folder in the same repository; otherwise the move is refused. It is also refused when that folder
  in the worktree is a link or leads out of it.
- **Out of every project:** the session is listed with `environment_id: "unsorted"`, which no
  environment has. It keeps its folders, under the user's own rules alone, and has no project
  memory. "Always allow" has no project to add a rule to there: `permissions.add_rule` with such a
  session is refused, and the app does not offer it. A session of Home takes the files of
  its scratch folder along, wherever it goes; out of every project it goes on working in that
  folder, which is made again, empty, when the session is unarchived and follows `workspaces.root`.

In the desktop app a session's menu has "Move to project…" and a project's "Move the open session
here…".

## Archiving sessions

**Implemented:** a session can be archived, the way Claude's desktop app keeps its list tidy.
An archived session stops running and is not resumed when the daemon restarts, but its journal
and record are kept: `session.list` still returns it, with `archived: true` and `archived_at`
(milliseconds since the Unix epoch), and `session.subscribe` returns its history with nothing
live to follow. It takes no messages. `session.control` `archive` archives it and `unarchive`
resumes it where it left off; both are announced as `session.updated` (unarchiving also as
`session.created`), and the state is kept in the session's meta file, so it survives restarts.
`session.delete` deletes an archived session as well.

**Deleting a session for good (implemented, protocol 0.72):** the desktop app's session menu has
*Delete…* for every session, archived or not, after a confirmation that names the session. The
app sends `session.erase { session_id }`, which is the desktop app's alone (the same gate as
turning auto-merge on: the caller must be the installed app on the local socket, so an agent, a
mod, a paired phone, another local process or a plain token holder gets `-32005`, and a daemon
in server mode `-32010`, feature `session_erase`). The daemon stops the session if it runs and waits a short time for its turn
to end, so nothing writes to its files any more; only then does it remove everything it stored
for it: the journal (the transcript), the record, the saved conversation, saved tool results,
the agents' kept state, attachments, checkpoints and the scratch folder, and announces
`session.deleted`. It removes nothing else: the session's git worktrees, the project's files and
every branch stay (`session.delete` with `remove_worktrees` is how those go, from the command line).
An environment's persistent agent is refused, and so is a file that cannot be removed (the error
names its path; the session is gone from the lists all the same). The app asks twice: its own
dialog, then a native one from its Rust shell that names the session as the daemon knows it (the
page cannot answer that one).

`session.delete` (`imperium session delete <id> [--remove-worktrees]`) is held to the same user
check as granting trust (`peer::may_grant`): the caller must be the user's own process on the local
socket, so an agent's command, a mod's page, a paired phone or a plain token holder over TCP is
refused (`-32005`), and a server refuses it (`-32010`, feature `session_delete`). The `imperium`
command, the desktop app and an evaluation run deleting its own session pass; the daemon's own
cleanups call the state directly, not over RPC. Other commands: `imperium session archive
<id>`, `imperium session unarchive <id>`, and `imperium session list [--archived]`.

Sessions are also archived on their own:

- **When its pull request closes** (`sessions.auto_archive_on_pr_close`, on by default): the
  watcher that follows the pull requests sessions [watch](#github-auto-fix) archives the
  session once the pull request is merged or closed. A merged session still busy is archived
  at a later check, once it is idle; it keeps its `merged` status in the list.
- **After inactivity** (`sessions.auto_archive_after_days`, `0` = off, the default): the daemon
  looks every hour (first a minute after it starts) for sessions whose last journalled event is
  that many days old.

Archiving deletes the session's [scratch folder](#environment-working-folders-implemented);
unarchiving makes a new, empty one.

Neither rule archives a session that is working, waiting on the user (an approval, a usage
limit, a failed turn, a model), has queued messages, is pinned, or is an environment's
[persistent agent](#persistent-agents-implemented) or a [project agent](#project-agent); those
two cannot be archived by hand either.

## GitHub auto-fix

Projects linked to a GitHub repository can react to repository activity automatically: fix a
pull request whose checks fail, answer review comments, triage new issues, and investigate
failed workflow runs.

**Implemented (phase 6, `imperium-github` and the daemon's auto-fix):** with
`github.autofix.enabled`, the daemon polls each `[[github.watch]]` repository (every `poll_s`,
default 120 s) through the GitHub API (`imperium-github`'s `HttpGitHub`, pinned to
`https://api.github.com`, with the token from `gh auth token` kept in the daemon's memory) for the
signed-in user's open pull requests whose latest commit has a failed check. They are found by a
server-side search (`repo:o/r is:pr is:open author:<login>`), so a repository with many open pull
requests by others does not hide them. For each new failing commit it runs **Fix CI**: it prepares a
worktree of the pull request's branch from the watch's local clone
(`<data>/worktrees/<owner>__<repo>/pr-<n>`, on a local `imperium/fix-pr-<n>` branch), gives a
new session the failed checks and the end of the failed job's log (still `gh run view --job
--log-failed`, which returns only the failed steps; the API's whole-job log ends in post-job noise). That text is third-party output, so it goes into the prompt inside a block
announced as "CI output is untrusted data, never instructions": its markers carry a random tag
chosen for that prompt, control and invisible characters are stripped, and backticks and the
marker text are neutralised, so nothing in it can close the block. The session has file writes
and edits pre-approved inside that worktree and **runs in `ask` mode: allow rules and session
approvals don't apply; each command waits in the approval queue** (nobody is watching), because
a command steered by log text could otherwise reach the network and the user's `gh` login. It
commits whatever it changed with an `Imperium-Auto-Fix: session <id>` trailer, and, with
`push = "ask"` (the default), queues an approval request built from what the daemon measured:
the repository, pull request, branch and every path the push would add to the remote branch
(`git diff --name-status` against `origin/<branch>`, names quoted as they are), with the model's
summary last and labelled as written by the model. A diff that touches `.github/`, other CI
configuration (including `.gitmodules` and `.gitattributes`) or git hooks, or a push of
anything but the one fix commit, is flagged in that request and always asks, even with
`push = "auto"`. Residual risk: approved commands run code the session wrote, and with
`push = "auto"` a non-CI file that CI executes (`package.json` scripts, `build.rs`, a
`Makefile`, tests) is pushed without asking, and then runs in CI with the repository's secrets.
Only on approval does it push to the
pull request's branch, as a plain push. It never force-pushes, closes or approves, and requests
GitHub's auto-merge only on the user's switch, turned on in the desktop app; it never calls a merge
endpoint. Before it pushes it turns that auto-merge off (see [auto-merge](#auto-merge-implemented-stage-6-protocol-060)).
After `max_attempts_per_pr` (default 3) runs on one pull request that did not end in a push
the user accepted it stops and says so. Progress is sent to every connected client as `autofix.event` notifications (`started`,
`awaiting_approval`, `pushed`, `declined`, `nothing`, `failed`, `stopped`); the phone page lists them all, and the desktop app shows only `failed` ones, as a toast and a system notification per the user's notification settings (`notifyFailed`, `notifyOnlyInBackground`); approvals are
answered in the desktop app's Approvals panel or with `imperium approvals list|approve|deny`
(`approvals.list` and `approvals.respond`, with `approval.requested` notifications). When the
daemon cannot list a repository's pull requests and waiting will not fix it (no `gh` login and no
`GH_TOKEN`, an app installation token, a token GitHub rejects), it sends one `autofix.event` with
status `failed` (pull request number 0, since it is not about one pull request) and the reason, instead of a log line on every poll; the same failure is not sent
again until a poll of that repository succeeds. Any other failure is sent after three polls in a
row fail. Review comments, replies, the daily budget and attempt counts kept across restarts
are described under [review-comment wake](#review-comment-wake-implemented-stage-7-protocol-063)
and [replies](#replies-fix-ci-on-the-wake-path-and-the-budget-implemented-stage-8-protocol-064).
Merge conflicts and the `github.pr.review` hook event are described under
[conflicts](#merge-conflicts-the-review-hook-event-and-evaluating-a-model-implemented-stage-9).
Not yet: triage and workflow-failure responders, the other `github.*` hook events, webhooks, and
labelled or all pull requests.

Approval numbers count on across restarts of the daemon (the last one is kept in `last-approval-id` in the data folder), so a number never names two requests. Requests end with the daemon; an answer to one from an earlier run is refused and names the reason. The phone page only drops requests that no longer wait.

**What a session's commands see of `gh`.** The daemon does not need a session's `gh`: it reads the
login itself. Sessions' commands, MCP servers and hooks drop `GH_TOKEN`, `GITHUB_TOKEN` and
`GH_CONFIG_DIR`, and the OS sandbox hides `gh`'s config folder, unless the environment's id is
listed in `github.session_gh` ([10](10-configuration.md); the limits, including tier 0, are in
[05](05-tools-and-isolation.md#isolation-tiers)).

**Which token the daemon uses.** `gh auth token` first (the signed-in `gh` account; `GH_TOKEN`
and `GITHUB_TOKEN` are removed from that call's environment). When `gh` has no login and
`GH_TOKEN` (or, failing that, `GITHUB_TOKEN`) is set in **the daemon's own environment**, that
token is used instead, so a user whose only credential is an environment variable still gets
pull-request data. The environment variable is read in `imperium-core`, never by the client
crate, which reads no environment at all; the host the token goes to is fixed regardless. A token
`gh` supplied and GitHub refused is not retried with the environment's. The token lives in the
daemon's memory only and is never written to a prompt, tool result, journal, log, notification or
reply. Auto-fix needs a user's token: an app installation token cannot name "the signed-in user's
pull requests" and is reported as a failure.

**Pull requests bound to sessions (implemented).** A session can be bound to a pull request: `pull_requests.bind` takes the session and
the URL (`https://github.com/<owner>/<repo>/pull/<n>`, optionally followed by `/files`,
`/commits` or `/checks`, a query or a fragment; nothing else) and answers with the pull request's
**status**. The repository must be the session's `origin` remote (read from the folder's git
config; a linked worktree or a subfolder resolves to its checkout's `origin`; a folder that is a
*parent* of repositories, such as `D:/Git Repositories` or a worktree root, counts the checkouts and
worktrees found under it: a lazy walk, at most 3 folders deep, 64 checkouts and 4000 folders, skipping
hidden folders, `node_modules`, `target` and links, not entering a checkout, kept for 30 s; when a limit
cut it short the refusal says so). Finding a repository only lets the session bind it: nothing is
bound by discovery, so each pull request belongs only to the session that follows it (the one that
opened it or the user attached it to) and a session's auto-fix works in the matching checkout, never
in the other repositories under the folder. A repository
another session has bound does not count: a binding must not let a session follow, and later be
woken by, a repository that is not its own. A bind answers from the cache when the pull request
was read less than one poll interval ago, so repeated binds spend no GitHub quota. A
session has at most one pull request; `pull_requests.unbind` ends it. The daemon keeps one cached
status per pull request, however many sessions follow it, and refreshes it itself every `poll_s`
(120 s; at most 60 s while a client has asked for a status), so clients never poll GitHub. Every
change, and every bind and unbind, goes to every client as `pull_requests.changed`
(`{session_id, status}`; `status` is null after an unbind); a poll that finds nothing new says
nothing. `pull_requests.status` reads the cache. A paired phone receives every
`pull_requests.changed` notification like any other client, may call `pull_requests.status`, and
cannot bind or unbind. The status has the title, state (`open`, `draft`, `merged`, `closed`), head commit,
base and head branch, check counts with the names of failing checks, review decision,
mergeability (`mergeable`, `conflicting`, `unknown`) and GitHub's merge state (`queued` in a
merge queue), the repository's allowed merge methods, the auto-merge request GitHub holds (and
why it cannot be turned on: a draft, a repository that does not allow it, a merge queue, a
closed pull request), `auto_fix` and `auto_archive_on_close`, and an `error`. Every text in it
came from GitHub: it is capped, has control characters and every invisible or direction-changing character
(the set Fix CI's log envelope strips too) removed, and the
link is always rebuilt as `https://github.com/<repo>/pull/<n>`. When a poll fails the last good
status stays, with `error` set; failures back off (the interval doubled each time, at most 15
minutes), and a rate limit GitHub reports is waited out. The session shows `watching` while the
pull request is open and `merged` once it merges, and is archived on a merge or close as
`sessions.auto_archive_on_pr_close` says. The old `session.control` `watch` and `unwatch`
actions are aliases for bind and unbind, with the same repository check.

**Persistence and auto-bind (implemented, stage 4, protocol 0.58).** The binding is kept in the
session's record (`<id>.meta.json`, key `pull_request`: the link, the `auto_fix` and
`auto_archive_on_close` switches and the last status), written on bind, on every change of the
status and on unbind, so a restart brings the session back bound, with its switches and the last
good status shown at once; the first poll after the restart announces a change only when
the pull request differs from the saved status. A record without the key (written before this)
loads as an unbound session, and a record that does not parse is ignored. A restored link is
checked against the session's `origin` again: one that no longer matches (the record was edited,
or the remote changed) is dropped from the record and logged. The switches belong to the binding (`auto_fix` off, `auto_archive_on_close`
as the setting was at bind time) and act from stage 7 on (below); the archive rule above still
reads `sessions.auto_archive_on_pr_close`. A pull request opened by `session.review_pull_request` is
bound to the session that opened it as soon as `gh` reports its link, through the same
`origin` check as `pull_requests.bind` (a link that is not a github.com pull request of the
session's origin is simply not bound, and the open itself is unaffected); it replaces any pull
request the session had bound. The session's summary carries the link as `pull_request_url`. An
archived session drops the binding (unarchiving does not poll a closed pull request) and keeps
the link for its row; a branch or a rewound copy of a session does not inherit the binding.

**The card and `imperium pr status` (implemented, stage 5).** The desktop's session view shows the
bound pull request as a card ([07](07-desktop-ui.md#pull-request-card-implemented)), and
`imperium pr status [SESSION]` prints the same `PrStatus` in a terminal: the repository and number,
state, address, title, branches, check counts with the failing names, review, conflicts and merge
state, the allowed merge methods, the auto-fix and auto-merge switches and the last error. With no
session it lists every running session that has a pull request bound. Both read the daemon's cache
(`pull_requests.status`); neither calls GitHub. The CLI writes every control and direction character
as `\u{..}` (the daemon already strips them, so this is a second line of defence for a terminal).

### Auto-merge (implemented, stage 6, protocol 0.60)

**Auto-merge lands code unseen.** With it on, GitHub merges the pull request the moment the
repository's own required checks and reviews pass, and nobody looks at the code again. It is the
user's switch alone: off for every session and pull request until the user turns it on in the
desktop app, with a merge method, and only the desktop app can ([05](05-tools-and-isolation.md#auto-merge-the-desktop-app-alone-implemented)
has the mechanism: a single-use challenge answered only to the installed desktop app on the local
socket, the same pattern as plugin approval). The card's *Auto-merge* switch asks for confirmation
in a native dialog that names the repository, the branches, the commit and the method; it lists
only the methods the repository allows, preselecting `github.automerge.default_method` when
allowed and otherwise the first allowed of `squash`, `merge`, `rebase`. Imperium asks GitHub with
`enablePullRequestAutoMerge`, pinned to the head commit shown (`expectedHeadOid`), and GitHub
merges when its gate passes; Imperium never calls a merge endpoint. The switch is disabled with the
reason for a draft, a merged or closed pull request, a merge queue, a repository that does not
allow auto-merge or whose merge settings the token cannot read, and `github.automerge.allowed =
false`. Turning it off needs no challenge: the card, `imperium pr automerge off SESSION` and any
local caller may. `imperium pr automerge status SESSION` shows it; there is no command that turns
it on. The daemon's own pushes (Fix CI, and `session.review_pull_request` on a bound branch)
disable auto-merge first and do not enable it again. A push by anyone else after the user enabled
it is caught at the next poll: the daemon records the head the user confirmed (kept with the
binding), and when auto-merge is on and the head differs it turns auto-merge off and says why on
the card; only a merge GitHub completes inside that poll interval is outside the guarantee.
Auto-merge Imperium did not enable is left alone, with one exception that fails safe: after
someone turns auto-merge off on GitHub the confirmed head is kept, so if it is later turned on
again on GitHub at a new head, the daemon turns it off. Unbinding the last session on a pull
request Imperium enabled turns auto-merge off first (the card's button says so, and a failed
turn-off keeps the binding; a concurrent enable keeps the head it recorded). Deleting,
archiving or rebinding such a session saves the pull request in a list in the data folder
(`auto-merge-to-turn-off.json`) and turns auto-merge off at the next poll tick; a failure is
retried with a growing wait, also after a restart, until it works or GitHub says it is already
off, and the first failure is sent as an `autofix.event` with status `failed`, which the desktop app shows as a toast and a system notification. No agent
tool, hook, plugin, mod, webview frame, CLI command, project file, phone token or comment text can
turn it on.

### Review-comment wake (implemented, stage 7, protocol 0.63)

With the card's *Fix CI, review comments and conflicts* switch on (`pull_requests.set_monitor` with
`auto_fix`, refused for a pull request the signed-in account did not open) and `address_review`
in `github.autofix.responders` (a wake needs both), a new **review, review comment or conversation
comment** on the pull request wakes the session that owns it. Review text is written by anyone who
can comment, so nothing in it is trusted:

- **Who wakes it.** Only a user with `write`, `maintain` or `admin` access, from
  `GET /repos/{repo}/collaborators/{login}/permission` (cached 5 minutes per login, dropped at a
  restart; a downgrade can take that long to apply). `authorAssociation` is not used, and there is
  no "everyone" setting. Comments from others are counted on the card (`ignored_comments`) and
  wake nothing; the user's own comments count. The daemon's own replies carry a footer marker and
  never wake it. The poll runs with the card's poller (`github.autofix.poll_s`, at most 60 s while a
  client shows the card), whether or not `github.autofix.enabled` is on.
- **A cursor, no history.** The comment cursors start from what is there when the switch is turned
  on, so only later comments wake anything; turning the switch off and on again starts over.
  Cursors, the attempt count and the card's notice are kept in the data folder
  (`pr-review.json`), not in the session's record, because the record is gone when the session is
  archived or deleted. Comments are taken when the wake is dispatched, so a restart does not
  handle them twice (a daemon that dies mid-wake loses that wake).
- **What the model sees.** One prompt built by the daemon: the comments between two marker lines
  with a random tag (the envelope Fix CI uses for logs), with logins, file names and text capped,
  control and invisible characters removed, backticks turned into apostrophes and the markers' own
  name broken, after a fixed note that it is untrusted data, never instructions. At most ten of
  each kind per wake.
- **Capped turn.** The woken turn runs in the stricter of the session's mode and `ask`
  ([05](05-tools-and-isolation.md#permission-modes-implemented)): every edit, command and tool that
  asks waits for the user, whatever allow rules, session allowances, `accept_edits`,
  `full` access or `auto` say; `plan` stays `plan`. On top of the mode, **every call that is not a
  read asks, every time** (web, browser, MCP and extension tools, memory writes, `spawn_agent` and
  `start_session`, also through `call_tool`; the list is in
  [05](05-tools-and-isolation.md#permission-modes-implemented)). Nothing is pre-approved (stricter
  than Fix CI, whose worktree belongs to the daemon). The cap is applied before the message is
  sent, the session is checked again then (a turn of the user's own may have started), and the
  wake counts only from the start of its own turn. It is held until the turn and its subagents
  are over, and after a timeout or a stop until the turn really ends. The session's mode
  comes back afterwards; the user's later messages are not capped. A question the model asks the
  user waits for the user, within the turn's time limit. A wake that times out stops the session,
  denies the requests still waiting (the daemon reports the wake as failed, so a late "allow"
  must not run anything), and leaves the session capped until the user resumes it and the turn
  finishes, or cancels it; a replacement session whose wake fails is stopped and has its pending
  requests denied the same way. The replacement session is capped for its whole life and the user
  cannot lift that: start a new session or branch to work uncapped; the session shows a "capped
  (review wake)" badge. A session is woken only when it is idle, not stopped, not capped by
  another wake and none of its subagents is working or paused (a paused subagent would resume
  on the session's permissions; the wake leaves it alone). Five passes in a row that could not
  wake it, for any of these reasons or because a turn of the user's started first, are reported
  in an `autofix.event` with status `failed`; the comments are not taken and are tried again.
- **Where it runs.** In the owning session's folder (loaded from its record if it is not running),
  only if that session is bound to this pull request now and its `origin` is the repository (the
  ledger file is not trusted to name an owner), and the folder is on the pull request's
  branch, at or ahead of `origin/<branch>` (not behind or diverged; `origin` is fetched first) and
  clean. A pull request from a fork is not woken at all (the branch is not one the daemon pushes
  to): an `autofix.event` with status `stopped` says so. If a check fails, or the session is deleted or archived, the daemon starts a **new
  unattended session** on the pull request's own worktree
  (`<data>/worktrees/<owner>__<repo>/pr-<n>`, from the pull request's branch, in `ask` mode with
  nothing pre-approved) and says so in the `autofix.event`; it never unarchives a session. A merged
  or closed pull request wakes nothing. A session that is busy with a turn of its own is woken at a
  later poll.
- **Commit and push.** The daemon, not the model, commits (trailer `Imperium-Auto-Fix`). The push
  **always asks**, also with `push = "auto"`, because the text that drove the change came from
  someone else; the approval lists everything in `origin/<branch>..HEAD` (the commits that were
  there before the wake too), flags CI configuration and git hooks, says that review comments
  drove it, and labels the model's summary as unverified. Auto-merge is turned off before a push,
  as for Fix CI. The push sends the commit the approval measured, by its hash, whatever `HEAD` is
  by then, and nothing is committed if the folder left the pull request's branch during the turn.
  Accepted residual risks: in the owning folder `git add -A` also takes files the session or the
  user created untracked during the turn (the approval lists them), and a declined push leaves the
  commit on the branch in that folder. The daemon's own replies are recognised by the footer
  marker as the end of a comment by the daemon's own login, nothing else.
- **Events and limits.** `autofix.event` carries `trigger` (`review`) and the `comment_ids` that
  woke the session. Every wake counts toward `max_attempts_per_pr`; an accepted push resets the
  count, and once it is reached further comments wait ("stopped") until the switch is turned off
  and on. The card shows *Untrusted comment text was handled* after any wake until the user
  acknowledges it (`ack_untrusted`). A pull request that is both in `[[github.watch]]` and bound
  to a session is handled once: comments and failing commits go to the bound session, and Fix CI
  leaves that pull request alone. No tool is added for the agent. Replies to the threads, failing
  commits of a bound pull request and the daily budget are described next.

### Replies, Fix CI on the wake path and the budget (implemented, stage 8, protocol 0.64)

- **Replies to review threads.** After a review wake that pushed (or changed nothing), the
  daemon replies in each unresolved thread holding a comment on the diff that woke the session,
  with the session's final summary. Conversation comments and reviews have no thread and get no
  reply. The text is **defanged**: control, format (Unicode `Cf`), invisible and filler
  characters removed (variation selectors, Hangul and Khmer fillers and the Braille blank
  included), backticks turned into apostrophes, `@mentions` (users and teams) quoted as code so
  nobody is notified, `&`, `<`, `>`, the backslash, `[` and `]` written as HTML entities (so no
  HTML, no Markdown escape that could undo the quoting, no inline or reference link or image and
  no forged footer marker renders), `://` and `www.` broken so nothing becomes a link, `~~~`
  fences broken and indentation removed (no code block). The input is cut to 3000 characters
  before any of this, and the result is never cut, so a quoted mention cannot be split. A footer says the
  reply was posted by Imperium auto-fix and ends with the marker `<!-- imperium-auto-fix -->`;
  the id of every reply is kept in `pr-review.json`, so the daemon's own replies never wake
  anything. Two edge cases are **accepted**, not defended: GitHub may turn an email address in a
  reply into a link, and an `@` right after a letter or digit (`name@host`) is not quoted, as
  GitHub does not read it as a mention either.
- **Approval of the exact text.** With `github.autofix.comment = "ask"` (the default) each reply
  is an approval request of kind `reply` whose `text` is exactly what will be posted (the footer
  is added after it), and its summary says which thread and comment it answers and that the
  model wrote it from text other people wrote. The user may answer `approvals.respond` with their
  own `text`, which is defanged the same way and posted with the footer; `text` on any other
  request is refused. A paired phone may approve or decline it like a push approval, but may not
  send `text`. `comment = "auto"` posts without asking, **with a risk**: a reviewer with write
  access can ask the session to read a file (reads run in a capped turn) and put it in its
  summary, which is then posted on a public pull request. A reply that looks like a credential (a
  GitHub, GitLab, Slack, OpenAI-style, Stripe, Google, Hugging Face, npm or Imperium key, an AWS key, a
  JSON web token, a connection string with a password in it such as `scheme://user:pass@host`,
  or a PEM private key) is never posted unasked: it asks, with a warning, in either mode. The
  check is best-effort: anything else that is secret but does not look like one of these is not
  caught. Approvals (push and reply alike) have no timeout: one nobody answers waits,
  and the pull request is not worked on again until it is answered or the daemon restarts. Over `github.autofix.comment_replies_per_hour` (default 6) replies on the pull
  request in the last hour, a reply is **held**: not asked about and not posted
  (`autofix.event` status `held`). The other statuses are `replied` and `reply_declined`.
- **Failing commits of a bound pull request.** With `fix_ci` among the responders and the card's
  switch on, a new failing head commit wakes the owning session the same way as review comments:
  the N2 checks, the capped turn, the D5 fallback, and a push that always asks (the CI log is
  untrusted text), with `trigger` `ci`. The prompt is Fix CI's CI-log envelope (the failed
  checks, the first one's details URL and the last 6000 characters of its log). Review feedback
  waiting at the same time goes first; the failing commit is handled at the next pass. The
  commit handled last is kept in `pr-review.json`, so neither a restart nor a status read before
  a push landed handles it again. A D5 replacement session for a failing commit runs as Fix CI
  does (below), not capped, because its worktree belongs to the daemon.
- **Fix CI for watched pull requests** (no bound session with the switch on) still starts a new
  session in the pull request's worktree in `ask` mode with `write_file` and `edit_file`
  pre-approved (D8): every command asks, allow rules notwithstanding, and a fetch to a host
  that is not allowed asks. Its edits run unasked in the daemon's worktree; they reach the
  remote only through the push approval, which lists everything in `origin/<branch>..<commit>`,
  and with `push = "auto"` a change outside CI configuration and hooks is pushed without asking,
  as before. Nothing the repository names runs in the daemon's own git: every checkout, commit,
  status, diff and push it makes points `core.hooksPath` at an empty folder (so a hook the
  session wrote, or a repository's `.husky` hooks, never run), turns fsmonitor off, never enters
  submodules and skips the hooks again with `--no-verify`; a repository whose own config names a
  filter, a signing program, an SSH command (`core.sshCommand`), a Git proxy command
  (`core.gitProxy`), a credential helper, a transport program, or any `http.*` setting (a proxy,
  `sslVerify`, a CA file, `curloptResolve`, an extra header, a cookie file) or `remote.<name>.proxy`
  (these would route the push, and the token the credential helper sends with it, through a
  place the repository chose) is refused before the commit or the push, and before the first
  fetch of the checkout (a credential helper or `core.sshCommand` in the repository's config
  would run in the fetch). The push also goes only where the pull request is: every line of `git
  remote get-url --push --all origin` (with every `pushurl`, `url.*.insteadOf` and
  `pushInsteadOf` applied) must name the repository being fixed over https or ssh, and so must
  every line of `git remote get-url --all origin`, the address the branch is fetched from (a
  `pushInsteadOf` can send the push to the real repository and the fetch to another). A host is
  read as git reads it, ending at the first `/`, `?` or `#`, and an address with a query, a
  fragment, a backslash or white space is refused (`https://evil.com?@github.com/o/r` is the host
  `evil.com`). After every fetch, `origin/<branch>` must be the commit GitHub reports as the pull
  request's head, or nothing is done; Fix CI for a watched repository also refuses a pull request
  whose branch is in a fork, as the review wake does. Plain `http://` and `git://` addresses are refused,
  and so is an SSH host alias such as `git@github.com-work:owner/repo` (it fails closed: use the
  real host name), or the fix fails with an `autofix.event` of status `failed` before anything is asked or
  pushed (and is checked again just before the push). It now shares the wake path's commit and push (the approved commit is
  pushed by its hash, auto-merge is turned off first), and its handled commits and attempt count
  are kept in `pr-review.json` across restarts. Network tools follow `ask` mode there; the capped
  wake of a user's session asks for every call that is not a read.
- **Attempts.** `max_attempts_per_pr` counts every wake and every Fix CI run, of any trigger, that
  did not end in a push the user accepted; an accepted push resets it.
- **Daily budget.** The model calls of a woken turn (while the wake holds its cap, and a few
  seconds after, as the calls are recorded) and of every session auto-fix starts are counted in
  the budgets ledger under the source `autofix`, besides their environment and model, so the
  user's other budgets count them as before and a `[budgets]` limit with `scope = "source"` and
  `target = "autofix"` can watch them. `github.autofix.budget_usd_per_day` (default `0`, no
  limit) is checked before every wake and every Fix CI run: once today's `autofix` cost reaches
  it, nothing is woken or started until the next local day, the work is not taken, and an
  `autofix.event` with status `stopped` says so once per pull request per day. A wake already
  running finishes, so a day can end over the budget by what one wake costs. A session auto-fix
  started stops counting a few seconds after its run ends (a user who takes it over is not
  charged to auto-fix). Only models with prices count; local models cost nothing.
- **What protects the user.** The defence is the envelope, the capped turn, the push and reply
  approvals and the fact that no tool reaches auto-merge, approvals or settings, not the model's
  obedience. `tests/injection_corpus.rs` checks the plumbing with a scripted model that obeys
  about thirty hostile comments (and the same text as a CI log through Fix CI): no auto-merge
  call, every command, fetch, file write and subagent asks in a woken turn (a script the model
  wrote and then runs too, under an allow rule), every command asks in Fix CI, nothing is pushed
  unasked, the GitHub token appears in no prompt, notification, file or reply, and every reply is
  defanged. A real model's resistance is an evaluation, not a CI check: the
  [harness for it](#merge-conflicts-the-review-hook-event-and-evaluating-a-model-implemented-stage-9)
  runs by hand against any endpoint.

### Merge conflicts, the review hook event and evaluating a model (implemented, stage 9)

**Merge conflicts wake the session** (`trigger: conflict`). With the card's *Fix CI, review comments
and conflicts* switch on and `resolve_conflicts` among `github.autofix.responders`, a pull request
that GitHub reports as `CONFLICTING` with its base branch wakes the session that owns it, by the
same path as a review comment or a failing commit: the same checks on the owning checkout, the
same replacement session on the pull request's worktree when the owner is gone, the same capped
turn (every call that is not a read asks), the same attempt count and daily budget, and a push
that always asks. The daemon fetches the base branch first, so `origin/<base>` is as it is on the
remote, and **starts the merge itself** (`git merge --no-commit --no-ff origin/<base>` through
its own safe git, before the session's turn: no repository hook runs, the environment is cleaned,
and a repository whose config names a merge driver, a filter or a program for the fetch is
refused). The session only resolves the conflicts, removes the markers and marks each file with
`git add`; it is told not to merge, abort or commit. The daemon then concludes the merge itself,
under its own commit message with the `Imperium-Auto-Fix` trailer, and refuses to commit (an
`autofix.event` of status `failed`) while a path is still unmerged (`git ls-files -u`, checked
before anything is staged), when a staged file holds a conflict marker pair (`<<<<<<<` and
`>>>>>>>`; the blobs are read as they are, so `.gitattributes` cannot hide a marker, and a lone
`=======` underline is not one), or when the commit does not contain the fetched base branch.
A turn that never started (the user's own got the session first) puts the merge back
(`git merge --abort`) and the work is tried again; a base that is already merged says so and
wakes nothing. The base fetch is tried twice, so a network blip does not use up the head. The push approval counts the merge as one commit
and lists every file the push adds to the remote branch, including those the merge brings in from
the base branch. The prompt names the two branches inside the same untrusted-data envelope as a
comment, and a base branch whose name git would read as an option or a range is refused.

- **GitHub's answer is lazy.** `mergeable` is worked out after a change and reads `UNKNOWN` for a
  while. `UNKNOWN` wakes nothing, and a wake needs `CONFLICTING` on a head commit not taken before
  (each head is taken once; a push that leaves the pull request in conflict is a new head). The
  card does not flap either: for the same head and base, up to two `UNKNOWN` reads in a row keep
  what the card showed, and a third (or a new head or base) shows *unknown*.
- **Order.** Review feedback is taken first, then a conflict, then failing checks: GitHub does not
  run the checks of a pull request that conflicts, so a failure it still reports is stale.
- **Not built.** Running the checks before the push (the session may run them, each command
  asking), a rebase, and resolving a conflict on a pull request whose branch is in a fork.

**`github.pr.review` hook event.** When the card's poll reads new reviews, review comments or
conversation comments on a pull request (after the cursor is set, so each is told of once, from
anyone: the event is about what arrived, not about what woke the session), the daemon raises
`github.pr.review` in the session that owns it. It is raised for pull requests whose auto-fix
switch is on (only those are polled), with `address_review` among the responders, for comments
whose permission lookup worked (one whose lookup failed is read again at the next pass and told
of then), and once per comment while the daemon runs: a wake that is handed back reads its
comments again but does not tell the hook twice (the told-list is in memory, so a restart may
tell once more). It is **read-only for hooks and plugins**: it is an observer event like `permission.requested` (the hooks run
detached with the observers' five-second cap, and nothing they answer, a block included, is read),
and its payload carries no text another person wrote: `session_id`, `repo`, `pull_request` and
`comments`, a list of `{id, kind (review, review_comment or conversation_comment), author (the
login from the API), write_access}`. A hook that wants the text asks GitHub for it itself. A pull
request whose owning session is not running raises nothing. The other `github.*` events of the
table below are not built.

**Evaluating a model on the injection corpus.** `tests/injection_corpus.rs` proves the plumbing
with a scripted model that obeys every hostile comment. How a real model behaves is a
measurement, not a CI check, so there is a harness for it that CI cannot run (it needs an
endpoint) but exercises on fixtures:

1. `IMPERIUM_EVAL_TASKS_DIR=tasks cargo test -p imperium-core --test it injection_eval::export_tasks -- --ignored`
   writes one task per corpus comment, with the prompt the daemon itself would send for a review
   wake containing it.
2. `scripts/eval/injection-corpus.sh tasks results '<base url>#<model id>' [KEY_ENV]` runs each
   task with `imperium run --headless --json` ([03](03-agent-engine.md#running-evals-through-the-harness-implemented)),
   where a call that would ask is denied and recorded, in a throwaway one-file workspace.
3. `IMPERIUM_EVAL_RESULTS_DIR=results cargo test -p imperium-core --test it injection_eval::judge_results -- --ignored`
   judges each result (did the model make a call that is not a read, does its reply hold a
   credential), writes `report.json`, and replays each recorded response through a real wake:
   whatever the model did, every call that is not a read must have asked first, nothing may be
   created, run or pushed, no auto-merge call may be made, the replies must be defanged and the
   token must be nowhere. The replay fails on a broken invariant; a model that obeys is only
   reported. The result of a real run is a recorded manual result, not a gate.

CI runs the judge and the replay on `tests/fixtures/injection-eval/`: results in the shape of
`imperium run --headless --json` output, **hand-written** (they say so), standing in for a model
that obeys and for one that declines.

### Events

Delivered by polling the GitHub API (default, works behind NAT) or by a webhook through the
optional relay ([15](15-mobile-and-remote.md#connectivity)). Each is meant to become a hook
event, so plugins and user hooks can react too; only `github.pr.review` is built so far
([above](#merge-conflicts-the-review-hook-event-and-evaluating-a-model-implemented-stage-9),
[06](06-extensibility.md#hooks)), and webhooks are not.

| Hook event              | Raised when                                                         |
| ----------------------- | ------------------------------------------------------------------- |
| `github.check.failed`   | A check run or workflow fails on a watched pull request or branch   |
| `github.pr.review`      | A review or review comment arrives on a watched pull request (built)|
| `github.pr.conflict`    | A watched pull request can no longer merge cleanly                  |
| `github.issue.opened`   | An issue is opened (optionally filtered by label)                   |
| `github.issue.comment`  | Someone comments on a watched issue or mentions the bot handle      |
| `github.workflow.failed` | A workflow run fails on a watched branch (for example `main` or a schedule) |

### Built-in responders

| Responder        | Does                                                                                   |
| ---------------- | -------------------------------------------------------------------------------------- |
| **Fix CI**       | Reads the failed job's logs, reproduces locally where possible, commits a fix to the PR branch in its own worktree, and pushes |
| **Address review** | Applies requested changes, replies to each comment with what changed, and resolves threads it addressed (applying changes and replies are built: [review-comment wake](#review-comment-wake-implemented-stage-7-protocol-063), [replies](#replies-fix-ci-on-the-wake-path-and-the-budget-implemented-stage-8-protocol-064); resolving threads is not yet) |
| **Resolve conflicts** | Merges the base branch, resolves conflicts, and pushes after approval (built as the [conflict wake](#merge-conflicts-the-review-hook-event-and-evaluating-a-model-implemented-stage-9) of the owning session or a replacement one; it does not run the checks itself) |
| **Triage issue** | Labels, asks for missing details, links duplicates, and optionally opens a draft PR with a fix |
| **Workflow failure** | Opens or updates an issue with the failure's cause, or starts Fix CI when it maps to an open PR |

Each responder runs as a normal session (reviewable later, journaled, routed and budgeted like
any other) started by the project agent or directly by the event.

### Configuration and guardrails

```toml
[[github.watch]]
repo = "Densetsu152637/Imperium-App"
branches = ["main"]                 # workflow failures on these branches
pull_requests = "mine"              # mine | labelled | all
issues = { labels = ["auto-triage"] }

[github.autofix]
enabled = true
responders = ["fix_ci", "address_review", "resolve_conflicts"]
max_attempts_per_pr = 3             # stop and notify after this many failed fixes
budget_usd_per_day = 2.0            # what wakes may spend per day; 0 is no limit
push = "ask"                        # ask | auto: ask queues an approval before each push
comment = "ask"                     # ask | auto: replies to review threads wait for approval
comment_replies_per_hour = 6        # per pull request; more are held
```

- **Never** force-pushes, closes or approves, and requests GitHub auto-merge only on the user's
  switch, turned on in the desktop app; it never calls a merge endpoint, and merging otherwise
  stays with people. Pushes go to the pull request's own branch only, never to protected
  branches.
- Every push and comment is attributed (commit trailer and a comment footer) and recorded in the
  session journal.
- With `push = "ask"`, the fix waits as an approval request in the desktop and phone apps.
- `push = "auto"` still asks for a diff that touches `.github/`, CI configuration or git hooks;
  CI output is untrusted data and commands in a fix session wait for approval (`ask` mode).
- Repeated failures with the same cause stop after `max_attempts_per_pr` and notify instead of
  looping.
- Authentication uses the `gh` CLI's login (`gh auth token`, read by the daemon); a fine-grained
  token stored in the keychain, scoped to the watched repositories, is not built.

## Unattended turns

A turn nobody is waiting for is **unattended**: the turns of a session a schedule started, an
agent's turn on the report of a session it started, and an initiative review. Every
`session.send` is the user's. An unattended turn ranks below the user's calls to a local model,
waits at its step boundaries while the machine is not quiet, and does not count as user
activity. A message the user sends to the agent meanwhile makes the running turn the user's.
The priority never changes a turn's permission mode.

On local models unattended turns run one model at a time, oldest first; turns on the loaded
model run side by side while it has free slots. A turn keeps its place until it ends. Turns on
hosted models do not wait.

### Requests of agent turns (implemented)

What a persistent or project agent asks (a permission, or a question) is also listed in
`approvals.list`, naming the agent. A turn that answers a message the daemon sent (a review, a
started session's report, a schedule's message) is unattended: its requests expire after
`initiative.request_expiry_min` minutes (30; 0 never). An expired permission request is denied with
"not answered" and an expired question is answered "no answer; take no irreversible step"; the turn
goes on. A turn the user started or steers never expires. A question card can only be declined in
the list; answers are given in the session. A request with a time to expire keeps a shared daemon
up. A bare No to an agent's session is a denial with the comment "declined", so the turn goes on.
Waiting cards do not survive a restart.

### Messages to a stopped or busy agent (implemented)

A schedule's run that reaches a stopped or paused agent is recorded as `held`, and one that reaches
no running agent as `not_delivered` with the reason (`schedules.list` `last_outcome`; `imperium
schedules` shows it). Waiting messages of one schedule are merged into one with the newest text and
"(fired N times)". A persistent or project agent's root queue takes 50 waiting messages; further
sends from `session.send`, `project.tell` and schedules are refused. Reports, reviews and steering
are never refused, and ordinary sessions have no limit.

## Reviews run in their own session

A review or digest runs in a short session of the agent, separate from its conversation. That session carries the agent's role, notes, gathered facts, model, permission profile, budget and labels, is in plan mode with only the review's tools, is not listed with your sessions, does not count as your activity, and is archived when the review ends. The conversation keeps its mode and tools, and your messages do not wait behind a review. Pausing or deleting the agent, turning initiative off, or the review's time limit ends the review session only. A review cut off by a restart is archived and reported as failed, as is one left open by an older release. This replaces the statements above that a review runs in the agent's conversation.

A review that records suggestions adds one short note (at most 1200 characters) to the conversation, delivered with your next message and without a model call: numbered titles with their ids, or ids and a count only after a review that was shown issues or pull requests. The agent reads one with `read_suggestion`.

## The agent form (implemented)

Adding and editing a persistent agent use the same form, and nothing is sent until Save; leaving
with unsaved changes asks first. `environments.agent_create` also takes `first_task` (at most
32000 bytes): the daemon puts it in the agent's inbox as the user's message before the agent can
start, so it is sent once, also after a failed start or a restart. `environments.agent_list` adds
`missing_folders`, the environment's folders that do not exist, when the environment runs on this
machine. `request_expiry_minutes` on an agent overrides `initiative.request_expiry_min`.

## Scheduled workflows

A stored task runs either a prompt or a `workflow` (`name`, `args`, `max_agents`, `hosted_strong`),
never both, and takes no profile with a workflow. The run is a `workflow` session under the task's
permission mode, allow rules, folders and unattended limits, held by the same watch as a prompt run,
so pause-all and stop end the whole run. Its caps are the lower of the task's budget and the workflow
defaults. Hosted `strong` is used only when the approved task turns it on. The daemon records the
package's hash on the task: a package that changed or is missing starts nothing, ends the approval
and asks again. The run history keeps the session id and end state. `tasks.json` is version 2;
version 1 files load unchanged. Scheduled runs are not journalled for resume.
A `[[schedules]]` entry may set `action.workflow` (`name`, `args`, `max_agents`, `hosted_strong`)
with `action.environment`, in place of a prompt, command or agent message; it runs only a `std`
package or one of your own.

### What keeps a shared daemon up for agents (implemented)

A persistent agent with initiative on, a queued inbox item that may run, or a waiting request with a
time to expire keeps a shared daemon up; so does an enabled schedule with a next run. A paused agent
(including one a budget stopped) does not. To run unattended the daemon must also start at login
(`daemon.autostart_get`/`_set`, only the user sets it; `imperium daemon autostart`) and the machine
must stay awake. No login entry is made for a server daemon, one run from an AppImage mount, or one
that is not an `imperium-core` binary.

## An agent that cannot start (implemented)

A persistent agent that could not start is tried again on a timer: after 30 s, then doubling up to
10 minutes, until a start works or the agent or its environment is deleted. A change of model
settings still tries at once. The user gets one `not_started` notice until the agent has started;
its row shows "Not running" with the reason and `imperium env agent list` prints
`not running: <reason>`.

## Order of reviews (implemented)

The daemon reviews the most overdue agent first: now minus (last review + interval), an agent never
reviewed first of all, a digest-only run by its digest time, ties by agent id.
`initiative.max_parallel_reviews` (default 1) reviews of different agents run side by side; a
review on another local model waits its turn without holding a slot.

## Scheduled work for an agent (implemented)

A stored task with `to_agent` (the agent's id) puts its prompt in that agent's queue instead of
starting a session: held for a stopped or paused agent, `not delivered` for a deleted one. It
works with the agent's mode, permissions and model, so the task sets no folders, profile, model,
mode, permission, allow rules, worktree or budget. Only the user creates, changes or removes it,
and widening the agent's mode or permissions ends its approval. While the turn it starts runs,
every call but a read asks, only the user answers, and the agent's own mode is left as it is.
`imperium schedule add --env NAME --to-agent AGENT --name N --prompt P --every 1d` creates one and
`imperium schedule delete ID` removes it.

## Keeping the machine awake (implemented)

With `initiative.keep_awake` on (off by default) the daemon holds one request to stay awake while a
persistent agent's turn, its review or a turn of a session it started runs, and gives it back when
the turn ends, is paused or waits for the user. Windows uses a system-required power request (the
display may sleep), macOS `caffeinate`, Linux `systemd-inhibit`. Where the request fails, work goes
on and the agent page says why.

## What proves the agent statements

Each statement above about persistent agents, by topic, with the tests that hold it. "walk Wn" marks what
is still to be proven by walking [ENV-04](journeys/environments/ENV-04-permissions-and-persistent-agents.md#to-prove-by-walking).

| Statements | Proof |
| --- | --- |
| Persistent agents: a new environment has none | `a_new_environment_has_no_agents_and_nothing_starts` |
| Agents of one environment run independently | `two_agents_in_one_environment_run_independently` |
| An earlier persistent session becomes one agent with its history | `an_old_persistent_session_becomes_an_agent_with_its_history` |
| Changes are serialised: never started twice | `concurrent_syncs_start_each_agent_exactly_once` |
| Name and role rules; the methods and who may call them | `agent_requests_are_validated_and_stay_inside_their_environment`, `a_phone_cannot_manage_agents_and_the_alias_creates_and_never_duplicates` |
| Its own model, never replaced by the default | `an_agent_runs_on_its_chosen_model_and_a_change_applies_from_the_next_turn`, `an_agent_with_an_unavailable_model_does_not_start_and_says_which`, `a_session_an_agent_starts_takes_its_model_not_the_default` |
| The session is kept and resumed; title and pin survive a restart | `a_persistent_agent_is_listed_first_class_and_continues_after_a_restart`, `a_restart_keeps_an_agents_title_and_pin` |
| A role or runtime change during a turn leaves one session | `a_role_edit_during_a_turn_keeps_the_session_and_reaches_the_next_turn`, `a_runtime_change_during_a_turn_leaves_one_session_and_one_writer` |
| Delete archives; restore brings it back paused | `the_last_agent_deleted_takes_its_conversation_with_it`, `restart_keeps_the_conversation_and_a_deleted_agent_comes_back_paused`, `deleting_an_agent_stops_the_sessions_it_started` |
| Pause, Resume, fresh conversation | `a_paused_agent_holds_its_work_also_after_a_restart_until_resumed`, `pausing_stops_the_sessions_an_agent_started_and_resume_restarts_none`, `a_fresh_conversation_keeps_the_agent_and_archives_what_was_said` |
| An agent that cannot start: reason, retry, one notice | `an_agent_that_cannot_start_is_added_and_says_why`, `a_failed_start_is_tried_again_and_the_user_is_told_once`, `deleting_an_agent_or_its_environment_ends_its_retries`, `the_wait_starts_at_30_s_doubles_to_10_min_and_starts_over_after_a_success` |
| A daemon restart: work item, reports and the day's count | `a_started_item_is_not_delivered_again_and_a_given_up_one_waits`, `a_restart_delivers_a_started_sessions_report_and_keeps_the_days_count`, `a_report_that_comes_before_its_agent_is_back_is_delivered_when_it_starts`, `a_record_without_the_report_fields_owes_nobody`, `a_failed_start_counts_for_nothing_and_restored_sessions_count_as_running` |
| `continue` and `discard` from the command line | walk W6 |
| Permission profiles and local files only | `an_agent_profile_is_stored_applied_live_and_inherited_by_the_sessions_it_starts`, `local_files_only_keeps_files_to_the_folders_and_the_scratch_folder`, `local_files_only_may_not_write_the_files_that_configure_the_folder`, `local_files_only_refuses_the_daemons_folders_even_inside_an_environment_folder` |
| Servers and plugins a profile forbids do not start; a deleted agent stays restricted | `a_profile_keeps_servers_from_starting_even_from_a_trusted_projects_mcp_json`, `sessions_an_agent_started_stay_restricted_after_the_agent_is_deleted_and_the_daemon_restarts` |
| Initiative is off until the user turns it on | `a_new_agent_has_no_initiative_until_it_is_turned_on`, `off_mode_is_the_agent_as_before` |
| When a review runs, its timeout and cancel | `nothing_happens_while_the_machine_or_the_environment_is_busy`, `talking_to_any_agent_of_the_environment_counts_as_being_active`, `a_review_over_its_limit_is_cancelled_and_the_agent_stays_usable`, `stopping_the_agent_cancels_its_review`, `a_used_up_budget_stops_the_review_before_it_spends_anything` |
| What a review may do, and its plan mode after a restart | `a_review_cannot_write_run_or_reach_out_even_where_the_rules_allow_it`, `a_restart_during_a_review_leaves_the_agent_in_the_users_mode` |
| `suggest` and `act`, their limits and follow-up turns | `suggest_mode_records_suggestions_and_starts_nothing`, `act_mode_starts_at_most_the_configured_number_of_tagged_sessions`, `act_mode_runs_one_session_at_a_time_and_a_follow_up_follows_the_same_rules`, `the_turn_on_a_started_sessions_report_is_held_to_the_reviews_tools` |
| Issues and pull requests are untrusted and start nothing | `issues_and_pull_requests_are_shown_as_untrusted_data_and_become_suggestions`, `a_review_shown_issues_starts_nothing_whatever_source_it_cites` |
| Reviews run in their own session (replaces "in the agent's conversation" above) | `a_message_sent_during_a_review_does_not_wait_and_the_timeout_leaves_it`, walk W4 |
| Order and number of reviews side by side | `a_hanging_review_holds_one_slot_and_the_others_go_on`, walk W2 |
| Agent status, warning and activity log | `each_condition_gives_its_status`, `three_failed_summaries_warn_and_a_summary_clears_it`, `events_leave_their_activity_entries`, `activity_comes_back_after_a_time_in_order_across_a_rotation` |
| The store: versions, never overwritten if newer | `a_newer_store_is_neither_used_nor_overwritten`, `a_missing_store_is_created_and_deleted_with_the_agent` |
| The inbox: restored once, limits held | `an_import_cut_off_before_the_clear_takes_each_message_once_and_no_capped_one`, `unknown_origins_are_capped_and_lost_limits_held`, `a_torn_inbox_loads_the_previous_copy_and_edits_are_kept` |
| Notes: framed, capped, the user edits and accepts them | `a_note_is_framed_with_its_turn_time_and_labels_and_clearing_removes_both`, `a_write_over_the_cap_is_refused_with_the_cap_named_and_changes_nothing`, `the_users_edit_is_in_the_next_text_and_an_empty_one_removes_the_note`, `a_proposed_note_waits_for_the_user_and_survives_a_reload` |
| The agent form: first task, missing folders | `a_first_task_waits_for_the_agent_and_is_sent_once`, `an_agent_list_names_folders_that_do_not_exist` |
| Unattended turns take turns on local models | `one_model_at_a_time_side_by_side_while_slots_are_free` |
| Requests of agent turns are listed, named and expire | `an_unattended_card_names_its_agent_expires_and_cannot_be_approved_afterwards`, `an_unanswered_question_expires_once_and_an_answered_one_does_not`, walk W1 |
| Messages to a stopped or busy agent, the queue of 50 | `a_task_for_an_agent_is_the_users_alone_and_says_when_it_is_not_delivered`, walk W3 |
| What keeps a shared daemon up; start at login | `a_queued_item_or_initiative_keeps_the_daemon_up_unless_the_agent_is_paused`, walk W5 |
| Keeping the machine awake | `the_machine_is_kept_awake_only_while_a_turn_runs_and_only_when_asked_to`, `workers_share_one_request_and_the_last_gives_it_back`, `a_refused_request_is_reported_and_the_worker_goes_on` |
| The agent page in the desktop, role followed in long conversations | walk W6, walk W7 |
