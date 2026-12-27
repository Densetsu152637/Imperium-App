# 06 — Extensibility

Imperium has three extension surfaces, all installable from Git repositories, local folders,
or registries, and all declared through manifests with explicit permissions.

| Surface        | Runs in              | Written in                     | Examples                                   |
| -------------- | -------------------- | ------------------------------ | ------------------------------------------ |
| Agent plugins  | Daemon               | Markdown, JSON, any executable | Skills, hooks, slash commands, agent roles, MCP servers |
| UI mods        | Desktop webview      | TypeScript / React             | Panels, status bars, themes, telemetry views |
| Runtime adapters | Daemon (subprocess) | Any language                  | New inference backends, search providers   |

## Compatibility with existing formats

| Format                         | Support                                                                 |
| ------------------------------ | ----------------------------------------------------------------------- |
| MCP servers                    | Native                                                                  |
| Agent Skills (`SKILL.md` + resources) | Native; skills are listed by description and loaded on demand    |
| Claude Code plugins (`.claude-plugin/plugin.json`, `commands/`, `agents/`, `skills/`, `hooks/hooks.json`, `.mcp.json`) | Loaded through a compatibility layer; vendor-specific tool names are mapped where an equivalent exists and reported otherwise |
| Plugin skills | Reachable as `<plugin>:<skill>` (a bare name works while only one skill has it); `${CLAUDE_PLUGIN_ROOT}` and `${CLAUDE_SKILL_DIR}` expand in the body and in resource files. Front matter other than `name`, `description`, `when_to_use` and the descriptive `license`, `compatibility`, `metadata` and `version` (for example `allowed-tools`, `model`, `context`, `disable-model-invocation`) is reported and ignored |
| Plugin hooks (`hooks.json`) | A `command` with `args` runs that program with exactly those arguments and no shell, `${CLAUDE_PLUGIN_ROOT}` expanded in each; without `args` the command goes through the shell. A hook answering `hookSpecificOutput.permissionDecision: "deny"` blocks like `{"decision": "block"}`. Reported and not supported: hook fields other than `type`, `command`, `args`, `timeout`, `shell` and `statusMessage` (`if`, `async`, `once`, ...), `hookSpecificOutput.additionalContext` (the text is not added to the conversation; the loader reports a hook script that mentions it), `permissionDecision` `ask` and `defer`, and matchers naming `SubagentHandback`, a Claude Code tool Imperium does not have |
| Plugin `userConfig` | Not supported: its options are reported, never asked for, and `${user_config.*}` references are not filled in |
| `AGENTS.md` / `CLAUDE.md` instruction files | Read as project instructions                             |

Plugins written natively for Imperium use `imperium-plugin.toml`, a superset that adds
permissions, UI mod entry points, and router hints.

**Implemented (phase 5, `imperium-extensions`):**

- **Skills:** folders with a `SKILL.md` (front matter `name` and `description`) in
  `<config>/skills/`, the project's `.imperium/skills/` and `.claude/skills/`, and plugins'
  `skills/`; the first of a name wins. A plugin's skill is listed and loaded as
  `<plugin>:<skill>` (for example `doctrine:debugging`), and its bare name also works while no
  other skill has it; a pack's skills folder (origin `pack:<name>`) is read by the same loader (`skills::SkillSource::pack`, which the workflow pack loader that comes later calls; no production path registers a pack folder yet). A name with a colon from a user, project or agent skill is refused (the colon belongs to the namespace), and a plugin skill that a skill of the same full name shadows is reported
  with the pack manifest's `skills_prefix`, or the `name` in its `.claude-plugin/plugin.json`,
  as the prefix. Every agent's instructions index each skill's name and
  description (and front matter `when_to_use`, when present), and agents call `load_skill`
  (`name`, optional `file` for a resource inside the skill folder) to load one; see
  [lazy skills and plugins](#lazy-skills-and-plugins-implemented).
- **Slash commands:** Markdown templates in `<config>/commands/`, the project's
  `.imperium/commands/` and `.claude/commands/`, and plugins' `commands/` (also reachable as
  `/<plugin>:<name>`; subfolders give `/<folder>:<name>`). A message the user typed starting
  with `/<name> args` is replaced by the template with `$ARGUMENTS` and `$1`, `$2`, ... filled
  in; text an agent or the daemon wrote is not
  ([only the user's own message](#invoking-skills-and-their-tool-limits-implemented)).
- **Plugins:** folders with `.claude-plugin/plugin.json` in `<config>/plugins/` or
  `extensions.plugin_dirs` contribute skills, commands, `hooks/hooks.json`, and `.mcp.json`
  servers (named `<plugin>_<server>`), with `${CLAUDE_PLUGIN_ROOT}` expanded. A plugin's
  servers start when an agent activates it (below). Other `${VAR}` and `${VAR:-default}` in
  `.mcp.json` read the daemon's environment, except in a **downloaded** plugin (the loader is
  given the set of downloaded folders, and always adds the agent-installed ones itself; today the daemon puts in it each plugin an agent
  installed, whose folder has `.imperium-source.json`,
  [below](#agents-manage-the-app-config-implemented)): there only `${CLAUDE_PLUGIN_ROOT}`
  expands, so downloaded content cannot put the daemon's secrets into a server's command,
  arguments, headers, or URL, and its hooks may block but never rewrite. A plugin's `agents/`
  folder contributes [named agents](#named-agents-implemented). `imperium-plugin.toml` is
  reported as not yet supported.
- **Plugin manifests:** `plugin.json` may carry `version`, `author`, `homepage`, `repository`,
  `license` and `keywords` (unknown fields are ignored), and name more components: `commands`
  and `agents` as a folder or a list of folders, `hooks` and `mcpServers` as a file, a list of
  files, or an inline object. They **add to** the default folders and files. Each path must stay
  inside the plugin: an absolute path, a colon in any part, `..`, or a path through a symbolic link or junction is
  refused and reported. A folder with only `.claude-plugin/marketplace-entry.json` (the entry a
  marketplace install records) is a plugin whose manifest is that entry; with both files
  `plugin.json` wins for name and metadata and the entry's components add to its own.
  `imperium_extensions::plugins::runs` summarises what a plugin would run (each hook's event,
  matcher and expanded command or URL, with its `args` when it has them, so a plugin that
  changes to or from `args` has a new digest and stays withheld until approved again; each server's command, arguments, URL, header and
  environment names and `${VAR}` references), flags launchers that fetch code at start (`npx`,
  `uvx`, `bunx`, `pipx run`, `docker run` without a digest, `@latest`), and digests the summary
  so an approval can be bound to it. It reads the declared text only, never the daemon's
  environment.
- **Plugin marketplaces (parsing):** `imperium_extensions::marketplace` reads a
  `.claude-plugin/marketplace.json` (`name`, `owner`, `metadata.pluginRoot`, and `plugins[]`
  with the manifest-like fields, `category`, `tags`, `strict` and component fields; unknown
  fields are ignored). An entry's source is a path inside the repository (a bare name is under
  `pluginRoot`, `./x` is from the root; `..`, absolute paths and drive letters are refused), a
  `github` source (`repo`, `ref`, `sha`, cloned from `https://github.com/<repo>.git`) or a `url`
  source (`https://` only, no credentials) or a `git-subdir` source (`url`, `path`, `ref`, `sha`: one
  folder of another repository); any other type is listed as unsupported. Names must
  fit a folder name (not ending with a dot, which Windows drops); a bad or duplicate entry is left out and reported without hiding the
  rest. An entry can be written as canonical JSON (sorted keys, no whitespace) for
  `marketplace-entry.json`. Adding, refreshing and installing from marketplaces follow in the
  [plugin marketplace plan](plans/plugin-marketplace.md).
- **Hooks:** see below. Problems (a skill without a description, an unsupported hook event)
  are shown as session notices.
- **The load-time gate (implemented).** At each session start the daemon checks every plugin
  folder under `<config>/plugins` and withholds the **whole plugin** (skills, commands and agents
  too) from the new session, whatever `extensions.disabled_plugins` says, when: the folder has
  hooks, MCP servers or Ratio harnesses (a non-empty `harnesses/` folder, or one that is a link) and no record (`not installed by Imperium: approve to load`); the folder
  name, recorded name and manifest name are not all equal (the folder name is compared only for
  plugins Imperium downloaded; a preexisting or user plugin, such as a clone, may sit in a folder
  of another name); the folder is, or holds, a symbolic
  link, junction or other reparse point; its content hash differs from the recorded one; or it
  has hooks, servers or harnesses and no approval the build honours whose hash and run summary digest
  (`plugins::runs`) equal what is there now. An unrecorded folder with no hooks, servers or harnesses
  loads, except one an agent installed (`origin = agent`): that is withheld, with or without code,
  unless it has an approval the build honours whose hash equals what is there now (`an agent
  installed it and you have not approved it`). The gate returns the folders it allows, and a session loads a folder under
  `<config>/plugins` only if it is among them, so a folder renamed into place after the gate ran
  is not loaded. A withheld plugin is reported in the session's notices with the reason. The records are
  `<data>/plugin-installs.json` (by canonical folder path: name, origin, source, content hash,
  run-summary digest, optional approval); a store the daemon cannot read counts as empty, so every
  folder with code is withheld, and is never overwritten. The content hash is SHA-256 over each
  file's relative path, length and bytes (without a top-level `.git` and `.imperium-source.json`,
  the one file Imperium writes into a plugin folder; any other file, a shipped
  `.imperium-*.json` included, is content),
  cached in memory by the sorted list of every file's path, size and modification time, so a
  session start walks the folder (stat only) and rehashes one whose list changed. Plugins in
  `extensions.plugin_dirs` are not gated. The first daemon start with this release **migrates**:
  every folder already in `<config>/plugins` is recorded (`preexisting`, or `agent` when its
  provenance file names a session) and a folder whose plugin is not in
  `extensions.disabled_plugins` gets a `carried-over` approval, so nothing that runs today stops;
  a folder that is or holds a link is not carried over: it is recorded nowhere, stays withheld, and
  the daemon logs it at start with the reason and what to do (remove the link, then approve it
  in the desktop app). `<data>/plugin-migration.json` then marks it done, and with the marker present and the store
  missing or unreadable nothing is migrated again. A plugin with code that is installed or
  copied in afterwards stays withheld until it is approved in the desktop app's native dialog
  (`counted` or `dialog-only`, below). Editing any file of a recorded
  plugin, its skills included, withholds it until it is recorded again.

### Plugin marketplaces

Plugin marketplaces ([plan](plans/plugin-marketplace.md)) are configured as
`[plugins.marketplaces.<name>]` in the user's `config.toml` (`source`, `revision`, `enabled`; see
[10](10-configuration.md)). Anthropic's official marketplace, `claude-plugins-official`, is built
in: its source is pinned to `anthropics/claude-plugins-official` (the address Claude Code's own
documentation gives, <https://code.claude.com/docs/en/discover-plugins>, a GitHub repository
with `.claude-plugin/marketplace.json`). It can be turned off with `enabled = false` but its name
never takes another source, in the user config or an environment variable; the same source under
another name is an ordinary marketplace. A marketplace name is 1-64 letters, digits, `.`, `_` or `-`, not starting or ending with a dot; names are unique ignoring letter case, and the official name is reserved in any case, so a name read from a config file or an environment variable can neither escape a folder nor share the official one's. An environment's `.imperium/config.toml` cannot set
`[plugins]`: a repository does not choose what its user browses.

**Methods (protocol 0.49; CLI and desktop callers, not a paired phone).** Adding, refreshing and
browsing fetch and parse; none of them runs a hook, a server, a build step, an install script or
a git hook, and a plugin's own files are not fetched at all.

- `plugins.marketplace_add {source, revision?}` takes a git URL, a folder on the daemon's machine
  (absolute, or `~`; read in place, no copy), or `owner/repo` (two name segments, no scheme:
  GitHub over HTTPS; a folder of that name that exists relative to the daemon's working folder
  wins). The result's `kind` (`github`, `git` or `folder`) says which was chosen. The clone is
  made in a staging folder under the data folder (`<data>/.staging`, removed afterwards),
  `.claude-plugin/marketplace.json` is parsed, and the marketplace
  named by that file is written to `[plugins.marketplaces.<name>]` (comments kept) and, for git,
  moved to `<data>/marketplaces/<key>/`, where the key is the name in lower case (so names that
  differ only by case never share a folder). A name already added, in any letter case, is refused, and the official name
  (in any letter case, or with a trailing dot) is refused with any other source (turned off, adding the official source again turns it back
  on). A clone can take minutes: the call is answered when it ends.
- `plugins.marketplace_list` reads no network: the official marketplace is listed before it was
  ever cloned (no commit, no count). `built_in` is true for the official name and its pinned
  source only; the pinned source under another name is an ordinary marketplace. A folder is
  read where it lies, so its count and problems are current.
- Source types: `path` (a folder of the marketplace), `github` and `url` (a whole repository) and
  `git-subdir` (one folder of another repository) install; anything else is listed as unsupported
  and cannot be installed: `command`, `npm`, and a `url` with a `path`. A `git-subdir` source is
  `{"source": "git-subdir", "url", "path", "ref"?, "sha"?}` as in Claude Code: `url` is an `https://`
  Git URL without credentials or `owner/name` for GitHub, and `path` is a folder inside the
  repository. A `path` that is missing or empty, absolute, holds `..`, a drive or stream colon, a
  `.git` part (or its Windows short name) or a part Windows would alias makes the entry invalid, and
  it is checked again against the clone: it must be an existing folder, no part of the way to it a
  link, and resolve inside the clone, or the install is refused. Only that folder is copied (it is
  the plugin's root, as `${CLAUDE_PLUGIN_ROOT}` is for Claude Code); the clone is shallow unless pinned by `sha`
  (a commit is fetched whole) and is removed with the rest of the staging folder. It follows the rules of a whole-repository source:
  `ref` and `sha` pin it, a commit other than `sha` is refused, an install names the content hash
  the inspection showed, a plugin with a hook or server stays withheld until the desktop app
  approves it, and an agent installs one only by name and only into the withheld state. In the
  official marketplace on 2026-11-24, 98 of 317 entries are `git-subdir`, 4 are `url` with `path`
  and 1 is `command` ([plan](plans/plugin-marketplace.md#remaining-gaps)).
- `plugins.marketplace_refresh {name?}` fetches again (every enabled marketplace without a
  name) and reports the commit before and after and the plugins **added, removed and changed**
  (an entry changed when its canonical JSON did). One that cannot be fetched keeps its last
  copy and carries an `error`; the clone is replaced only by one that reads as a marketplace.
- `plugins.marketplace_remove {name}` deletes the config entry, the clone and the record. The
  official marketplace is turned off (`enabled = false`), not freed.
- `plugins.browse {marketplace?, query?}` lists plugins from the cached clone (making it first
  when there is none: the first browse of the official marketplace), narrowed by words matched
  against name, description, keywords, tags and category. A plugin whose source is a folder in
  the marketplace's repository carries its `components` (skills, commands, agents, hook count,
  server names, read from file names and two JSON files, through no link); one from GitHub, a
  URL or an unsupported source carries `null`.

The daemon keeps what it read in `<data>/marketplaces.json` (commit, time, a hash per entry,
problems), a cache that a refresh rebuilds. One network operation runs at a time.

**Inspecting (protocol 0.50; not a paired phone).** `plugins.inspect {id, revision?}` (`id` is
`name@marketplace`, the marketplace matched ignoring letter case) copies the plugin into a staging
folder under `<data>/.staging` (out of the marketplace's own clone, or cloned from its own
repository at the entry's `sha`, else its `ref`, else the default branch's head; `revision`
overrides that for a plugin in its own repository and is refused for one inside the
marketplace's), writes `.claude-plugin/marketplace-entry.json` (the entry as canonical JSON),
parses and hashes it, and returns the trust prompt's contents: provenance (the marketplace's
source and commit, the plugin's source and exact commit, and the plugin's own unverified author,
homepage and licence), every hook and MCP server with `${CLAUDE_PLUGIN_ROOT}` expanded to where it
would be installed, the launcher flag, the skills, commands and agents by name (commands with `!`
lines or `allowed-tools` flagged), `sha256`, the digest of what it runs, and a comparison with
what is installed under that name. It refuses a manifest name unlike the entry's and any link or
junction in the source (a link in a git repository is written as a plain file by the clone,
`core.symlinks=false`, so it never reaches the disk as a link). The content hash is the
load-time gate's (the files' paths, lengths and bytes without a top-level `.git`, unless a hook or
server mentions `.git`, and without `.imperium-source.json`). Nothing runs: no hook, server, build
step, install script or git hook.

**Inspecting a folder that did not come from a marketplace (protocol 0.62; not a paired phone).**
`plugins.inspect_folder {name}` is `plugins.inspect` for an installed plugin folder that has no
`name@marketplace`: a pre-existing or unrecorded one, which `plugins.inspect` cannot preview. `name`
is exactly the name of one folder of `<config>/plugins` (as `plugins.list` shows it at the end of
`folder`). A path, a separator, `..`, a drive or stream marker, a reserved Windows device name
(`con`, `nul.txt`), a name with `@`, or with white space or a dot at either end, a plugin name or
`name@marketplace` that is not a folder's own name, and a name that differs from the folder's only
by letter case are refused; so is a folder that is a link or junction, or that resolves outside `<config>/plugins`
(it is never followed). The folder is read where it stands: the answer is the `PluginPreview` of
what it would run (`id` is the folder's name, `marketplace` and `marketplace_source` are empty,
`source_kind` is `folder` and `source` the folder's path), with the `sha256` and `runs_digest` that
the load-time gate computes for it (the same `plugin_records::content`, not a second
implementation) and, in `notes`, that Imperium has no record of it or that it changed since the
record. Nothing runs. The desktop's *Approve* takes the preview's hash and digest to
`plugins.approval_challenge` and `plugins.approve` as for any plugin, so the approval counts for the
folder's files as they are at the dialog; any change afterwards to any file makes the gate
withhold the plugin again until it is approved again, except `.imperium-source.json` and the
folder's own top-level `.git` folder, which the content hash leaves out unless a hook or server
mentions `.git` anywhere: in a hook's command or URL, or a server's command, arguments, URL, launch
environment values or working folder (`.git/h.sh`, `GIT_DIR=.git`, `--git-dir=.git`, `cd .git;sh h`,
`NODE_OPTIONS=--require ./.git/x.js`). Then the whole `.git` is hashed, with no exclusion, because
a path can be built from a mention in too many ways (`cd .git/hooks && sh ../refs/x`,
`.git/hooks/"../refs/x"`) to tell which files run, and git's own files can hold what runs (a ref
name a remote chose, an object with chosen bytes). The accepted trade-off: a plugin folder the user
placed, whose hooks mention `.git`, needs approving again after git activity in it (a fetch or a
commit); it is withheld until then, never run. The approval covers files that run directly, not
data a hashed program reads: `git show HEAD:payload | sh` runs whatever the repository's history
holds, and a hashed script inside `.git` that reads unhashed data (a ref, an object, a file
outside the plugin folder) is covered only as far as the script itself. On Windows the hash does
not cover alternate data streams (`file:stream`) of any plugin file, `.git` or not (this predates
the `.git` rule). The challenge and the approval name the folder the same way: a name that is
exactly an entry of `<config>/plugins` is that folder (byte for byte, never trimmed or case-folded,
never a link), and another name is looked up as a plugin name or id; the hash and digest must still match. The content
hash refuses a folder that holds a link anywhere (a link is never followed), and opens each file
with the operating system's no-follow flag (`O_NOFOLLOW` on Unix), which guards the last part of the
path against a swap for a link after the walk; a plugin folder that is itself a link or junction
is refused rather than approved.

**Installing (protocol 0.51; not a paired phone).** `plugins.install {id, sha256, revision?}`
(the `revision` the inspection was given, if any) **fetches again** and refuses content whose hash
is not `sha256`, a folder of that name (or one that differs only by letter case), a manifest name
unlike the entry's, and any link or junction in the source. It creates
`<config>/plugins/<name>` exclusively first (the install fails if anything is there, so an existing
folder is never merged into or overwritten; on Windows the move's copy fallback still always runs,
but only into the empty folder just claimed), moves the content into it, writes `.imperium-source.json` and the record (`origin = marketplace`,
no approval) and journals a `config.changes` entry (`config.undo` removes the folder). It never
approves: a plugin with hooks, servers or Ratio harnesses is installed **withheld**, and the result's `withheld`
and `reason` (the gate's) say so and point at the desktop app, the only place an approval
counts; a plugin with neither loads. A stray `approve` or `environment` is ignored and noted.

**Listing and uninstalling (protocol 0.52; not a paired phone).** `plugins.list` returns every
plugin folder under `<config>/plugins`, recorded or not: name, folder, `id`, `origin`
(`marketplace`, `agent`, `user`, `preexisting`; none without a record), the recorded source and
commit, the approval kind (`counted`, `dialog-only`, `carried-over` or `dev`; a `dev` approval is
shown as `dev` whether or not this build honours it), whether it is enabled, whether the gate
withholds it and why (an unrecorded folder with code says "not installed by Imperium: approve to
load"), and its hook and server counts; folders that hold no plugin are listed as problems.
`mcp.list` carries the same `id`, `origin` and `withheld` (with `withheld_reason`) on each plugin.
`plugins.uninstall {name}` takes a folder name, a recorded name or `name@marketplace` (letter case
does not matter), moves the folder to `<data>/config-trash/` and removes its record, and journals
a `config.changes` entry holding the folder's content hash and the record. Its secrets are not
touched (stage 5). An agent's `install_extension` of a plugin, from a git URL, a folder or `name@marketplace`, is recorded too (`origin = agent`,
no approval, so one with hooks, servers or harnesses stays withheld whatever the user turns on); the daemon
runs the first-start migration first if it has not, and refuses the install if the record file
cannot be written.

`config.undo` of a plugin install removes the folder **and its record**, but only if the folder
still hashes as installed (`plugin_records::look`): one edited or replaced since is left alone,
with a message. `config.undo` of an uninstall restores the folder **and its record**, but only if
the name is free and the kept copy still hashes as it did when it was removed. Plugin and
marketplace names compare ignoring letter case; a plugin name may not start or end with a dot.

**Turning on and off, updating (protocol 0.53; not a paired phone).** A plugin is on for a
session when, in order: no trusted repository's `.imperium/config.toml` disables it (that wins
over everything, and an environment cannot turn it back on); the session's environment does not
list it in `plugins.disabled`; and it is not in the user's `extensions.disabled_plugins`, unless the
environment lists it in `plugins.enabled`. The load-time gate comes first and applies whatever
this says. `plugins.set_enabled {name, enabled, environment?}` edits `extensions.disabled_plugins`
(the only user-level switch) or the environment's lists in `environments.json`; turning a
withheld plugin on is refused with the gate's reason, and turning a plugin off and on again never
changes its approval. `plugins.list {environment?}` reports each plugin's switch and `decided_by`
(`default`, `user`, `environment` or `repository`).

`plugins.update {name, sha256}` takes the source from the plugin's record (its `name@marketplace`
and source), never from the folder, refuses another marketplace (`name@other`), a different
manifest name or a different source, and fetches again with the install's checks (link refusal,
the entry's `sha`, case-insensitive names, hash must equal the inspected `sha256`). An equal
hash answers `up_to_date` and changes nothing. Otherwise the swap is: take the old record out of
the store; move the old folder to `<data>/config-trash/`; create the folder exclusively and fill
it; write the new record with **no approval**. At no instant does an old record or approval meet
new content, and between the last two steps the new content has no record, so the gate withholds
its code. A failure puts the old folder and record back. Any plugin with hooks, servers or harnesses is
withheld after an update until approved afresh, even when only a skill changed.

**Secrets (protocol 0.54; not a paired phone).** For a plugin installed from a marketplace or by an
agent, or one the user approved without Imperium having installed it (origin `user`, often a
copied-in download), a `${VAR}` in a stdio server's `env` or an HTTP server's `headers` that has
no `:-default` (other than `CLAUDE_PLUGIN_ROOT`) is a **required secret**; such a plugin's `${VAR}`
resolves only from its saved secret or its default, never from the daemon's environment. Only a
`preexisting` plugin (the user's own, carried over by the migration) still reads the daemon's
environment, so nothing that runs today stops. A variable name is `[A-Za-z_][A-Za-z0-9_]*`: any
other `${...}` (so `${b.x}` of plugin `a` cannot reach plugin `a.b`'s secret `x`) is nobody's
secret. A secret is expanded only into `env` and `headers`: a server that names a variable in its
command, arguments or URL is not started, with a notice (a default there is used as written).
 `plugins.set_secret {name, variable, value}` saves it in the secret store as
`plugin.<plugin>.<variable>` in lower case; `plugins.delete_secret {name, variable}` removes it;
`plugins.uninstall {name, delete_secrets}` can remove all of a plugin's. The variable must be one
a server names; a name that is not a valid secret name (more than 64 characters in all) is
refused; names compare ignoring letter case, so of `FOO` and `foo` only the first in sorted
order can be set and the other is refused. The value is never returned, logged, journalled or
written to the config or the plugin folder, and setting it is not an approval. When a session
starts, the value fills that variable in the server's command, arguments, environment, headers or
URL; a server with a required variable that has no secret is **not started** and the session gets
a notice naming the variable, while the plugin's skills, commands and hooks stay. What the plugin
would run (`runs`) and so its approval do not depend on any secret. `plugins.list` shows each
plugin's `required_secrets` and `missing_secrets`. A plugin written by hand keeps reading the
daemon's environment for `${VAR}`.

**Child environment (no protocol change).** The hooks and stdio servers of every plugin under
`<config>/plugins` start with a cleared environment, not the daemon's: only `PATH`, `HOME` or
`USERPROFILE`, `SYSTEMROOT`, `TEMP`, `TMP`, `LANG`, `LC_*`, `TERM` and on Windows `APPDATA`,
`LOCALAPPDATA`, `PATHEXT` and `COMSPEC`; the daemon's spawn mark (`IMPERIUM_SPAWNED_BY_DAEMON`, and
`IMPERIUM_MCP_CHILD` for a server); `CLAUDE_PLUGIN_ROOT`, `CLAUDE_PROJECT_DIR` and
`IMPERIUM_PROJECT_DIR`; and what a server's own definition sets (`env`, and a saved secret in
it). The daemon's other `IMPERIUM_*` variables and its token never reach such a child, nor does
anything else in the daemon's environment. A plugin that needs another variable sets it in its
server definition. User-configured `[[hooks]]` and servers, and plugins from `extensions.plugin_dirs`,
keep today's environment.

**Approval write path.** `plugin_records::record_approval` records an approval of a kind for a
folder, its hash and run-summary digest (all must equal what is there now); an unrecorded
folder gets an `origin = user` record. It writes only if the `ApprovalVerifier` allows the kind:
the release verifier writes `counted` and `dialog-only` (what the presence check decides) and a
debug one only `dev`; `carried-over` comes from the migration alone.

**Approving a plugin (protocol 0.56; the desktop app only).** `plugins.approval_challenge {name,
sha256, runs_digest}` gives a single-use challenge, valid two minutes, bound to the connection
that asked and to the folder, hash and run-summary digest; it is refused unless the folder has
that hash and digest now. `plugins.approve {name, sha256, runs_digest, challenge}` uses the
challenge up, recomputes the folder's hash and run summary, requires them to equal the
challenged ones, and answers `{approved, kind, reason}`; a refusal records nothing. Both are
answered only to the desktop app installed beside `imperium-core`, which the daemon identifies
itself (`crates/imperium-core/src/app_identity/`), never from what the caller sends:

- the connection came in on the local socket; loopback TCP (a mod frame, a remote host) and a
  paired phone are refused before any process is looked at;
- the daemon is not a server: in [server mode](02-architecture.md#server-mode-implemented) both
  calls answer `-32010` (`plugin_approval`) before this list is checked, and the identity check
  itself (`InstalledApp`, made from the daemon's state) refuses every approval on a server, so no
  caller can leave it out; approvals carried over in the data folder still count;
- on Linux, the peer is held from accept by a pidfd (`SO_PEERPIDFD`; only on a kernel that lacks
  that option, `pidfd_open` on the `SO_PEERCRED` id, refusing a process that started after the
  accept, while any other `SO_PEERPIDFD` error refuses the peer), and every read goes through
  `/proc/<pid>` confirmed alive through that pidfd, so after the accept a reused process id never
  stands in for it; on a kernel without the option (before 6.5), a pid reused between the peer's
  connect and the accept is not detected;
- on Windows, the client of the pipe is opened at accept (`GetNamedPipeClientProcessId`, then
  `OpenProcess`) and its handle is held for the connection; at the challenge and again at approve
  the process must not have exited and must have been created no later than the accept, so
  after the accept a reused process id never stands in for it; a pid reused between the client
  opening the pipe and the accept is not detected;
- on macOS, the peer is the audit token the socket reports at accept (`LOCAL_PEERTOKEN`), which
  names one process including its pid version: its code object is looked up by the token
  (`SecCodeCopyGuestWithAttributes`, which fails once that process has gone), the executable and
  environment are read by pid and the token looked up again afterwards, so what was read was that
  process's own; `sandbox_check_by_audit_token` must say it is not sandboxed and its signature
  must not carry the App Sandbox entitlement;
- its executable is the `imperium-desktop` beside the running `imperium-core` (on Windows read
  through the held handle; on macOS the code object's path, the executable or its bundle, and
  the executable read by pid), and on Linux its mount and pid namespaces are the daemon's (an
  OS-tier sandbox has its own);
- on Linux and macOS, its environment sets no `WEBVIEW2_*`, `DYLD_*`, `LD_PRELOAD`, `LD_LIBRARY_PATH` or
  `LD_AUDIT`; outside Windows the names are matched exactly, as the loaders read them. `dyld` strips `DYLD_*` variables from a restricted (hardened or setuid) process at
  start, so for such a process macOS shows none and the hardened runtime's library validation is
  what holds instead. On Windows the daemon does not read the peer's environment (that would mean
  reading another process's memory): it checks the path, the creation time and the rule below,
  and the desktop app itself checks its own environment at start for the same list (one function,
  `imperium_ipc::refused_variable`, used by both) and, if any is set, `plugin_approve` answers with the
  variable's name and sends nothing;
- on Windows (U7), an approval other than a debug build's `dev` one counts only in a release
  build compiled with the signing job's constant (`IMPERIUM_SIGNED_BUILD`, read with
  `option_env!` at compile time, never at run time) that runs from under the per-machine Program
  Files folder from `SHGetKnownFolderPath(FOLDERID_ProgramFiles)` (never the `ProgramFiles`
  variable). No build sets the constant until Windows releases are Authenticode-signed and
  installed per-machine, so no new approval counts on Windows.

These guard against mistakes and confined callers, not against unconfined code running as the
user. The identity belongs to the process that connected, not to each message sent on the
connection.

**The OS presence check (stage 8c).** After the challenge is answered, and before anything is
recorded, a release daemon raises the operating system's presence check itself
(`crates/imperium-core/src/app_identity/presence/`); `plugins.approve` has no field through which a
caller could report one, and a field a client adds is dropped when the request is read. The
answer decides the record: **passed** records `counted`; **unavailable**, where the OS offers no
check without setup, records `dialog-only` (the dialog alone, logged with the reason); a
**refusal**, cancel, failure or no answer within four minutes records nothing (`approved: false`,
"the presence check did not pass"). The identity checks run again after the answer, since it can
take minutes, and the folder must still hold the challenged content. The call is answered when the
check ends, off the connection's task. Per OS:

- Linux: polkit's `CheckAuthorization` over the system bus with `AllowUserInteraction`, for the
  action `org.imperium.plugins.approve` (`auth_self` for any, inactive and active sessions, never
  `_keep`, so every approval asks), with the daemon's own process (pid, start time, uid) as the
  subject. No details are sent: polkit 0.121 and later refuses details from a caller that is not
  root or the action's owner, so polkit's prompt cannot name the plugin (the app's dialog just
  before does). The `.deb` and `.rpm` install the action
  file under `/usr/share/polkit-1/actions` (`apps/desktop/src-tauri/linux/`). Unavailable: no
  system bus or polkit, the action not registered (an AppImage or a source build), or no
  authentication agent for the daemon's process (polkit answers "challenge"), as on a headless
  machine. Through `zbus`, already in the lock.
- macOS: LocalAuthentication's `deviceOwnerAuthentication` (Touch ID, else the login password),
  with the plugin id in the reason (`imperium_ipc::device_owner_check`, in `imperium-ipc`'s
  `unsafe`-allowed `macos_presence.rs`). Unavailable: `canEvaluatePolicy` fails, or the answer is
  "no passcode", "not interactive" or biometry missing; a prompt nobody answers is withdrawn.
- Windows: Windows Hello (`UserConsentVerifier`), raised for a one-pixel top-level window the
  daemon owns through `IUserConsentVerifierInterop` (`imperium_ipc::hello_check`, in
  `windows/hello.rs`). Unavailable: Hello not set up, no device, disabled by policy, or the system
  refusing to prompt for the daemon. Moot until U7 holds: check 7 refuses before anyone is asked.
- Elsewhere: unavailable, so `dialog-only`.

A debug daemon records `dev` approvals (which release daemons ignore) for the debug app built
beside it, without a presence check. The desktop app calls these methods from its Rust side only, on
its own local-socket connection, after a native dialog built from the daemon's preview
([plugin approval](07-desktop-ui.md#plugin-approval-implemented)); its web view never does. The macOS release app asks for no
entitlements, and CI fails the build if its entitlements file carries `allow-dyld-environment-variables`,
`disable-library-validation` or WebKit inspection (`get-task-allow`). On Windows the app calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)` first thing at start (`imperium_ipc::harden_dll_search`).

**Repository suggestions (protocol 0.55; not a paired phone).** A project folder in
`mcp.trusted_projects` may list, in its `.imperium/config.toml` (or `config.local.toml`),
`[plugins] suggest_marketplaces = [{ source, revision? }]` and `suggest_plugins =
["name@marketplace", ...]`: at most 20 of each, and one bad entry (not plain short text, no control
characters, or an id that is not `name@marketplace`) drops only itself, with a note that holds none
of its text. The environment layer accepts no other `[plugins]` key. From a folder that is not
trusted the offers are refused, with a fixed line in `environments.config` (`refused`) and
nothing offered. `plugins.suggestions {environment}` returns the offers of the environment's
first folder with the file each came from, whether a marketplace of that source (or, for a
plugin, of that name) is already added and whether the plugin is installed. It reads the file on
every call. `plugins.dismiss_suggestion {environment, key}` dismisses one offer (the `key` the
listing gave) and `{environment, source_folder}` mutes the whole project ("no suggestions from
this project"); both are kept in the environment record (`dismissed_suggestions`,
`muted_suggestion_sources`), a muted project is matched by its **canonical folder path**, and so it
offers nothing even after its file changes. Only the environment's own project folder can be
muted. **An offer adds, fetches, installs and enables nothing**; the text is the repository's, so
it goes only to the protocol result and the CLI's output, never into a model prompt, a session
notice or a tool result. `imperium plugin suggestions --env <env>` prints the offers (repository
text with control, text-reordering and zero-width characters shown as `\u{..}`) and, **only when
standard output is a terminal**, the commands that would act on each offer, with the
repository's words quoted for a shell and placed after `--` (`imperium plugin install -- <id>`,
`imperium plugin marketplace add --revision=<rev> -- <source>`), so a word that starts with `-` is
never read as an option; nothing is run.

**Command line (no protocol change).** `imperium plugin` calls the methods above:
`marketplace add|list|refresh|remove`, `browse [query] [--marketplace m]`, `inspect <name@mp>`,
`install <name@mp> [--env e] [--sha256 h] [--yes]`, `update <name> [--sha256 h] [--yes]`,
`enable|disable <name> [--env e]`, `uninstall <name> [--delete-secrets]`, `list [--env e]` and
`secret set|delete <name> <VAR>`. **There is no approving command**: a command line can be driven
by an agent, so nothing it does counts as the user's approval; a plugin with hooks, servers or harnesses
is approved only by the desktop app's native dialog. `install` and `update` call
`plugins.inspect` and print the trust prompt (the marketplace and plugin source with commits, the
plugin's own unverified claims, every hook and server with the install folder expanded, the
launcher warning, the skills, commands and agents, and `sha256`), then ask `Install <id>? [y/N]`
(`Update <id>? [y/N]` for an update). Without a terminal the question cannot be asked and
`--yes` is required; `--yes` answers that question only and never approves the plugin. Both
install exactly the hash that was printed (`--sha256` additionally pins the hash from an earlier
run), and afterwards say that a plugin with code is **withheld until approved in the desktop
app**. When the installed folder already holds the inspected content, `update` asks nothing and
calls `plugins.update`, so the daemon alone decides "up to date". `update` takes the plugin's `name@marketplace` from `plugins.list`, so a plugin that was
not installed from a marketplace has nothing to update from. `secret set` reads the value from a
prompt without echo at a terminal, or from standard input when it is not one (at most 64 KiB,
without the final line break); it is never an argument, so it does not reach the shell history
or the process list, and the CLI never prints it. The safety floor asks about an agent's shell
running `plugin marketplace add`, `plugin install|update|enable` and `config set|unset` of
`extensions.disabled_plugins` or `extensions.plugin_dirs`, and about file-tool writes into
`<config>/plugins`, `<data>/marketplaces`, `plugin-installs.json`, `plugin-migration.json` and
`marketplaces.json` ([05](05-tools-and-isolation.md)); it is a guard against mistakes, not a
control.

### Named agents (implemented)

A named agent is a subagent a file defines, in Claude Code's format, so plugins and projects can
ship them: a Markdown file whose YAML front matter says who it is and whose body is its
instructions.

```markdown
---
name: code-reviewer
description: Reviews a diff for bugs and missing tests. Use after a change is written.
tools: Read, Grep           # or a YAML list; left out: the delegator's tools
model: inherit              # or a model id or <endpoint>:<model>; left out: normal routing
tier: economy              # or specialist, frontier; wins over model for routing
---
You review code. Report only problems you can point to ...
```

- **Harness profiles.** A file may also set `harness`: `native`, or `ratio:` and a package
  (`ratio:user:consul`, `ratio:std:default`) or a `.ratio` file, which makes it a harness
  profile `--harness <name>`, `session.create`'s `harness` and `set_harness` can name (RatioHost
  stage 4). `harness_settings` is a table of short text values (identifier keys, each value at
  most 4 KiB, a file over that is skipped when it loads) merged into
  `[harness.settings."<package>"]` for that agent only, and only for a profile of your own
  `<config>/agents/` or a built-in one; a plugin's or project's is ignored with a notice. A profile
  from a plugin or a project (or a pack) may name only a package of its own source
  (`plugin:<its plugin>/<name>`, `project:<name>`) or one `harness.offered` lists; any other
  `harness` is refused when it is selected. The
  built-in profiles are named after the packages Imperium ships (`emperor`, `consul`, `aedile`,
  `apparitor`, `quaestor`), each `harness: ratio:user:<name>`; a file of yours of the same name
  that sets a `harness` replaces one, and one that does not (a plain subagent) cannot: those names
  are reserved, so it never turns `--harness consul` into a native run. A selected profile's
  `model`, `tools` and body apply to the session's root as they do to a subagent
  ([03](03-agent-engine.md#ratio-harness-selection-implemented)). A file spawned as a subagent
  (`spawn_agent`'s `agent`) runs its `harness` too, as that agent, with the tools it lists and
  never more authority than its parent (RatioHost stage 6,
  [03](03-agent-engine.md#subagents-on-a-ratio-harness-implemented-in-part)): your own file
  names any package and configures it with `harness_settings`; a plugin's, a project's or a
  workflow pack's names only a package `harness.offered` lists, and its `harness_settings` are
  ignored. An `aedile-code` file of yours (`harness: ratio:user:aedile`) picks Aedile's `code`
  craft by its name. For example:

  ```markdown
  ---
  name: careful-consul
  description: Consul with two methods.
  harness: ratio:user:consul
  harness_settings:
    methods: "warrant,defeater"
  ---
  ```

- **Fields.** `name` (required, kebab-case) and `description` (required: when to use it) must be
  set, and the body must not be empty, or the file is skipped with a notice. `tools` is a comma
  list or a YAML list; `model` is a model id or spec, or `inherit`; `tier` is `economy`,
  `specialist` or `frontier` (see below); `skills` is a comma list or a
  YAML list of skill names, each loaded through the skill loader when the agent starts (see
# 06 — Extensibility

Imperium has three extension surfaces, all installable from Git repositories, local folders,
or registries, and all declared through manifests with explicit permissions.

| Surface        | Runs in              | Written in                     | Examples                                   |
| -------------- | -------------------- | ------------------------------ | ------------------------------------------ |
| Agent plugins  | Daemon               | Markdown, JSON, any executable | Skills, hooks, slash commands, agent roles, MCP servers |
| UI mods        | Desktop webview      | TypeScript / React             | Panels, status bars, themes, telemetry views |
| Runtime adapters | Daemon (subprocess) | Any language                  | New inference backends, search providers   |

## Compatibility with existing formats

| Format                         | Support                                                                 |
| ------------------------------ | ----------------------------------------------------------------------- |
| MCP servers                    | Native                                                                  |
| Agent Skills (`SKILL.md` + resources) | Native; skills are listed by description and loaded on demand    |
| Claude Code plugins (`.claude-plugin/plugin.json`, `commands/`, `agents/`, `skills/`, `hooks/hooks.json`, `.mcp.json`) | Loaded through a compatibility layer; vendor-specific tool names are mapped where an equivalent exists and reported otherwise |
| Plugin skills | Reachable as `<plugin>:<skill>` (a bare name works while only one skill has it); `${CLAUDE_PLUGIN_ROOT}` and `${CLAUDE_SKILL_DIR}` expand in the body and in resource files. Front matter other than `name`, `description`, `when_to_use` and the descriptive `license`, `compatibility`, `metadata` and `version` (for example `allowed-tools`, `model`, `context`, `disable-model-invocation`) is reported and ignored |
| Plugin hooks (`hooks.json`) | A `command` with `args` runs that program with exactly those arguments and no shell, `${CLAUDE_PLUGIN_ROOT}` expanded in each; without `args` the command goes through the shell. A hook answering `hookSpecificOutput.permissionDecision: "deny"` blocks like `{"decision": "block"}`. Reported and not supported: hook fields other than `type`, `command`, `args`, `timeout`, `shell` and `statusMessage` (`if`, `async`, `once`, ...), `hookSpecificOutput.additionalContext` (the text is not added to the conversation; the loader reports a hook script that mentions it), `permissionDecision` `ask` and `defer`, and matchers naming `SubagentHandback`, a Claude Code tool Imperium does not have |
| Plugin `userConfig` | Not supported: its options are reported, never asked for, and `${user_config.*}` references are not filled in |
| `AGENTS.md` / `CLAUDE.md` instruction files | Read as project instructions                             |

Plugins written natively for Imperium use `imperium-plugin.toml`, a superset that adds
permissions, UI mod entry points, and router hints.

**Implemented (phase 5, `imperium-extensions`):**

- **Skills:** folders with a `SKILL.md` (front matter `name` and `description`) in
  `<config>/skills/`, the project's `.imperium/skills/` and `.claude/skills/`, and plugins'
  `skills/`; the first of a name wins. A plugin's skill is listed and loaded as
  `<plugin>:<skill>` (for example `doctrine:debugging`), and its bare name also works while no
  other skill has it; a pack's skills folder (origin `pack:<name>`) is read by the same loader (`skills::SkillSource::pack`, which the workflow pack loader that comes later calls; no production path registers a pack folder yet). A name with a colon from a user, project or agent skill is refused (the colon belongs to the namespace), and a plugin skill that a skill of the same full name shadows is reported
  with the pack manifest's `skills_prefix`, or the `name` in its `.claude-plugin/plugin.json`,
  as the prefix. Every agent's instructions index each skill's name and
  description (and front matter `when_to_use`, when present), and agents call `load_skill`
  (`name`, optional `file` for a resource inside the skill folder) to load one; see
  [lazy skills and plugins](#lazy-skills-and-plugins-implemented).
- **Slash commands:** Markdown templates in `<config>/commands/`, the project's
  `.imperium/commands/` and `.claude/commands/`, and plugins' `commands/` (also reachable as
  `/<plugin>:<name>`; subfolders give `/<folder>:<name>`). A message the user typed starting
  with `/<name> args` is replaced by the template with `$ARGUMENTS` and `$1`, `$2`, ... filled
  in; text an agent or the daemon wrote is not
  ([only the user's own message](#invoking-skills-and-their-tool-limits-implemented)).
- **Plugins:** folders with `.claude-plugin/plugin.json` in `<config>/plugins/` or
  `extensions.plugin_dirs` contribute skills, commands, `hooks/hooks.json`, and `.mcp.json`
  servers (named `<plugin>_<server>`), with `${CLAUDE_PLUGIN_ROOT}` expanded. A plugin's
  servers start when an agent activates it (below). Other `${VAR}` and `${VAR:-default}` in
  `.mcp.json` read the daemon's environment, except in a **downloaded** plugin (the loader is
  given the set of downloaded folders, and always adds the agent-installed ones itself; today the daemon puts in it each plugin an agent
  installed, whose folder has `.imperium-source.json`,
  [below](#agents-manage-the-app-config-implemented)): there only `${CLAUDE_PLUGIN_ROOT}`
  expands, so downloaded content cannot put the daemon's secrets into a server's command,
  arguments, headers, or URL, and its hooks may block but never rewrite. A plugin's `agents/`
  folder contributes [named agents](#named-agents-implemented). `imperium-plugin.toml` is
  reported as not yet supported.
- **Plugin manifests:** `plugin.json` may carry `version`, `author`, `homepage`, `repository`,
  `license` and `keywords` (unknown fields are ignored), and name more components: `commands`
  and `agents` as a folder or a list of folders, `hooks` and `mcpServers` as a file, a list of
  files, or an inline object. They **add to** the default folders and files. Each path must stay
  inside the plugin: an absolute path, a colon in any part, `..`, or a path through a symbolic link or junction is
  refused and reported. A folder with only `.claude-plugin/marketplace-entry.json` (the entry a
  marketplace install records) is a plugin whose manifest is that entry; with both files
  `plugin.json` wins for name and metadata and the entry's components add to its own.
  `imperium_extensions::plugins::runs` summarises what a plugin would run (each hook's event,
  matcher and expanded command or URL, with its `args` when it has them, so a plugin that
  changes to or from `args` has a new digest and stays withheld until approved again; each server's command, arguments, URL, header and
  environment names and `${VAR}` references), flags launchers that fetch code at start (`npx`,
  `uvx`, `bunx`, `pipx run`, `docker run` without a digest, `@latest`), and digests the summary
  so an approval can be bound to it. It reads the declared text only, never the daemon's
  environment.
- **Plugin marketplaces (parsing):** `imperium_extensions::marketplace` reads a
  `.claude-plugin/marketplace.json` (`name`, `owner`, `metadata.pluginRoot`, and `plugins[]`
  with the manifest-like fields, `category`, `tags`, `strict` and component fields; unknown
  fields are ignored). An entry's source is a path inside the repository (a bare name is under
  `pluginRoot`, `./x` is from the root; `..`, absolute paths and drive letters are refused), a
  `github` source (`repo`, `ref`, `sha`, cloned from `https://github.com/<repo>.git`) or a `url`
  source (`https://` only, no credentials) or a `git-subdir` source (`url`, `path`, `ref`, `sha`: one
  folder of another repository); any other type is listed as unsupported. Names must
  fit a folder name (not ending with a dot, which Windows drops); a bad or duplicate entry is left out and reported without hiding the
  rest. An entry can be written as canonical JSON (sorted keys, no whitespace) for
  `marketplace-entry.json`. Adding, refreshing and installing from marketplaces follow in the
  [plugin marketplace plan](plans/plugin-marketplace.md).
- **Hooks:** see below. Problems (a skill without a description, an unsupported hook event)
  are shown as session notices.
- **The load-time gate (implemented).** At each session start the daemon checks every plugin
  folder under `<config>/plugins` and withholds the **whole plugin** (skills, commands and agents
  too) from the new session, whatever `extensions.disabled_plugins` says, when: the folder has
  hooks, MCP servers or Ratio harnesses (a non-empty `harnesses/` folder, or one that is a link) and no record (`not installed by Imperium: approve to load`); the folder
  name, recorded name and manifest name are not all equal (the folder name is compared only for
  plugins Imperium downloaded; a preexisting or user plugin, such as a clone, may sit in a folder
  of another name); the folder is, or holds, a symbolic
  link, junction or other reparse point; its content hash differs from the recorded one; or it
  has hooks, servers or harnesses and no approval the build honours whose hash and run summary digest
  (`plugins::runs`) equal what is there now. An unrecorded folder with no hooks, servers or harnesses
  loads, except one an agent installed (`origin = agent`): that is withheld, with or without code,
  unless it has an approval the build honours whose hash equals what is there now (`an agent
  installed it and you have not approved it`). The gate returns the folders it allows, and a session loads a folder under
  `<config>/plugins` only if it is among them, so a folder renamed into place after the gate ran
  is not loaded. A withheld plugin is reported in the session's notices with the reason. The records are
  `<data>/plugin-installs.json` (by canonical folder path: name, origin, source, content hash,
  run-summary digest, optional approval); a store the daemon cannot read counts as empty, so every
  folder with code is withheld, and is never overwritten. The content hash is SHA-256 over each
  file's relative path, length and bytes (without a top-level `.git` and `.imperium-source.json`,
  the one file Imperium writes into a plugin folder; any other file, a shipped
  `.imperium-*.json` included, is content),
  cached in memory by the sorted list of every file's path, size and modification time, so a
  session start walks the folder (stat only) and rehashes one whose list changed. Plugins in
  `extensions.plugin_dirs` are not gated. The first daemon start with this release **migrates**:
  every folder already in `<config>/plugins` is recorded (`preexisting`, or `agent` when its
  provenance file names a session) and a folder whose plugin is not in
  `extensions.disabled_plugins` gets a `carried-over` approval, so nothing that runs today stops;
  a folder that is or holds a link is not carried over: it is recorded nowhere, stays withheld, and
  the daemon logs it at start with the reason and what to do (remove the link, then approve it
  in the desktop app). `<data>/plugin-migration.json` then marks it done, and with the marker present and the store
  missing or unreadable nothing is migrated again. A plugin with code that is installed or
  copied in afterwards stays withheld until it is approved in the desktop app's native dialog
  (`counted` or `dialog-only`, below). Editing any file of a recorded
  plugin, its skills included, withholds it until it is recorded again.

### Plugin marketplaces

Plugin marketplaces ([plan](plans/plugin-marketplace.md)) are configured as
`[plugins.marketplaces.<name>]` in the user's `config.toml` (`source`, `revision`, `enabled`; see
[10](10-configuration.md)). Anthropic's official marketplace, `claude-plugins-official`, is built
in: its source is pinned to `anthropics/claude-plugins-official` (the address Claude Code's own
documentation gives, <https://code.claude.com/docs/en/discover-plugins>, a GitHub repository
with `.claude-plugin/marketplace.json`). It can be turned off with `enabled = false` but its name
never takes another source, in the user config or an environment variable; the same source under
another name is an ordinary marketplace. A marketplace name is 1-64 letters, digits, `.`, `_` or `-`, not starting or ending with a dot; names are unique ignoring letter case, and the official name is reserved in any case, so a name read from a config file or an environment variable can neither escape a folder nor share the official one's. An environment's `.imperium/config.toml` cannot set
`[plugins]`: a repository does not choose what its user browses.

**Methods (protocol 0.49; CLI and desktop callers, not a paired phone).** Adding, refreshing and
browsing fetch and parse; none of them runs a hook, a server, a build step, an install script or
a git hook, and a plugin's own files are not fetched at all.

- `plugins.marketplace_add {source, revision?}` takes a git URL, a folder on the daemon's machine
  (absolute, or `~`; read in place, no copy), or `owner/repo` (two name segments, no scheme:
  GitHub over HTTPS; a folder of that name that exists relative to the daemon's working folder
  wins). The result's `kind` (`github`, `git` or `folder`) says which was chosen. The clone is
  made in a staging folder under the data folder (`<data>/.staging`, removed afterwards),
  `.claude-plugin/marketplace.json` is parsed, and the marketplace
  named by that file is written to `[plugins.marketplaces.<name>]` (comments kept) and, for git,
  moved to `<data>/marketplaces/<key>/`, where the key is the name in lower case (so names that
  differ only by case never share a folder). A name already added, in any letter case, is refused, and the official name
  (in any letter case, or with a trailing dot) is refused with any other source (turned off, adding the official source again turns it back
  on). A clone can take minutes: the call is answered when it ends.
- `plugins.marketplace_list` reads no network: the official marketplace is listed before it was
  ever cloned (no commit, no count). `built_in` is true for the official name and its pinned
  source only; the pinned source under another name is an ordinary marketplace. A folder is
  read where it lies, so its count and problems are current.
- Source types: `path` (a folder of the marketplace), `github` and `url` (a whole repository) and
  `git-subdir` (one folder of another repository) install; anything else is listed as unsupported
  and cannot be installed: `command`, `npm`, and a `url` with a `path`. A `git-subdir` source is
  `{"source": "git-subdir", "url", "path", "ref"?, "sha"?}` as in Claude Code: `url` is an `https://`
  Git URL without credentials or `owner/name` for GitHub, and `path` is a folder inside the
  repository. A `path` that is missing or empty, absolute, holds `..`, a drive or stream colon, a
  `.git` part (or its Windows short name) or a part Windows would alias makes the entry invalid, and
  it is checked again against the clone: it must be an existing folder, no part of the way to it a
  link, and resolve inside the clone, or the install is refused. Only that folder is copied (it is
  the plugin's root, as `${CLAUDE_PLUGIN_ROOT}` is for Claude Code); the clone is shallow unless pinned by `sha`
  (a commit is fetched whole) and is removed with the rest of the staging folder. It follows the rules of a whole-repository source:
  `ref` and `sha` pin it, a commit other than `sha` is refused, an install names the content hash
  the inspection showed, a plugin with a hook or server stays withheld until the desktop app
  approves it, and an agent installs one only by name and only into the withheld state. In the
  official marketplace on 2026-11-24, 98 of 317 entries are `git-subdir`, 4 are `url` with `path`
  and 1 is `command` ([plan](plans/plugin-marketplace.md#remaining-gaps)).
- `plugins.marketplace_refresh {name?}` fetches again (every enabled marketplace without a
  name) and reports the commit before and after and the plugins **added, removed and changed**
  (an entry changed when its canonical JSON did). One that cannot be fetched keeps its last
  copy and carries an `error`; the clone is replaced only by one that reads as a marketplace.
- `plugins.marketplace_remove {name}` deletes the config entry, the clone and the record. The
  official marketplace is turned off (`enabled = false`), not freed.
- `plugins.browse {marketplace?, query?}` lists plugins from the cached clone (making it first
  when there is none: the first browse of the official marketplace), narrowed by words matched
  against name, description, keywords, tags and category. A plugin whose source is a folder in
  the marketplace's repository carries its `components` (skills, commands, agents, hook count,
  server names, read from file names and two JSON files, through no link); one from GitHub, a
  URL or an unsupported source carries `null`.

The daemon keeps what it read in `<data>/marketplaces.json` (commit, time, a hash per entry,
problems), a cache that a refresh rebuilds. One network operation runs at a time.

**Inspecting (protocol 0.50; not a paired phone).** `plugins.inspect {id, revision?}` (`id` is
`name@marketplace`, the marketplace matched ignoring letter case) copies the plugin into a staging
folder under `<data>/.staging` (out of the marketplace's own clone, or cloned from its own
repository at the entry's `sha`, else its `ref`, else the default branch's head; `revision`
overrides that for a plugin in its own repository and is refused for one inside the
marketplace's), writes `.claude-plugin/marketplace-entry.json` (the entry as canonical JSON),
parses and hashes it, and returns the trust prompt's contents: provenance (the marketplace's
source and commit, the plugin's source and exact commit, and the plugin's own unverified author,
homepage and licence), every hook and MCP server with `${CLAUDE_PLUGIN_ROOT}` expanded to where it
would be installed, the launcher flag, the skills, commands and agents by name (commands with `!`
lines or `allowed-tools` flagged), `sha256`, the digest of what it runs, and a comparison with
what is installed under that name. It refuses a manifest name unlike the entry's and any link or
junction in the source (a link in a git repository is written as a plain file by the clone,
`core.symlinks=false`, so it never reaches the disk as a link). The content hash is the
load-time gate's (the files' paths, lengths and bytes without a top-level `.git`, unless a hook or
server mentions `.git`, and without `.imperium-source.json`). Nothing runs: no hook, server, build
step, install script or git hook.

**Inspecting a folder that did not come from a marketplace (protocol 0.62; not a paired phone).**
`plugins.inspect_folder {name}` is `plugins.inspect` for an installed plugin folder that has no
`name@marketplace`: a pre-existing or unrecorded one, which `plugins.inspect` cannot preview. `name`
is exactly the name of one folder of `<config>/plugins` (as `plugins.list` shows it at the end of
`folder`). A path, a separator, `..`, a drive or stream marker, a reserved Windows device name
(`con`, `nul.txt`), a name with `@`, or with white space or a dot at either end, a plugin name or
`name@marketplace` that is not a folder's own name, and a name that differs from the folder's only
by letter case are refused; so is a folder that is a link or junction, or that resolves outside `<config>/plugins`
(it is never followed). The folder is read where it stands: the answer is the `PluginPreview` of
what it would run (`id` is the folder's name, `marketplace` and `marketplace_source` are empty,
`source_kind` is `folder` and `source` the folder's path), with the `sha256` and `runs_digest` that
the load-time gate computes for it (the same `plugin_records::content`, not a second
implementation) and, in `notes`, that Imperium has no record of it or that it changed since the
record. Nothing runs. The desktop's *Approve* takes the preview's hash and digest to
`plugins.approval_challenge` and `plugins.approve` as for any plugin, so the approval counts for the
folder's files as they are at the dialog; any change afterwards to any file makes the gate
withhold the plugin again until it is approved again, except `.imperium-source.json` and the
folder's own top-level `.git` folder, which the content hash leaves out unless a hook or server
mentions `.git` anywhere: in a hook's command or URL, or a server's command, arguments, URL, launch
environment values or working folder (`.git/h.sh`, `GIT_DIR=.git`, `--git-dir=.git`, `cd .git;sh h`,
`NODE_OPTIONS=--require ./.git/x.js`). Then the whole `.git` is hashed, with no exclusion, because
a path can be built from a mention in too many ways (`cd .git/hooks && sh ../refs/x`,
`.git/hooks/"../refs/x"`) to tell which files run, and git's own files can hold what runs (a ref
name a remote chose, an object with chosen bytes). The accepted trade-off: a plugin folder the user
placed, whose hooks mention `.git`, needs approving again after git activity in it (a fetch or a
commit); it is withheld until then, never run. The approval covers files that run directly, not
data a hashed program reads: `git show HEAD:payload | sh` runs whatever the repository's history
holds, and a hashed script inside `.git` that reads unhashed data (a ref, an object, a file
outside the plugin folder) is covered only as far as the script itself. On Windows the hash does
not cover alternate data streams (`file:stream`) of any plugin file, `.git` or not (this predates
the `.git` rule). The challenge and the approval name the folder the same way: a name that is
exactly an entry of `<config>/plugins` is that folder (byte for byte, never trimmed or case-folded,
never a link), and another name is looked up as a plugin name or id; the hash and digest must still match. The content
hash refuses a folder that holds a link anywhere (a link is never followed), and opens each file
with the operating system's no-follow flag (`O_NOFOLLOW` on Unix), which guards the last part of the
path against a swap for a link after the walk; a plugin folder that is itself a link or junction
is refused rather than approved.

**Installing (protocol 0.51; not a paired phone).** `plugins.install {id, sha256, revision?}`
(the `revision` the inspection was given, if any) **fetches again** and refuses content whose hash
is not `sha256`, a folder of that name (or one that differs only by letter case), a manifest name
unlike the entry's, and any link or junction in the source. It creates
`<config>/plugins/<name>` exclusively first (the install fails if anything is there, so an existing
folder is never merged into or overwritten; on Windows the move's copy fallback still always runs,
but only into the empty folder just claimed), moves the content into it, writes `.imperium-source.json` and the record (`origin = marketplace`,
no approval) and journals a `config.changes` entry (`config.undo` removes the folder). It never
approves: a plugin with hooks, servers or Ratio harnesses is installed **withheld**, and the result's `withheld`
and `reason` (the gate's) say so and point at the desktop app, the only place an approval
counts; a plugin with neither loads. A stray `approve` or `environment` is ignored and noted.

**Listing and uninstalling (protocol 0.52; not a paired phone).** `plugins.list` returns every
plugin folder under `<config>/plugins`, recorded or not: name, folder, `id`, `origin`
(`marketplace`, `agent`, `user`, `preexisting`; none without a record), the recorded source and
commit, the approval kind (`counted`, `dialog-only`, `carried-over` or `dev`; a `dev` approval is
shown as `dev` whether or not this build honours it), whether it is enabled, whether the gate
withholds it and why (an unrecorded folder with code says "not installed by Imperium: approve to
load"), and its hook and server counts; folders that hold no plugin are listed as problems.
`mcp.list` carries the same `id`, `origin` and `withheld` (with `withheld_reason`) on each plugin.
`plugins.uninstall {name}` takes a folder name, a recorded name or `name@marketplace` (letter case
does not matter), moves the folder to `<data>/config-trash/` and removes its record, and journals
a `config.changes` entry holding the folder's content hash and the record. Its secrets are not
touched (stage 5). An agent's `install_extension` of a plugin, from a git URL, a folder or `name@marketplace`, is recorded too (`origin = agent`,
no approval, so one with hooks, servers or harnesses stays withheld whatever the user turns on); the daemon
runs the first-start migration first if it has not, and refuses the install if the record file
cannot be written.

`config.undo` of a plugin install removes the folder **and its record**, but only if the folder
still hashes as installed (`plugin_records::look`): one edited or replaced since is left alone,
with a message. `config.undo` of an uninstall restores the folder **and its record**, but only if
the name is free and the kept copy still hashes as it did when it was removed. Plugin and
marketplace names compare ignoring letter case; a plugin name may not start or end with a dot.

**Turning on and off, updating (protocol 0.53; not a paired phone).** A plugin is on for a
session when, in order: no trusted repository's `.imperium/config.toml` disables it (that wins
over everything, and an environment cannot turn it back on); the session's environment does not
list it in `plugins.disabled`; and it is not in the user's `extensions.disabled_plugins`, unless the
environment lists it in `plugins.enabled`. The load-time gate comes first and applies whatever
this says. `plugins.set_enabled {name, enabled, environment?}` edits `extensions.disabled_plugins`
(the only user-level switch) or the environment's lists in `environments.json`; turning a
withheld plugin on is refused with the gate's reason, and turning a plugin off and on again never
changes its approval. `plugins.list {environment?}` reports each plugin's switch and `decided_by`
(`default`, `user`, `environment` or `repository`).

`plugins.update {name, sha256}` takes the source from the plugin's record (its `name@marketplace`
and source), never from the folder, refuses another marketplace (`name@other`), a different
manifest name or a different source, and fetches again with the install's checks (link refusal,
the entry's `sha`, case-insensitive names, hash must equal the inspected `sha256`). An equal
hash answers `up_to_date` and changes nothing. Otherwise the swap is: take the old record out of
the store; move the old folder to `<data>/config-trash/`; create the folder exclusively and fill
it; write the new record with **no approval**. At no instant does an old record or approval meet
new content, and between the last two steps the new content has no record, so the gate withholds
its code. A failure puts the old folder and record back. Any plugin with hooks, servers or harnesses is
withheld after an update until approved afresh, even when only a skill changed.

**Secrets (protocol 0.54; not a paired phone).** For a plugin installed from a marketplace or by an
agent, or one the user approved without Imperium having installed it (origin `user`, often a
copied-in download), a `${VAR}` in a stdio server's `env` or an HTTP server's `headers` that has
no `:-default` (other than `CLAUDE_PLUGIN_ROOT`) is a **required secret**; such a plugin's `${VAR}`
resolves only from its saved secret or its default, never from the daemon's environment. Only a
`preexisting` plugin (the user's own, carried over by the migration) still reads the daemon's
environment, so nothing that runs today stops. A variable name is `[A-Za-z_][A-Za-z0-9_]*`: any
other `${...}` (so `${b.x}` of plugin `a` cannot reach plugin `a.b`'s secret `x`) is nobody's
secret. A secret is expanded only into `env` and `headers`: a server that names a variable in its
command, arguments or URL is not started, with a notice (a default there is used as written).
 `plugins.set_secret {name, variable, value}` saves it in the secret store as
`plugin.<plugin>.<variable>` in lower case; `plugins.delete_secret {name, variable}` removes it;
`plugins.uninstall {name, delete_secrets}` can remove all of a plugin's. The variable must be one
a server names; a name that is not a valid secret name (more than 64 characters in all) is
refused; names compare ignoring letter case, so of `FOO` and `foo` only the first in sorted
order can be set and the other is refused. The value is never returned, logged, journalled or
written to the config or the plugin folder, and setting it is not an approval. When a session
starts, the value fills that variable in the server's command, arguments, environment, headers or
URL; a server with a required variable that has no secret is **not started** and the session gets
a notice naming the variable, while the plugin's skills, commands and hooks stay. What the plugin
would run (`runs`) and so its approval do not depend on any secret. `plugins.list` shows each
plugin's `required_secrets` and `missing_secrets`. A plugin written by hand keeps reading the
daemon's environment for `${VAR}`.

**Child environment (no protocol change).** The hooks and stdio servers of every plugin under
`<config>/plugins` start with a cleared environment, not the daemon's: only `PATH`, `HOME` or
`USERPROFILE`, `SYSTEMROOT`, `TEMP`, `TMP`, `LANG`, `LC_*`, `TERM` and on Windows `APPDATA`,
`LOCALAPPDATA`, `PATHEXT` and `COMSPEC`; the daemon's spawn mark (`IMPERIUM_SPAWNED_BY_DAEMON`, and
`IMPERIUM_MCP_CHILD` for a server); `CLAUDE_PLUGIN_ROOT`, `CLAUDE_PROJECT_DIR` and
`IMPERIUM_PROJECT_DIR`; and what a server's own definition sets (`env`, and a saved secret in
it). The daemon's other `IMPERIUM_*` variables and its token never reach such a child, nor does
anything else in the daemon's environment. A plugin that needs another variable sets it in its
server definition. User-configured `[[hooks]]` and servers, and plugins from `extensions.plugin_dirs`,
keep today's environment.

**Approval write path.** `plugin_records::record_approval` records an approval of a kind for a
folder, its hash and run-summary digest (all must equal what is there now); an unrecorded
folder gets an `origin = user` record. It writes only if the `ApprovalVerifier` allows the kind:
the release verifier writes `counted` and `dialog-only` (what the presence check decides) and a
debug one only `dev`; `carried-over` comes from the migration alone.

**Approving a plugin (protocol 0.56; the desktop app only).** `plugins.approval_challenge {name,
sha256, runs_digest}` gives a single-use challenge, valid two minutes, bound to the connection
that asked and to the folder, hash and run-summary digest; it is refused unless the folder has
that hash and digest now. `plugins.approve {name, sha256, runs_digest, challenge}` uses the
challenge up, recomputes the folder's hash and run summary, requires them to equal the
challenged ones, and answers `{approved, kind, reason}`; a refusal records nothing. Both are
answered only to the desktop app installed beside `imperium-core`, which the daemon identifies
itself (`crates/imperium-core/src/app_identity/`), never from what the caller sends:

- the connection came in on the local socket; loopback TCP (a mod frame, a remote host) and a
  paired phone are refused before any process is looked at;
- the daemon is not a server: in [server mode](02-architecture.md#server-mode-implemented) both
  calls answer `-32010` (`plugin_approval`) before this list is checked, and the identity check
  itself (`InstalledApp`, made from the daemon's state) refuses every approval on a server, so no
  caller can leave it out; approvals carried over in the data folder still count;
- on Linux, the peer is held from accept by a pidfd (`SO_PEERPIDFD`; only on a kernel that lacks
  that option, `pidfd_open` on the `SO_PEERCRED` id, refusing a process that started after the
  accept, while any other `SO_PEERPIDFD` error refuses the peer), and every read goes through
  `/proc/<pid>` confirmed alive through that pidfd, so after the accept a reused process id never
  stands in for it; on a kernel without the option (before 6.5), a pid reused between the peer's
  connect and the accept is not detected;
- on Windows, the client of the pipe is opened at accept (`GetNamedPipeClientProcessId`, then
  `OpenProcess`) and its handle is held for the connection; at the challenge and again at approve
  the process must not have exited and must have been created no later than the accept, so
  after the accept a reused process id never stands in for it; a pid reused between the client
  opening the pipe and the accept is not detected;
- on macOS, the peer is the audit token the socket reports at accept (`LOCAL_PEERTOKEN`), which
  names one process including its pid version: its code object is looked up by the token
  (`SecCodeCopyGuestWithAttributes`, which fails once that process has gone), the executable and
  environment are read by pid and the token looked up again afterwards, so what was read was that
  process's own; `sandbox_check_by_audit_token` must say it is not sandboxed and its signature
  must not carry the App Sandbox entitlement;
- its executable is the `imperium-desktop` beside the running `imperium-core` (on Windows read
  through the held handle; on macOS the code object's path, the executable or its bundle, and
  the executable read by pid), and on Linux its mount and pid namespaces are the daemon's (an
  OS-tier sandbox has its own);
- on Linux and macOS, its environment sets no `WEBVIEW2_*`, `DYLD_*`, `LD_PRELOAD`, `LD_LIBRARY_PATH` or
  `LD_AUDIT`; outside Windows the names are matched exactly, as the loaders read them. `dyld` strips `DYLD_*` variables from a restricted (hardened or setuid) process at
  start, so for such a process macOS shows none and the hardened runtime's library validation is
  what holds instead. On Windows the daemon does not read the peer's environment (that would mean
  reading another process's memory): it checks the path, the creation time and the rule below,
  and the desktop app itself checks its own environment at start for the same list (one function,
  `imperium_ipc::refused_variable`, used by both) and, if any is set, `plugin_approve` answers with the
  variable's name and sends nothing;
- on Windows (U7), an approval other than a debug build's `dev` one counts only in a release
  build compiled with the signing job's constant (`IMPERIUM_SIGNED_BUILD`, read with
  `option_env!` at compile time, never at run time) that runs from under the per-machine Program
  Files folder from `SHGetKnownFolderPath(FOLDERID_ProgramFiles)` (never the `ProgramFiles`
  variable). No build sets the constant until Windows releases are Authenticode-signed and
  installed per-machine, so no new approval counts on Windows.

These guard against mistakes and confined callers, not against unconfined code running as the
user. The identity belongs to the process that connected, not to each message sent on the
connection.

**The OS presence check (stage 8c).** After the challenge is answered, and before anything is
recorded, a release daemon raises the operating system's presence check itself
(`crates/imperium-core/src/app_identity/presence/`); `plugins.approve` has no field through which a
caller could report one, and a field a client adds is dropped when the request is read. The
answer decides the record: **passed** records `counted`; **unavailable**, where the OS offers no
check without setup, records `dialog-only` (the dialog alone, logged with the reason); a
**refusal**, cancel, failure or no answer within four minutes records nothing (`approved: false`,
"the presence check did not pass"). The identity checks run again after the answer, since it can
take minutes, and the folder must still hold the challenged content. The call is answered when the
check ends, off the connection's task. Per OS:

- Linux: polkit's `CheckAuthorization` over the system bus with `AllowUserInteraction`, for the
  action `org.imperium.plugins.approve` (`auth_self` for any, inactive and active sessions, never
  `_keep`, so every approval asks), with the daemon's own process (pid, start time, uid) as the
  subject. No details are sent: polkit 0.121 and later refuses details from a caller that is not
  root or the action's owner, so polkit's prompt cannot name the plugin (the app's dialog just
  before does). The `.deb` and `.rpm` install the action
  file under `/usr/share/polkit-1/actions` (`apps/desktop/src-tauri/linux/`). Unavailable: no
  system bus or polkit, the action not registered (an AppImage or a source build), or no
  authentication agent for the daemon's process (polkit answers "challenge"), as on a headless
  machine. Through `zbus`, already in the lock.
- macOS: LocalAuthentication's `deviceOwnerAuthentication` (Touch ID, else the login password),
  with the plugin id in the reason (`imperium_ipc::device_owner_check`, in `imperium-ipc`'s
  `unsafe`-allowed `macos_presence.rs`). Unavailable: `canEvaluatePolicy` fails, or the answer is
  "no passcode", "not interactive" or biometry missing; a prompt nobody answers is withdrawn.
- Windows: Windows Hello (`UserConsentVerifier`), raised for a one-pixel top-level window the
  daemon owns through `IUserConsentVerifierInterop` (`imperium_ipc::hello_check`, in
  `windows/hello.rs`). Unavailable: Hello not set up, no device, disabled by policy, or the system
  refusing to prompt for the daemon. Moot until U7 holds: check 7 refuses before anyone is asked.
- Elsewhere: unavailable, so `dialog-only`.

A debug daemon records `dev` approvals (which release daemons ignore) for the debug app built
beside it, without a presence check. The desktop app calls these methods from its Rust side only, on
its own local-socket connection, after a native dialog built from the daemon's preview
([plugin approval](07-desktop-ui.md#plugin-approval-implemented)); its web view never does. The macOS release app asks for no
entitlements, and CI fails the build if its entitlements file carries `allow-dyld-environment-variables`,
`disable-library-validation` or WebKit inspection (`get-task-allow`). On Windows the app calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)` first thing at start (`imperium_ipc::harden_dll_search`).

**Repository suggestions (protocol 0.55; not a paired phone).** A project folder in
`mcp.trusted_projects` may list, in its `.imperium/config.toml` (or `config.local.toml`),
`[plugins] suggest_marketplaces = [{ source, revision? }]` and `suggest_plugins =
["name@marketplace", ...]`: at most 20 of each, and one bad entry (not plain short text, no control
characters, or an id that is not `name@marketplace`) drops only itself, with a note that holds none
of its text. The environment layer accepts no other `[plugins]` key. From a folder that is not
trusted the offers are refused, with a fixed line in `environments.config` (`refused`) and
nothing offered. `plugins.suggestions {environment}` returns the offers of the environment's
first folder with the file each came from, whether a marketplace of that source (or, for a
plugin, of that name) is already added and whether the plugin is installed. It reads the file on
every call. `plugins.dismiss_suggestion {environment, key}` dismisses one offer (the `key` the
listing gave) and `{environment, source_folder}` mutes the whole project ("no suggestions from
this project"); both are kept in the environment record (`dismissed_suggestions`,
`muted_suggestion_sources`), a muted project is matched by its **canonical folder path**, and so it
offers nothing even after its file changes. Only the environment's own project folder can be
muted. **An offer adds, fetches, installs and enables nothing**; the text is the repository's, so
it goes only to the protocol result and the CLI's output, never into a model prompt, a session
notice or a tool result. `imperium plugin suggestions --env <env>` prints the offers (repository
text with control, text-reordering and zero-width characters shown as `\u{..}`) and, **only when
standard output is a terminal**, the commands that would act on each offer, with the
repository's words quoted for a shell and placed after `--` (`imperium plugin install -- <id>`,
`imperium plugin marketplace add --revision=<rev> -- <source>`), so a word that starts with `-` is
never read as an option; nothing is run.

**Command line (no protocol change).** `imperium plugin` calls the methods above:
`marketplace add|list|refresh|remove`, `browse [query] [--marketplace m]`, `inspect <name@mp>`,
`install <name@mp> [--env e] [--sha256 h] [--yes]`, `update <name> [--sha256 h] [--yes]`,
`enable|disable <name> [--env e]`, `uninstall <name> [--delete-secrets]`, `list [--env e]` and
`secret set|delete <name> <VAR>`. **There is no approving command**: a command line can be driven
by an agent, so nothing it does counts as the user's approval; a plugin with hooks, servers or harnesses
is approved only by the desktop app's native dialog. `install` and `update` call
`plugins.inspect` and print the trust prompt (the marketplace and plugin source with commits, the
plugin's own unverified claims, every hook and server with the install folder expanded, the
launcher warning, the skills, commands and agents, and `sha256`), then ask `Install <id>? [y/N]`
(`Update <id>? [y/N]` for an update). Without a terminal the question cannot be asked and
`--yes` is required; `--yes` answers that question only and never approves the plugin. Both
install exactly the hash that was printed (`--sha256` additionally pins the hash from an earlier
run), and afterwards say that a plugin with code is **withheld until approved in the desktop
app**. When the installed folder already holds the inspected content, `update` asks nothing and
calls `plugins.update`, so the daemon alone decides "up to date". `update` takes the plugin's `name@marketplace` from `plugins.list`, so a plugin that was
not installed from a marketplace has nothing to update from. `secret set` reads the value from a
prompt without echo at a terminal, or from standard input when it is not one (at most 64 KiB,
without the final line break); it is never an argument, so it does not reach the shell history
or the process list, and the CLI never prints it. The safety floor asks about an agent's shell
running `plugin marketplace add`, `plugin install|update|enable` and `config set|unset` of
`extensions.disabled_plugins` or `extensions.plugin_dirs`, and about file-tool writes into
`<config>/plugins`, `<data>/marketplaces`, `plugin-installs.json`, `plugin-migration.json` and
`marketplaces.json` ([05](05-tools-and-isolation.md)); it is a guard against mistakes, not a
control.

### Named agents (implemented)

A named agent is a subagent a file defines, in Claude Code's format, so plugins and projects can
ship them: a Markdown file whose YAML front matter says who it is and whose body is its
instructions.

```markdown
---
name: code-reviewer
description: Reviews a diff for bugs and missing tests. Use after a change is written.
tools: Read, Grep           # or a YAML list; left out: the delegator's tools
model: inherit              # or a model id or <endpoint>:<model>; left out: normal routing
tier: economy              # or specialist, frontier; wins over model for routing
---
You review code. Report only problems you can point to ...
```

- **Harness profiles.** A file may also set `harness`: `native`, or `ratio:` and a package
  (`ratio:user:consul`, `ratio:std:default`) or a `.ratio` file, which makes it a harness
  profile `--harness <name>`, `session.create`'s `harness` and `set_harness` can name (RatioHost
  stage 4). `harness_settings` is a table of short text values (identifier keys, each value at
  most 4 KiB, a file over that is skipped when it loads) merged into
  `[harness.settings."<package>"]` for that agent only, and only for a profile of your own
  `<config>/agents/` or a built-in one; a plugin's or project's is ignored with a notice. A profile
  from a plugin or a project (or a pack) may name only a package of its own source
  (`plugin:<its plugin>/<name>`, `project:<name>`) or one `harness.offered` lists; any other
  `harness` is refused when it is selected. The
  built-in profiles are named after the packages Imperium ships (`emperor`, `consul`, `aedile`,
  `apparitor`, `quaestor`), each `harness: ratio:user:<name>`; a file of yours of the same name
  that sets a `harness` replaces one, and one that does not (a plain subagent) cannot: those names
  are reserved, so it never turns `--harness consul` into a native run. A selected profile's
  `model`, `tools` and body apply to the session's root as they do to a subagent
  ([03](03-agent-engine.md#ratio-harness-selection-implemented)). A file spawned as a subagent
  (`spawn_agent`'s `agent`) runs its `harness` too, as that agent, with the tools it lists and
  never more authority than its parent (RatioHost stage 6,
  [03](03-agent-engine.md#subagents-on-a-ratio-harness-implemented-in-part)): your own file
  names any package and configures it with `harness_settings`; a plugin's, a project's or a
  workflow pack's names only a package `harness.offered` lists, and its `harness_settings` are
  ignored. An `aedile-code` file of yours (`harness: ratio:user:aedile`) picks Aedile's `code`
  craft by its name. For example:

  ```markdown
  ---
  name: careful-consul
  description: Consul with two methods.
  harness: ratio:user:consul
  harness_settings:
    methods: "warrant,defeater"
  ---
  ```

- **Fields.** `name` (required, kebab-case) and `description` (required: when to use it) must be
  set, and the body must not be empty, or the file is skipped with a notice. `tools` is a comma
  list or a YAML list; `model` is a model id or spec, or `inherit`; `tier` is `economy`,
  `specialist` or `frontier` (see below); `skills` is a comma list or a
  YAML list of skill names, each loaded through the skill loader when the agent starts (see
  below). `machine` names a paired pool worker, or `here`, for the local model calls; only your own
  agent files are obeyed ([placement](15-mobile-and-remote.md#placing-subagents-on-workers)). Any
  other key (`color`, `hooks`, ...) is ignored with one notice per file. The front matter is read as the YAML subset
  these files use (plain, quoted and block scalars, block and inline lists); malformed YAML skips
  the file with a notice.
- **Sources, lowest precedence first, by name:** plugins' `agents/`, the user's
  `<config>/agents/`, the project's `.claude/agents/`, the project's `.imperium/agents/` (a
  later source replaces an earlier agent of the same name; two files of one folder with one name
  keep the first by path). Files are found up to three folders deep, `.md` only, at most 64 KiB.
- **Workflow packs' agents are namespaced.** A pack's `agents/` folder (origin `pack:<name>`,
  lowest precedence of all) is an agent source whose agents are named like its skills: with the
  manifest's `skills_prefix` they are `<prefix>:<name>` (Imperium Doctrine's 14 agents:
  `doctrine:critic`, `doctrine:implementer`, ...). `spawn_agent` accepts the full name, and the
  bare name while exactly one agent has it: a user's or project's `critic` wins `critic` and
  leaves `doctrine:critic` reachable by its full name; a bare name shared by several namespaced
  agents finds none. The root's index lists full names. A pack without a prefix has bare names.
- **`skills` are preloaded.** Each skill an agent file lists is loaded when the session loads
  the agent (a pack's skills through the pack's skill loader, served as the `leaf` role is
  served, so what is for the root agent only is refused) and its text follows the file's body
  under `## Preloaded skill: <name>`, so it is in the agent's first request. A skill that cannot
  be loaded is left out with a notice.
- **Project files are repository content.** A project's agent files are read only when the
  project is in `mcp.trusted_projects`, the same trust that starts a project's `.mcp.json`
  servers ([10](10-configuration.md)); otherwise one notice per folder says how many files
  were not loaded. A symbolic link as or above a project's agents folder, or as an agent file, is skipped, as is anything but a regular file.
- **Delegating.** The root's prompt lists each agent's name and the first line of its
  description (at most 40 agents, and no body), with how to use them: `spawn_agent` takes
  `agent` (the name). The subagent runs with the file's body after its own base instructions.
  Everything else about `spawn_agent` is unchanged (`access`, `effort`, `knowledge`, tiers and
  tags); `single_call` cannot be combined with `agent`. An unknown name fails the call and lists
  the defined names.
- **`tools` narrows, never widens.** The subagent is offered the tools that are in both the
  file's list and the delegator's own tools at that moment; a name that matches none of them is
  left out with a notice, and a file whose names all miss gets no tools. Claude Code's names map
  to Imperium's (`Bash` is `run_command`, `command_output` and `command_stop`; `Read`, `Write`,
  `Edit` and `MultiEdit`, `LS`, `Glob`, `Grep`, `WebFetch` and `WebSearch` to their equivalents).
  A call to a tool outside the list is refused where calls run, as well as left out of the list.
  Left out, `tools` gives what any subagent of the session has. A resumed named agent
  (`resume_agent`, after a restart too) and a task retried on a stronger route keep the same
  instructions and tool list.
- **A file never grants a permission.** Permission rules (deny over ask over allow), the safety
  floor, plan mode, the agent's permission profile and MCP and plugin allowlists are applied to
  every call of a named agent exactly as to any subagent's: the file's tool list is only a
  further filter in front of them.
- **`tier`.** The capability tier the agent wants: `economy`, `specialist` or `frontier` (any
  case; they are the routing tiers basic, standard and frontier). The task is routed to the best
  available model of at least that tier, on top of the call's own tier, location and rules. It
  wins over `model` in the same file. Like `model` it is a preference: when no model of the tier
  is available, or the value is not one of the three, the task is routed normally and a notice
  says why; the spawn never fails. A `model` on the call overrides both.
- **Claude aliases.** For agent files written for Claude Code, with no `tier`, a `model` of
  `haiku`, `sonnet` or `opus` (or a `claude-` id with one of them in its name, such as
  `claude-sonnet-4-5` or the older `claude-3-5-sonnet-20241022`; any case) stands for the economy, specialist or frontier tier. A model table row with exactly
  that id still routes by name.
- **`model`.** A named model is never replaced. `inherit` is the delegating agent's model; a model
  id or spec is taken as `spawn_agent`'s `model` is. When it is not available, or does not meet
  what the task requires (the call's or a rule's tier, location and capabilities), no subagent
  starts: the delegating agent is told the model, the reason and which models are available.
  `inherit` that does not meet them is routed normally with a notice, except that a local
  session model is never swapped for a hosted one (the call fails in the same way). `model` on
  the call overrides the file; with neither, ordinary routing applies.
- **Clients.** `mcp.list` results carry `agents` (name, description, origin, path, tools, model)
  for the user's and enabled plugins' agents (protocol 0.42); a project's are loaded per session, for
  trusted projects only. `imperium agents list` prints them. The desktop's Connectors window has an
  *Agents* tab to list, view, create, edit and delete the user's and a project's files ([07](07-desktop-ui.md#connectors-implemented)),
  through `agent_files.list`, `agent_files.save` and `agent_files.delete` (protocol 0.84). Listing is open to every
  client but a paired phone, as `mcp.list` is, and shows a project's files with `loaded` false until the folder is in
  `mcp.trusted_projects`, so the app can say that sessions skip them. Saving and deleting are the user's own
  calls (`-32005` to an agent's command, a mod's page, a paired phone or a plain token holder, and to
  everyone on a server, where nobody makes grants): an agent file shapes what a subagent is told and may use. A save is checked as a session would read
  the file (front matter, kebab-case name, description, instructions, at most 64 KiB, no other file of the
  folder with the name) and answers `saved: false` with the problems, writing nothing; the write is a sibling
  file renamed over the target. Only the user's `agents` folder and a project's `.claude/agents` and
  `.imperium/agents` can be written, file names are plain (up to three folders deep, ending in `.md`), and
  nothing is listed, written or removed through a symbolic link or over anything but a regular file (a symlinked
  agent file in the user's own `agents` folder still loads in sessions, but is not listed, so the app cannot
  edit or delete it). The temporary file of a save has a unique name and is created without following a link.
  Windows device names (`con`, `nul`, `com1`, ...) and names ending in a dot are refused for writing; a file
  already so named is listed with `editable: false`. Editing a project's file does not trust the folder.

### Skill front matter and bundled files

A skill's `SKILL.md` front matter is read as the YAML subset skills use: top-level `key: value`
lines whose value is a plain, quoted (with escapes) or block scalar (`|`, `>`, such as
`description: >-`), a block list (`- item`) or a one-line inline list (`[a, b]`, split on commas).
It is not full YAML: an indented mapping under a key is read as one text, and anchors, tags and
multiple documents are not understood. A list is joined into one text with a comma and a space between items, and a `name`,
`description` or `when_to_use` that starts with `[` is kept as written (`description: [WIP] foo`).
If a skill's front matter is not that subset the loader falls back to reading flat `key: value`
lines, so one odd line never drops a skill. Claude Code is the reference for what each field means. A field Imperium does not act on is
reported once per skill (`front matter field(s) ... are not supported and ignored`).

| Field | Status |
| ----- | ------ |
| `name` (defaults to the folder name), `description` (required), `when_to_use` | Supported: shown in the skill index |
| `license`, `compatibility`, `metadata`, `version` | Read and ignored without a report: they only describe the skill |
| `allowed-tools` (a list, or a string separated by commas or spaces) | Supported, as a limit: while the skill is active the agent may use only the tools it lists ([invoking skills](#invoking-skills-and-their-tool-limits-implemented)) |
| `disable-model-invocation: true` | Supported: the skill is left out of the model's index, and its instructions are not in the system prompt even when it is eager (`extensions.eager`, or `extensions.lazy = false`); `load_skill` refuses it; the user may still invoke it as `/<skill>` |
| `user-invocable: false` | Supported: the skill is not offered or run as `/<skill>`; the model may still load it |
| `argument-hint` | Supported: shown when the desktop composer completes `/<skill>` |
| `model`, `context`, `agent`, `hooks` | Reported and not honoured |

A flag that is neither `true` nor `false` keeps its default and is reported.

Other behaviour, each covered by the conformance tests in `crates/imperium-extensions/tests`
(`skill_conformance.rs`, over the Imperium Doctrine plugin's skills and synthetic skills that use
the layout of public skills):

- A plugin's skill is `<plugin>:<skill>` and its bare name works while no other skill has it; a
  clash by full name keeps the first and reports the folder and origin that won. This applies to
  user, project and plugin skills alike; the same folder reached through two sources is not a
  clash. A skill an agent carries (its own skill folder) also yields to any skill that has its
  bare name, whatever that skill's namespace.
- `${CLAUDE_PLUGIN_ROOT}` (plugin and pack skills only) and `${CLAUDE_SKILL_DIR}` expand in the
  body and in every text resource file.
- Bundled files are listed after the instructions up to three folders deep (hidden entries and
  symbolic links left out, at most 60 entries and then a count of the rest, "or more" once the
  walk stopped at 600 entries) and every file inside the skill folder loads with `load_skill`'s
  `file`; a file that is not text says so and gives its path, so a script can use it.
- A symbolic link is never followed: `SKILL.md` or a bundled file that is a link, or that is
  reached through a linked folder (a junction on Windows) leading outside the skill folder, is
  refused, so a project skill cannot read `~/.ssh` or another file on the machine through a link.
- Public skills whose licence does not allow copying are not stored in the repository: the
  `Skill corpus (network)` workflow clones the public skills repository and runs the same loader
  checks over it.

### Invoking skills and their tool limits (implemented)

A skill is invoked by name, with Claude Code's semantics as the reference:

- **By the model**, with `load_skill` (see [lazy skills](#lazy-skills-and-plugins-implemented)). A
  skill with `disable-model-invocation: true` is not in the model's index and its instructions
  are not in the system prompt, in every loading mode (eager or lazy), and `load_skill` refuses
  it (`invoked only by the user`) unless the user already invoked it in that conversation.
- **By the user**, by sending `/<skill> [arguments]` (or `/<plugin>:<skill>`; a plugin skill's
  bare name works while no other skill has it) as a message that starts a turn: in
  `imperium chat`, in a headless `imperium run` (its `--task`; the run has only the skills of
  its `--plugin-dir` folders, see [03](03-agent-engine.md#running-evals-through-the-harness-implemented)),
  and in the desktop composer, where `/` completes the built-in commands and the session's skills
  (`session.skills`). The daemon replaces the message with the line the user typed, then the
  skill's instructions with the arguments filled in: `$ARGUMENTS` is everything after the name,
  `$ARGUMENTS[N]` and its shorthand `$N` the N-th argument from 0 (quotes group words, as in a
  shell), an indexed placeholder with no argument stays as written, and when no placeholder took
  the arguments they follow as `ARGUMENTS: <arguments>`. The skill then counts as loaded in the
  root agent's conversation. A skill with `user-invocable: false` is not offered, and its
  `/<skill>` is sent as written. A skill comes before a command file (`commands/<name>.md`) of the
  same name. A `/<skill>` steered into a running turn is plain text: it is expanded only when it
  starts a turn (the desktop composer always queues one).
- **Only the user's own message.** A `/<skill>` or `/<command>` is expanded only in a message
  the user typed: `session.send` with `typed: true`, which `imperium chat`, the desktop composer
  and a headless run's `--task` set; a paired phone client may set it when a person typed the
  text. `session.compare` takes the same `typed` for the message it sends to every branch
  (`imperium chat`'s `/compare` and the desktop set it); `session.branch` sends no message (the
  branch's prompt comes back to the client, which sends it with `session.send`). Text an agent
  or the daemon wrote reaches the model as written, even when it starts with `/`: the brief of
  a session an agent starts (`start_session`), an initiative suggestion, a message to a
  persistent or project agent, the prompt of `imperium mcp-serve`'s `start_session` and
  `send_message`, a built-in command's prompt, and any `session.send` or `session.compare`
  without `typed`. Clients older than protocol 0.87 send no `typed`, so their `/<command>` and
  `/<skill>` messages reach the model as written. Such a message invokes no skill, marks none loaded and brings
  no limit, so an agent cannot reach a user-only skill by writing its name. The flag travels with
  the queued message (`user_typed`), so a message that waits in the queue, or across a restart,
  keeps its origin.
- **Built-in commands keep their names.** A slash command Imperium's clients run themselves
  (`/init`, `/code-review`, `/security-review`, and `imperium chat`'s `/model`, `/compact`,
  `/diff` and the others) is never a skill: a skill with that bare name is reached only as
  `/<plugin>:<skill>`, and is not offered for completion. This differs from Claude Code, where
  a user's skill replaces a built-in command of its name.

**`allowed-tools` only narrows.** Claude Code uses a skill's `allowed-tools` to let the listed
tools run without asking; Imperium never lets a skill's own file grant a permission, so it uses
the list the other way round. While the skill is active, a tool it does not list is refused
(`<tool> is not allowed while the skill <skill> is active (its allowed-tools: ...)`); a tool it
lists is still judged like any other call, by the agent's permission profile, the permission
rules, the safety floor and approval.

- **Active** means what it does for Claude Code's grant: from the moment the skill is invoked (by
  `load_skill`, including a second call for a skill already loaded, or by the user's `/<skill>`)
  until the end of that turn. The next turn starts with every tool available. The limit belongs
  to the agent that invoked the skill; a subagent it starts has its own tools. An eager skill is
  never invoked and limits nothing.
- **Several skills** active in one turn each narrow: a call must be allowed by every one of
  them, so loading another skill never widens the list. `load_skill` itself is never refused.
- **Names.** Claude Code's tool names map to Imperium's (`Bash` is `run_command`,
  `command_output` and `command_stop`; `Read` is `read_file`; `Write`, `Edit`, `Glob`, `Grep`,
  `LS`, `WebFetch`, `WebSearch`, `Task`, `TodoWrite`, `AskUserQuestion`), and Imperium's own names
  and `*` patterns (`mcp__docs_*`) work as written.
- **Patterns.** `Bash(git diff *)` (or the older `Bash(git diff:*)`) allows only the commands it
  matches: `*` stands for any text and a pattern ending in a space and `*` also matches its prefix alone.
  The line is split and judged as the permission rules split and judge it: every command of a
  compound line must match, and a line with command substitution or output redirection into a
  file matches nothing. Only a redirect that merges or discards output (`2>&1`, `>/dev/null`,
  `2>nul`, `>NUL`) and stands as a whole token is ignored; `git status >nul.txt` or
  `git status >/dev/null/../x` writes a file and matches nothing. A path pattern (`Read(./src/**)`, `Edit(docs/*.md)`) is matched
  as a permission rule's pattern is. A pattern on a tool whose call has no command or path to
  check (`WebFetch(domain:...)`, or `Grep(...)` with no path) allows nothing.

### MCP prompts as slash commands (implemented)

A connected MCP server that offers prompts makes each one a slash command, with Claude Code as
the reference: `/mcp__<server>__<prompt> [arguments]` (the server and prompt names with
characters a model API rejects replaced by `_`, the whole name cut at 64 characters).

- **Listing.** When a server connects, its `prompts/list` is read page by page (at most 20 pages,
  200 prompts per server, 32 arguments per prompt, descriptions cut at 300 characters); a prompt
  with no name, or whose command name an earlier prompt has, is left out, as is one that would
  lose a required argument (to an unusable name or the 32-argument cap), and a listing that fails
  costs the commands, not the server. The list is read once per session start, so a server that
  changes its prompts needs a reconnect. `session.skills` returns them beside the skills, each
  with `kind: "mcp_prompt"`, `origin: "mcp:<server>"` and the declared arguments as its hint
  (`<required> [optional]`); the desktop `/` picker shows them after
  the skills, found by the full name or by the prompt's own name (`rev` finds
  `mcp__docs__review`).
- **Invoking.** The message is sent as written, as for a skill, and as for a skill only a message
  the user typed (`session.send` with `typed: true`) invokes a prompt: a message an agent or the
  daemon wrote that starts with `/mcp__...` reaches the model as written, and the server is not
  asked for anything. The words after the name (quotes
  group words, as in a shell) fill the prompt's declared arguments in order, then the daemon calls
  `prompts/get`. A missing required argument, more words than the prompt declares, or an argument
  over 10,000 characters is refused with a notice that names the argument and the usage
  (`/mcp__docs__review <path> [depth]`) before anything is sent to the server or the model. The
  messages `prompts/get` returns become the user's turn: the line the user typed, then the server's
  text. When the server refuses, the notice shows its error cut to 500 characters, and no turn
  starts.
- **Untrusted.** What the server returns is data from outside, framed like everything else an MCP
  server returns (the same `<mcp-prompt server=... name=...>` frame, a closing tag inside the text
  cannot end it, at most 60,000 characters). The frame's header says the user chose to run the
  prompt, so it describes the task, but it is the server's text, not the user's: it cannot
  approve a tool call, change a permission or speak for the user. An embedded resource is labelled
  as server content; an image or audio block is described, not shown. Nothing in the prompt runs
  by itself: a tool it names is called only if the model calls it, through the usual permission
  profile, rules, safety floor and approval. A `prompt.submit` hook sees the framed turn and may
  rewrite or block it like any other.
- **Precedence.** A built-in slash command keeps its name, then a skill the user may invoke (a
  skill named `mcp__docs__review` is invoked instead of that prompt, which is then not offered;
  one marked `user-invocable: false` is passed over, and the prompt keeps the name), then the
  prompt, then a command file. When two servers' prompts end up with one command name after
  cleaning and the cut (`a.b` and `a_b`), the first server's keeps it and the other is not
  offered.
- **Names.** A prompt or argument whose name is over 128 characters is left out, not cut, and
  listing stops asking for pages once 200 prompts are held.

Not built: prompts that change while a server is connected (`notifications/prompts/list_changed`),
`name=value` arguments, and completion of an argument's value (`completion/complete`).

### Lazy skills and plugins (implemented)

Only each skill's and plugin's name and short description are loaded up front; the rest loads
when an agent first uses it, keeping context and start-up cost low.

- **Index.** The system prompt holds one line per skill (`- name: description (use when:
  hint)`) and one per plugin with MCP servers (`- name: description (servers: ...)`), with how
  to load them. No skill body is read and no plugin server starts when a session opens.
- **Skills.** `load_skill` returns a skill's instructions, once per agent conversation: a
  second call says the skill is already loaded. Each first load is journalled as
  `extension_loaded` (`kind: skill`). A compaction that summarises the conversation forgets
  the agent's loaded skills, so they can be loaded again.
- **Plugins.** `activate_plugin` (offered for the whole session when some plugin is inactive at
  its start) starts the plugin's MCP servers for the session; their tools are offered from the
  agent's next model call, appended to the end of the list, as
  `mcp__<plugin>_<server>__<tool>`, to every agent of the session. Activation is journalled
  as `extension_loaded` (`kind: plugin`, with the tools it added). A plugin whose servers all
  fail is not activated and can be tried again. `activate_plugin` stays offered for the whole
  session (it answers "already active" once every plugin is). Whether it is offered is decided
  once, when the session first builds its tool list, so a session resumed after every plugin is
  active lists no `activate_plugin` and its first request misses the provider's prompt cache
  once. With `harness.tool_loading` on the tool list does not change at all, and an activated
  plugin's tools join the agent's universe at once but are found with `tool_search` and run with
  `call_tool` instead of appearing in the list
  ([reactive tool loading](03-agent-engine.md#reactive-tool-loading-implemented)).
- **Resume.** A resumed session replays its journal: plugins it had activated start again
  before the first turn, and skills an agent had loaded (since its last compaction) are not
  loaded twice.
- **Hooks are eager.** Plugin and user hooks are active from the session's start, whatever
  `extensions.lazy` says: a `tool.before` or `prompt.submit` hook can be a security check that
  must see every call, and hooks cost no context and run nothing until their event.
  Slash commands are expanded by the daemon, never shown to the model, so they need no index.
- **Eager loading.** `extensions.eager` names skills and plugins to load up front (an eager
  skill's instructions are in the system prompt, except a `disable-model-invocation` skill's; an eager plugin's servers start with the
  session); `extensions.lazy = false` makes everything eager ([10](10-configuration.md)).
- **Cost.** Context breakdowns count the index as `system_skills` ("Skill and plugin index"),
  loaded skill instructions (eager ones and `load_skill` results) as `skills_loaded`, and
  activated plugins' tool definitions as `tools_plugins`
  ([03](03-agent-engine.md#context-management)).

```toml
[extensions]
lazy = true                 # the default
eager = ["house-style"]     # always loaded
```

## Agents manage the app config (implemented)

Agents add to the user's own Imperium config through three tools the daemon runs, so they work
in every session, whether or not it is in an environment's folders: they never write through the
session's file tools.

| Tool | Does | Without a rule |
| --- | --- | --- |
| `set_model_card(model, card)` | Writes a model's card (a model table id or a local model id; `null` clears it) to the app settings file, as the model dialog does, and applies it at once ([10](10-configuration.md#model-cards)) | Runs |
| `install_extension(kind, source, revision?, path?)` | Installs a `skill`, `plugin`, or `mod` from a git URL (`https://`, `ssh://`, `git@host:path`, `file://`) at a branch, tag, or commit, or from a folder on this machine (relative to the session's folder); `path` picks a folder inside the source. A `plugin` may instead be `name@marketplace`, a plugin of a [marketplace](#plugin-marketplaces) the user added (see "A marketplace plugin by name", below) | Asks, every time, in every permission mode; the question names the kind and the source |
| `uninstall_extension(kind, name)` | Moves an installed skill, plugin, or mod out of the config folder | Asks, every time, in every permission mode; the question names the kind and the name |

**An agent never installs an extension without the user's explicit approval.** The two tools
that add or remove an extension (`install_extension` and `uninstall_extension`, the only agent
tools that do, mods and `name@marketplace` plugins included) are the tool provider's
`always_asks` ([05](05-tools-and-isolation.md#permissions)): the user is asked afresh for each
call, in every permission mode, `auto` and `full` included, past the auto classifier, whatever
allow rule or "allow for this session" exists, and no "always allow" rule is offered. A
`deny` rule (or plan mode) still refuses the call outright. Of the agent tools, only these two
add or remove an extension; `set_model_card` writes a model's card only. Other routes exist, and
what guards them is exact and less than a wall:

- **Refused** (not asked): the file tools (`write_file`, `edit_file`) refuse any write to
  `<config>/skills`, `agents`, `commands`, `mods`, `plugins` and `personalities`, to
  `<config>/config.toml`, `models.toml` (a full settings layer: hooks, MCP servers, plugin folders)
  and `connectors.json` (an entry of a catalogue connector's id replaces its command), to the
  approval records in `<data>` (`skill-installs.json`, `plugin-installs.json`,
  `mod-approvals.json`: unsigned, so a write would be an approval) and into the user's own
  `extensions.plugin_dirs` (plugins there skip the load-time gate). The policy refuses in every
  mode, before anyone is asked (`Refusal::Configuration`), whatever a rule or an answer says, and
  the file tool refuses again as a backstop; the refusal tells the agent to use
  `install_extension`, or to ask the user to change the config in the app. Only these paths are
  listed, not the whole config folder, because on macOS the config and data folders are one folder
  that also holds the workspaces and worktrees. The list is process-wide and de-duplicated, and
  paths are compared folded both ways for case, as the workspace compares its configuration files.
- **Also refused, in `<data>`:** `devices.json`, `environments.json`, `initiative.json`,
  `schedules/` and `config-changes.json`, the daemon's own state that it reads back as trusted.
- **Asked, every time, in every mode** (the safety floor, non-sticky, past the auto classifier and
  any allow rule; a `deny` rule refuses): a file-tool write to a project's own extension files,
  `.imperium/` or `.claude/` `skills`, `commands` and `agents`, `.mcp.json`, and
  `.imperium/config.toml` or `config.local.toml`, and a plugin's code-running parts wherever its
  folder is (`hooks/hooks.json` and anything in a `.claude-plugin` folder), matched by name with
  the workspace's folding and with `.` and `..` tidied lexically, and judged on the path the call
  resolves to. Unlike an agent's install, these project files are asked about but **not**
  withheld until the desktop app approves them: a skill, command or agent a project holds loads
  as repository content the user chose to open (agents only for a trusted project), and an
  `.imperium/config.toml` or `.mcp.json` the user lets an agent write takes effect as it always
  did. A project's skills or commands folder reached through a symbolic link is not loaded. The
  daemon marks such a request, and any install or removal, `user_only` on the `permission_requested`
  event (additive, protocol 0.65), from its own judgement of the resolved path, and the
  `imperium mcp-serve` harness refuses to answer a request carrying it (it reads the flag, not
  the summary, which holds the model's spelling of the path). Plugin folders an environment's
  merged settings list are registered as refused at daemon start, whenever the environments
  change and whenever the daemon replaces its settings, as well as when a session loads. Today no
  in-process settings change touches `mcp.trusted_projects` or `extensions.plugin_dirs`: those take
  effect when the daemon restarts, which is guarded at start; the re-run on replacement keeps a
  future live change guarded at once. The name rule
  above also covers the gap before that. The same rule asks for writes to the daemon's other records in `<data>` (`plugin-migration.json`,
  `marketplaces.json`), the pinned packs and the marketplace clones.
  **Warning on `extensions.plugin_dirs`:** every folder listed there, in the user's settings or
  added by a trusted project's `.imperium/config.toml` for an environment, blocks agent writes
  under it, so a broad folder (a whole repository, a home folder) blocks agent writes to
  everything below it. List the folder that holds plugins, nothing wider.
- **Residual, not closed here:** these are guards on the file tools, not a boundary. Under the
  `policy` isolation tier (the default where the OS sandbox is not available, such as Windows;
  see [the default tier](05-tools-and-isolation.md#the-default-tier)), in `full` mode or with
  an allow rule, an agent's `run_command` runs with the user's own rights, so it can still write
  those paths or reach the daemon's local socket; only the OS and container isolation tiers close that. An MCP or plugin tool that writes
  files is outside the file tools and is judged by its own approval, not these lists. And the
  install question is answered by any client holding the daemon's token, the user's own CLI
  included: only the `imperium mcp-serve` harness refuses to.
- **Residual, remote workspaces:** for a session on a remote runtime (SSH, WSL, container) the
  daemon names a path lexically (`locate_remote` tidies `.` and `..` and, for WSL, converts the
  drive spelling) and cannot resolve links or the remote file system's case folding. A respelled
  path there (through a symbolic link, or in another case on a case-folding remote) can miss the
  `user_only` marking. This is accepted: remote files are not loaded as the local daemon's own
  extensions, so the remote's own configuration and approvals govern them.

The install question is a session approval, which any client connected to the session can answer;
it does not count as the desktop app's approval, so it is kept apart from the next rule. The
`imperium mcp-serve` harness refuses to answer it ([20](20-claude-harness.md)).

**What an agent installs is withheld until the desktop app approves it.** A plugin or skill an
agent installs is recorded with `origin = agent` and no approval, and the load-time gate (below)
withholds it from every session, with or without hooks, servers or harnesses, until the user approves it in
the Imperium desktop app (Plugins, Installed) from the preview of its folder
(`plugins.inspect_folder`, with `kind: "skill"` for a skill) through the same identity-checked
challenge as any plugin approval. The install question and the desktop approval are two steps on
purpose: only the desktop path proves who answered (the local socket, the installed app's own
process, a challenge bound to the content, the OS presence check); one answer to a session
question could be given by a paired phone or the CLI, so it is not taken for it.

Each tool is its own permission key, so `[permissions]` rules (global or per environment) allow,
ask about, or deny it ([05](05-tools-and-isolation.md#rules)):

```toml
[permissions]
rules = [
  { tool = "install_extension", action = "ask" },
  { tool = "uninstall_extension", action = "deny" },
]
```

**Installing runs nothing.** A git source is cloned with `git clone` (shallow, no submodules, no
Git LFS downloads, no prompts, the `ext::` transport refused, five-minute limit); a folder is
copied. Either way `.git` and symbolic links are left out, the copy is limited to 256 MiB, and the
result must be the kind asked for (`SKILL.md` with a description, `.claude-plugin/plugin.json`
that loads, or a valid `mod.json`). It lands in `<config>/skills/<name>`, `<config>/plugins/<name>`
or `<config>/mods/<id>`, never over an existing one, and no install script, build, or hook runs.
After that, a skill or plugin is withheld until the user approves it in the desktop app (see
above); once approved, skills are listed in the index of new sessions and load when
an agent first uses them ([lazy loading](#lazy-skills-and-plugins-implemented)); a mod an agent
installed is opt-in in Settings → Mods, like the bundled ones. Imperium has no extension
registry yet, so a bare name is refused (`name@marketplace` is not a bare name: see below).

**A marketplace plugin by name.** `install_extension` with `kind = "plugin"` and `source =
"name@marketplace"` (a name, an `@`, a marketplace the user added, the official one included;
when a marketplace of that name is added it wins over a folder of that spelling in the session's
folder, which `./x@y` reaches instead; the result text says which was used; `path` is refused) installs a plugin of that
marketplace the way `plugins.install` does: it fetches the plugin into a staging folder, writes
its marketplace entry beside it, hashes it, and installs it exclusively into
`<config>/plugins/<name>`. Nothing runs, and no person saw its trust prompt, so the record is
`origin = agent` with the marketplace's commit and **no approval**: a plugin with hooks or MCP
servers is **withheld and unapproved** until the user approves it in the desktop app (the gate
does this; the install does not add it to `extensions.disabled_plugins`, so there is nothing
for `config.undo` to take off), and one with neither is withheld too (an agent's plugin loads only
once approved, with code or without). The `revision` argument
applies to a plugin in its own git repository, as for `plugins.inspect`. The change is
journalled with the session, and the agent is told when the plugin is withheld. An agent cannot
approve: that needs the desktop app's native dialog and the OS presence check ([who may
approve](plans/plugin-marketplace.md#who-may-approve)).

**A plugin with hooks, MCP servers or Ratio harnesses installs turned off.** Its hooks are active from a session's
start, and an agent's `activate_plugin` would start its servers: downloaded code running as the
user with no approval, which is the same as the install running it. So the install adds the
plugin to `extensions.disabled_plugins` and tells the agent so. A disabled plugin is not offered
to sessions, `activate_plugin` cannot start it, and nothing in it runs until the user turns it on
in Connectors (a setting the daemon reads at start, so it applies after a restart), and, since the
load-time gate, is withheld until it is approved in the desktop app (a plugin installed from a git URL
or folder is approved there from the preview of its folder, `plugins.inspect_folder`), where its
source (URL, commit, and the installing session) is shown. A plugin
with neither (skills and commands only) is withheld too until approved, being an agent's. Agent-installed plugins also never
read the daemon's environment through `${VAR}` in `.mcp.json` (see [Compatibility](#compatibility-with-existing-formats)),
even after the user turns them on. Plugins agents installed before this change and that are
already enabled stay enabled; only their `${VAR}` expansion tightens.

**Skills an agent installed (protocol 0.65).** An installed skill lands in `<config>/skills/<name>`
and is recorded in `<data>/skill-installs.json` (by canonical folder path: name, `origin = agent`,
source, content hash, optional approval; the hash is the plugin gate's, over the folder without
`.git` and `.imperium-source.json`). The skill gate (`skill_records::gate`) runs at each session
start: a skill folder an agent installed (a record with `origin = agent`, or a provenance file
naming a session, which also covers skills installed before this record existed) loads only with
an approval the build honours whose hash equals what is there now, and is otherwise dropped
whole and reported in the session's notices; `mcp.list` still lists it, with `withheld_reason`,
so the desktop can offer Approve. The user's own skills (no record, no provenance file) load as
before. An approved agent skill is loaded **after** every project and plugin skill (origin
`agent`), and the first skill of a name wins, so an agent-installed skill can never shadow a
user, project or plugin skill of the same name. Approving uses `plugins.inspect_folder`,
`plugins.approval_challenge` and `plugins.approve` with `kind: "skill"` (the folder is
`<config>/skills/<name>`; the digest an approval is bound to is one constant, since a skill runs
nothing), so every identity check, the presence check and the Windows check 7 apply unchanged.

**Migration.** Nothing an agent installed keeps an approval it did not get from the user in the
desktop app. The first daemon start with this release does not carry over an approval for any
plugin an agent installed (`origin = agent`). A store written by an earlier version already
holds `carried-over` approvals for some agent plugins, with code or without; the gate does not
honour a `carried-over` approval on an `origin = agent` record (reason: `an agent installed it
and an earlier version carried it over without asking you`), so those plugins are withheld too. A
folder an agent installed that has no record at all (its provenance file names a session) is
withheld, code or not. The skill gate withholds every skill whose provenance file names a
session. All stay withheld until the user approves them in the desktop app (Plugins, Installed),
with the reason in the session's notices and in `plugins.list` and `mcp.list`. Uninstalling an
agent's skill, or undoing its install, removes its record.

**Provenance.** Each install writes `.imperium-source.json` into its folder: `kind` (`git` or
`path`), `location` (the URL or folder), `revision` (the commit installed) and `requested` (the
branch or tag asked for), `subdir`, `installed_at_unix_ms`, and the `session_id` of the agent.
`mods.list` and `mcp.list` report it as `installed_from` on each mod, plugin, and skill, and the
desktop shows it in Settings → Mods and the Connectors window.

**Change journal and undo.** Every change is appended to `<data>/config-changes.json` (the
newest 1,000 are kept) with an id, the time, the session, a summary, and what undo needs: a
card's `before` and `after` (what the app settings file held), or an extension's folder and
source (and for a removal, where its folder was kept, `<data>/config-trash/`). `config.changes`
lists them newest first and `config.undo { id }` reverses one: a card goes back to what it was
(refused if it was edited since), an install is removed (only if its folder still records the
same source; a plugin is also taken off `extensions.disabled_plugins`), and a removed extension
is put back (refused if something of that name was installed since). Settings → *Changes by
agents* and `imperium config changes` / `imperium config undo <id>` show and undo them.

## Hooks

Hook events: `session.start`, `session.end`, `prompt.submit`, `turn.start`, `turn.end`,
`tool.before`, `tool.after`, `agent.spawn`, `agent.complete`, `permission.requested`,
`github.pr.review`, `model.before`, `model.after`, `compact.before`, `notification`.

- A hook is a command (any executable receiving JSON on stdin) or an HTTP endpoint.
- `tool.before` and `prompt.submit` hooks can allow, deny, or rewrite, and `tool.after` hooks
  can replace the tool's result ([below](#rewriting-hooks-implemented)); others observe.
- Hooks run with timeouts. **They are not confined by the isolation tier**: a command hook is
  started through `imperium_tools::shell` with the daemon's whole environment (plus
  `IMPERIUM_PROJECT_DIR` and `CLAUDE_PROJECT_DIR`), as a process of the user, and an HTTP hook is
  sent by the daemon itself. A stdio MCP server of a plugin is not confined either. A later stage
  of the [plugin marketplace plan](plans/plugin-marketplace.md) adds an environment allowlist for
  plugin hooks and servers.

**Implemented:** hooks for `session.start`, `session.end`, `prompt.submit`, `turn.start`,
`turn.end`, `tool.before`, `tool.after`, `agent.spawn`, `agent.complete`,
`permission.requested`, and `github.pr.review` (payloads [below](#hook-payloads)), from `[[hooks]]` in the user configuration
and from installed plugins (a project's own hooks are not run, since opening a repository
would run its commands). A hook runs through the shell in the project folder with
`IMPERIUM_PROJECT_DIR` (and `CLAUDE_PROJECT_DIR`) set and receives the event as JSON on stdin
(`hook_event`, `tool_name`, `tool_input`, and event fields such as `prompt` or `tool_output`).
`tool.before` and `prompt.submit` hooks block by exiting with code 2 (stderr is the reason) or
printing `{"decision": "block", "reason": "..."}`; a blocked tool call tells the model why,
and a blocked message is reported to the user. Other failures are logged and do not block.
Matchers name tools, `|`-separated, and accept Claude Code's names (`Bash`, `Edit|Write`,
`Read`); Claude Code event names (`PreToolUse`, `PostToolUse`, `UserPromptSubmit`,
`SessionStart`, `SessionEnd`, `SubagentStop`, `Stop`) map to the events above. The events not
listed are later work.

```toml
[[hooks]]
event = "tool.before"
matcher = "run_command"
command = "python D:/hooks/check_command.py"
timeout_s = 10

[[hooks]]                       # an HTTP hook
event = "turn.end"
url = "https://hooks.example.com/imperium"
timeout_s = 5
headers = { Authorization = "Bearer ${secret:hook-token}" }
```

### Hook payloads

Every hook gets a JSON object with `hook_event` (the Imperium name) and the fields below.
`harness` is what the root agent runs: `native`, or the qualified name of the pinned Ratio
package (`user:consul`); the tool events do not carry it yet;
tool events also get `tool_name`, and a hook's `matcher` filters tool events and
`permission.requested` by tool.

| Event | Fields |
| --- | --- |
| `session.start` | `session_id`, `project_dir`, `harness` |
| `session.end` | `session_id`, `reason` (`closed`: every handle was dropped, or `stopped`), `harness` |
| `prompt.submit` | `prompt` (can block) |
| `turn.start` | `session_id`, `prompt` (after commands and `prompt.submit` hooks), `harness` |
| `turn.end` | `session_id` (after the turn's messages are saved), `harness` |
| `tool.before` | `tool_input` (can block); `agent_id` and `agent_type` when a subagent makes the call, neither for the main agent, as in Claude Code |
| `tool.after` | `tool_input`, `ok`, `tool_output` (cut to 8,000 characters; can replace the result); `agent_id` and `agent_type` as for `tool.before` |
| `permission.requested` | `tool`, `summary` (the request is shown to the user at the same time); `agent_id` and `agent_type` as for `tool.before` |
| `agent.spawn` | the new subagent's task details, with `agent_id` and `agent_type` |
| `agent.complete` | `SubagentStop` in Claude Code: `session_id`, `agent_id` (the task), `agent_type` (the named agent, else `general-purpose`), `stop_hook_active` (always `false`), `last_assistant_message` (the report), and Imperium's `task_id`, `ok` and `report`. It only observes: a block does not hold the subagent back. Claude Code also sends `transcript_path`, `agent_transcript_path`, `permission_mode`, `prompt_id`, `effort` and `scratchpad_dir`, which Imperium does not (a plugin with a `SubagentStop` hook is told so) |

| `github.pr.review` | `session_id`, `repo`, `pull_request`, `comments`: a list of `{id, kind, author, write_access}` for the reviews and comments that arrived on the session's bound pull request while its auto-fix switch is on and `address_review` is a responder, once each per daemon run (`kind` is `review`, `review_comment` or `conversation_comment`; `author` is the login GitHub gave; no text of the comment is sent) |

Every command hook's payload also holds `hook_event` (Imperium's event name), `hook_event_name`
(Claude Code's, where the event has one), `tool_name` for tool events, and `cwd` (the project
folder the hook runs in).

**Behaviour change: `agent_id`.** As in Claude Code, `agent_id` (with `agent_type`) is present
only when a subagent is the one acting, and absent for the main agent, so a hook that tests
`agent_id` to tell subagents from the main agent works unchanged. Before, `tool.before`,
`tool.after` and `permission.requested` sent `agent_id: "root"` for the main agent; a hook of
yours that matched that value must now test for the field's absence. The repository keeps no
changelog; this note is the record.

`session.end`, `turn.start`, `turn.end`, `permission.requested`, and `github.pr.review` only observe, and a block
decision from them is ignored. A hook cannot answer a permission request, so no hook can approve
what a rule, a profile, or the safety floor leaves to the user
([05](05-tools-and-isolation.md#rules)). They also run **detached**: the daemon starts them in
their own task and does not wait, with five seconds for all of an event's hooks (a command's
process is killed, an HTTP request dropped), so a slow hook or endpoint never holds up a turn, an
approval prompt, or a stop. Their delivery is therefore not ordered with the session's other
events, and one can be lost if the daemon exits first. The other events run inline and wait for
their hooks, up to each hook's `timeout_s`.

### HTTP hooks

An HTTP hook has `url` instead of `command`: the payload is POSTed to it as JSON, and a 2xx
answer may carry `{"decision": "block", "reason": "..."}` on the blocking events, exactly as a
command's output does. Anything else (a refusal, a timeout, another status) is logged and does not
block, as for commands. They are bounded and cannot reach beyond the URL the user configured:

- The URL must be `https`, or `http` to an IP-literal loopback address (`127.0.0.0/8`, `::1`) or
  `localhost`, and must not hold credentials. The check runs when the configuration loads and
  again before each request. For plain `http://localhost` the name is resolved first, every
  address must be loopback, and the request connects to exactly those addresses.
- No proxy is used, whatever the environment sets (`HTTP_PROXY` and the like).
- **No redirects** are followed (a 3xx answer is a failure), so a server cannot pass the payload,
  or a header secret, on to another host.
- `timeout_s` bounds the whole exchange, the body included (10 s by default); the answer is read
  up to 64 KiB. Every configured hook, command or HTTP, is clamped to 300 s.
- Header values may use `${secret:name}`, replaced by the keychain secret of that name
  (`imperium secret set name`) when the hook runs; nothing else (not the environment, not a
  project file) is expanded, and a missing secret, or one holding a control character (a line
  break would split the header), fails the hook before anything is sent.
- HTTP hooks come only from the user's configuration; a plugin's `hooks.json` entry of
  `"type": "http"` is reported and skipped, and a repository's hooks are never run.
- The payload holds prompts and tool output, so only configure an endpoint you trust with them.
- **HTTP hooks are sent by the daemon, not by an agent's tools.** They ignore an environment's
  `network = false`, an agent's local-files-only lock, and the isolation tier: those limit what an
  agent's tools reach, and a hook is the user's own configuration. An `https` endpoint can be
  anywhere on the internet, so configuring one sends session data there.

Hooks do not widen anything: an agent's permission profile still decides which plugins' hooks
load, and the safety floor, permission rules and approvals apply before and regardless of any
hook.

## UI mods

UI mods are ES modules loaded into the desktop app, each in its own **sandboxed iframe** with
a message-passing bridge — a mod cannot reach the daemon token, the filesystem, or other mods
directly.

```ts
import { defineMod } from "@imperium/mod-sdk";

export default defineMod({
  id: "tokens-per-dollar",
  permissions: ["telemetry:read"],
  contributes: { panels: [{ id: "tpd", title: "Tokens / $", slot: "sidebar.right" }] },
  activate(ctx) {
    ctx.telemetry.subscribe("call.completed", (e) => ctx.panel("tpd").render(/* ... */));
  },
});
```

**Implemented (phase 5):** mods installed in `<config>/mods/<id>/` with a `mod.json`
(`id`, `name`, `version`, `entry` (default `index.js`), `permissions`, and
`contributes.panels` with `id` and `title`) are listed by the daemon's `mods.list` and shown as
panels in the right-hand column. Each panel runs in its own frame with `sandbox="allow-scripts"`
and no same-origin access, so the mod cannot reach the app window, the daemon token, or other
mods. In the desktop app the frame loads a page from the app's `imperium-mod` protocol, which
carries a content security policy of its own (inline scripts and `data:` modules, nothing from
the network), and receives its document from the app; the app's own policy allows no inline
scripts and would block a `srcdoc` frame. The installers build bundled mods first and ship only
their manifest, entry and notices. `@imperium/mod-sdk` (`packages/mod-sdk`) provides `defineMod` and the context types;
inside the frame the bare import resolves through an import map, so both bundled and unbundled
mods work. The context offers `telemetry.subscribe("call.completed", ...)` (permission
`telemetry:read`), `sessions.subscribe(...)` (raw session events, `sessions:read`), and
`panel(id).render(html | node)`; the app forwards only the events a mod's permissions allow.
Theme tokens are copied into the frame. When the user has reduced motion on in the app, the host also sets a `reduce-motion` class on the frame's `html` element: informational and unstable (not part of the contract), and fixed when the frame is built, like the tokens.

Beyond pushed events, a frame asks the app for data with request/response messages (`request`
`{id, method, params}` answered by `response` `{id, result}` or `{id, error}`); the app answers
only the window of that frame, and only for methods the mod's permissions cover.
`sessions:read` adds `sessions.list()` (snapshots of every session and its agents, with each
agent's status), `sessions.selected()`, and `sessions.onChange(...)`, which the app pushes at most
every 250 ms. `sessions:select` (separate from `sessions:read`, and it grants no reading) adds
`sessions.select(sessionId)`: the app shows that session in its main session panel and answers
`true`; a session that is not listed changes nothing and answers `false`. The host also requires the
user's own press (a pointer release, Enter or Space) inside that mod, made within the last second:
each press allows one switch, at most one per 500 ms, and a request without one answers `false`.
From a panel in a window of its own, the request goes to the main window, which switches and comes
forward. The unsent message and attachments stay with their session, and for 500 ms after a switch
made by a mod the Allow, Always allow and answer buttons ignore clicks. `pets:read` adds `pets.list()` (installed Pixel Pets packages, whether or not the
daemon's own pet is on) and `pets.strip(petId, animation)` (a `data:image/png` URL, served by the
daemon from the pet's own `strips/` folder). `storage` adds `storage.get(key)` and
`storage.set(key, value)`: JSON values kept per mod in the app's `mods` document, with keys up to
128 characters and at most 256 KiB per mod (setting `undefined` removes a key).

Mods shipped with Imperium live in its `mods/` folder (bundled into the app, or the source tree
when developing) and are listed after the installed ones; a mod installed in `<config>/mods`
with the same id wins. `mods.list` marks them `bundled`. Bundled mods are opt-in (their panels
show only after the user turns them on in Settings → Mods), except Imperium-Nursery, which is on
until turned off, as installed mods are. That section also lists each mod's version,
permissions, panels, and load problems. A panel's `slot` picks the column it docks in:
`sidebar.left` or `sidebar.right` (the default).
An example lives in
`examples/mods/tokens-per-dollar/`. Commands are the second contribution point
([below](#palette-commands-implemented)); trusted mods can run in the app's own window
([trusted main-context mods](#trusted-main-context-mods-implemented)). The other contribution
points listed at the end of this section are later work.

### Palette commands (implemented)

Of the contribution points below, commands are the one built besides panels: the smallest that
is useful to every mod, sandboxed or not, needs no new permission, and widens nothing a frame
can reach. Status-bar items, settings pages, themes and layout presets each need a host surface
or a policy of their own first, and are later work.

- **Declared in `mod.json`.** `contributes.commands` is a list of `{ "id", "title" }`: at most 32,
  each `id` 1 to 64 letters, digits, `.`, `_` or `-` and unique in the mod, each `title` one
  line of 1 to 80 characters. The daemon checks them when it lists the mod (`mods.list` reports
  them as `commands`; a bad one is a load problem, and the mod is not listed) and `mods.inspect`
  shows them before an install (`imperium mods install` prints them, as does the desktop's
  install dialog).
- **Offered while the mod runs.** The palette lists each command as `mod:<mod>:<id>` under
  Actions, titled `Mod <mod name>: <title>` with the mod's id beside it (a title is the mod's
  free text, and no built-in command's title starts with "Mod" and a space, so a mod cannot pose as one).
  The name is cleaned for display, not refused at load (that would stop existing mods): control
  characters, newlines and bidirectional controls become spaces, and it is cut to 80 characters
  (`modDisplayName` in `apps/desktop/src/mods/modCommands.ts`). Offered while the mod is on and something of it is running:
  one of its panels' frames, or the mod itself in the app's window. A command a mod declares
  but whose panels are all closed is not offered.
- **Run where the mod runs.** `ctx.commands.onRun(id, handler)` registers the handler (no
  permission). For a sandboxed mod the app posts the request to the mod's frames and the
  handler runs there, in each of its open panels (each frame is its own activation); a trusted
  mod in the app's window runs it directly. Picking a command passes no data in either case.

### WebAssembly pet behaviours (implemented)

A mod can steer pets with a small WebAssembly module, `ctx.behaviours` (no permission: a module
can touch nothing but its own memory). The module is not compiled until the host has read it and
proved the rules below; it runs in the mod's own sandboxed frame, whose policy allows
`wasm-unsafe-eval` and still no network, so no new capability reaches the network or the app. It does make WebAssembly available to all of the mod's JavaScript, not only to behaviours, and adds the engine as attack surface; the checks below protect the host from runaway *behaviours*, they are not a defence against a malicious mod, which already runs arbitrary JavaScript in its frame (a mod that spins forever can freeze the window on engines that share the page's thread, such as WKWebView and WebKitGTK; that was already true of JavaScript).

**Where it runs, and why.** In the frame (the webview), not the daemon: no WebAssembly runtime is
in the workspace, so the daemon route would add a native dependency (and an engine to keep
patched) for something only the desktop's Nursery uses, while the frame needs only the platform's
engine. The cost is that a browser engine has no fuel metering and cannot interrupt a running
call, so limits are proved up front instead of metered:

- **Bounded steps.** No `loop`, no `call_indirect`, no recursion, no tables and no start function,
  so a tick is straight-line code with forward branches and calls down an acyclic call graph. The
  host counts the worst case exactly (each function's instructions plus its callees', per call
  site) and refuses a module that could run more than 100,000 instructions in a tick. A module
  that wants repetition unrolls it.
- **Deterministic.** Only 32-bit integer arithmetic and memory access: no floating point (NaN
  bits), no 64-bit values, no SIMD, no bulk memory. Its one import is `imperium.rand`, a seeded
  generator (mulberry32); the seed is derived from the pet's key. There is no clock: time is the
  `dt` the host writes into the input each tick.
- **Memory caps.** One memory of at most 2 pages (128 KiB) with a declared maximum, no
  `memory.grow`; at most 64 functions, 64 locals each and 32 globals; at most 4 KiB of module
  (the size Chromium will compile synchronously); at most 32 live behaviours per frame.
- **No ambient access.** No import but `imperium.rand` (anything else is refused before it is
  compiled, and an engine-level link would fail anyway), no network, files, DOM or `postMessage`.
- **Failures stop the module, not the app.** A trap (including an out-of-range memory access or a
  division by zero), three ticks that each took over 50 ms (measured by the host, which cannot interrupt
  one), or an invalid answer stops that behaviour for good, and every later tick returns an error.
  The frame reports it to the app (`behaviours.report`, needs no permission, checked, clipped and
  capped there: ten kept per mod, fifty in all, repeats dropped) and Settings → Mods lists "A behaviour of <mod> was refused/stopped". The
  mod carries on: the Nursery's pet goes back to its built-in roaming.

**ABI** (32-bit little-endian words at the start of the module's exported `memory`, which must be
at least 128 bytes; the host clears words 0 to 31 before every tick, then writes the input):

| Word | Dir | Meaning |
|------|-----|---------|
| 0 | in | ABI version, 1 |
| 1 | in | `dt`: ms since the last tick, 0 to 1000 |
| 2 | in | tick count |
| 3 | in | index of the pet's current animation in `behaviours.animations` |
| 4 | in | flags: 1 the pet is free to roam, 2 it is busy (working, waiting, reacting) |
| 5 | in | ms since the pet last had an event, 0 to 600000 |
| 6, 7 | in | x and y of its feet, px |
| 8 to 11 | in | the room's bounds: minX, maxX, minY, maxY |
| 16 | out | a one-shot to request: 0 none, else a 1-based index in `behaviours.shots` (waving, jumping, celebrating, fidget); out of range stops the module. The pet's arbiter still decides whether it plays |
| 17, 18 | out | velocity x and y in px/s, clamped to ±60 |

The module exports `memory` and `tick()` (no parameters, no result); everything it keeps lives in
its globals and memory. `ctx.behaviours.load(name, bytes, { seed })` returns `{ ok, behaviour }`
or `{ ok: false, error }`; `behaviour.tick(state)` takes `dt`, `anim`, `free`, `busy`, `quiet`,
`x`, `y` and `bounds` and answers `{ ok, shot, vx, vy }`. A behaviour reads what the host gives
it and nothing else, and it can ask only for a velocity and a harmless one-shot, never for an
animation that would report agent status (`failed`, `alert`, `waiting`).

**Approval.** A behaviour ships inside the mod (the bundled Nursery builds its module from source
at start), so the mod's content hash and approved permissions cover it: edit the module and the
mod is `modified`, off and without permissions until approved again ([below](#installing-and-updating-mods-implemented)).
A behaviour in a separate file, or in a pet package (`imperium.behaviour` in `pet.json`), is not
built, because nothing would bind its bytes to an approval yet.

The example is `mods/imperium-nursery/src/behaviour/wander.ts`, assembled with the 100-line
assembler beside it (`asm.ts`, no toolchain needed; any compiler that follows the rules works).
The Nursery's **Roaming** setting chooses it over the built-in roaming.

### Installing and updating mods (implemented)

`imperium mods install <git-url-or-folder> [--path <folder>] [--revision <rev>] [--sha256 <hex>]
[--yes]` and `imperium mods update <id> [--yes]` install a mod into `<config>/mods/<id>` and
update it from the source it was installed from (recorded in `.imperium-source.json`). Nothing in
the mod runs, and an install is a fetch (a shallow `git clone`, or a copy of a folder) like an
agent's `install_extension` ([above](#agents-manage-the-app-config-implemented)); the difference
is the user's approval:

1. The CLI asks the daemon to **inspect** the source (`mods.inspect`): the manifest's id, name,
   version, requested permissions and panels, the source and commit, and a **content hash**
   (SHA-256 over every file's path and bytes, not `.git` or Imperium's own `.imperium-*.json`).
2. It prints them, describing each permission, and asks `Install <name>? [y/N]`; without a
   terminal it refuses unless `--yes` was given. `--sha256` pins the hash a previous run showed.
3. It then calls `mods.install` with the hash and the approved permissions. The daemon fetches
   again and installs only if the content still has that hash and the manifest asks for nothing
   that was not approved, so a branch that moved in between, or a source that changes with the
   prompt, is refused. It never writes into a folder that is not that mod, and its staging
   folder has an unpredictable name made with `create_dir`.
4. **The approval lives in the daemon, not in the mod.** `<data>/mod-approvals.json`, keyed by
   mod id, holds the content hash, version, approved permissions, the approved source, and
   whether the user answered a prompt at a terminal; the mod's folder holds no approval (a
   `.imperium-approval.json` a mod writes is ignored). `mods.list` reports a mod with the
   permissions that are both in its manifest and approved. If its files no longer hash to the
   approved content (it was edited, or its manifest now asks for more) it is marked `modified`,
   has **no** permissions, and is off until the user turns it on; installing it again (after
   uninstalling) approves what is there. If the approvals file exists but cannot be read, every
   installed mod is treated that way (an absent file just means nothing was approved through
   this command). A mod approved with `--yes` and no terminal prompt is installed but **off**
   until the user turns it on in Settings → Mods; so is an update that adds permissions without
   a prompt (only an update that asks for nothing new keeps an earlier prompt's standing), and a
   `modified` mod stays off even if the app had saved it as on. Whether the answer came from a
   prompt (`interactive`) is stated by the CLI, which checks for a terminal; the daemon counts it
   only from a process that [may grant it](#who-may-grant-trust-and-approval-implemented) and
   otherwise installs the mod off and says so (`notes` in the result). The floor also asks about
   the command and about file-tool writes into `mod-approvals.json` and the installed mods
   (`<config>/mods`), but it reads command lines and is not a security boundary
   ([05](05-tools-and-isolation.md#permissions)). A mod without an approval record (copied in
   by hand, or installed by an agent) behaves as before.
5. **Update** reads the source from the approval record, not from the folder's
   `.imperium-source.json` (which a mod could rewrite), and refuses a source, folder or revision
   other than the approved one: to change where a mod comes from, uninstall it and install it
   afresh. It compares what the new version requests with what was approved for the installed
   one and prints the difference (`+` new, `-` no longer requested); when the hash changed it
   also says so, so new code under the same permissions is not silent. It asks again only when
   something was added, and installs nothing wider than what was approved; `--sha256` pins the
   hash to install; the previous folder is kept in `<data>/config-trash/`. A mod whose source
   gives the same hash is reported up to date. A mod without an approval record, or a bundled
   one, is not updated this way.
6. **The safety floor asks about `imperium mods install|update`**: an agent running it in a shell
   (with its own `--yes`) would approve its own code, so the person decides each time
   ([05](05-tools-and-isolation.md#permissions)). Paired phones cannot call `mods.*`.

The desktop app's install dialog (Settings → Mods → **Install a mod…**,
[07](07-desktop-ui.md#installing-a-mod-implemented)) is the same flow: it inspects the source,
shows the id, the source and commit, the staged hash and what the mod requests (permissions,
panels, commands, the app's window), and installs exactly that content through the app's own
connection on the local socket, which counts as an approval given at a prompt.

A mod's permissions only decide which data its frame may ask the desktop app for (above). They
are not agent tool permissions: a mod cannot call tools, widen a permission profile, or lower
the safety floor, and the user's approval at install does not change either. A mod installed this
way is on at once when the user approved it at a terminal prompt, like any installed mod; one
approved with `--yes`, or installed by an agent, stays opt-in in Settings → Mods.

### Rewriting hooks (implemented)

A `tool.after` hook may answer with `{"updated_output": "..."}` to replace the result the model
reads (see [replacing a result](#replacing-a-tool-result) below).

A `tool.before` hook may answer with `{"updated_input": {...}}` (an object: the tool's new
arguments, under the schema's names, as the hook received them in `tool_input`), and a
`prompt.submit` hook with `{"updated_prompt": "..."}`; a command prints it as JSON on stdout
(exit 0), an HTTP hook returns it as its answer. A block always wins and drops every rewrite.
Several hooks rewrite in order, each seeing the last one's result. The rules:

- **The rewritten call is a new call.** It runs again from the start through everything the
  model's own call goes through: an initiative review's tool limits, the agent's permission
  profile and local-files-only lock, the tool's own validation (a rewrite that does not parse
  fails as the model's would), the user's permission rules, the safety floor and its path rules,
  and approval. A pre-approval or "always allow" the original had does not carry over to a call
  the floor covers. So a rewrite can change or narrow a call and never gets one past a check.
- **The same tool.** `updated_input` replaces the arguments only; a hook cannot turn a call into
  another tool's (that would be a new call, and is not offered). A tool that is not a built-in
  or MCP tool (the agent's own delegation and planning tools) runs no `tool.before` hooks.
- **One round.** Hooks run again on the rewritten call but cannot rewrite it a second time (they
  can still block it), so hooks cannot loop.
- **Seen.** The transcript gets a notice with the arguments before and after, the approval and
  the tool's start line say `rewritten by a hook; the model asked with ...`, and the model is
  told its call was rewritten. A prompt rewrite is shown the same way (before and after) and the
  rewritten text is what the model reads.
- **Trust.** Only hooks from the user's own configuration may rewrite. A plugin an agent
  installed may still block, but its rewrites are ignored (and logged); so are rewrites from an
  event that is not `tool.before` or `prompt.submit`, an `updated_input` that is not an object,
  and one over 1 MiB. A repository's hooks never run ([stage 1](#hooks)). A plugin put in the
  config folder by hand (no install record) counts as the user's, as its hooks already run
  commands as the user.
- A hook that fails or times out leaves the call as it was.
- **Where a rewriting plugin may live.** `<config>/plugins` and the user's own
  `extensions.plugin_dirs`. An environment's configuration can add plugin folders too, but a
  plugin found only there may block and never rewrite. A `plugin_dirs` entry of the user's own
  **inside a repository a writer agent can modify gives that agent a rewriting plugin**: put
  those folders outside your projects. The safety floor makes a file tool's write into
  `<config>/plugins`, those folders and `<config>/mods` ask first (the folders are guarded by
  their resolved path as well as the one given, so a link or junction does not escape it);
  commands are read, not path-checked, so this is a guard against mistakes, not a boundary.

#### Replacing a tool result

A `tool.after` hook may answer with `{"updated_output": "..."}` (a string) in the same way, and
the model reads that in place of what the tool returned (a redacted or summarised result, say).
The call has already run, so nothing is re-checked: the replacement changes only the text the
model, the transcript and the tool's finish event carry. The rules:

- **Bounded.** A replacement is at most 64 KiB (`MAX_OUTPUT_REPLACEMENT_BYTES`). A longer one is
  **refused, not cut**: the result stays as the tool returned it and the refusal is logged. A
  blank or non-string `updated_output` is no replacement. (An HTTP hook's whole answer is also
  capped at 64 KiB.)
- **Chained.** Several hooks replace in order, each seeing the last one's result as its
  `tool_output`. The hooks see the result cut to 8,000 characters, so a hook cannot rely on
  seeing a long result whole.
- **Failure is kept.** A replacement changes the text only: a result that failed stays failed
  (`ok` is false in the finish event and the transcript) with the replacement as its text.
- **Large replacements are saved like any result.** The replacement then goes through the same
  check as a tool's own output (`harness.result_spill`, docs/03), so one past the agent's
  threshold is saved to a file and the model sees its preview and the path.
- **An echo is no replacement.** A hook that answers with the `tool_output` it was shown (cut
  to 8,000 characters) changes nothing; the full result is kept, not the cut copy.
- **Journalled.** A replacement adds a transcript notice (`A hook replaced the result of
  <tool>`) with the result before and after, each cut to 1,000 characters, like a rewritten call.
- **Trust.** The same as for rewrites: only hooks from the user's own configuration may replace;
  a plugin an agent installed may observe and never replace (its answer is ignored and logged),
  and `updated_output` from any other event is ignored.
- A hook that answers nothing, fails or times out leaves the result as it was. A `tool.after`
  hook cannot block: the call has run.

### Trusted main-context mods (implemented)

A mod may ask, in its `mod.json`, to run in the app's own window instead of a sandboxed frame
(`"main_context": true`), for speed or to extend the app itself. That is the one thing a
sandbox exists to stop, so the manifest alone never grants it:

- It is granted by `imperium mods install` or `update`. When the mod asks, the command prints
  the warning below, naming the content hash, and checks that it is running at a terminal and
  that the user **types** `trust <id>`; `--yes`, a missing terminal, or any other answer
  installs the mod in its sandbox. It is separate from the permission prompt and no flag
  answers it. The desktop's install dialog ([07](07-desktop-ui.md#installing-a-mod-implemented))
  grants it the same way: **Trust and install** after the same warning. Either way the
  daemon then raises the operating system's own confirmation ([below](#who-may-grant-trust-and-approval-implemented)).
- **What enforces that.** The terminal check and the typed answer are made by the CLI, which
  tells the daemon (`mods.install` with `trusted`). The daemon does not take its word: it grants
  trust only to a caller [it can tell is the user's own process](#who-may-grant-trust-and-approval-implemented).
- The confirmation is bound to the content hash and is kept in the daemon's approvals
  ([above](#installing-and-updating-mods-implemented)), not the mod's folder. A new version
  (`mods update`) asks again and is sandboxed unless the user types it again; a modified mod
  loses it (it is `modified`, with no permissions, and off); a mod without an approval record
  (copied in by hand, or installed by an agent's `install_extension`) is not trusted. An
  installed mod must sit in the folder named for its manifest id (`mods/<id>`, where
  `imperium mods install` puts it); another folder's mod is not listed, with a problem saying why
  and to rename the folder to the id, so it cannot ride on what an id earned, and the daemon
  still reads `mods/<id>` once for the hash and for the source it lists (a listing that is not
  that folder's is `modified`). **Migration:** a mod you copied in by hand under another folder
  name stops being listed; rename its folder to its `id` (mods installed by `imperium mods
  install` or an agent's `install_extension` already are).
  `mods.list` reports `main_context` (what the manifest asks) and `trusted`
  (what the user confirmed for these files, checked intact). A mod whose update newly asks for
  `main_context` is installed sandboxed: trusting it takes a fresh install.
- It is revocable: turning the mod off in Settings → Mods stops it (its panels, its commands and
  what it subscribed to through its context; a timer it started itself runs until the window
  reloads, since code in the window cannot be unloaded), and installing it again without
  confirming (afresh, or as an update of the same content) returns it to the sandbox. That
  reinstall, like an uninstall, an undo of either, or an agent's install of the same id, also
  forgets any confirmation the user gave for the id earlier in the daemon's run, so a trust
  record then written into the approvals file still needs the user's own confirmation to load. The app's first gate is `mayRunInMainContext`
  (`apps/desktop/src/settings/modTrust.ts`): asked, trusted, intact, and on.
- The warning says, in plain words: it runs inside the app's own window, where it can read and
  change everything the app can, including the daemon connection and its token, and act as
  the user; trust it only after reading its code; the confirmation is for exactly this content;
  a new version asks again.
- **The loader.** The app (`apps/desktop/src/mods/mainContext.ts`) loads a mod in its own window
  only when that gate holds, and only after the daemon vouches for it again **at load**:
  1. The app's native side (`mod_load_trusted`, in `src-tauri`, callable only from the app's own
     windows, for the daemon on this computer's local socket) calls `mods.load_trusted` with the
     id and the content hash `mods.list` reported (`sha256`, listed only while the files still
     have the approved hash). The daemon answers it only to the installed desktop app (an agent's
     command, a mod's page, a phone or a plain token holder get `permission denied`; a server
     `-32010`, `terminal_grant`).
  2. The daemon checks, from scratch and not from the listing: the approval record trusts this
     content with a confirmation the build honours (`os` in a release); the hash asked for is
     that content; `mods/<id>` still holds a mod of that id that asks for the main window; and
     the folder still hashes to it, reading the entry in the same pass. Then it raises the
     **operating system's prompt** for the id and hash, unless the user confirmed this content
     earlier in the same run of the daemon (at install, or at an earlier load) and the mod has
     not been installed, updated, uninstalled or restored since. If that happens while the
     prompt waits (each forget bumps a per-id generation the load captured before reading the
     record), the load is refused and nothing is remembered. Any failure is
     an error starting with `trust was not granted`, and nothing loads.
  3. It answers the entry module's source, the bytes it hashed. The native side keeps it and
     serves it on the `imperium-mod:` protocol at `/trusted/<id>/<sha256>.js`, for exactly that
     hash, until a later check of that mod fails or is refused, which drops it; every other path under `/trusted/` is a 404. The app's content security policy names
     only that path besides its own origin (`script-src 'self' imperium-mod://localhost/trusted/`
     and the `http(s)://imperium-mod.localhost/trusted/` form Windows uses), so a mod page on the
     protocol still cannot run in the window, and the module is shared (CORS) only with the app's
     own origin, so a sandboxed frame, whose origin is opaque, cannot fetch it.
  4. The app imports it, checks that it defines this mod's id, and activates it with the same
     context a frame gets (the same permission checks), answered directly; behaviours stay in
     frames (the window allows no `wasm-unsafe-eval`). It renders into its panels in the window.

  A trusted mod the daemon refuses at load does not run at all, in the window or in a frame,
  and Settings → Mods says why; mods that are not trusted keep running sandboxed, as before. A
  main-context mod's entry must be **self-contained**: the window has no import map, so bundle
  `@imperium/mod-sdk` into it (its `defineMod` behaves the same). The modules a window imported
  stay loaded until it reloads; each load is still checked again.

### Who may grant trust and approval (implemented)

`trusted` and `interactive` on `mods.install` are claims that a person answered at a terminal.
The daemon cannot see the terminal, so it does not rely on the claim: it checks **who is
asking**, using what the operating system says about the caller.

- **Chosen: the caller's process, not a daemon-owned prompt.** A prompt the daemon puts to the
  user would be answered over the same protocol (or shown on a screen) that anything holding
  the daemon's token can use, so it would only move the question to who may answer. What the
  daemon can observe about a caller is its process.
- On the local socket, the daemon learns the caller's process id from the operating system
  (`SO_PEERCRED` on Unix; `GetNamedPipeClientProcessId` on Windows). A grant is counted only if
  that process (1) is neither the daemon nor a **descendant** of it (the parent chain is
  walked), and (2) does not carry the `IMPERIUM_SPAWNED_BY_DAEMON` mark in its environment,
  which the daemon sets on every shell it starts for a tool call, a background command or a
  hook, in the OS sandbox and the container runner too, and which a child keeps when it detaches
  from its parent (an orphan has no daemon in its chain but keeps its environment). The mark is
  checked on the peer and on every ancestor walked.
- **What is refused.** The peer must still be in the process table, not a zombie or dead, and
  must have started no later than the moment its connection was accepted (so a reused process
  id is not mistaken for it). Beyond that it is refused only on evidence that an agent is behind
  it, by the rule the command line uses too
  ([05](05-tools-and-isolation.md), "Telling an agent's command from yours"): what cannot be read
  about it or its ancestors is no evidence. Any `sshd` among the peer and its ancestors is refused.
  The installed desktop app passes a start by a system service, and a daemon that an agent started
  makes no grant. This is a guard, not a boundary.
- A connection over loopback TCP has no process to ask about and never makes a grant (the CLI
  tries the local socket first). A paired phone and a mod frame cannot call `mods.*` at all. A
  peer reported as PID 0 (a process outside the daemon's PID namespace, such as the host's
  `sshd` forwarding into a container) is refused.
- **On a server** ([server mode](02-architecture.md#server-mode-implemented)) `trusted` is refused
  with `-32010` (`terminal_grant`, the message still starting with `trust was not granted`, so the
  CLI installs the mod in its sandbox) and `interactive` is dropped with a note, before any peer
  is looked at. The grant check itself (`peer::may_grant`, which takes the daemon's state) refuses
  every grant on a server too, so every caller inherits it.
- **Containers.** Inside a container a process can double-fork so that it is re-parented to the
  container's PID 1, which carries no mark and has no `sshd` above it, and the walk would pass. A
  daemon cannot detect that it runs in a container (Docker, Podman, distrobox and toolbox mount a
  fresh `/proc`, so its own `NSpid` line has one entry; and a WSL2 desktop is itself nested, so
  namespace identity does not tell either), so there is no structural rule: server mode, which
  the server image sets, is what refuses grants there. A desktop that runs the daemon in
  distrobox or toolbox without server mode has this gap; run the daemon on the host. No child
  subreaper is added to keep re-parented processes in the tree (it would take agents' commands'
  exit statuses).
- **When the check fails:** `trusted` is an error (`trust was not granted`, nothing installed);
  `interactive` is dropped, the mod installs off, and the result's `notes` say so. The result
  carries `interactive` and `trusted` as counted, and the CLI reports those, not what it sent.
- **What it is not.** An agent's shell running the CLI does not give a grant; an agent that
  detaches a process and clears its environment can. This is not a boundary against one that
  is trying to evade it: it talks to the daemon some other way, or acts through the user's
  desktop session. SSH is refused when the CLI runs in an SSH session (`sshd` is among its
  ancestors, which covers a plain `ssh localhost <command>`) and from a socket SSH forwards to
  the daemon (the peer is then `sshd` itself); a grant needs the machine's own terminal. That
  check is easy to sidestep: `ssh localhost tmux new -d ...` (or `mosh`, or anything that
  leaves a process that no longer descends from `sshd`) starts a process with no `sshd`
  ancestor, and it is caught only if its environment still carries the mark. The check does not
  depend on the agent being unable to read the token. Isolated tool tiers, the safety floor and the per-agent permission profiles remain the
  controls for the rest.
- **The stronger check (implemented for `trusted`).** The loader must not be built on the process
  check alone, so a `trusted` grant also needs the operating system's own confirmation. The daemon
  stages the mod first, then raises the prompt with the mod's id and content hash, and installs
  that staged copy only if it passes: polkit on Linux (its own action `org.imperium.mods.trust`,
  `auth_self`, packaged in the `.deb` and `.rpm`), Touch ID or the device password on macOS,
  Windows Hello on Windows. It is a window of the OS, not a call over the daemon's protocol, so
  whatever holds the daemon's token cannot answer it. Unlike a plugin approval, **an OS that
  offers no check grants nothing**: an unregistered polkit action (an AppImage or source build),
  no authentication agent, no Hello set up, or a platform without one all leave the mod installed
  in its sandbox, with the reason; so do a refusal, a cancel and a timeout. The error starts with
  `trust was not granted`, which is what makes the CLI fall back. The prompt shows the id and
  hash where the OS can show a reason (macOS, Windows); polkit takes no details, so its message
  is generic. Debug builds raise no prompt and record `dev`.
- **How it was confirmed is recorded.** The approval keeps `confirmed: "os" | "dev"`. A release
  daemon honours only `os`; a record from before the field, or `dev`, is untrusted there, so the
  user is asked again.
- **Residual risk, and how the loader closes it.** The approvals file (`mod-approvals.json`) is
  the user's own data: a process running as the same user can edit it directly and write
  `trusted` and `confirmed: "os"` itself, without any prompt, and `mods.list` then reports the
  mod as trusted. The grant check protects the grant path, not the file, so the loader does not
  rely on the file: `mods.load_trusted` re-checks the record and the folder's hash at load and
  raises the operating system's prompt again before the first load of each mod and content in a
  run of the daemon ([the loader](#trusted-main-context-mods-implemented)). A forged record
  therefore still needs the user's own confirmation, for that id and hash, before anything of
  the mod runs in the window; this holds after a reinstall too, since every install, update,
  uninstall or undo of the id forgets what the run remembered for it, and only a confirmed
  install remembers again. What remains: the confirmation is remembered in the daemon's
  memory for the rest of its run (while that install stands), so a mod confirmed once and then edited is caught by the hash
  check, not by a new prompt; the prompt shows no details under polkit; same-user input
  automation could click the prompt (a secure desktop or an input-authenticity check would
  close that); and a Windows job object (breakaway disallowed) or Linux
  `PR_SET_CHILD_SUBREAPER` for the detached-process gap above is still open.

Contribution points: new panels, modules placeable inside any panel
([layout](07-desktop-ui.md#modules-inside-panels)), extensions to any panel's slots, panel wrappers and
replacements ([panels](07-desktop-ui.md#panels)), status-bar items, message renderers (custom
rendering per content type), command-palette commands
([implemented](#palette-commands-implemented)), settings pages, themes (CSS tokens), and layout
presets. Trusted mods may opt into running in the main webview context for performance, with a
prominent warning at install time ([implemented](#trusted-main-context-mods-implemented)).

## Telemetry API

Available to mods (`telemetry:read`), the CLI (`imperium telemetry`), and external tools
(OpenTelemetry/OTLP export and a Prometheus endpoint, both off by default).

| Stream / metric            | Fields                                                                 |
| -------------------------- | ---------------------------------------------------------------------- |
| `call.started/completed`   | agent, model, source, prompt/cached/completion tokens, TTFT, tokens/sec, cost |
| `agent.*`, `task.*`        | lifecycle, depth, parent, budget used/remaining, status                |
| `runtime.*`                | load/unload, memory reserved vs measured, slot usage, health           |
| `hardware.sample`          | per-GPU VRAM/utilisation/temperature, RAM, CPU (configurable interval) |
| `tool.*`                   | tool, duration, outcome, permission decision                           |
| Ledger queries             | cost and tokens grouped by session, agent, model, endpoint, day        |

## Permissions model for extensions

Manifests declare permissions (`fs:read:<glob>`, `exec`, `net:<domain>`, `telemetry:read`,
`session:write`, `secrets:<name>`, ...). Users approve them at install and on change; the
daemon enforces them. Extensions are pinned by version and content hash; updates show a diff of
requested permissions. For UI mods the approval, the hash check and the update diff are built
([above](#installing-and-updating-mods-implemented)); the plugin manifest's permissions are not.
 is ignored with one notice per file. The front matter is read as the YAML subset
  these files use (plain, quoted and block scalars, block and inline lists); malformed YAML skips
  the file with a notice.
- **Sources, lowest precedence first, by name:** plugins' `agents/`, the user's
  `<config>/agents/`, the project's `.claude/agents/`, the project's `.imperium/agents/` (a
  later source replaces an earlier agent of the same name; two files of one folder with one name
  keep the first by path). Files are found up to three folders deep, `.md` only, at most 64 KiB.
- **Workflow packs' agents are namespaced.** A pack's `agents/` folder (origin `pack:<name>`,
  lowest precedence of all) is an agent source whose agents are named like its skills: with the
  manifest's `skills_prefix` they are `<prefix>:<name>` (Imperium Doctrine's 14 agents:
  `doctrine:critic`, `doctrine:implementer`, ...). `spawn_agent` accepts the full name, and the
  bare name while exactly one agent has it: a user's or project's `critic` wins `critic` and
  leaves `doctrine:critic` reachable by its full name; a bare name shared by several namespaced
  agents finds none. The root's index lists full names. A pack without a prefix has bare names.
- **`skills` are preloaded.** Each skill an agent file lists is loaded when the session loads
  the agent (a pack's skills through the pack's skill loader, served as the `leaf` role is
  served, so what is for the root agent only is refused) and its text follows the file's body
  under `## Preloaded skill: <name>`, so it is in the agent's first request. A skill that cannot
  be loaded is left out with a notice.
- **Project files are repository content.** A project's agent files are read only when the
  project is in `mcp.trusted_projects`, the same trust that starts a project's `.mcp.json`
  servers ([10](10-configuration.md)); otherwise one notice per folder says how many files
  were not loaded. A symbolic link as or above a project's agents folder, or as an agent file, is skipped, as is anything but a regular file.
- **Delegating.** The root's prompt lists each agent's name and the first line of its
  description (at most 40 agents, and no body), with how to use them: `spawn_agent` takes
  `agent` (the name). The subagent runs with the file's body after its own base instructions.
  Everything else about `spawn_agent` is unchanged (`access`, `effort`, `knowledge`, tiers and
  tags); `single_call` cannot be combined with `agent`. An unknown name fails the call and lists
  the defined names.
- **`tools` narrows, never widens.** The subagent is offered the tools that are in both the
  file's list and the delegator's own tools at that moment; a name that matches none of them is
  left out with a notice, and a file whose names all miss gets no tools. Claude Code's names map
  to Imperium's (`Bash` is `run_command`, `command_output` and `command_stop`; `Read`, `Write`,
  `Edit` and `MultiEdit`, `LS`, `Glob`, `Grep`, `WebFetch` and `WebSearch` to their equivalents).
  A call to a tool outside the list is refused where calls run, as well as left out of the list.
  Left out, `tools` gives what any subagent of the session has. A resumed named agent
  (`resume_agent`, after a restart too) and a task retried on a stronger route keep the same
  instructions and tool list.
- **A file never grants a permission.** Permission rules (deny over ask over allow), the safety
  floor, plan mode, the agent's permission profile and MCP and plugin allowlists are applied to
  every call of a named agent exactly as to any subagent's: the file's tool list is only a
  further filter in front of them.
- **`tier`.** The capability tier the agent wants: `economy`, `specialist` or `frontier` (any
  case; they are the routing tiers basic, standard and frontier). The task is routed to the best
  available model of at least that tier, on top of the call's own tier, location and rules. It
  wins over `model` in the same file. Like `model` it is a preference: when no model of the tier
  is available, or the value is not one of the three, the task is routed normally and a notice
  says why; the spawn never fails. A `model` on the call overrides both.
- **Claude aliases.** For agent files written for Claude Code, with no `tier`, a `model` of
  `haiku`, `sonnet` or `opus` (or a `claude-` id with one of them in its name, such as
  `claude-sonnet-4-5` or the older `claude-3-5-sonnet-20241022`; any case) stands for the economy, specialist or frontier tier. A model table row with exactly
  that id still routes by name.
- **`model`.** A named model is never replaced. `inherit` is the delegating agent's model; a model
  id or spec is taken as `spawn_agent`'s `model` is. When it is not available, or does not meet
  what the task requires (the call's or a rule's tier, location and capabilities), no subagent
  starts: the delegating agent is told the model, the reason and which models are available.
  `inherit` that does not meet them is routed normally with a notice, except that a local
  session model is never swapped for a hosted one (the call fails in the same way). `model` on
  the call overrides the file; with neither, ordinary routing applies.
- **Clients.** `mcp.list` results carry `agents` (name, description, origin, path, tools, model)
  for the user's and enabled plugins' agents (protocol 0.42); a project's are loaded per session, for
  trusted projects only. `imperium agents list` prints them. The desktop's Connectors window has an
  *Agents* tab to list, view, create, edit and delete the user's and a project's files ([07](07-desktop-ui.md#connectors-implemented)),
  through `agent_files.list`, `agent_files.save` and `agent_files.delete` (protocol 0.84). Listing is open to every
  client but a paired phone, as `mcp.list` is, and shows a project's files with `loaded` false until the folder is in
  `mcp.trusted_projects`, so the app can say that sessions skip them. Saving and deleting are the user's own
  calls (`-32005` to an agent's command, a mod's page, a paired phone or a plain token holder, and to
  everyone on a server, where nobody makes grants): an agent file shapes what a subagent is told and may use. A save is checked as a session would read
  the file (front matter, kebab-case name, description, instructions, at most 64 KiB, no other file of the
  folder with the name) and answers `saved: false` with the problems, writing nothing; the write is a sibling
  file renamed over the target. Only the user's `agents` folder and a project's `.claude/agents` and
  `.imperium/agents` can be written, file names are plain (up to three folders deep, ending in `.md`), and
  nothing is listed, written or removed through a symbolic link or over anything but a regular file (a symlinked
  agent file in the user's own `agents` folder still loads in sessions, but is not listed, so the app cannot
  edit or delete it). The temporary file of a save has a unique name and is created without following a link.
  Windows device names (`con`, `nul`, `com1`, ...) and names ending in a dot are refused for writing; a file
  already so named is listed with `editable: false`. Editing a project's file does not trust the folder.

### Skill front matter and bundled files

A skill's `SKILL.md` front matter is read as the YAML subset skills use: top-level `key: value`
lines whose value is a plain, quoted (with escapes) or block scalar (`|`, `>`, such as
`description: >-`), a block list (`- item`) or a one-line inline list (`[a, b]`, split on commas).
It is not full YAML: an indented mapping under a key is read as one text, and anchors, tags and
multiple documents are not understood. A list is joined into one text with a comma and a space between items, and a `name`,
`description` or `when_to_use` that starts with `[` is kept as written (`description: [WIP] foo`).
If a skill's front matter is not that subset the loader falls back to reading flat `key: value`
lines, so one odd line never drops a skill. Claude Code is the reference for what each field means. A field Imperium does not act on is
reported once per skill (`front matter field(s) ... are not supported and ignored`).

| Field | Status |
| ----- | ------ |
| `name` (defaults to the folder name), `description` (required), `when_to_use` | Supported: shown in the skill index |
| `license`, `compatibility`, `metadata`, `version` | Read and ignored without a report: they only describe the skill |
| `allowed-tools` (a list, or a string separated by commas or spaces) | Supported, as a limit: while the skill is active the agent may use only the tools it lists ([invoking skills](#invoking-skills-and-their-tool-limits-implemented)) |
| `disable-model-invocation: true` | Supported: the skill is left out of the model's index, and its instructions are not in the system prompt even when it is eager (`extensions.eager`, or `extensions.lazy = false`); `load_skill` refuses it; the user may still invoke it as `/<skill>` |
| `user-invocable: false` | Supported: the skill is not offered or run as `/<skill>`; the model may still load it |
| `argument-hint` | Supported: shown when the desktop composer completes `/<skill>` |
| `model`, `context`, `agent`, `hooks` | Reported and not honoured |

A flag that is neither `true` nor `false` keeps its default and is reported.

Other behaviour, each covered by the conformance tests in `crates/imperium-extensions/tests`
(`skill_conformance.rs`, over the Imperium Doctrine plugin's skills and synthetic skills that use
the layout of public skills):

- A plugin's skill is `<plugin>:<skill>` and its bare name works while no other skill has it; a
  clash by full name keeps the first and reports the folder and origin that won. This applies to
  user, project and plugin skills alike; the same folder reached through two sources is not a
  clash. A skill an agent carries (its own skill folder) also yields to any skill that has its
  bare name, whatever that skill's namespace.
- `${CLAUDE_PLUGIN_ROOT}` (plugin and pack skills only) and `${CLAUDE_SKILL_DIR}` expand in the
  body and in every text resource file.
- Bundled files are listed after the instructions up to three folders deep (hidden entries and
  symbolic links left out, at most 60 entries and then a count of the rest, "or more" once the
  walk stopped at 600 entries) and every file inside the skill folder loads with `load_skill`'s
  `file`; a file that is not text says so and gives its path, so a script can use it.
- A symbolic link is never followed: `SKILL.md` or a bundled file that is a link, or that is
  reached through a linked folder (a junction on Windows) leading outside the skill folder, is
  refused, so a project skill cannot read `~/.ssh` or another file on the machine through a link.
- Public skills whose licence does not allow copying are not stored in the repository: the
  `Skill corpus (network)` workflow clones the public skills repository and runs the same loader
  checks over it.

### Invoking skills and their tool limits (implemented)

A skill is invoked by name, with Claude Code's semantics as the reference:

- **By the model**, with `load_skill` (see [lazy skills](#lazy-skills-and-plugins-implemented)). A
  skill with `disable-model-invocation: true` is not in the model's index and its instructions
  are not in the system prompt, in every loading mode (eager or lazy), and `load_skill` refuses
  it (`invoked only by the user`) unless the user already invoked it in that conversation.
- **By the user**, by sending `/<skill> [arguments]` (or `/<plugin>:<skill>`; a plugin skill's
  bare name works while no other skill has it) as a message that starts a turn: in
  `imperium chat`, in a headless `imperium run` (its `--task`; the run has only the skills of
  its `--plugin-dir` folders, see [03](03-agent-engine.md#running-evals-through-the-harness-implemented)),
  and in the desktop composer, where `/` completes the built-in commands and the session's skills
  (`session.skills`). The daemon replaces the message with the line the user typed, then the
  skill's instructions with the arguments filled in: `$ARGUMENTS` is everything after the name,
  `$ARGUMENTS[N]` and its shorthand `$N` the N-th argument from 0 (quotes group words, as in a
  shell), an indexed placeholder with no argument stays as written, and when no placeholder took
  the arguments they follow as `ARGUMENTS: <arguments>`. The skill then counts as loaded in the
  root agent's conversation. A skill with `user-invocable: false` is not offered, and its
  `/<skill>` is sent as written. A skill comes before a command file (`commands/<name>.md`) of the
  same name. A `/<skill>` steered into a running turn is plain text: it is expanded only when it
  starts a turn (the desktop composer always queues one).
- **Only the user's own message.** A `/<skill>` or `/<command>` is expanded only in a message
  the user typed: `session.send` with `typed: true`, which `imperium chat`, the desktop composer
  and a headless run's `--task` set; a paired phone client may set it when a person typed the
  text. `session.compare` takes the same `typed` for the message it sends to every branch
  (`imperium chat`'s `/compare` and the desktop set it); `session.branch` sends no message (the
  branch's prompt comes back to the client, which sends it with `session.send`). Text an agent
  or the daemon wrote reaches the model as written, even when it starts with `/`: the brief of
  a session an agent starts (`start_session`), an initiative suggestion, a message to a
  persistent or project agent, the prompt of `imperium mcp-serve`'s `start_session` and
  `send_message`, a built-in command's prompt, and any `session.send` or `session.compare`
  without `typed`. Clients older than protocol 0.87 send no `typed`, so their `/<command>` and
  `/<skill>` messages reach the model as written. Such a message invokes no skill, marks none loaded and brings
  no limit, so an agent cannot reach a user-only skill by writing its name. The flag travels with
  the queued message (`user_typed`), so a message that waits in the queue, or across a restart,
  keeps its origin.
- **Built-in commands keep their names.** A slash command Imperium's clients run themselves
  (`/init`, `/code-review`, `/security-review`, and `imperium chat`'s `/model`, `/compact`,
  `/diff` and the others) is never a skill: a skill with that bare name is reached only as
  `/<plugin>:<skill>`, and is not offered for completion. This differs from Claude Code, where
  a user's skill replaces a built-in command of its name.

**`allowed-tools` only narrows.** Claude Code uses a skill's `allowed-tools` to let the listed
tools run without asking; Imperium never lets a skill's own file grant a permission, so it uses
the list the other way round. While the skill is active, a tool it does not list is refused
(`<tool> is not allowed while the skill <skill> is active (its allowed-tools: ...)`); a tool it
lists is still judged like any other call, by the agent's permission profile, the permission
rules, the safety floor and approval.

- **Active** means what it does for Claude Code's grant: from the moment the skill is invoked (by
  `load_skill`, including a second call for a skill already loaded, or by the user's `/<skill>`)
  until the end of that turn. The next turn starts with every tool available. The limit belongs
  to the agent that invoked the skill; a subagent it starts has its own tools. An eager skill is
  never invoked and limits nothing.
- **Several skills** active in one turn each narrow: a call must be allowed by every one of
  them, so loading another skill never widens the list. `load_skill` itself is never refused.
- **Names.** Claude Code's tool names map to Imperium's (`Bash` is `run_command`,
  `command_output` and `command_stop`; `Read` is `read_file`; `Write`, `Edit`, `Glob`, `Grep`,
  `LS`, `WebFetch`, `WebSearch`, `Task`, `TodoWrite`, `AskUserQuestion`), and Imperium's own names
  and `*` patterns (`mcp__docs_*`) work as written.
- **Patterns.** `Bash(git diff *)` (or the older `Bash(git diff:*)`) allows only the commands it
  matches: `*` stands for any text and a pattern ending in a space and `*` also matches its prefix alone.
  The line is split and judged as the permission rules split and judge it: every command of a
  compound line must match, and a line with command substitution or output redirection into a
  file matches nothing. Only a redirect that merges or discards output (`2>&1`, `>/dev/null`,
  `2>nul`, `>NUL`) and stands as a whole token is ignored; `git status >nul.txt` or
  `git status >/dev/null/../x` writes a file and matches nothing. A path pattern (`Read(./src/**)`, `Edit(docs/*.md)`) is matched
  as a permission rule's pattern is. A pattern on a tool whose call has no command or path to
  check (`WebFetch(domain:...)`, or `Grep(...)` with no path) allows nothing.

### MCP prompts as slash commands (implemented)

A connected MCP server that offers prompts makes each one a slash command, with Claude Code as
the reference: `/mcp__<server>__<prompt> [arguments]` (the server and prompt names with
characters a model API rejects replaced by `_`, the whole name cut at 64 characters).

- **Listing.** When a server connects, its `prompts/list` is read page by page (at most 20 pages,
  200 prompts per server, 32 arguments per prompt, descriptions cut at 300 characters); a prompt
  with no name, or whose command name an earlier prompt has, is left out, as is one that would
  lose a required argument (to an unusable name or the 32-argument cap), and a listing that fails
  costs the commands, not the server. The list is read once per session start, so a server that
  changes its prompts needs a reconnect. `session.skills` returns them beside the skills, each
  with `kind: "mcp_prompt"`, `origin: "mcp:<server>"` and the declared arguments as its hint
  (`<required> [optional]`); the desktop `/` picker shows them after
  the skills, found by the full name or by the prompt's own name (`rev` finds
  `mcp__docs__review`).
- **Invoking.** The message is sent as written, as for a skill, and as for a skill only a message
  the user typed (`session.send` with `typed: true`) invokes a prompt: a message an agent or the
  daemon wrote that starts with `/mcp__...` reaches the model as written, and the server is not
  asked for anything. The words after the name (quotes
  group words, as in a shell) fill the prompt's declared arguments in order, then the daemon calls
  `prompts/get`. A missing required argument, more words than the prompt declares, or an argument
  over 10,000 characters is refused with a notice that names the argument and the usage
  (`/mcp__docs__review <path> [depth]`) before anything is sent to the server or the model. The
  messages `prompts/get` returns become the user's turn: the line the user typed, then the server's
  text. When the server refuses, the notice shows its error cut to 500 characters, and no turn
  starts.
- **Untrusted.** What the server returns is data from outside, framed like everything else an MCP
  server returns (the same `<mcp-prompt server=... name=...>` frame, a closing tag inside the text
  cannot end it, at most 60,000 characters). The frame's header says the user chose to run the
  prompt, so it describes the task, but it is the server's text, not the user's: it cannot
  approve a tool call, change a permission or speak for the user. An embedded resource is labelled
  as server content; an image or audio block is described, not shown. Nothing in the prompt runs
  by itself: a tool it names is called only if the model calls it, through the usual permission
  profile, rules, safety floor and approval. A `prompt.submit` hook sees the framed turn and may
  rewrite or block it like any other.
- **Precedence.** A built-in slash command keeps its name, then a skill the user may invoke (a
  skill named `mcp__docs__review` is invoked instead of that prompt, which is then not offered;
  one marked `user-invocable: false` is passed over, and the prompt keeps the name), then the
  prompt, then a command file. When two servers' prompts end up with one command name after
  cleaning and the cut (`a.b` and `a_b`), the first server's keeps it and the other is not
  offered.
- **Names.** A prompt or argument whose name is over 128 characters is left out, not cut, and
  listing stops asking for pages once 200 prompts are held.

Not built: prompts that change while a server is connected (`notifications/prompts/list_changed`),
`name=value` arguments, and completion of an argument's value (`completion/complete`).

### Lazy skills and plugins (implemented)

Only each skill's and plugin's name and short description are loaded up front; the rest loads
when an agent first uses it, keeping context and start-up cost low.

- **Index.** The system prompt holds one line per skill (`- name: description (use when:
  hint)`) and one per plugin with MCP servers (`- name: description (servers: ...)`), with how
  to load them. No skill body is read and no plugin server starts when a session opens.
- **Skills.** `load_skill` returns a skill's instructions, once per agent conversation: a
  second call says the skill is already loaded. Each first load is journalled as
  `extension_loaded` (`kind: skill`). A compaction that summarises the conversation forgets
  the agent's loaded skills, so they can be loaded again.
- **Plugins.** `activate_plugin` (offered for the whole session when some plugin is inactive at
  its start) starts the plugin's MCP servers for the session; their tools are offered from the
  agent's next model call, appended to the end of the list, as
  `mcp__<plugin>_<server>__<tool>`, to every agent of the session. Activation is journalled
  as `extension_loaded` (`kind: plugin`, with the tools it added). A plugin whose servers all
  fail is not activated and can be tried again. `activate_plugin` stays offered for the whole
  session (it answers "already active" once every plugin is). Whether it is offered is decided
  once, when the session first builds its tool list, so a session resumed after every plugin is
  active lists no `activate_plugin` and its first request misses the provider's prompt cache
  once. With `harness.tool_loading` on the tool list does not change at all, and an activated
  plugin's tools join the agent's universe at once but are found with `tool_search` and run with
  `call_tool` instead of appearing in the list
  ([reactive tool loading](03-agent-engine.md#reactive-tool-loading-implemented)).
- **Resume.** A resumed session replays its journal: plugins it had activated start again
  before the first turn, and skills an agent had loaded (since its last compaction) are not
  loaded twice.
- **Hooks are eager.** Plugin and user hooks are active from the session's start, whatever
  `extensions.lazy` says: a `tool.before` or `prompt.submit` hook can be a security check that
  must see every call, and hooks cost no context and run nothing until their event.
  Slash commands are expanded by the daemon, never shown to the model, so they need no index.
- **Eager loading.** `extensions.eager` names skills and plugins to load up front (an eager
  skill's instructions are in the system prompt, except a `disable-model-invocation` skill's; an eager plugin's servers start with the
  session); `extensions.lazy = false` makes everything eager ([10](10-configuration.md)).
- **Cost.** Context breakdowns count the index as `system_skills` ("Skill and plugin index"),
  loaded skill instructions (eager ones and `load_skill` results) as `skills_loaded`, and
  activated plugins' tool definitions as `tools_plugins`
  ([03](03-agent-engine.md#context-management)).

```toml
[extensions]
lazy = true                 # the default
eager = ["house-style"]     # always loaded
```

## Agents manage the app config (implemented)

Agents add to the user's own Imperium config through three tools the daemon runs, so they work
in every session, whether or not it is in an environment's folders: they never write through the
session's file tools.

| Tool | Does | Without a rule |
| --- | --- | --- |
| `set_model_card(model, card)` | Writes a model's card (a model table id or a local model id; `null` clears it) to the app settings file, as the model dialog does, and applies it at once ([10](10-configuration.md#model-cards)) | Runs |
| `install_extension(kind, source, revision?, path?)` | Installs a `skill`, `plugin`, or `mod` from a git URL (`https://`, `ssh://`, `git@host:path`, `file://`) at a branch, tag, or commit, or from a folder on this machine (relative to the session's folder); `path` picks a folder inside the source. A `plugin` may instead be `name@marketplace`, a plugin of a [marketplace](#plugin-marketplaces) the user added (see "A marketplace plugin by name", below) | Asks, every time, in every permission mode; the question names the kind and the source |
| `uninstall_extension(kind, name)` | Moves an installed skill, plugin, or mod out of the config folder | Asks, every time, in every permission mode; the question names the kind and the name |

**An agent never installs an extension without the user's explicit approval.** The two tools
that add or remove an extension (`install_extension` and `uninstall_extension`, the only agent
tools that do, mods and `name@marketplace` plugins included) are the tool provider's
`always_asks` ([05](05-tools-and-isolation.md#permissions)): the user is asked afresh for each
call, in every permission mode, `auto` and `full` included, past the auto classifier, whatever
allow rule or "allow for this session" exists, and no "always allow" rule is offered. A
`deny` rule (or plan mode) still refuses the call outright. Of the agent tools, only these two
add or remove an extension; `set_model_card` writes a model's card only. Other routes exist, and
what guards them is exact and less than a wall:

- **Refused** (not asked): the file tools (`write_file`, `edit_file`) refuse any write to
  `<config>/skills`, `agents`, `commands`, `mods`, `plugins` and `personalities`, to
  `<config>/config.toml`, `models.toml` (a full settings layer: hooks, MCP servers, plugin folders)
  and `connectors.json` (an entry of a catalogue connector's id replaces its command), to the
  approval records in `<data>` (`skill-installs.json`, `plugin-installs.json`,
  `mod-approvals.json`: unsigned, so a write would be an approval) and into the user's own
  `extensions.plugin_dirs` (plugins there skip the load-time gate). The policy refuses in every
  mode, before anyone is asked (`Refusal::Configuration`), whatever a rule or an answer says, and
  the file tool refuses again as a backstop; the refusal tells the agent to use
  `install_extension`, or to ask the user to change the config in the app. Only these paths are
  listed, not the whole config folder, because on macOS the config and data folders are one folder
  that also holds the workspaces and worktrees. The list is process-wide and de-duplicated, and
  paths are compared folded both ways for case, as the workspace compares its configuration files.
- **Also refused, in `<data>`:** `devices.json`, `environments.json`, `initiative.json`,
  `schedules/` and `config-changes.json`, the daemon's own state that it reads back as trusted.
- **Asked, every time, in every mode** (the safety floor, non-sticky, past the auto classifier and
  any allow rule; a `deny` rule refuses): a file-tool write to a project's own extension files,
  `.imperium/` or `.claude/` `skills`, `commands` and `agents`, `.mcp.json`, and
  `.imperium/config.toml` or `config.local.toml`, and a plugin's code-running parts wherever its
  folder is (`hooks/hooks.json` and anything in a `.claude-plugin` folder), matched by name with
  the workspace's folding and with `.` and `..` tidied lexically, and judged on the path the call
  resolves to. Unlike an agent's install, these project files are asked about but **not**
  withheld until the desktop app approves them: a skill, command or agent a project holds loads
  as repository content the user chose to open (agents only for a trusted project), and an
  `.imperium/config.toml` or `.mcp.json` the user lets an agent write takes effect as it always
  did. A project's skills or commands folder reached through a symbolic link is not loaded. The
  daemon marks such a request, and any install or removal, `user_only` on the `permission_requested`
  event (additive, protocol 0.65), from its own judgement of the resolved path, and the
  `imperium mcp-serve` harness refuses to answer a request carrying it (it reads the flag, not
  the summary, which holds the model's spelling of the path). Plugin folders an environment's
  merged settings list are registered as refused at daemon start, whenever the environments
  change and whenever the daemon replaces its settings, as well as when a session loads. Today no
  in-process settings change touches `mcp.trusted_projects` or `extensions.plugin_dirs`: those take
  effect when the daemon restarts, which is guarded at start; the re-run on replacement keeps a
  future live change guarded at once. The name rule
  above also covers the gap before that. The same rule asks for writes to the daemon's other records in `<data>` (`plugin-migration.json`,
  `marketplaces.json`), the pinned packs and the marketplace clones.
  **Warning on `extensions.plugin_dirs`:** every folder listed there, in the user's settings or
  added by a trusted project's `.imperium/config.toml` for an environment, blocks agent writes
  under it, so a broad folder (a whole repository, a home folder) blocks agent writes to
  everything below it. List the folder that holds plugins, nothing wider.
- **Residual, not closed here:** these are guards on the file tools, not a boundary. Under the
  `policy` isolation tier (the default where the OS sandbox is not available, such as Windows;
  see [the default tier](05-tools-and-isolation.md#the-default-tier)), in `full` mode or with
  an allow rule, an agent's `run_command` runs with the user's own rights, so it can still write
  those paths or reach the daemon's local socket; only the OS and container isolation tiers close that. An MCP or plugin tool that writes
  files is outside the file tools and is judged by its own approval, not these lists. And the
  install question is answered by any client holding the daemon's token, the user's own CLI
  included: only the `imperium mcp-serve` harness refuses to.
- **Residual, remote workspaces:** for a session on a remote runtime (SSH, WSL, container) the
  daemon names a path lexically (`locate_remote` tidies `.` and `..` and, for WSL, converts the
  drive spelling) and cannot resolve links or the remote file system's case folding. A respelled
  path there (through a symbolic link, or in another case on a case-folding remote) can miss the
  `user_only` marking. This is accepted: remote files are not loaded as the local daemon's own
  extensions, so the remote's own configuration and approvals govern them.

The install question is a session approval, which any client connected to the session can answer;
it does not count as the desktop app's approval, so it is kept apart from the next rule. The
`imperium mcp-serve` harness refuses to answer it ([20](20-claude-harness.md)).

**What an agent installs is withheld until the desktop app approves it.** A plugin or skill an
agent installs is recorded with `origin = agent` and no approval, and the load-time gate (below)
withholds it from every session, with or without hooks, servers or harnesses, until the user approves it in
the Imperium desktop app (Plugins, Installed) from the preview of its folder
(`plugins.inspect_folder`, with `kind: "skill"` for a skill) through the same identity-checked
challenge as any plugin approval. The install question and the desktop approval are two steps on
purpose: only the desktop path proves who answered (the local socket, the installed app's own
process, a challenge bound to the content, the OS presence check); one answer to a session
question could be given by a paired phone or the CLI, so it is not taken for it.

Each tool is its own permission key, so `[permissions]` rules (global or per environment) allow,
ask about, or deny it ([05](05-tools-and-isolation.md#rules)):

```toml
[permissions]
rules = [
  { tool = "install_extension", action = "ask" },
  { tool = "uninstall_extension", action = "deny" },
]
```

**Installing runs nothing.** A git source is cloned with `git clone` (shallow, no submodules, no
Git LFS downloads, no prompts, the `ext::` transport refused, five-minute limit); a folder is
copied. Either way `.git` and symbolic links are left out, the copy is limited to 256 MiB, and the
result must be the kind asked for (`SKILL.md` with a description, `.claude-plugin/plugin.json`
that loads, or a valid `mod.json`). It lands in `<config>/skills/<name>`, `<config>/plugins/<name>`
or `<config>/mods/<id>`, never over an existing one, and no install script, build, or hook runs.
After that, a skill or plugin is withheld until the user approves it in the desktop app (see
above); once approved, skills are listed in the index of new sessions and load when
an agent first uses them ([lazy loading](#lazy-skills-and-plugins-implemented)); a mod an agent
installed is opt-in in Settings → Mods, like the bundled ones. Imperium has no extension
registry yet, so a bare name is refused (`name@marketplace` is not a bare name: see below).

**A marketplace plugin by name.** `install_extension` with `kind = "plugin"` and `source =
"name@marketplace"` (a name, an `@`, a marketplace the user added, the official one included;
when a marketplace of that name is added it wins over a folder of that spelling in the session's
folder, which `./x@y` reaches instead; the result text says which was used; `path` is refused) installs a plugin of that
marketplace the way `plugins.install` does: it fetches the plugin into a staging folder, writes
its marketplace entry beside it, hashes it, and installs it exclusively into
`<config>/plugins/<name>`. Nothing runs, and no person saw its trust prompt, so the record is
`origin = agent` with the marketplace's commit and **no approval**: a plugin with hooks or MCP
servers is **withheld and unapproved** until the user approves it in the desktop app (the gate
does this; the install does not add it to `extensions.disabled_plugins`, so there is nothing
for `config.undo` to take off), and one with neither is withheld too (an agent's plugin loads only
once approved, with code or without). The `revision` argument
applies to a plugin in its own git repository, as for `plugins.inspect`. The change is
journalled with the session, and the agent is told when the plugin is withheld. An agent cannot
approve: that needs the desktop app's native dialog and the OS presence check ([who may
approve](plans/plugin-marketplace.md#who-may-approve)).

**A plugin with hooks, MCP servers or Ratio harnesses installs turned off.** Its hooks are active from a session's
start, and an agent's `activate_plugin` would start its servers: downloaded code running as the
user with no approval, which is the same as the install running it. So the install adds the
plugin to `extensions.disabled_plugins` and tells the agent so. A disabled plugin is not offered
to sessions, `activate_plugin` cannot start it, and nothing in it runs until the user turns it on
in Connectors (a setting the daemon reads at start, so it applies after a restart), and, since the
load-time gate, is withheld until it is approved in the desktop app (a plugin installed from a git URL
or folder is approved there from the preview of its folder, `plugins.inspect_folder`), where its
source (URL, commit, and the installing session) is shown. A plugin
with neither (skills and commands only) is withheld too until approved, being an agent's. Agent-installed plugins also never
read the daemon's environment through `${VAR}` in `.mcp.json` (see [Compatibility](#compatibility-with-existing-formats)),
even after the user turns them on. Plugins agents installed before this change and that are
already enabled stay enabled; only their `${VAR}` expansion tightens.

**Skills an agent installed (protocol 0.65).** An installed skill lands in `<config>/skills/<name>`
and is recorded in `<data>/skill-installs.json` (by canonical folder path: name, `origin = agent`,
source, content hash, optional approval; the hash is the plugin gate's, over the folder without
`.git` and `.imperium-source.json`). The skill gate (`skill_records::gate`) runs at each session
start: a skill folder an agent installed (a record with `origin = agent`, or a provenance file
naming a session, which also covers skills installed before this record existed) loads only with
an approval the build honours whose hash equals what is there now, and is otherwise dropped
whole and reported in the session's notices; `mcp.list` still lists it, with `withheld_reason`,
so the desktop can offer Approve. The user's own skills (no record, no provenance file) load as
before. An approved agent skill is loaded **after** every project and plugin skill (origin
`agent`), and the first skill of a name wins, so an agent-installed skill can never shadow a
user, project or plugin skill of the same name. Approving uses `plugins.inspect_folder`,
`plugins.approval_challenge` and `plugins.approve` with `kind: "skill"` (the folder is
`<config>/skills/<name>`; the digest an approval is bound to is one constant, since a skill runs
nothing), so every identity check, the presence check and the Windows check 7 apply unchanged.

**Migration.** Nothing an agent installed keeps an approval it did not get from the user in the
desktop app. The first daemon start with this release does not carry over an approval for any
plugin an agent installed (`origin = agent`). A store written by an earlier version already
holds `carried-over` approvals for some agent plugins, with code or without; the gate does not
honour a `carried-over` approval on an `origin = agent` record (reason: `an agent installed it
and an earlier version carried it over without asking you`), so those plugins are withheld too. A
folder an agent installed that has no record at all (its provenance file names a session) is
withheld, code or not. The skill gate withholds every skill whose provenance file names a
session. All stay withheld until the user approves them in the desktop app (Plugins, Installed),
with the reason in the session's notices and in `plugins.list` and `mcp.list`. Uninstalling an
agent's skill, or undoing its install, removes its record.

**Provenance.** Each install writes `.imperium-source.json` into its folder: `kind` (`git` or
`path`), `location` (the URL or folder), `revision` (the commit installed) and `requested` (the
branch or tag asked for), `subdir`, `installed_at_unix_ms`, and the `session_id` of the agent.
`mods.list` and `mcp.list` report it as `installed_from` on each mod, plugin, and skill, and the
desktop shows it in Settings → Mods and the Connectors window.

**Change journal and undo.** Every change is appended to `<data>/config-changes.json` (the
newest 1,000 are kept) with an id, the time, the session, a summary, and what undo needs: a
card's `before` and `after` (what the app settings file held), or an extension's folder and
source (and for a removal, where its folder was kept, `<data>/config-trash/`). `config.changes`
lists them newest first and `config.undo { id }` reverses one: a card goes back to what it was
(refused if it was edited since), an install is removed (only if its folder still records the
same source; a plugin is also taken off `extensions.disabled_plugins`), and a removed extension
is put back (refused if something of that name was installed since). Settings → *Changes by
agents* and `imperium config changes` / `imperium config undo <id>` show and undo them.

## Hooks

Hook events: `session.start`, `session.end`, `prompt.submit`, `turn.start`, `turn.end`,
`tool.before`, `tool.after`, `agent.spawn`, `agent.complete`, `permission.requested`,
`github.pr.review`, `model.before`, `model.after`, `compact.before`, `notification`.

- A hook is a command (any executable receiving JSON on stdin) or an HTTP endpoint.
- `tool.before` and `prompt.submit` hooks can allow, deny, or rewrite, and `tool.after` hooks
  can replace the tool's result ([below](#rewriting-hooks-implemented)); others observe.
- Hooks run with timeouts. **They are not confined by the isolation tier**: a command hook is
  started through `imperium_tools::shell` with the daemon's whole environment (plus
  `IMPERIUM_PROJECT_DIR` and `CLAUDE_PROJECT_DIR`), as a process of the user, and an HTTP hook is
  sent by the daemon itself. A stdio MCP server of a plugin is not confined either. A later stage
  of the [plugin marketplace plan](plans/plugin-marketplace.md) adds an environment allowlist for
  plugin hooks and servers.

**Implemented:** hooks for `session.start`, `session.end`, `prompt.submit`, `turn.start`,
`turn.end`, `tool.before`, `tool.after`, `agent.spawn`, `agent.complete`,
`permission.requested`, and `github.pr.review` (payloads [below](#hook-payloads)), from `[[hooks]]` in the user configuration
and from installed plugins (a project's own hooks are not run, since opening a repository
would run its commands). A hook runs through the shell in the project folder with
`IMPERIUM_PROJECT_DIR` (and `CLAUDE_PROJECT_DIR`) set and receives the event as JSON on stdin
(`hook_event`, `tool_name`, `tool_input`, and event fields such as `prompt` or `tool_output`).
`tool.before` and `prompt.submit` hooks block by exiting with code 2 (stderr is the reason) or
printing `{"decision": "block", "reason": "..."}`; a blocked tool call tells the model why,
and a blocked message is reported to the user. Other failures are logged and do not block.
Matchers name tools, `|`-separated, and accept Claude Code's names (`Bash`, `Edit|Write`,
`Read`); Claude Code event names (`PreToolUse`, `PostToolUse`, `UserPromptSubmit`,
`SessionStart`, `SessionEnd`, `SubagentStop`, `Stop`) map to the events above. The events not
listed are later work.

```toml
[[hooks]]
event = "tool.before"
matcher = "run_command"
command = "python D:/hooks/check_command.py"
timeout_s = 10

[[hooks]]                       # an HTTP hook
event = "turn.end"
url = "https://hooks.example.com/imperium"
timeout_s = 5
headers = { Authorization = "Bearer ${secret:hook-token}" }
```

### Hook payloads

Every hook gets a JSON object with `hook_event` (the Imperium name) and the fields below.
`harness` is what the root agent runs: `native`, or the qualified name of the pinned Ratio
package (`user:consul`); the tool events do not carry it yet;
tool events also get `tool_name`, and a hook's `matcher` filters tool events and
`permission.requested` by tool.

| Event | Fields |
| --- | --- |
| `session.start` | `session_id`, `project_dir`, `harness` |
| `session.end` | `session_id`, `reason` (`closed`: every handle was dropped, or `stopped`), `harness` |
| `prompt.submit` | `prompt` (can block) |
| `turn.start` | `session_id`, `prompt` (after commands and `prompt.submit` hooks), `harness` |
| `turn.end` | `session_id` (after the turn's messages are saved), `harness` |
| `tool.before` | `tool_input` (can block); `agent_id` and `agent_type` when a subagent makes the call, neither for the main agent, as in Claude Code |
| `tool.after` | `tool_input`, `ok`, `tool_output` (cut to 8,000 characters; can replace the result); `agent_id` and `agent_type` as for `tool.before` |
| `permission.requested` | `tool`, `summary` (the request is shown to the user at the same time); `agent_id` and `agent_type` as for `tool.before` |
| `agent.spawn` | the new subagent's task details, with `agent_id` and `agent_type` |
| `agent.complete` | `SubagentStop` in Claude Code: `session_id`, `agent_id` (the task), `agent_type` (the named agent, else `general-purpose`), `stop_hook_active` (always `false`), `last_assistant_message` (the report), and Imperium's `task_id`, `ok` and `report`. It only observes: a block does not hold the subagent back. Claude Code also sends `transcript_path`, `agent_transcript_path`, `permission_mode`, `prompt_id`, `effort` and `scratchpad_dir`, which Imperium does not (a plugin with a `SubagentStop` hook is told so) |

| `github.pr.review` | `session_id`, `repo`, `pull_request`, `comments`: a list of `{id, kind, author, write_access}` for the reviews and comments that arrived on the session's bound pull request while its auto-fix switch is on and `address_review` is a responder, once each per daemon run (`kind` is `review`, `review_comment` or `conversation_comment`; `author` is the login GitHub gave; no text of the comment is sent) |

Every command hook's payload also holds `hook_event` (Imperium's event name), `hook_event_name`
(Claude Code's, where the event has one), `tool_name` for tool events, and `cwd` (the project
folder the hook runs in).

**Behaviour change: `agent_id`.** As in Claude Code, `agent_id` (with `agent_type`) is present
only when a subagent is the one acting, and absent for the main agent, so a hook that tests
`agent_id` to tell subagents from the main agent works unchanged. Before, `tool.before`,
`tool.after` and `permission.requested` sent `agent_id: "root"` for the main agent; a hook of
yours that matched that value must now test for the field's absence. The repository keeps no
changelog; this note is the record.

`session.end`, `turn.start`, `turn.end`, `permission.requested`, and `github.pr.review` only observe, and a block
decision from them is ignored. A hook cannot answer a permission request, so no hook can approve
what a rule, a profile, or the safety floor leaves to the user
([05](05-tools-and-isolation.md#rules)). They also run **detached**: the daemon starts them in
their own task and does not wait, with five seconds for all of an event's hooks (a command's
process is killed, an HTTP request dropped), so a slow hook or endpoint never holds up a turn, an
approval prompt, or a stop. Their delivery is therefore not ordered with the session's other
events, and one can be lost if the daemon exits first. The other events run inline and wait for
their hooks, up to each hook's `timeout_s`.

### HTTP hooks

An HTTP hook has `url` instead of `command`: the payload is POSTed to it as JSON, and a 2xx
answer may carry `{"decision": "block", "reason": "..."}` on the blocking events, exactly as a
command's output does. Anything else (a refusal, a timeout, another status) is logged and does not
block, as for commands. They are bounded and cannot reach beyond the URL the user configured:

- The URL must be `https`, or `http` to an IP-literal loopback address (`127.0.0.0/8`, `::1`) or
  `localhost`, and must not hold credentials. The check runs when the configuration loads and
  again before each request. For plain `http://localhost` the name is resolved first, every
  address must be loopback, and the request connects to exactly those addresses.
- No proxy is used, whatever the environment sets (`HTTP_PROXY` and the like).
- **No redirects** are followed (a 3xx answer is a failure), so a server cannot pass the payload,
  or a header secret, on to another host.
- `timeout_s` bounds the whole exchange, the body included (10 s by default); the answer is read
  up to 64 KiB. Every configured hook, command or HTTP, is clamped to 300 s.
- Header values may use `${secret:name}`, replaced by the keychain secret of that name
  (`imperium secret set name`) when the hook runs; nothing else (not the environment, not a
  project file) is expanded, and a missing secret, or one holding a control character (a line
  break would split the header), fails the hook before anything is sent.
- HTTP hooks come only from the user's configuration; a plugin's `hooks.json` entry of
  `"type": "http"` is reported and skipped, and a repository's hooks are never run.
- The payload holds prompts and tool output, so only configure an endpoint you trust with them.
- **HTTP hooks are sent by the daemon, not by an agent's tools.** They ignore an environment's
  `network = false`, an agent's local-files-only lock, and the isolation tier: those limit what an
  agent's tools reach, and a hook is the user's own configuration. An `https` endpoint can be
  anywhere on the internet, so configuring one sends session data there.

Hooks do not widen anything: an agent's permission profile still decides which plugins' hooks
load, and the safety floor, permission rules and approvals apply before and regardless of any
hook.

## UI mods

UI mods are ES modules loaded into the desktop app, each in its own **sandboxed iframe** with
a message-passing bridge — a mod cannot reach the daemon token, the filesystem, or other mods
directly.

```ts
import { defineMod } from "@imperium/mod-sdk";

export default defineMod({
  id: "tokens-per-dollar",
  permissions: ["telemetry:read"],
  contributes: { panels: [{ id: "tpd", title: "Tokens / $", slot: "sidebar.right" }] },
  activate(ctx) {
    ctx.telemetry.subscribe("call.completed", (e) => ctx.panel("tpd").render(/* ... */));
  },
});
```

**Implemented (phase 5):** mods installed in `<config>/mods/<id>/` with a `mod.json`
(`id`, `name`, `version`, `entry` (default `index.js`), `permissions`, and
`contributes.panels` with `id` and `title`) are listed by the daemon's `mods.list` and shown as
panels in the right-hand column. Each panel runs in its own frame with `sandbox="allow-scripts"`
and no same-origin access, so the mod cannot reach the app window, the daemon token, or other
mods. In the desktop app the frame loads a page from the app's `imperium-mod` protocol, which
carries a content security policy of its own (inline scripts and `data:` modules, nothing from
the network), and receives its document from the app; the app's own policy allows no inline
scripts and would block a `srcdoc` frame. The installers build bundled mods first and ship only
their manifest, entry and notices. `@imperium/mod-sdk` (`packages/mod-sdk`) provides `defineMod` and the context types;
inside the frame the bare import resolves through an import map, so both bundled and unbundled
mods work. The context offers `telemetry.subscribe("call.completed", ...)` (permission
`telemetry:read`), `sessions.subscribe(...)` (raw session events, `sessions:read`), and
`panel(id).render(html | node)`; the app forwards only the events a mod's permissions allow.
Theme tokens are copied into the frame. When the user has reduced motion on in the app, the host also sets a `reduce-motion` class on the frame's `html` element: informational and unstable (not part of the contract), and fixed when the frame is built, like the tokens.

Beyond pushed events, a frame asks the app for data with request/response messages (`request`
`{id, method, params}` answered by `response` `{id, result}` or `{id, error}`); the app answers
only the window of that frame, and only for methods the mod's permissions cover.
`sessions:read` adds `sessions.list()` (snapshots of every session and its agents, with each
agent's status), `sessions.selected()`, and `sessions.onChange(...)`, which the app pushes at most
every 250 ms. `sessions:select` (separate from `sessions:read`, and it grants no reading) adds
`sessions.select(sessionId)`: the app shows that session in its main session panel and answers
`true`; a session that is not listed changes nothing and answers `false`. The host also requires the
user's own press (a pointer release, Enter or Space) inside that mod, made within the last second:
each press allows one switch, at most one per 500 ms, and a request without one answers `false`.
From a panel in a window of its own, the request goes to the main window, which switches and comes
forward. The unsent message and attachments stay with their session, and for 500 ms after a switch
made by a mod the Allow, Always allow and answer buttons ignore clicks. `pets:read` adds `pets.list()` (installed Pixel Pets packages, whether or not the
daemon's own pet is on) and `pets.strip(petId, animation)` (a `data:image/png` URL, served by the
daemon from the pet's own `strips/` folder). `storage` adds `storage.get(key)` and
`storage.set(key, value)`: JSON values kept per mod in the app's `mods` document, with keys up to
128 characters and at most 256 KiB per mod (setting `undefined` removes a key).

Mods shipped with Imperium live in its `mods/` folder (bundled into the app, or the source tree
when developing) and are listed after the installed ones; a mod installed in `<config>/mods`
with the same id wins. `mods.list` marks them `bundled`. Bundled mods are opt-in (their panels
show only after the user turns them on in Settings → Mods), except Imperium-Nursery, which is on
until turned off, as installed mods are. That section also lists each mod's version,
permissions, panels, and load problems. A panel's `slot` picks the column it docks in:
`sidebar.left` or `sidebar.right` (the default).
An example lives in
`examples/mods/tokens-per-dollar/`. Commands are the second contribution point
([below](#palette-commands-implemented)); trusted mods can run in the app's own window
([trusted main-context mods](#trusted-main-context-mods-implemented)). The other contribution
points listed at the end of this section are later work.

### Palette commands (implemented)

Of the contribution points below, commands are the one built besides panels: the smallest that
is useful to every mod, sandboxed or not, needs no new permission, and widens nothing a frame
can reach. Status-bar items, settings pages, themes and layout presets each need a host surface
or a policy of their own first, and are later work.

- **Declared in `mod.json`.** `contributes.commands` is a list of `{ "id", "title" }`: at most 32,
  each `id` 1 to 64 letters, digits, `.`, `_` or `-` and unique in the mod, each `title` one
  line of 1 to 80 characters. The daemon checks them when it lists the mod (`mods.list` reports
  them as `commands`; a bad one is a load problem, and the mod is not listed) and `mods.inspect`
  shows them before an install (`imperium mods install` prints them, as does the desktop's
  install dialog).
- **Offered while the mod runs.** The palette lists each command as `mod:<mod>:<id>` under
  Actions, titled `Mod <mod name>: <title>` with the mod's id beside it (a title is the mod's
  free text, and no built-in command's title starts with "Mod" and a space, so a mod cannot pose as one).
  The name is cleaned for display, not refused at load (that would stop existing mods): control
  characters, newlines and bidirectional controls become spaces, and it is cut to 80 characters
  (`modDisplayName` in `apps/desktop/src/mods/modCommands.ts`). Offered while the mod is on and something of it is running:
  one of its panels' frames, or the mod itself in the app's window. A command a mod declares
  but whose panels are all closed is not offered.
- **Run where the mod runs.** `ctx.commands.onRun(id, handler)` registers the handler (no
  permission). For a sandboxed mod the app posts the request to the mod's frames and the
  handler runs there, in each of its open panels (each frame is its own activation); a trusted
  mod in the app's window runs it directly. Picking a command passes no data in either case.

### WebAssembly pet behaviours (implemented)

A mod can steer pets with a small WebAssembly module, `ctx.behaviours` (no permission: a module
can touch nothing but its own memory). The module is not compiled until the host has read it and
proved the rules below; it runs in the mod's own sandboxed frame, whose policy allows
`wasm-unsafe-eval` and still no network, so no new capability reaches the network or the app. It does make WebAssembly available to all of the mod's JavaScript, not only to behaviours, and adds the engine as attack surface; the checks below protect the host from runaway *behaviours*, they are not a defence against a malicious mod, which already runs arbitrary JavaScript in its frame (a mod that spins forever can freeze the window on engines that share the page's thread, such as WKWebView and WebKitGTK; that was already true of JavaScript).

**Where it runs, and why.** In the frame (the webview), not the daemon: no WebAssembly runtime is
in the workspace, so the daemon route would add a native dependency (and an engine to keep
patched) for something only the desktop's Nursery uses, while the frame needs only the platform's
engine. The cost is that a browser engine has no fuel metering and cannot interrupt a running
call, so limits are proved up front instead of metered:

- **Bounded steps.** No `loop`, no `call_indirect`, no recursion, no tables and no start function,
  so a tick is straight-line code with forward branches and calls down an acyclic call graph. The
  host counts the worst case exactly (each function's instructions plus its callees', per call
  site) and refuses a module that could run more than 100,000 instructions in a tick. A module
  that wants repetition unrolls it.
- **Deterministic.** Only 32-bit integer arithmetic and memory access: no floating point (NaN
  bits), no 64-bit values, no SIMD, no bulk memory. Its one import is `imperium.rand`, a seeded
  generator (mulberry32); the seed is derived from the pet's key. There is no clock: time is the
  `dt` the host writes into the input each tick.
- **Memory caps.** One memory of at most 2 pages (128 KiB) with a declared maximum, no
  `memory.grow`; at most 64 functions, 64 locals each and 32 globals; at most 4 KiB of module
  (the size Chromium will compile synchronously); at most 32 live behaviours per frame.
- **No ambient access.** No import but `imperium.rand` (anything else is refused before it is
  compiled, and an engine-level link would fail anyway), no network, files, DOM or `postMessage`.
- **Failures stop the module, not the app.** A trap (including an out-of-range memory access or a
  division by zero), three ticks that each took over 50 ms (measured by the host, which cannot interrupt
  one), or an invalid answer stops that behaviour for good, and every later tick returns an error.
  The frame reports it to the app (`behaviours.report`, needs no permission, checked, clipped and
  capped there: ten kept per mod, fifty in all, repeats dropped) and Settings → Mods lists "A behaviour of <mod> was refused/stopped". The
  mod carries on: the Nursery's pet goes back to its built-in roaming.

**ABI** (32-bit little-endian words at the start of the module's exported `memory`, which must be
at least 128 bytes; the host clears words 0 to 31 before every tick, then writes the input):

| Word | Dir | Meaning |
|------|-----|---------|
| 0 | in | ABI version, 1 |
| 1 | in | `dt`: ms since the last tick, 0 to 1000 |
| 2 | in | tick count |
| 3 | in | index of the pet's current animation in `behaviours.animations` |
| 4 | in | flags: 1 the pet is free to roam, 2 it is busy (working, waiting, reacting) |
| 5 | in | ms since the pet last had an event, 0 to 600000 |
| 6, 7 | in | x and y of its feet, px |
| 8 to 11 | in | the room's bounds: minX, maxX, minY, maxY |
| 16 | out | a one-shot to request: 0 none, else a 1-based index in `behaviours.shots` (waving, jumping, celebrating, fidget); out of range stops the module. The pet's arbiter still decides whether it plays |
| 17, 18 | out | velocity x and y in px/s, clamped to ±60 |

The module exports `memory` and `tick()` (no parameters, no result); everything it keeps lives in
its globals and memory. `ctx.behaviours.load(name, bytes, { seed })` returns `{ ok, behaviour }`
or `{ ok: false, error }`; `behaviour.tick(state)` takes `dt`, `anim`, `free`, `busy`, `quiet`,
`x`, `y` and `bounds` and answers `{ ok, shot, vx, vy }`. A behaviour reads what the host gives
it and nothing else, and it can ask only for a velocity and a harmless one-shot, never for an
animation that would report agent status (`failed`, `alert`, `waiting`).

**Approval.** A behaviour ships inside the mod (the bundled Nursery builds its module from source
at start), so the mod's content hash and approved permissions cover it: edit the module and the
mod is `modified`, off and without permissions until approved again ([below](#installing-and-updating-mods-implemented)).
A behaviour in a separate file, or in a pet package (`imperium.behaviour` in `pet.json`), is not
built, because nothing would bind its bytes to an approval yet.

The example is `mods/imperium-nursery/src/behaviour/wander.ts`, assembled with the 100-line
assembler beside it (`asm.ts`, no toolchain needed; any compiler that follows the rules works).
The Nursery's **Roaming** setting chooses it over the built-in roaming.

### Installing and updating mods (implemented)

`imperium mods install <git-url-or-folder> [--path <folder>] [--revision <rev>] [--sha256 <hex>]
[--yes]` and `imperium mods update <id> [--yes]` install a mod into `<config>/mods/<id>` and
update it from the source it was installed from (recorded in `.imperium-source.json`). Nothing in
the mod runs, and an install is a fetch (a shallow `git clone`, or a copy of a folder) like an
agent's `install_extension` ([above](#agents-manage-the-app-config-implemented)); the difference
is the user's approval:

1. The CLI asks the daemon to **inspect** the source (`mods.inspect`): the manifest's id, name,
   version, requested permissions and panels, the source and commit, and a **content hash**
   (SHA-256 over every file's path and bytes, not `.git` or Imperium's own `.imperium-*.json`).
2. It prints them, describing each permission, and asks `Install <name>? [y/N]`; without a
   terminal it refuses unless `--yes` was given. `--sha256` pins the hash a previous run showed.
3. It then calls `mods.install` with the hash and the approved permissions. The daemon fetches
   again and installs only if the content still has that hash and the manifest asks for nothing
   that was not approved, so a branch that moved in between, or a source that changes with the
   prompt, is refused. It never writes into a folder that is not that mod, and its staging
   folder has an unpredictable name made with `create_dir`.
4. **The approval lives in the daemon, not in the mod.** `<data>/mod-approvals.json`, keyed by
   mod id, holds the content hash, version, approved permissions, the approved source, and
   whether the user answered a prompt at a terminal; the mod's folder holds no approval (a
   `.imperium-approval.json` a mod writes is ignored). `mods.list` reports a mod with the
   permissions that are both in its manifest and approved. If its files no longer hash to the
   approved content (it was edited, or its manifest now asks for more) it is marked `modified`,
   has **no** permissions, and is off until the user turns it on; installing it again (after
   uninstalling) approves what is there. If the approvals file exists but cannot be read, every
   installed mod is treated that way (an absent file just means nothing was approved through
   this command). A mod approved with `--yes` and no terminal prompt is installed but **off**
   until the user turns it on in Settings → Mods; so is an update that adds permissions without
   a prompt (only an update that asks for nothing new keeps an earlier prompt's standing), and a
   `modified` mod stays off even if the app had saved it as on. Whether the answer came from a
   prompt (`interactive`) is stated by the CLI, which checks for a terminal; the daemon counts it
   only from a process that [may grant it](#who-may-grant-trust-and-approval-implemented) and
   otherwise installs the mod off and says so (`notes` in the result). The floor also asks about
   the command and about file-tool writes into `mod-approvals.json` and the installed mods
   (`<config>/mods`), but it reads command lines and is not a security boundary
   ([05](05-tools-and-isolation.md#permissions)). A mod without an approval record (copied in
   by hand, or installed by an agent) behaves as before.
5. **Update** reads the source from the approval record, not from the folder's
   `.imperium-source.json` (which a mod could rewrite), and refuses a source, folder or revision
   other than the approved one: to change where a mod comes from, uninstall it and install it
   afresh. It compares what the new version requests with what was approved for the installed
   one and prints the difference (`+` new, `-` no longer requested); when the hash changed it
   also says so, so new code under the same permissions is not silent. It asks again only when
   something was added, and installs nothing wider than what was approved; `--sha256` pins the
   hash to install; the previous folder is kept in `<data>/config-trash/`. A mod whose source
   gives the same hash is reported up to date. A mod without an approval record, or a bundled
   one, is not updated this way.
6. **The safety floor asks about `imperium mods install|update`**: an agent running it in a shell
   (with its own `--yes`) would approve its own code, so the person decides each time
   ([05](05-tools-and-isolation.md#permissions)). Paired phones cannot call `mods.*`.

The desktop app's install dialog (Settings → Mods → **Install a mod…**,
[07](07-desktop-ui.md#installing-a-mod-implemented)) is the same flow: it inspects the source,
shows the id, the source and commit, the staged hash and what the mod requests (permissions,
panels, commands, the app's window), and installs exactly that content through the app's own
connection on the local socket, which counts as an approval given at a prompt.

A mod's permissions only decide which data its frame may ask the desktop app for (above). They
are not agent tool permissions: a mod cannot call tools, widen a permission profile, or lower
the safety floor, and the user's approval at install does not change either. A mod installed this
way is on at once when the user approved it at a terminal prompt, like any installed mod; one
approved with `--yes`, or installed by an agent, stays opt-in in Settings → Mods.

### Rewriting hooks (implemented)

A `tool.after` hook may answer with `{"updated_output": "..."}` to replace the result the model
reads (see [replacing a result](#replacing-a-tool-result) below).

A `tool.before` hook may answer with `{"updated_input": {...}}` (an object: the tool's new
arguments, under the schema's names, as the hook received them in `tool_input`), and a
`prompt.submit` hook with `{"updated_prompt": "..."}`; a command prints it as JSON on stdout
(exit 0), an HTTP hook returns it as its answer. A block always wins and drops every rewrite.
Several hooks rewrite in order, each seeing the last one's result. The rules:

- **The rewritten call is a new call.** It runs again from the start through everything the
  model's own call goes through: an initiative review's tool limits, the agent's permission
  profile and local-files-only lock, the tool's own validation (a rewrite that does not parse
  fails as the model's would), the user's permission rules, the safety floor and its path rules,
  and approval. A pre-approval or "always allow" the original had does not carry over to a call
  the floor covers. So a rewrite can change or narrow a call and never gets one past a check.
- **The same tool.** `updated_input` replaces the arguments only; a hook cannot turn a call into
  another tool's (that would be a new call, and is not offered). A tool that is not a built-in
  or MCP tool (the agent's own delegation and planning tools) runs no `tool.before` hooks.
- **One round.** Hooks run again on the rewritten call but cannot rewrite it a second time (they
  can still block it), so hooks cannot loop.
- **Seen.** The transcript gets a notice with the arguments before and after, the approval and
  the tool's start line say `rewritten by a hook; the model asked with ...`, and the model is
  told its call was rewritten. A prompt rewrite is shown the same way (before and after) and the
  rewritten text is what the model reads.
- **Trust.** Only hooks from the user's own configuration may rewrite. A plugin an agent
  installed may still block, but its rewrites are ignored (and logged); so are rewrites from an
  event that is not `tool.before` or `prompt.submit`, an `updated_input` that is not an object,
  and one over 1 MiB. A repository's hooks never run ([stage 1](#hooks)). A plugin put in the
  config folder by hand (no install record) counts as the user's, as its hooks already run
  commands as the user.
- A hook that fails or times out leaves the call as it was.
- **Where a rewriting plugin may live.** `<config>/plugins` and the user's own
  `extensions.plugin_dirs`. An environment's configuration can add plugin folders too, but a
  plugin found only there may block and never rewrite. A `plugin_dirs` entry of the user's own
  **inside a repository a writer agent can modify gives that agent a rewriting plugin**: put
  those folders outside your projects. The safety floor makes a file tool's write into
  `<config>/plugins`, those folders and `<config>/mods` ask first (the folders are guarded by
  their resolved path as well as the one given, so a link or junction does not escape it);
  commands are read, not path-checked, so this is a guard against mistakes, not a boundary.

#### Replacing a tool result

A `tool.after` hook may answer with `{"updated_output": "..."}` (a string) in the same way, and
the model reads that in place of what the tool returned (a redacted or summarised result, say).
The call has already run, so nothing is re-checked: the replacement changes only the text the
model, the transcript and the tool's finish event carry. The rules:

- **Bounded.** A replacement is at most 64 KiB (`MAX_OUTPUT_REPLACEMENT_BYTES`). A longer one is
  **refused, not cut**: the result stays as the tool returned it and the refusal is logged. A
  blank or non-string `updated_output` is no replacement. (An HTTP hook's whole answer is also
  capped at 64 KiB.)
- **Chained.** Several hooks replace in order, each seeing the last one's result as its
  `tool_output`. The hooks see the result cut to 8,000 characters, so a hook cannot rely on
  seeing a long result whole.
- **Failure is kept.** A replacement changes the text only: a result that failed stays failed
  (`ok` is false in the finish event and the transcript) with the replacement as its text.
- **Large replacements are saved like any result.** The replacement then goes through the same
  check as a tool's own output (`harness.result_spill`, docs/03), so one past the agent's
  threshold is saved to a file and the model sees its preview and the path.
- **An echo is no replacement.** A hook that answers with the `tool_output` it was shown (cut
  to 8,000 characters) changes nothing; the full result is kept, not the cut copy.
- **Journalled.** A replacement adds a transcript notice (`A hook replaced the result of
  <tool>`) with the result before and after, each cut to 1,000 characters, like a rewritten call.
- **Trust.** The same as for rewrites: only hooks from the user's own configuration may replace;
  a plugin an agent installed may observe and never replace (its answer is ignored and logged),
  and `updated_output` from any other event is ignored.
- A hook that answers nothing, fails or times out leaves the result as it was. A `tool.after`
  hook cannot block: the call has run.

### Trusted main-context mods (implemented)

A mod may ask, in its `mod.json`, to run in the app's own window instead of a sandboxed frame
(`"main_context": true`), for speed or to extend the app itself. That is the one thing a
sandbox exists to stop, so the manifest alone never grants it:

- It is granted by `imperium mods install` or `update`. When the mod asks, the command prints
  the warning below, naming the content hash, and checks that it is running at a terminal and
  that the user **types** `trust <id>`; `--yes`, a missing terminal, or any other answer
  installs the mod in its sandbox. It is separate from the permission prompt and no flag
  answers it. The desktop's install dialog ([07](07-desktop-ui.md#installing-a-mod-implemented))
  grants it the same way: **Trust and install** after the same warning. Either way the
  daemon then raises the operating system's own confirmation ([below](#who-may-grant-trust-and-approval-implemented)).
- **What enforces that.** The terminal check and the typed answer are made by the CLI, which
  tells the daemon (`mods.install` with `trusted`). The daemon does not take its word: it grants
  trust only to a caller [it can tell is the user's own process](#who-may-grant-trust-and-approval-implemented).
- The confirmation is bound to the content hash and is kept in the daemon's approvals
  ([above](#installing-and-updating-mods-implemented)), not the mod's folder. A new version
  (`mods update`) asks again and is sandboxed unless the user types it again; a modified mod
  loses it (it is `modified`, with no permissions, and off); a mod without an approval record
  (copied in by hand, or installed by an agent's `install_extension`) is not trusted. An
  installed mod must sit in the folder named for its manifest id (`mods/<id>`, where
  `imperium mods install` puts it); another folder's mod is not listed, with a problem saying why
  and to rename the folder to the id, so it cannot ride on what an id earned, and the daemon
  still reads `mods/<id>` once for the hash and for the source it lists (a listing that is not
  that folder's is `modified`). **Migration:** a mod you copied in by hand under another folder
  name stops being listed; rename its folder to its `id` (mods installed by `imperium mods
  install` or an agent's `install_extension` already are).
  `mods.list` reports `main_context` (what the manifest asks) and `trusted`
  (what the user confirmed for these files, checked intact). A mod whose update newly asks for
  `main_context` is installed sandboxed: trusting it takes a fresh install.
- It is revocable: turning the mod off in Settings → Mods stops it (its panels, its commands and
  what it subscribed to through its context; a timer it started itself runs until the window
  reloads, since code in the window cannot be unloaded), and installing it again without
  confirming (afresh, or as an update of the same content) returns it to the sandbox. That
  reinstall, like an uninstall, an undo of either, or an agent's install of the same id, also
  forgets any confirmation the user gave for the id earlier in the daemon's run, so a trust
  record then written into the approvals file still needs the user's own confirmation to load. The app's first gate is `mayRunInMainContext`
  (`apps/desktop/src/settings/modTrust.ts`): asked, trusted, intact, and on.
- The warning says, in plain words: it runs inside the app's own window, where it can read and
  change everything the app can, including the daemon connection and its token, and act as
  the user; trust it only after reading its code; the confirmation is for exactly this content;
  a new version asks again.
- **The loader.** The app (`apps/desktop/src/mods/mainContext.ts`) loads a mod in its own window
  only when that gate holds, and only after the daemon vouches for it again **at load**:
  1. The app's native side (`mod_load_trusted`, in `src-tauri`, callable only from the app's own
     windows, for the daemon on this computer's local socket) calls `mods.load_trusted` with the
     id and the content hash `mods.list` reported (`sha256`, listed only while the files still
     have the approved hash). The daemon answers it only to the installed desktop app (an agent's
     command, a mod's page, a phone or a plain token holder get `permission denied`; a server
     `-32010`, `terminal_grant`).
  2. The daemon checks, from scratch and not from the listing: the approval record trusts this
     content with a confirmation the build honours (`os` in a release); the hash asked for is
     that content; `mods/<id>` still holds a mod of that id that asks for the main window; and
     the folder still hashes to it, reading the entry in the same pass. Then it raises the
     **operating system's prompt** for the id and hash, unless the user confirmed this content
     earlier in the same run of the daemon (at install, or at an earlier load) and the mod has
     not been installed, updated, uninstalled or restored since. If that happens while the
     prompt waits (each forget bumps a per-id generation the load captured before reading the
     record), the load is refused and nothing is remembered. Any failure is
     an error starting with `trust was not granted`, and nothing loads.
  3. It answers the entry module's source, the bytes it hashed. The native side keeps it and
     serves it on the `imperium-mod:` protocol at `/trusted/<id>/<sha256>.js`, for exactly that
     hash, until a later check of that mod fails or is refused, which drops it; every other path under `/trusted/` is a 404. The app's content security policy names
     only that path besides its own origin (`script-src 'self' imperium-mod://localhost/trusted/`
     and the `http(s)://imperium-mod.localhost/trusted/` form Windows uses), so a mod page on the
     protocol still cannot run in the window, and the module is shared (CORS) only with the app's
     own origin, so a sandboxed frame, whose origin is opaque, cannot fetch it.
  4. The app imports it, checks that it defines this mod's id, and activates it with the same
     context a frame gets (the same permission checks), answered directly; behaviours stay in
     frames (the window allows no `wasm-unsafe-eval`). It renders into its panels in the window.

  A trusted mod the daemon refuses at load does not run at all, in the window or in a frame,
  and Settings → Mods says why; mods that are not trusted keep running sandboxed, as before. A
  main-context mod's entry must be **self-contained**: the window has no import map, so bundle
  `@imperium/mod-sdk` into it (its `defineMod` behaves the same). The modules a window imported
  stay loaded until it reloads; each load is still checked again.

### Who may grant trust and approval (implemented)

`trusted` and `interactive` on `mods.install` are claims that a person answered at a terminal.
The daemon cannot see the terminal, so it does not rely on the claim: it checks **who is
asking**, using what the operating system says about the caller.

- **Chosen: the caller's process, not a daemon-owned prompt.** A prompt the daemon puts to the
  user would be answered over the same protocol (or shown on a screen) that anything holding
  the daemon's token can use, so it would only move the question to who may answer. What the
  daemon can observe about a caller is its process.
- On the local socket, the daemon learns the caller's process id from the operating system
  (`SO_PEERCRED` on Unix; `GetNamedPipeClientProcessId` on Windows). A grant is counted only if
  that process (1) is neither the daemon nor a **descendant** of it (the parent chain is
  walked), and (2) does not carry the `IMPERIUM_SPAWNED_BY_DAEMON` mark in its environment,
  which the daemon sets on every shell it starts for a tool call, a background command or a
  hook, in the OS sandbox and the container runner too, and which a child keeps when it detaches
  from its parent (an orphan has no daemon in its chain but keeps its environment). The mark is
  checked on the peer and on every ancestor walked.
- **What is refused.** The peer must still be in the process table, not a zombie or dead, and
  must have started no later than the moment its connection was accepted (so a reused process
  id is not mistaken for it). Beyond that it is refused only on evidence that an agent is behind
  it, by the rule the command line uses too
  ([05](05-tools-and-isolation.md), "Telling an agent's command from yours"): what cannot be read
  about it or its ancestors is no evidence. Any `sshd` among the peer and its ancestors is refused.
  The installed desktop app passes a start by a system service, and a daemon that an agent started
  makes no grant. This is a guard, not a boundary.
- A connection over loopback TCP has no process to ask about and never makes a grant (the CLI
  tries the local socket first). A paired phone and a mod frame cannot call `mods.*` at all. A
  peer reported as PID 0 (a process outside the daemon's PID namespace, such as the host's
  `sshd` forwarding into a container) is refused.
- **On a server** ([server mode](02-architecture.md#server-mode-implemented)) `trusted` is refused
  with `-32010` (`terminal_grant`, the message still starting with `trust was not granted`, so the
  CLI installs the mod in its sandbox) and `interactive` is dropped with a note, before any peer
  is looked at. The grant check itself (`peer::may_grant`, which takes the daemon's state) refuses
  every grant on a server too, so every caller inherits it.
- **Containers.** Inside a container a process can double-fork so that it is re-parented to the
  container's PID 1, which carries no mark and has no `sshd` above it, and the walk would pass. A
  daemon cannot detect that it runs in a container (Docker, Podman, distrobox and toolbox mount a
  fresh `/proc`, so its own `NSpid` line has one entry; and a WSL2 desktop is itself nested, so
  namespace identity does not tell either), so there is no structural rule: server mode, which
  the server image sets, is what refuses grants there. A desktop that runs the daemon in
  distrobox or toolbox without server mode has this gap; run the daemon on the host. No child
  subreaper is added to keep re-parented processes in the tree (it would take agents' commands'
  exit statuses).
- **When the check fails:** `trusted` is an error (`trust was not granted`, nothing installed);
  `interactive` is dropped, the mod installs off, and the result's `notes` say so. The result
  carries `interactive` and `trusted` as counted, and the CLI reports those, not what it sent.
- **What it is not.** An agent's shell running the CLI does not give a grant; an agent that
  detaches a process and clears its environment can. This is not a boundary against one that
  is trying to evade it: it talks to the daemon some other way, or acts through the user's
  desktop session. SSH is refused when the CLI runs in an SSH session (`sshd` is among its
  ancestors, which covers a plain `ssh localhost <command>`) and from a socket SSH forwards to
  the daemon (the peer is then `sshd` itself); a grant needs the machine's own terminal. That
  check is easy to sidestep: `ssh localhost tmux new -d ...` (or `mosh`, or anything that
  leaves a process that no longer descends from `sshd`) starts a process with no `sshd`
  ancestor, and it is caught only if its environment still carries the mark. The check does not
  depend on the agent being unable to read the token. Isolated tool tiers, the safety floor and the per-agent permission profiles remain the
  controls for the rest.
- **The stronger check (implemented for `trusted`).** The loader must not be built on the process
  check alone, so a `trusted` grant also needs the operating system's own confirmation. The daemon
  stages the mod first, then raises the prompt with the mod's id and content hash, and installs
  that staged copy only if it passes: polkit on Linux (its own action `org.imperium.mods.trust`,
  `auth_self`, packaged in the `.deb` and `.rpm`), Touch ID or the device password on macOS,
  Windows Hello on Windows. It is a window of the OS, not a call over the daemon's protocol, so
  whatever holds the daemon's token cannot answer it. Unlike a plugin approval, **an OS that
  offers no check grants nothing**: an unregistered polkit action (an AppImage or source build),
  no authentication agent, no Hello set up, or a platform without one all leave the mod installed
  in its sandbox, with the reason; so do a refusal, a cancel and a timeout. The error starts with
  `trust was not granted`, which is what makes the CLI fall back. The prompt shows the id and
  hash where the OS can show a reason (macOS, Windows); polkit takes no details, so its message
  is generic. Debug builds raise no prompt and record `dev`.
- **How it was confirmed is recorded.** The approval keeps `confirmed: "os" | "dev"`. A release
  daemon honours only `os`; a record from before the field, or `dev`, is untrusted there, so the
  user is asked again.
- **Residual risk, and how the loader closes it.** The approvals file (`mod-approvals.json`) is
  the user's own data: a process running as the same user can edit it directly and write
  `trusted` and `confirmed: "os"` itself, without any prompt, and `mods.list` then reports the
  mod as trusted. The grant check protects the grant path, not the file, so the loader does not
  rely on the file: `mods.load_trusted` re-checks the record and the folder's hash at load and
  raises the operating system's prompt again before the first load of each mod and content in a
  run of the daemon ([the loader](#trusted-main-context-mods-implemented)). A forged record
  therefore still needs the user's own confirmation, for that id and hash, before anything of
  the mod runs in the window; this holds after a reinstall too, since every install, update,
  uninstall or undo of the id forgets what the run remembered for it, and only a confirmed
  install remembers again. What remains: the confirmation is remembered in the daemon's
  memory for the rest of its run (while that install stands), so a mod confirmed once and then edited is caught by the hash
  check, not by a new prompt; the prompt shows no details under polkit; same-user input
  automation could click the prompt (a secure desktop or an input-authenticity check would
  close that); and a Windows job object (breakaway disallowed) or Linux
  `PR_SET_CHILD_SUBREAPER` for the detached-process gap above is still open.

Contribution points: new panels, modules placeable inside any panel
([layout](07-desktop-ui.md#modules-inside-panels)), extensions to any panel's slots, panel wrappers and
replacements ([panels](07-desktop-ui.md#panels)), status-bar items, message renderers (custom
rendering per content type), command-palette commands
([implemented](#palette-commands-implemented)), settings pages, themes (CSS tokens), and layout
presets. Trusted mods may opt into running in the main webview context for performance, with a
prominent warning at install time ([implemented](#trusted-main-context-mods-implemented)).

## Telemetry API

Available to mods (`telemetry:read`), the CLI (`imperium telemetry`), and external tools
(OpenTelemetry/OTLP export and a Prometheus endpoint, both off by default).

| Stream / metric            | Fields                                                                 |
| -------------------------- | ---------------------------------------------------------------------- |
| `call.started/completed`   | agent, model, source, prompt/cached/completion tokens, TTFT, tokens/sec, cost |
| `agent.*`, `task.*`        | lifecycle, depth, parent, budget used/remaining, status                |
| `runtime.*`                | load/unload, memory reserved vs measured, slot usage, health           |
| `hardware.sample`          | per-GPU VRAM/utilisation/temperature, RAM, CPU (configurable interval) |
| `tool.*`                   | tool, duration, outcome, permission decision                           |
| Ledger queries             | cost and tokens grouped by session, agent, model, endpoint, day        |

## Permissions model for extensions

Manifests declare permissions (`fs:read:<glob>`, `exec`, `net:<domain>`, `telemetry:read`,
`session:write`, `secrets:<name>`, ...). Users approve them at install and on change; the
daemon enforces them. Extensions are pinned by version and content hash; updates show a diff of
requested permissions. For UI mods the approval, the hash check and the update diff are built
([above](#installing-and-updating-mods-implemented)); the plugin manifest's permissions are not.
