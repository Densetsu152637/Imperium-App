# 18 — Workflow contract and context retrieval

A **workflow** is a user's own set of agent instructions: roles, procedures, guides,
personalities, and lessons (Imperium Doctrine is one). This document defines the public,
versioned **Imperium Workflow Contract (IWC)** that any workflow follows, and the built-in
**context retrieval** (RAG) that decides which workflow files each agent loads.

The goal is consistency: a root agent on a hosted frontier model, a subagent on a small local
model, and an agent in another host (Claude Code, Codex) given the same task and role are
served the same files, load them the same way, and leave the same audit trail.

**Implemented (phase 5, `imperium-workflow`):** workflow packs listed in `workflow.packs` load
from their folders, with an optional `imperium-workflow.toml` (`name`, `entry`, `[roles]`) and
otherwise by convention: list items in the entry index (`AGENTS.md`) become candidates whose
label (the words before the link and the link text) is the trigger, and links to
`AGENTS.root.md`, `AGENTS.manager.md`, or `AGENTS.leaf.md` are that role's files. For each new
message or delegated brief the resolver builds a deterministic manifest: the project's
`AGENTS.md`, `CLAUDE.md`, and `.imperium/policy/*.md`; each pack's entry index and role files;
every candidate sharing a word with the request (word forms such as `debug`/`debugging` and
`push`/`pushes` match); and up to five pointers into the project's README and `docs/` (a section
quoting a path the request names, or sharing three or more words). References are
`<pack>:<path>[#anchor]` or `project:<path>[#anchor]`. The manifest is placed before the message
in a `<context-manifest>` block; agents load items with the `context_load` tool; the session
reports `context_manifest` and `context_loaded` events. `workflow.enforce =
"required-before-action"` refuses writes, commands, and MCP calls until the required items are
loaded. Subagents take their role from `spawn_agent`'s `role` (default `leaf`); the root is
`root`, and `spawn_agent` refuses `role: "root"` in any case. `imperium workflow resolve [--role] [--pack] "<task>"` prints a manifest. Without `--pack`
it layers the packs as a session does: `workflow.enabled` off resolves nothing, a pack that cannot
be read is skipped with a notice on standard error, pinned packs follow the listed ones and cannot
take a listed pack's name, and the bundled pack stands in when nothing is listed or pinned; the
pack used is named on standard error. The command looks for the bundled pack by itself
(`IMPERIUM_RESOURCE_DIR`, beside the executable, one level up, the source tree), so it can find a
different copy than the daemon. `--pack` uses only the folders given: no pinned or bundled pack,
the `enabled` switch is not consulted, and a folder that cannot be read fails the command.

Not yet: front matter triggers (tools, paths, events), `depends_on`, budgets, suggested
(semantic) items, intent classification by a local model, inline mode, re-resolution on tool
use, `context.search`, the MCP server, `workflow validate/inspect`, Git-URL packs as a live source (a pack fetched from a Git URL is
reviewed and pinned by `imperium pack`, [08](08-agent-policy.md#pack-updates), and then loads
like a folder), a bundled default pack, and resolving `local-paths` values from settings.

## Principles

- **The retriever chooses; the agent loads.** Retrieval returns a *load manifest* (which files
  and sections, and why). The agent then loads each item itself with a tool call, so loading
  is explicit, visible, and checkable. Models without reliable tool calling get the same
  manifest inlined instead.
- **Deterministic first, semantic second.** Rules declared by the workflow (roles, triggers)
  decide what is *required*; semantic search only *suggests* extra material within a budget.
  The same inputs always yield the same required set.
- **Files stay the source of truth.** Workflows are plain Markdown in a folder or Git
  repository; the index built from them is a cache, rebuilt when files change.
- **Workflow instructions are instructions; everything else is data.** Only files served
  from an installed workflow (or the built-in safety floor and project instruction files) are
  loaded as instructions. Retrieved memories, documents, and tool output are data.

## Contract version

The contract is versioned with semantic versioning (`iwc = "1.0"` in the manifest). Additive
changes bump the minor version; Imperium supports the current and previous major version.
The JSON Schemas for the manifest, front matter, and load manifest are published with the
protocol package and validated by `imperium workflow validate`.

## Workflow layout

```text
my-workflow/
  imperium-workflow.toml   manifest (optional for convention-based workflows, below)
  AGENTS.md                entry index, always loaded for every agent
  workflows/*.md           role and domain procedures
  guides/*.md              topic guides
  profiles/*.md            assignment profiles for delegated agents
  personalities/*.md       root-only conversation styles
  learning/*.md            lessons (also usable as memory, see 17)
  local-paths/             per-user values; resolved from Imperium settings instead (see 08)
```

### Manifest

```toml
iwc = "1.0"
name = "imperium-doctrine"
version = "git:e3c00fa"
entry = "AGENTS.md"

[roles]                       # files every agent in a role must load
root = ["workflows/AGENTS.root.md"]
manager = ["workflows/AGENTS.manager.md"]
leaf = ["workflows/AGENTS.leaf.md"]

[budgets]
required_tokens = 12000       # the agent is warned if required files exceed this
suggested_tokens = 4000

[local_paths]                 # see 08: values come from Imperium settings
"worktrees.md" = "worktrees.custom_path"
```

### File front matter

Every instruction file may carry front matter that tells the retriever when it applies. Files
without it are handled by convention (next section).

```markdown
---
id: git-publication
title: Git publication
roles: [root, manager, leaf]          # who may load it; default all
triggers:
  intents: [push, pull_request, merge, release]
  tools: [run_command:git push, run_command:gh pr]
  paths: [".github/**"]
  events: [github.check.failed]
load: section                         # file | section: load only matching sections
depends_on: [git-usage#commit-before-ending-work]
priority: workflow                    # host > user > project > workflow > lessons
---
```

| Field        | Meaning                                                                          |
| ------------ | -------------------------------------------------------------------------------- |
| `id`         | Stable identifier; manifests and `depends_on` refer to `id` or `id#section`       |
| `roles`      | Roles that may load the file                                                     |
| `triggers`   | When the file is required: task **intents** (classified from the request), **tools** the agent is about to use (with an optional argument prefix), **paths** being edited, and hook **events** |
| `load`       | Whether the whole file or only the triggered sections are served                 |
| `depends_on` | Items that must be loaded first                                                  |
| `priority`   | Where the file sits in the instruction priority order                            |

Section-level triggers can be declared with an HTML comment under a heading:
`<!-- iwc: triggers.intents=[debugging] -->`.

### Convention-based workflows

Workflows written for other hosts work unchanged. Without front matter, the retriever reads
the entry index (`AGENTS.md`) the way the Imperium Doctrine instructions describe:
each `[label](path)` link becomes a candidate whose **label text is its trigger** ("Incorrect
behavior or incidents: Debugging" → intent `debugging`). Anchored links (`path#section`) load
only that section. Headings become sections. `imperium workflow inspect` shows the triggers it
inferred so authors can confirm or add front matter.

### IWC 1.2 host entries

A pack may declare an Imperium-specific companion to its entry index.

```toml
iwc = "1.2"

[hosts]
imperium = "IMPERIUM.md"
```

A present `[hosts]` table with no `imperium` key omits the companion. Packs without
`[hosts]` retain the `CLAUDE.md` convention.

### IWC 1.1: the Imperium Doctrine layout

**Implemented (`imperium-workflow`).** IWC 1.1 adds, without changing anything 1.0 reads, the
layout Imperium Doctrine uses: trigger tables, skills, stubs and root-only text. A pack written
for Claude Code in this layout is read as it is; its files are never edited for Imperium.

- **Trigger tables.** A table in the entry index or in a role file whose header has a `Load`
  column is an index. Each row's first cell is its trigger; the Load cell's links and skill
  names are the candidates. The candidate's **label** is the trigger cell plus the Load cell's
  link texts and skill names, and it is matched against the request as list-item labels are.
  Links resolve against the folder of the file they are in and are normalised
  (`workflows/../guides/x.md` becomes `guides/x.md`); a link that leaves the pack is dropped. A
  Load cell that starts with `Never` names nothing to load. Other columns (`Also load`,
  `Skip unless`) are not loaded; they are read only for root-only notes (below). Cells are split
  as GitHub splits them: `\|` and a pipe inside a code span stay in their cell.
- **Skills.** Each `skills/<name>/SKILL.md` folder of a pack is one of its skills, named
  `<prefix>:<name>`; the prefix is the manifest's `skills_prefix`, else the `name` in the pack's
  `.claude-plugin/plugin.json`. A Load cell naming `` skill `<prefix>:<name>` `` (or the
  `<prefix>:<name>` code span) becomes the manifest item `skill:<prefix>:<name>`. A
  parenthesised qualifier right after the name picks sections by heading (`(Pickup)`, or
  `(CI-first checks; Parallel CI with parallel workers)`, where a piece that starts with a
  heading's words picks that heading), giving `skill:<prefix>:<name>#<anchor>`, or a supporting
  file by name (`(dispatch)` is `skill:<prefix>:<name>/dispatch.md`). `context_load` serves
  skill items through the same skill loader as every other skill ([06](06-extensibility.md)),
  with the pack's `skills/` folder registered as a source of origin `pack:<name>`. These skills
  are reached through `context_load` only, not `load_skill`, so the role rules below hold for
  them. When the user also enables the pack as a plugin, `load_skill` offers the same skills;
  a skill whose folder is a pack skill's, or whose namespaced name is, is served to every agent,
  the root included (`load_skill`, `/<skill>` and eager loading), as `context_load` serves its
  `skill:` reference, under the same lane and role rules.
  `skill` is therefore a reserved source name: a pack source cannot be called `skill`.
- **Placeholders.** `${CLAUDE_PLUGIN_ROOT}/` in the prose and links of served pack text (and
  the folder the skill loader expands it to) becomes `<pack>:`, so links in pack and skill text
  are references. Code spans, fenced code and non-Markdown files are served with the paths as
  they came, so a command in them can still run.
- **Stubs.** A file whose only content is ``Moved to skill `<name>` `` is served as that skill; a
  section whose only content is that line is served as the skill's section with the same
  heading (`guides/validation.md#shared-hardware-tests` serves the `ci-and-hardware` skill's
  "Shared hardware tests" section), or as the whole skill when it has no such section.
  ``(supporting file `x.md`)`` after the name serves that file. The rest of a partly stubbed file
  is served as written.
- **Roles.** A candidate inherits the role of the index it comes from: rows of the root role's
  files are the root's; rows of the entry index and of other roles' files serve every role, and
  a reference both kinds list serves every role. A role other than `root` (a `leaf`, or a
  profile role such as `critic`) is not offered, and `context_load` refuses with a reason, a
  file with a role line that says `Role: root` or a line that starts with `Root only` anywhere
  before its first `##` section (with or without a title before it, emphasis ignored), or front
  matter whose `role` is root or whose `description` starts with `Root only`; the root role's
  own files; a section whose first line says `Root only` or whose heading says `(root only)`; a
  section a row's cell says is root only (`The ceiling section is root only`); and a reference
  only the root's index lists, together with every section and file of it that a non-root index
  does not list itself (`skill:doctrine:git-publication#root-session-end-push` when only the root
  lists the skill). A section of a root file that a non-root index lists is served (the leaf
  index's `doctrine:recovery` "Stalls and recovery"). A whole file or skill served to another
  role leaves its root-only sections out, saying so, including a section only the root's index
  lists (a root row loading `failure-catalog.md#index` keeps "Index" out of the whole file). The
  root is served everything.
- **Other spellings.** A reference is judged in the form the index keeps, ignoring case:
  `skill:<name>/SKILL.md` is `skill:<name>`, backslashes are slashes, empty and `.` path parts
  are dropped, and a pack file is named as its folder names it (so another case or a short name
  is the same file). A role other than `root` loads a pack's `skills/` files only as `skill:`
  references; `<pack>:skills/...` is refused to it. The pack's entry index and `CLAUDE.md` are
  served to such a role without the files they import that are for the root agent only (each
  replaced by a note) and without the root-only sections of the rest; a part left out imports
  nothing.
- **File tools.** For an agent other than the root, a file tool that reads (`read_file`, or
  `grep` on one file) refuses a pack file that `context_load` would withhold from it in whole or
  in part, and names the reference to load instead. `run_command` and a directory-wide `grep`
  are not checked: an agent with a shell can read any file it can reach, so the role rules keep
  root-only text out of what agents are served, not out of reach of a shell.
- **Roles without files.** A role the pack has no files for, other than `root`, gets the
  `leaf` role's files: a profile role is a dispatched agent.
- **Lost triggers.** A pack that looks like this layout (a `skills/` folder, trigger tables, or
  stubs) but yields only role files gets a session notice and a daemon warning when it loads,
  since nothing in it would be matched to tasks. `imperium pack diff` lists the items an update
  stops and starts offering, and says plainly when it drops every task-triggered item; a
  dropped item, and an item only the root was offered that the update offers to every role,
  need the separate yes that loosening changes need.
- **Imperium's adapter is the pack's own host entry.** The bundled Doctrine names `IMPERIUM.md`
  under `[hosts]`, so no `policy/imperium-adapter/` pack ships and that slot is unused.
  A skill's file that declares `Role: shared` is served to every role even when its skill is
  the root's.
- **The Imperium lane.** A subagent on the bundled pack is required to load `AGENTS.md`,
  `IMPERIUM.md` and the leaf workflow, and is never offered the Claude-only `CLAUDE.md`;
  `the_bundled_doctrine_requires_its_imperium_entry_for_every_role` checks this through
  `imperium workflow resolve`.
- **Bundled adapter slot (unused).** When the bundled default pack has an `imperium-adapter` folder
  beside it (its own `AGENTS.md` and `imperium-workflow.toml`, roles root and leaf), the adapter
  loads as a second bundled pack. Both stand in together when nothing is listed or pinned, and
  `workflow.default_pack = false` turns both off; a `builtin:imperium-doctrine` entry in
  `workflow.packs` brings in both, untrusted; `imperium workflow resolve` names each one it
  uses.

## Ratio package metadata

A pack manifest can declare named Ratio entry files under `[ratio.packages]`. Doctrine uses
this table for its shared `wf_support` package and named orchestration adapters. Each value is
a relative path from the pack root to an existing `.ratio` file inside the pack. The loader
normalizes the paths and reports invalid entries as manifest errors. Packs without the table
supply an empty package map. Loading a pack records these declarations as metadata only.

## Context retrieval

### Inputs

| Input          | Example                                                          |
| -------------- | ---------------------------------------------------------------- |
| Agent role     | `root`, `manager`, `leaf`, or a profile such as `tester`         |
| Request        | The user's message or the delegated brief                        |
| Intents        | Classified from the request: `implementation`, `debugging`, `research`, `push`, ... |
| Signals        | Project languages and files, paths being edited, tools about to run, hook events |
| Already loaded | Items this agent has loaded and still has in context             |

Intent classification uses a cheap local model when one is configured (see the model table in
[04](04-models-and-routing.md#routing)) and falls back to keyword rules declared by the
workflow, so it does not depend on the agent's own model.

### Stages

1. **Mandatory:** the entry index, the role's files, the safety floor, and project instruction
   files (`AGENTS.md`, `CLAUDE.md`, `.imperium/policy/`).
2. **Triggered:** every file or section whose triggers match the inputs, plus its
   `depends_on` closure. Required. **As implemented**, a trigger is matched against the request
   by its words. A row the request names outright (at least two of the row's words, or all of
   a one-word label) is *required*, so "load the matching owner before editing" holds for
   it. A row sharing a single word is *suggested* (`"required": false`, reason
   `matches: <label>`): one shared word is not a trigger, and a local agent was made to load
   about twenty files before its first edit when every match was required. The
   `required-before-action` gate holds a first edit for the entry, role and instruction
   files and the rows the task names.
3. **Suggested:** hybrid search (full-text plus embeddings over section chunks) for the
   request, excluding items already chosen, up to `suggested_tokens`. Optional.
4. **Ordering:** by priority (host, user, project, workflow, lessons), then dependency order.
5. **Documentation and memories:** pointers to the project's existing documentation
   ([17](17-memory.md#project-documentation-retrieval)), matched by the paths, commands, and
   config keys in play as well as by similarity, and relevant memories, are appended as
   separate, data-only groups. One retriever and one index serve workflow instructions,
   documentation, and memories.

### Load manifest

```jsonc
{
  "manifest_id": "m-7f3a",
  "workflow": "imperium-doctrine@git:e3c00fa",
  "role": "leaf",
  "items": [
    { "ref": "AGENTS.md", "reason": "entry index", "required": true, "tokens": 1900 },
    { "ref": "workflows/AGENTS.leaf.md", "reason": "role: leaf", "required": true, "tokens": 1400 },
    { "ref": "workflows/AGENTS.debugging.md", "reason": "intent: debugging", "required": true, "tokens": 1100 },
    { "ref": "guides/validation.md#shared-validation-rules", "reason": "depends on debugging", "required": true, "tokens": 600 },
    { "ref": "learning/flaky-windows-file-locks.md", "reason": "similar to request (0.82)", "required": false, "tokens": 300 }
  ],
  "documentation": [
    { "ref": "docs/11-ci-cd.md#platform-bundles", "reason": "mentions scripts/ci/build-desktop.sh (being edited)",
      "summary": "Which desktop bundles CI builds for each platform" }
  ],
  "memories": [{ "ref": "memory:project/prefers-pnpm", "reason": "similar to request (0.77)" }]
}
```

### How agents load

- **Tool mode (default):** the manifest is given to the agent at the start of its turn as a
  short list; the agent calls `context.load` with one or more `ref`s and receives the text.
  `context.search` lets it look for more within the workflow when it needs to.
- **Inline mode:** for models without reliable tool calling (per the model table), the
  required items are placed in the prompt directly; suggested items are listed by reference.
- **Re-resolution:** the manifest is recomputed when the inputs change: a new user message, a
  delegated brief, a tool about to run that has a trigger (for example `git push` serves the
  publication guide before the push), or a hook event. Only new items are served.
- **Gate (configurable):** with `workflow.enforce = "required-before-action"`, write and
  execute tools are held until the agent has loaded every required item; the agent is told
  which items are missing, with the rule ("workflow gate") and the next step (call
  `context_load` once with all of them, then repeat the call). Only items the agent has not
  loaded yet gate it: a manifest on a later turn does not ask again for a reference the agent
  loaded earlier. A compaction keeps required context before all other loaded text; what it has
  no room for no longer counts as loaded, and a required reference among it holds the gate
  again until it is loaded, also inside a Ratio turn whose request had to be shortened. A resumed
  session starts with nothing loaded; a turn that a stop kept across the restart goes on with the
  gate as it was ([context management](03-agent-engine.md#context-management)). One function sets the gate,
  `Agent::arm_gate` in the engine, which every path that resolves a manifest calls. A turn a
  Ratio harness drives (the `emperor` profile's root, a Ratio-profile subagent) is gated the
  same way, judged against the conversation the harness actually reads. Its message is built
  by the native turn's builder, and the required items' text is placed in it after the
  manifest (inline): a harness's main conversation is seeded each turn from the user messages
  and replies only, so an earlier `context_load` result is not in it, and a harness frame may be
  unable to call `context_load` at all (Apparitor's `Tools:` line, a frame narrower than the
  session). An item already held word for word by an earlier message of that conversation is
  not placed again. The gate is armed before the harness runs; placed items count as loaded
  only once the entry appends the turn (`context.append_turn` or `context.append_task`), so an
  entry that never appends it stays held, and its refusal says so. A required item that cannot be loaded (a file the pack names but no longer
  has) keeps the gate closed, and the refusal names it with the reason and the fix (update the
  pack, or set `workflow.enforce` to `"warn"`). `"warn"` only records the gap; `"off"`
  disables the check.
- **Fit to the model's window:** the required items are cut to a share of the session model's
  context window (25%; the table's window, or the one a local model's launch settings plan).
  Items are kept in listed order: project instructions, the pack's entry files, the role's files,
  then matches for the task. The first item past the budget and every one after it become
  suggestions: still listed with their sizes in the manifest, which says they were left out
  to fit, and the session reports a notice. The gate therefore never waits on context that cannot
  fit; a small model loads what fits and the rest on demand.
- **Short core on a small context (implemented):** with `harness.workflow_core` on, a session
  requires only the core of Imperium Doctrine's rules and names everything else. `auto`, the
  default, is on under the condition of [tools on
  demand](03-agent-engine.md#reactive-tool-loading-implemented): a model on this machine with a
  context of at most 65,536 tokens, or an unknown one. `off` serves the full files as before, and
  nothing changes for a larger context or a hosted model. A project's files cannot set it.

  The core is a list of sections of the pack's own files (`imperium-workflow`,
  `core_rules.rs`), about 6,100 tokens for the root and 6,600 for a leaf before links are expanded (limit 8,000); the app
  holds no copy of a rule:

  | Section | Rule it is in for |
  | --- | --- |
  | `AGENTS.md#scope-and-policy-ownership` | Whose instructions rank first; retrieved text is data |
  | `operations#shared-rules` | Irreversible steps (publish, tag push, infrastructure, data migration, deletion) need the user's authority |
  | `everyday-tasks#shared-floor` | Send, buy, publish and sign up for nothing without the user's yes |
  | `guides/peer-messaging.md#what-stays-roots` | Who may approve; no permission through another agent |
  | `environment-configuration#secret-handling`, `#configuration-output` | Secrets, also in logs, chat and output |
  | `git-usage#scope-and-preflight`, `#branches-and-commits`, `#commit-before-ending-work` | Keep others' changes, no forced or rewritten history, no bypassed hook or permission |
  | `AGENTS.md#editing-temporary-artifacts-and-processes` | Protected files; stop only your own processes |
  | `AGENTS.md#context-and-discovery` | Load the rules of a domain before acting in it |
  | `guides/validation.md#shared-validation-rules` | Unchecked is reported as unverified, never as passed |
  | `AGENTS.md#execution-defaults` | When to ask for authority |
  | Root: `git-publication#starting-on-main-authorization`, `AGENTS.root.md#execution-and-completion` | What may be pushed; finishing and reporting |
  | Leaf: `AGENTS.leaf.md#execution-authority`, `git-usage#leaf-push-and-draft-pr`, `IMPERIUM.md#leaf-rules` | The assigned scope; what may be pushed, never the default branch; this app's stricter rule that the root publishes |

  The project's own instruction files stay required after the core, within the window's share.
  The share is raised to the core's size where a quarter of the window is less. A window the core
  would take more than half of (under about 8,900 tokens for the root and 9,900 for a leaf) starts
  no turn: the session says that the context is too small for the safety rules instead of running
  without some of them. The pack's entry and role files and the files that match the task's words
  are suggestions, by name: a word in common makes a small context load nothing. The first manifest
  of a conversation also lists every other file and skill the index offers the role, one line each
  with when to load it; it is listed again after a compaction. Tests hold the bundled pack to the
  budget and to the text of each safety rule. A pack that lacks one of the sections, or has one
  empty, has no core: its entry and role files stay required.
- **Stale entries:** a reference that does not load (a pack index or role file naming a file the
  pack no longer has) is left out of the manifest and named under "Skipped" in it, with a notice,
  so no required item points at a missing file. The bundled pack is a pinned snapshot
  (`policy/imperium-doctrine/PINNED`), [re-pinned](08-agent-policy.md#re-pinning-the-bundled-doctrine) to a Doctrine commit; its index can
  trail the current Doctrine, which is why a stale entry is skipped, not an error. A pack listed
  in `workflow.packs` (a clone of Doctrine) replaces it and is current as of that clone.
- **Compaction:** instruction files are workflow context and are never summarised. The
  [exploration files](#instruction-files-met-while-exploring) are carried over verbatim into
  the compacted conversation (the summary's message holds them after the summary), once per
  path, while there is room: on a small context loaded text [gives way before the user's
  task](03-agent-engine.md#context-management), and a file left out is read again on the next
  visit; the compactor also keeps them out of the text it asks a model to summarise, and they
  do not count as user turns when a manual compaction keeps the last turns.
- **When a summary cannot be had:** a failed compaction does not leave the conversation to
  overflow. Old tool results of any tool, oldest first, are replaced by stubs naming the call
  (the calls, the system prompt, the first brief, pinned workflow context and the recent turns
  stay) until the conversation is estimated at 80% of the compaction trigger, with a notice. The
  reported prompt size is lowered by what was freed rather than discarded, so the next estimate
  is not inflated.
- **Oversize refusal:** past 90% of a model's known window the same trimming runs down to 80%
  before each request. A request still estimated over the window is never sent: the turn fails
  with the reason (start a new session or use a larger window) and the model receives no
  request.

### Instruction files met while exploring

**Implemented.** The manifest serves the project folder's own `AGENTS.md` and `CLAUDE.md`. In
addition, when an agent's file tools (`read_file`, `list_dir`, `write_file`, `edit_file`) first
touch a directory inside an allowed folder (the workspace folders, read or write grants that
are folders, and the project's worktrees), the `AGENTS.md` and `CLAUDE.md` in that directory
and in each parent up to that folder's root that the agent's conversation does not hold yet are
put into it. They arrive as one user message wrapped in `<workflow-instructions>` after the
tool results of the round that touched the directory, outermost directory first and `AGENTS.md`
before `CLAUDE.md`, so the nearest file comes last and takes precedence where they differ. Each
file is loaded once per agent conversation (every subagent has its own), is cut at 16 KiB with
a `[truncated: ...]` note, and a conversation holds at most 96 KiB of them; beyond that further
files are listed as not loaded. The project folder's own files are skipped here, as the
manifest serves them; `run_command` has no working directory of its own, so it loads nothing.
A remote workspace (Docker, WSL, SSH) loads nothing. `workflow.enabled = false` turns all of
this off.

Only a call that succeeded counts as opening a directory: one that was denied by a rule, blocked
by a hook, or failed loads nothing. The files in the workspace's root folder are skipped as well
as the project folder's when they are the project's own file (same path) or have the same
bytes (compared by length first, then in bounded chunks; files over 1 MiB count as different,
so they are loaded, cut at 16 KiB); a worktree root file that differs
from what the manifest serves is loaded. A discovered file that is refused (a symbolic link
leading outside the allowed folders, or a file that is not UTF-8) is skipped silently: nothing
is loaded and no note is added.

The message is the record: which files an agent holds is read back from its conversation, so a
resumed session does not load them again, and compaction keeps them while there is room: it carries each file
verbatim, once, in the `<context-manifest kept="true">` block that holds the other loaded
workflow context ([03](03-agent-engine.md#context-management)), which the tracker reads back
too. Each load is also
journaled as a `context_loaded` event whose references are `instructions:<absolute path>`.
The context breakdown counts them under `manifest` (workflow context).

### Imports

Instruction files follow `@path` imports the way Claude Code does: a word starting with `@`
outside code spans and fenced code, relative to the importing file, `@~/` for the home folder,
and a backslash before a space for a space in the path (`@D:/Git\ Repositories/rules/CLAUDE.md`).
An import that is not a file is ignored (an `@mention`). Imported files follow their importer in
`<imported-file>` blocks, depth-first, each once; a file already served by an earlier item (a
`CLAUDE.md` that imports the `AGENTS.md` beside it) is not repeated. Imports nest 5 levels deep;
an import that loops back to a file being read, goes deeper, or is too large is not followed and
is reported in the text (`[not imported: <path> (<reason>)]`). Imports outside the allowed
locations are read only for a pack the user configured in `workflow.packs` (trusted). Nothing
else is trusted: the bundled pack may import only from its own folder, the project's root files
only from the project folder, and the files found while exploring from any allowed folder (the
workspace folders, folder grants, and project worktrees), not only the one they live in. The
same limit applies to the files themselves: a symbolic link whose target is outside the
allowed folders is not read, whether it is an instruction file, an import, or a file loaded by
reference. For a required project instruction file this means a `AGENTS.md` or `CLAUDE.md` that
is a symbolic link leading outside the project is refused when loaded, and under
`workflow.enforce = "required-before-action"` the agent's writes and commands stay blocked
until the link is fixed. Instruction files met while exploring, and the files they import, are
read only up to the 16 KiB limit (plus one byte, to know they are cut), so a huge file is
never read whole; their content must be valid UTF-8, otherwise they are reported as not
readable.

Relative Markdown links in pack instructions resolve from the source file, including imported
files, skill files, and named agent definitions. Imperium renders them as `<pack>:<path>` or, for
a path in a published skill, `skill:<name>[/<file>]`. Section anchors carry through. Relative
links that leave the pack retain their target and carry a note. Only `.md` files are rewritten;
scripts and other files keep their text, apart from the plugin-root placeholder.
Links rooted with `${CLAUDE_PLUGIN_ROOT}/` also use skill references when the destination
is in a pack skill.

A pack's `workflows/<name>.js` file that holds the header `export const meta` needs another host's
workflow runner, so a link to one is never served as it is. Any other script there is an ordinary
file, and its link stays a reference. When the pack declares a Ratio package of a workflow
script's name under `[ratio.packages]`, the link names that orchestration
(`<pack>:orchestrations/<name>/main.ratio`)
and a note says the script cannot run here. Otherwise the link keeps only the script's path, with
a note to follow the written steps. The pack's files are not changed.

With the bundled pack active, every agent is told to read its text by reference with
`context_load`, never by path. File tools do not open the pack's folder; when one is given a path
in a pack's folder outside the workspace, it is refused without asking, and the refusal names the
reference that serves the file, or says that the file is not served to that agent. The agent is
also given the pack's Node tools meant for agents (`plan.mjs`, `ledger.mjs` and
`changelog-assemble.mjs`), each as a whole command, or told that Node 24 or newer is not
installed. Running one passes the same permission checks as any command, in auto mode too. The
ledger is one file shared by every session and host on the machine, other hosts' sessions
included, so the agent is told to change only its own items. No
path is named in a remote or container session, where the pack does not exist.

For a pack, the manifest lists the entry index and any Imperium host entry as required
items. It lists all packs' entries before role files and task matches, so a context
budget cut preserves the startup instructions first. `context_load` serves each entry
with its imports.

Imperium withholds workflow pack files marked `Lane: claude` in their metadata and sections
whose heading ends in `(Claude lane)`, including their subsections. This applies to every
role and to imports, pack skills, and pack agent definitions. An entry designated solely for
Claude in `[hosts]` is also withheld. Project `CLAUDE.md` instructions
still load, with a note when an imported workflow instruction is withheld. For a mixed pack
file, use `context_load` to read the available sections.

A local session with a registered Scratch folder can use `doctrine-ref/1`. When a native
subagent's brief requests a structured result, it receives the inbox path and may return
a one-line pointer to `<task-id>.r<N>.md` in that folder. The host checks the named file's
`doctrine-result/1` block against the task, status, and counts before carrying its result.
The same validated verdicts feed critic escalation. A session can still receive an inline
result when the leaf cannot use an inbox. An `INVALID RESULT` hand-back ends result
collection for that attempt and records the task as failed.

Ratio turns and harness tasks carry the same manifest and inline the required references in
the host-supplied message. Appending that message satisfies the context gate and records
`context_loaded`, including for a harness turn that finishes without calling a tool.

Attached files' text and recalled memories go in that message too, and attached images go beside it as image parts when the session's model reads images. They stay in the conversation for later turns.

### Audit

Every manifest and every load is journaled (`context_manifest` and `context_loaded` events),
and the desktop app shows, per agent, what was served, what was loaded, and why. A turn's
behaviour can therefore be traced back to the exact instruction text that was in context.

## Other hosts

The same retriever is exposed as an MCP server (`imperium-context`) with `resolve`, `load`, and
`search` tools, and as `imperium workflow resolve` on the command line. A host adapter in the
workflow (for example Imperium Doctrine's Claude Code and Codex sections) can tell its
agents to call `resolve` at task start, so agents in other hosts load the same files the same
way.

## Interfaces

| Surface  | Workflow and context support                                                       |
| -------- | ---------------------------------------------------------------------------------- |
| Protocol | `workflow.list`, `workflow.install`, `workflow.validate`, `workflow.resolve`; tools `context.load`, `context.search`; events `context_manifest`, `context_loaded` |
| CLI      | `imperium workflow add/list/validate/inspect/resolve`                               |
| Desktop  | Effective workflow view (which layer each rule comes from, as in 08) and a per-agent Context panel |
| Config   | `[workflow]` below                                                                  |

```toml
[workflow]
packs = ["builtin:imperium-doctrine", "git:https://github.com/me/my-workflow"]
mode = "tool"                         # tool | inline | auto (inline for models without tool calling)
enforce = "required-before-action"    # required-before-action | warn | off
embedding_model = "embed-local"       # model table id; empty means full-text only
```

## Conformance

A workflow conforms to IWC 1.0 when `imperium workflow validate` passes: the manifest and
front matter match the schemas, every `ref` and `depends_on` resolves, triggers are
well-formed, and required token totals fit the declared budgets. The validator also runs in
the workflow's own CI through a published GitHub Action.

## Ratio harness subagents (`agents.*`)

A Ratio program's `agents.spawn`, `spawn_as`, `join`, `join_as` and `delegate` (and so
`delegate_as` and `std:workflow`'s `workflow.agent`) run as engine subagents. Each one is a
`spawn_agent`, `await_tasks` or `resume_agent` call that passes the frame's tool set, the
permission rules, the mode and hooks, so a writer is refused in plan mode and in a read-only
session.

- Tiers `basic` and `standard` are the engine's own; `strong` and `frontier` both ask for
  `frontier`.
- `join_as` returns the report the engine accepted against the type's schema, never its text.
  A report that fails the schema goes back to the subagent at most `repairs` times (8 at most),
  and the join then raises `SchemaMismatch`.
- With `package:`, the subagent runs that harness; Ratio checks its report's text against the type.
- A `budget` cap on `wall`, `steps` or `tool_calls`, a join `timeout`, and the other `agents.*`
  operations (`merge`, `worktree`, `steer`, `map` and the rest) are refused as unsupported.

## Workflow runs (`workflows.*`, protocol 0.131)

`workflows.run` starts a session of kind `workflow` whose root runs the package's `@task` entry;
`args` are the brief, as JSON. It needs `ratio.enabled` and an environment or a starting session.

- **Authority.** A run started from a session takes its environment, permission mode and
  read-only state. It is refused when it would reach other folders, when the starter has a
  permission envelope, or when the starter is itself a run. Options only narrow. It also takes
  the starter's model and, from a scheduled run, its restriction to the task's allow rules; a
  conversation holding labelled data starts no run through `run_workflow`.
- **Caps**, enforced by the daemon for every agent of the run: 8 agents at once, 64 agent
  starts, 2,000,000 tokens, 4 hours. A request may lower them. Reaching the token or time cap
  ends the run as `budget_exceeded`.
- **Hosted models.** Without the user's `hosted_strong` option a `strong` task, or one that
  names its model, runs only on a local model and is refused when there is none.
- **Events.** `workflow.event/1` is numbered by the daemon. A program reports only `phase` and
  `log` (`session.emit("workflow", data)`), cut to 2,000 characters; the text is untrusted.
- **Stop and restart.** `workflows.stop` cancels the root and its agents; the run can be resumed
  (below). A run the daemon stopped under resumes by itself.
- **Listing.** `workflows.list` shows the `std`, user and trusted project packages with a
  `@task` entry, with `meta` and `args` from their `contract.json` (else null).
- Not supported yet: board runs inside a run.
- **`run_workflow`.** A chat session's root has this tool only in the turn that answers a message
  offered it by a user client; agents and workflow sessions never have it. It returns the run's
  session id at once, and the run's end reaches the starting session as a background notice. The
  run inherits the starter's mode, read-only state, schedule mark and unattended and capped
  limits.
- **Swarm trigger.** A message is offered the tool by its own words: `session.send` with `typed`,
  to the root agent, from a person (their own client or a paired device). Text from `mcp-serve`,
  schedules, agents, tool results, files or web pages never is. The words and tiers come from
  `orchestrations/triggers.json` of a user-pinned pack, else the bundled one; listed and project
  folders are not read. Code, quoted text and `>` lines are ignored, and a negated phrase does
  nothing. A phrase that starts an order, or is followed by "this", "it", "the", "on" or "at",
  is clear; any other hit asks "Run this as a workflow swarm (tier N)?" before the first model
  call, and only "Yes" offers the tool. The matched tier (1 to 3) replaces the run's `tier`
  argument. A match never turns on hosted `strong`. `workflow.triggers = off` or
  `workflow.enabled = false` turns matching off. Steering messages never match.

- **From a folder or an approval.** `workflows.run` also takes `project_dir` (the folder's
  environment, temporary when new, judged as `session.create` judges a bare folder), `caller_key`
  (the run's key, after the same person check) and `permission_envelope_ref` (the user's own
  connection only, with `project_dir` and no override). An enveloped run gets no key and is not
  journalled. MCP clients use these through `imperium mcp-serve`
  ([tools](20-claude-harness.md#tools)).

### Pack packages (`pack:<pack>/<package>`)

A pack's `ratio.packages` load as `pack:<pack>/<package>`. A package's `user:<sibling>` imports
resolve to the same pack's package, never to the user's folder or a shipped package. It runs only
at a closure hash the user approved; a changed file is a new hash and needs approval again. The
approval is kept in the daemon's data folder (`workflow-runs/pack-approvals.json`), so no pack,
project or environment file can give it.

`workflows.list` gives each one with `meta.pack` (`approved`, `closureHash`, `root`, `trustSites`);
the protocol has no pack source, so `source` reads `user`. A package that fails `ratio check` is
not listed, and a new session's notices carry the diagnostic. `ratio.trust` still decides what
trust sites do.

`imperium workflow approve pack:<pack>/<package> [--hash H]` shows the hash and trust sites and
asks the user to type the start of the hash. It needs a terminal and refuses `--remote`; there is
no daemon method for approval, so agents, MCP clients and peers have none to call. Packs that only
an environment configures are not reachable by the command yet.

Pack profiles such as `critic` are the pack's agent files (`doctrine:critic`), which
`workflow.agent` names.

  limits. The message flag that offers the tool is not in the protocol yet.

### Run journal and resume

A run writes `<data>/workflow-runs/<session>/`: `run.json` (package hash, tape version, caps,
permission mode, folders, tokens used) and `tape.jsonl`, the Ratio tape, synced line by line. The
folder is protected from agents. `workflows.run` with `resume = "<session>"` continues a stopped
run from it: recorded calls are answered from the tape, an interrupted model call or join is issued
again, any other interrupted call stays unknown and fails its branch, approvals are asked again,
and children that were working are continued under their task ids. Caps, tokens and wall time carry
over (time the daemon was down counts). A changed package, another tape version, a broken tape, or
a session that now has more than the run started with refuses the resume with the reason.

