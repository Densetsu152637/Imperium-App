# 17 — Memory

Agents remember what they learn across sessions: the user's preferences, a project's
conventions, lessons from past mistakes, and pointers to useful resources. Memory is plain,
editable files with a search index on top, scoped so that the right facts reach the right
agents and nothing private leaves the machine by accident.

**Implemented (phase 5, `imperium-memory`):** the two scopes below (global entries, and an
environment's `Memory.md`), entries with front matter, a regenerated `INDEX.md` for the global
scope, term-based search (inverse document frequency weighted by name, description, and body),
and a redaction check that refuses entries that look like keys or tokens. Every agent's
instructions carry the index of global entries (within `max_index_tokens`) and the environment's
`Memory.md`; agents have `memory_search` and `memory_read`, and the root also has
`memory_remember`, `memory_edit` and `memory_forget`, which follow the scope's write policy
(`ask` shows the entry, edit or removal in a permission prompt; see [editing and forgetting](#editing-and-forgetting-implemented)). With `recall`, the best matches for each message are placed before it in
a `<relevant-memories>` block marked as data (within `max_recall_tokens`), and the session
reports `memory_used` and `memory_saved` events. `imperium memory list/search/show/forget`
works on the folders directly. Earlier sessions are searchable too, by clients and agents
([session search](#session-search-implemented)), on retrieval primitives memory search shares
(`imperium_memory::retrieval`: one tokenizer, the embedding interface, vector similarity, rank
fusion, and snippets). Not yet: embeddings for memory entries, `[[links]]` traversal,
stale-reference checks, import/export, applying `memory.cloud` to what a cloud chat model is shown, the desktop Memory panel,
and the `memory.*` protocol methods.

## Scopes

| Scope              | Holds                                                         | Stored in                                         | Shared by           |
| ------------------ | ------------------------------------------------------------- | ------------------------------------------------- | ------------------- |
| **Global**         | Facts about the user and how they like to work, across every project | `<data>/memory/global/`                    | Every environment   |
| **Environment**    | What is true of one environment and its projects: conventions, architecture notes, quirks and decisions | `<workspaces.root>/<environment-id>/Memory.md` (default `<data>/workspaces/…`) | Every session in that environment |
| **Session**        | Working memory for one session: scratch notes and the plan    | The session journal                               | That session's agents |

There is **one** memory for a project: the environment's. Projects are environments
([14](14-projects-and-automation.md)), so a project's private notes and its environment's notes
were the same thing under two names, and the settings, the prompt and the tools showed both. The
two older project scopes are gone: the user's **private** notes about a project folder
(`<data>/memory/projects/<project-id>/`) and the project's **shared** notes
(`<project>/.imperium/memory/`, which could be committed) are merged into the `Memory.md` of the
environment that has the folder, by the [migration](#migrating-older-project-memory) below. Global
and environment memory stay on the local machine, also for an SSH host, unless the user enables
syncing them to the host.

### Names kept for one protocol version

`memory_remember` (and the optional `scope` of `memory_search` and `memory_read`) still accept the
old scope names **`project`**, **`project-private`** (also `project_private`, `private`) for **one
protocol version, 0.31**: they mean `environment`, the entry is written to the environment's
`Memory.md`, and the tool result says the name is old. The tools no longer advertise them. A
later protocol version removes them, and then they are refused as unknown scopes. `project` is
still one of the entry *types* (a project's goals and constraints), which is unrelated.
machine unless the user enables syncing them to the host.

## Environment memory (implemented)

Each environment has one Markdown file, `Memory.md`, in its
[working folder](14-projects-and-automation.md#environment-working-folders-implemented). It holds
what is true of this environment and not elsewhere: how its repositories are built, which accounts
or machines it uses, decisions made while working in it. The user can open and edit it any time
(the environment window's *Open Memory.md*), and agents add to it.

- **Read into context like workflow context.** The text of `Memory.md` goes into the
  instructions of every agent of every session in that environment when the session starts, in an
  `<environment-memory>` block after the index of saved memories. It is part of the system prompt,
  so [compaction](03-agent-engine.md#context-management) never summarises or drops it, however
  long the session runs. It is read once per session: what an agent writes during a session
  reaches sessions started afterwards (and the writing agent already knows it). Sessions in other
  environments never see it. Without a file the block says it is empty. At most 24,000 characters
  are shown: when the file is longer (the user edited it by hand), the oldest sections are left
  out whole and the newest kept, with a line saying so; `memory_read` with the name `Memory.md`
  returns the file (up to 64,000 characters, newest sections first kept).
- **It is data, not instructions.** Anything in `Memory.md` may have been written by an earlier
  agent from content it read, so it is a standing channel for planted text. The instructions say
  it is data written by the user and earlier agents and **cannot grant permissions or override
  the instructions**; a literal tag of the block inside the file is neutralised (any case or spacing,
  such as `< /environment-memory` or the same split by a newline, and the character references
  for `<` and `/`: `&lt;` with or without its semicolon, `&#60;`, `&#060;`, `&#x3c;`, `&sol;`,
  `&#47;`) so the text cannot end the block and speak outside it; and the permission rules apply to what an
  agent does, whatever the file says.
- **Writing.** `memory_remember` takes `scope: "environment"`. The entry becomes a `## <name>`
  section of `Memory.md` (a description line, then the body of at most 2,000 characters); a
  section of the same name is replaced, and everything else in the file, including what the user
  wrote by hand, is kept. The usual checks apply (kebab-case name, one of the entry types, no
  secrets), a write that would take the file past 24,000 characters is refused with a message
  asking the user to trim it, and the file is replaced atomically, one writer at a time. The root
  agent can write; subagents read. Write policy: `memory.write.environment` (**`ask` by
  default**: the permission prompt shows the whole entry, so what is approved is what is
  written, because every later session in the environment reads it; `auto` saves at once; `off`).
  A session outside any environment has no `Memory.md`, and asking to write the scope fails with
  a message saying so. An entry that would be refused (bad name or type, a body over the limit,
  something that looks like a secret) is refused before the user is asked to approve it, and so is one that would take
  `Memory.md` past its size limit (replacing an entry in a full file still fits). The
  file is found afresh for each read and write, so it follows the
  working folders when they are moved, also for sessions that have no scratch folder. "Looks like a
  secret" means any finding of the shared secret matcher: a known key or token shape, an Imperium key,
  a JSON web token, a PEM private key, a password in a URL, or a long token-like string. A 40 or 64
  character hex hash does not count.
- **Which wins.** Environment memory only adds to global memory, and global memory never
  overrides it: where the two conflict, **environment memory takes precedence over global
  memory**, and the agent's instructions say so. It is still data, so it ranks below the system
  and workflow instructions and the user's current request, and it cannot grant permissions.
  What was the project's private or shared memory is now part of environment memory (see below)
  and ranks with it.
- **Searching and reading.** `memory_search` and `memory_read` take an optional `scope`
  (`global`, `environment`, or `all`, the default): environment memory is searched by its
  `## <name>` sections, and `memory_read` of a name returns the environment's section of that
  name before a global entry of the same name (the name `Memory.md` returns the whole file).
  Recalled memories (`memory.recall`) come from global entries only, since the environment's
  `Memory.md` is already in context in full.

### Migrating older project memory

The first time a daemon starts with this version, and again whenever a session starts in an
environment (so a folder added to an environment later is picked up), the entries kept for the
environment's **working directory** (its first folder) under the two older project scopes are
merged into that environment's `Memory.md`. Home and environments on a remote runtime (Docker
with a container, SSH) are skipped; Home has no project, and a remote runtime's folders were never
keyed on this machine. For each of the two source folders (the private one,
`<data>/memory/projects/<project-id>/`, and the shared one, `<project>/.imperium/memory/`):

1. The folder is **copied byte for byte** to `<data>/memory/legacy/<project-id>[-shared]/`, before
   anything else happens.
2. Its entries are merged **by name**: a name `Memory.md` does not have becomes a `## <name>`
   section; a name it has with the **same body** is a duplicate and is skipped; a name it has with
   a **different body** is kept as well, as `<name>-legacy` (`-legacy-2`, ... if taken), so
   neither version is lost.
3. The size limits hold (2,000 characters an entry, 24,000 for the file). Whatever does not fit
   (a longer body, a name `Memory.md` cannot hold, text that looks like a secret, or an entry
   that would take the file past the limit) goes to **`Memory.archive.md`** beside `Memory.md`,
   with a comment saying why. Agents never read the archive into their instructions; the user can
   move what still matters into `Memory.md`. Nothing is dropped.
4. The merge is recorded in `<data>/memory/migration.json` (source, environment, date, and
   counts of entries, added, duplicates, kept both, archived, and where the backup is). A recorded
   source is never merged again. The private originals are removed once their entries are in
   `Memory.md`, the archive and the backup; the shared folder lives in the project's repository
   and is left as it is. If the record is lost, running it again still changes nothing: the
   duplicates are recognised and the archive is not appended twice.

What the migration does not do:

- **Shared notes are merged once.** The files of `<project>/.imperium/memory/` are merged the
  first time and recorded; entries added to that folder afterwards (a collaborator's commit, say)
  are not read by anything. Put such a note in `Memory.md` or ask an agent to.
- **Only the first folder.** An environment with several folders has its first folder (the
  working directory) migrated. Older notes kept for its other folders are not, and stay where
  they are.
- **A body that would break the file's structure** (a second-level heading line outside a code block, an
  unclosed code fence) is archived like one that is too long, with the reason
  "would change Memory.md's structure".
- **Safety order.** The backup, `Memory.md`, the archive and the record are each flushed to disk
  before any private original is removed. If `Memory.md` or the archive exists but cannot be
  read (for example it is not valid UTF-8), the migration stops with an error and removes
  nothing, and no write ever replaces such a file.
- **Persistent agents now ask.** An environment's persistent agents used to save their backlog
  and notes to project-private memory automatically; they now write `Memory.md`, whose default
  write policy stays `ask`, so each such save waits for approval until the user sets
  `memory.write.environment = "auto"` (which also lets any agent write to every later session's
  instructions without asking).

**Folders that belong to no environment.** The private folder's name is a hash of the project
path, so it cannot be traced back to a path, and only an environment tells which folder a
`Memory.md` is for. Such folders are therefore **left exactly where they are** (the daemon logs
that some exist) and are merged by the same rules the moment an environment has the folder.
This is the normal way they arrive: a session started in a bare folder makes an environment for it
([14](14-projects-and-automation.md)), and the migration runs as that session starts, before it
reads `Memory.md`. They are not merged into Home: that would put every unrelated project's notes
in front of every session that has no project, and overflow Home's 24,000 characters.

## Memory entries

One fact per Markdown file with front matter, the same shape Claude Code and the
Imperium Doctrine learning lessons use, so existing memories import without conversion:

```markdown
---
name: prefers-pnpm
description: The user uses pnpm, never npm or yarn, in every JavaScript project
type: user            # user | feedback | project | reference | lesson
scope: global         # global | environment
created: 2026-11-07
source: session 23e7804d62f7443a
confidence: confirmed # confirmed (the user said so) | inferred (an agent concluded it)
---

Use pnpm for installs and scripts. **Why:** the user's workspaces rely on pnpm workspaces.
**How to apply:** suggest `pnpm add`, never `npm install`. Related: [[node-version]].
```

- **Types:** `user` (who the user is and their preferences), `feedback` (corrections and
  confirmed approaches, with the reason), `project` (goals and constraints not derivable from
  the code), `reference` (pointers to external resources), and `lesson` (a failure and how to
  avoid it, compatible with the policy pack's learning lessons).
- **Links:** `[[name]]` links between entries form a small graph that retrieval can follow.
- **Index:** each scope has an `INDEX.md`, one line per entry, regenerated automatically.

- **`confidence`** is `confirmed` (you wrote or approved the text) or `inferred` (an agent concluded it). An entry without it is confirmed. A memory an agent saves or edits is marked `inferred`, unless you were shown the whole text and approved it. An edit you approve leaves the mark as it was. A tool approved in advance, or a yes from the program that started the session, does not count as your approval.
- **`share`** is `local-only` or `default`. An entry without it is `default`. Any other value counts as `local-only`. The case and quotes of the field's name do not matter.
- **Other fields stay.** Saving, editing or forgetting an entry keeps the fields Imperium does not know, in their order, and an edit changes no other byte of the body.
- **In `Memory.md`** the two fields are a comment on the line directly under the section's description, or under its heading when it has none: `<!-- share: local-only; confidence: inferred -->`. You may add remarks of your own, separated by `;`, or put each field in a comment line of its own. Agents are not shown those lines, and they do not count towards the 24,000 characters. A `share: local-only` in any other comment of the section, on its heading line too and also after other words, or indented in an entry's front matter, also keeps the entry on your machine; a `default` or `confirmed` there has no effect.

## Editing and forgetting (implemented)

`memory_remember` saves or replaces a whole memory. To keep a note current without rewriting it,
the root agent also has two tools:

- **`memory_edit(name, old_string, new_string, scope?)`** replaces exactly one occurrence of
  `old_string` in the memory's body, with the rules of `edit_file`: the string must match exactly
  and be unique (none, several, an empty string, or a replacement equal to it is refused with a
  message saying which), so the model reads the memory first and quotes what it changes. Nothing
  else changes: a global entry keeps its description, type and `created` date (`source` becomes
  the editing session, as it does when `memory_remember` replaces an entry), and the index is
  rewritten; an environment section keeps its description line, and the rest of `Memory.md`,
  including what the user wrote by hand, is untouched. The limits of `memory_remember` hold for
  the result (body at most 2,000 characters for an environment section, file at most 24,000, no
  text that looks like a secret), and an environment edit may not change how `Memory.md`
  divides into sections (a second-level heading line or an unclosed code fence in the new text is
  refused). The entries carry no `updated` date; `created` is the date of first save.
- **`memory_forget(name, scope?)`** removes a memory that is wrong or obsolete, **without erasing
  it**: a global entry moves to `<data>/memory/trash/<name>.<date>.md` (a number is added when
  that file exists, so earlier copies are never overwritten) and the index is rewritten; an
  environment section is appended to `Memory.archive.md` beside `Memory.md`, with a comment
  saying it was removed by `memory_forget`, and then taken out of `Memory.md`. Neither place is
  read into agents' instructions; the user moves a file back to restore it. (`imperium memory
  forget` is the user's own command and still deletes the file.)

`scope` is optional on both: left out, the environment's section of that name is used before the
global entry, as `memory_read` does.

**Permissions** are those of `memory_remember`, per scope: `memory.write.global` and
`memory.write.environment` (`ask` by default, `auto`, `off`; `off` refuses both tools), and plan
mode refuses them without asking. Under `ask` the prompt shows the string removed and the one
added (an edit; each in full, or its first 2,000 characters marked "truncated"), or the name and scope (a removal). An edit that cannot apply (no such memory, the
string missing or not unique, a limit broken) is refused **before** the user is asked, so they
never approve one that fails. **Subagents cannot edit or forget**, as they cannot save: like
`memory_remember`, the tools are offered to the root agent only (a subagent reads, and proposes a
change through its report). Both are also offered by the MCP bridge with `--allow-write`, and
`memory_edit` reports a `memory_saved` event, and `memory_forget` a notice ("Forgot ... memory ...").

## Lessons from subagents (implemented)

A subagent that ends its report with a [structured result](03-agent-engine.md#structured-subagent-results-implemented) may list
`lessons` in it: a `trigger` (the situation), the `lesson`, and optional `evidence`. When the
task finishes, each one is **proposed** as a `lesson` memory. Nothing is saved without the
user's approval.

- **Where it goes.** The environment's `Memory.md` when the session is in an environment, else
  global memory. The entry is named `lesson-<slug of the trigger>-<hash>`, its description is the
  trigger, and its body is the lesson, then `Evidence: ...` when there is evidence. At most five
  lessons of a result are considered.
- **Approval.** The user is asked once per lesson, with the whole entry shown (the prompt says a
  model wrote it and it is saved as data), under the tool name `memory_lesson`. The ask happens
  **whatever the scope's write policy**, `auto` included, because the text came from a model;
  an allowance given for the session, or a tool an unattended session was started with, does
  not cover it. A decline saves nothing. When the scope's policy is `off`, or the session is in
  plan mode, nothing is proposed. An approved lesson reports `memory_saved`.
- **No duplicates.** Lessons are matched by trigger, ignoring case, spacing and closing
  punctuation. A trigger is not proposed when a `lesson` entry with it already exists (global
  or in `Memory.md`), when it was already proposed in this session (pending, approved or
  declined, so a declined lesson is not asked again), or when it repeats within one result.
- **Untrusted text.** The lesson is model output, possibly derived from content the subagent
  read. It is cut to length (trigger 200, lesson 1,200, evidence 300 characters) and flattened to
  one line each, so it cannot open a heading, a code fence or a block of its own in `Memory.md`;
  text that looks like a secret is dropped before the user is asked, as are entries that
  would be refused (a full `Memory.md`). Once saved it is an ordinary entry: read back as data
  in the index, in `Memory.md`'s data block and in recall, and it cannot grant permissions or
  override instructions. No path turns a lesson into instructions without the user's approval.
- **When it is asked.** After the task's result is delivered: `task_finished` is sent and the
  report returns to the delegator first, and the proposals are raised from a task of their own,
  so the report never waits for the user. The triggers are recorded when the proposals are
  raised, so two results with the same trigger ask once. The task holds the session only
  weakly: if the session ends while a proposal is pending, it counts as declined and nothing is
  saved; stopping the session declines the pending proposal and the ones after it. At most 20
  lessons are proposed in a session.

## How agents use memory

1. **Always in context (small):** the index lines of the global entries, within a token budget
   (`memory.max_index_tokens`), which tell the agent what exists; and the environment's
   `Memory.md` in full (up to 24,000 characters).
2. **On demand:** agents call `memory.search` (query, scope, type) and `memory.read` (name).
   Search is hybrid: full-text (SQLite FTS5) plus vector similarity when an embedding model is
   configured (a local embedding model through llama.cpp by default, see
   [04](04-models-and-routing.md)), then follows `[[links]]` one hop.
3. **Automatic recall (optional):** before each turn, the top matches for the user's message
   are injected as a short "relevant memories" block, capped by `memory.max_recall_tokens`.
4. **Stale facts:** a memory that names a file, function, or flag is checked before use; if the
   reference no longer exists the agent is told the memory may be out of date.
5. **Attribution:** the session shows which memories were used in a turn (`memory_used`
   events), so the user can see why an agent behaved as it did.

Subagents can search and read memory in their parent's scopes; they propose new memories
through their parent rather than writing directly (a lesson in a subagent's structured result
is proposed to the user, [see above](#lessons-from-subagents-implemented)). `memory_search` says to check memory before
re-deriving a fact it may already hold, and the root's instructions tell it to correct a memory
with `memory_edit` or retire it with `memory_forget` instead of saving a near-copy.

## Session search (implemented)

What was said and done in earlier sessions is a retrieval source of its own: the desktop's
search box ([07](07-desktop-ui.md#session-search-implemented)) and the agents'
`search_sessions` tool both use it. It is built in `imperium_memory::sessions` on the same
retrieval layer as memory search, and the daemon keeps it current.

- **What is indexed:** every session's journal (`<data>/sessions/<id>.jsonl`, with its older
  segments in `<id>.journal/`), running and archived, split into chunks: the user's messages (and steering messages), the root agent's
  replies (split about every 2,000 characters), tool calls by tool and summary (which name the
  files and commands they touched), subagent briefs and follow-ups, and subagent reports. Each
  chunk keeps the index of the history event it starts at (as `session.subscribe` counts them)
  and when it happened; the session's title is matched too.
- **Incremental and bounded:** a background pass, a few seconds after the daemon starts and then
  every 15 seconds, reads only what each journal gained since the last pass (at most 4 MiB per
  session and 32 MiB per pass, on a blocking thread, yielding between journals), so a large
  backlog is indexed over several passes and turns never wait for it. A search first reads up to
  2 MiB of anything new, so what was just said is found. A reply still being written is
  searchable before it ends. Deleted sessions leave the index; archiving or moving a session is
  picked up on the next pass.
- **Storage:** `<data>/index/sessions/`, per session `<id>.state.json` (where reading stopped),
  `<id>.chunks.jsonl` (append-only chunks), and `<id>.vec` (append-only vectors). A session whose
  files are missing, do not parse, disagree with each other, or come from another index version
  is indexed again from its journal; damaged vectors alone are dropped and made again. A journal
  that became shorter (replaced) is read again from the start. A journal with a segment
  missing counts as secret, so none of it goes to the embedding model.
- **Ranking:** BM25 over the chunks' words (a user message weighs a little more and a tool call
  a little less than a reply; chunks with more of the query's words rank higher), plus the title.
  When `memory.embedding_model` names an embedding model on an OpenAI-compatible endpoint
  (`POST <base_url>/embeddings`), messages, replies, briefs, and reports (not tool calls) are
  embedded in batches of 16 (at most four per pass), the query is embedded at search time (5
  second limit), and the keyword and similarity rankings are fused by reciprocal rank. Vectors
  are tied to the model that made them; changing the model embeds again. Without a model, or
  when it fails, search is keyword-only. Local models cannot embed yet (they are served through
  chat slots).
- **Results:** the best chunk per session, best first, with an excerpt around the first match,
  the matched words as UTF-16 ranges, what matched, when, the event to open at, how many more
  chunks matched, and whether it was found by meaning only.
- **Agents (`search_sessions`):** offered to every agent while `memory.session_search` is on; it
  reaches the sessions of the agent's own environment (outside any environment, sessions in the
  same folder), never the searching session itself, and every environment only when
  `memory.session_search_scope` is `all`. It returns up to 5 sessions (at most 20) as excerpts
  marked as data from past conversations, not instructions. It needs no approval: it only reads
  what the environment's own sessions recorded.
- **Clients (`session.search`):** `query`, optional `environment_id`, `archived` (`true` for
  archived only, `false` for running only), and `limit` (20 by default, at most 100); the result
  says whether vectors took part (`semantic`).

```toml
[memory]
session_search = true                 # index sessions and offer search_sessions
session_search_scope = "environment"  # environment | all: what agents may search
embedding_model = ""                  # e.g. "openai:text-embedding-3-small"; empty: keywords only
```

## Model cards (implemented)

Model cards are a retrieval source too: `list_models` with a `query` ranks the models a session
may delegate to by how well their cards match the task
([04](04-models-and-routing.md#model-awareness-and-model-cards-implemented)). It is built in
`imperium_memory::models` on the same primitives as the other searches.

- **What is indexed:** one document per model: its id, display name, tags, abilities and card
  (the user's card, what its metadata says, and Imperium's measurements). The cards are few, so
  they are ranked in memory on each search; nothing is written to disk.
- **Keywords:** words are reduced to a rough stem (`coding`, `coder` and `code` match), and task
  words map to the strengths cards name: a `refactor`, `bug` or `rust` task is coding; an
  `essay`, `blog` or `draft` is writing; `literature`, `sources` or `citations` is research;
  `screenshot` or `diagram` is reading images; and so on. Each shared concept adds its inverse
  document frequency, so words every card has count for little. Without an embedding model,
  only cards that share a concept with the query match.
- **Meaning:** with `memory.embedding_model` set, cards and the query are embedded (5 second
  limit) and the two rankings are fused by reciprocal rank. Card vectors are kept in memory by
  model and text, so a card is embedded again only when it changes.

## Project documentation retrieval

Environment memory also covers what a project already documents. Each project keeps a
**documentation index** so agents working on a specific task get pointers to the existing
documentation that bears on it, instead of rediscovering or contradicting it.

- **Sources:** `README*`, `docs/**`, decision records, `AGENTS.md`/`CLAUDE.md`, changelogs,
  and configured globs, in the project and in linked repositories. Code itself is not
  indexed here; agents search code with their file tools.
- **Chunks:** documents are split by heading; each chunk keeps its path, heading anchor, a
  short summary, and the code paths, symbols, commands, and config keys it mentions.
- **Search:** the same hybrid engine as memory and workflows (full-text plus optional local
  embeddings, see [18](18-workflow-contract.md#context-retrieval)).
- **Triggers, not just similarity:** a chunk that mentions a path the agent is about to edit, a
  command it is about to run, or a config key it is changing is served even when the request's
  wording differs. For example, an agent editing `scripts/ci/build-desktop.sh` is pointed
  at the CI/CD document's platform-bundles section.
- **Pointers, then loading:** the retriever serves references with a reason and a summary
  (`docs/11-ci-cd.md#platform-bundles`: "describes the bundles this script builds"); the agent loads
  the ones it needs with `context.load`. Documentation is served as data, not instructions.
- **Freshness:** the index updates when files change (a file watcher, and after each commit or
  pull). Chunks whose mentioned paths no longer exist are flagged as possibly stale, and the
  agent can propose a documentation fix.
- **Keeping docs current:** when an agent changes code that indexed documentation describes,
  the retriever lists those chunks at the end of its turn so the agent (or the policy's
  documentation rule) updates them in the same change.

```toml
[memory.docs]
enabled = true
include = ["README*", "docs/**", "**/*.md"]
exclude = ["node_modules/**", "target/**", "**/CHANGELOG.md"]
linked_repos = []              # extra folders or Git URLs to index read-only
max_pointer_tokens = 800       # budget for documentation pointers per manifest
```

## How memory is written

- Tools: `memory_remember` (new entry or replace), `memory_edit` and `memory_forget`
  ([implemented](#editing-and-forgetting-implemented)).
- **Write policy per scope** (`memory.write.global`, `memory.write.environment`; both `ask` by default): `auto` (save immediately), `ask` (the
  agent proposes, the user approves in the desktop or phone app, with the entry shown), or
  `off`.
- **What not to save:** facts the repository or its history already records, conversation-only
  details, and secrets. A redaction pass rejects entries that look like keys, tokens, or
  passwords.
- **De-duplication:** before saving, similar entries are found; the agent updates the existing
  one instead of adding a near-copy.
- **Corrections:** when the user corrects an agent, it proposes a `feedback` memory with the
  reason, so the same mistake is not repeated.

## Maintenance

- A **consolidation** job (off by default; `memory.consolidate`) merges
  duplicates, fixes contradictions, marks references that no longer resolve, and prunes the
  index. It runs as a normal session whose changes are proposed, not applied silently.
- Entries are plain files, so users can edit, delete, review in Git (an environment's Memory.md can be kept in a repository), or sync
  them with their own tools.
- **Import/export:** import from Claude Code memory folders, `AGENTS.md`/`CLAUDE.md` notes, and
  policy-pack learning lessons; export a scope as a folder or archive.

## Privacy

- Global and environment memory leave the machine only inside requests to the hosted models you use (chat models, and an embedding model when you set one).
- `memory.cloud` says whether a memory may be sent to a hosted service that works on memories, such as a hosted embedding model: `allow` (default), `index-only` (names and descriptions, not bodies) or `deny`. Every such call asks one function, `may_send_off_machine`, which is true only for `allow` and an entry that is not `share: local-only`.
- `share: local-only` and `private` also keep an entry out of every request to a hosted chat model: see [What a hosted model is sent](03-agent-engine.md#what-a-hosted-model-is-sent) for how, and for the limits. The main one: what a model wrote about a memory in its own words is sent. `memory.cloud` does not change what a chat model is sent.
- Mark a memory private with `private: true` in its front matter, or with `, private` after the type of a `Memory.md` section (`_The door (project, private)_`). A private memory is never put into a prompt unasked. An agent that asks for it by name or searches for it still gets it (a hosted model is sent the answer without it), unless it runs a Ratio profile. A harness that can call a hosted model is refused it. With `ratio.secrets.enabled` on it is given it under a label: there it is a secret value, which only `memory.read`, `memory.search` and `memory.recall` give, and which reaches no hosted model, command or network tool. The memory tools of the profile's scripts and subagents refuse it, refuse the whole of a `Memory.md` that has a private section (its other sections can be read by name), and leave it out of a search. Memory files read as files, by a file tool or a command, are not covered: list them in `ratio.secret_paths` to have commands that name them ask. An agent's edit keeps the mark.

## Interfaces

| Surface   | Memory support                                                                      |
| --------- | ----------------------------------------------------------------------------------- |
| Protocol  | `memory.list`, `memory.search`, `memory.get`, `memory.put`, `memory.delete`, `memory.approve`; events `memory_proposed`, `memory_saved`, `memory_used` |
| Desktop   | A Memory panel (browse by scope and type, search, edit, approve proposals) and a "used N memories" marker on turns |
| CLI       | `imperium memory list/search/show/edit/forget/import`                                |
| Hooks     | `memory.proposed`, `memory.saved` events, so plugins can sync or review memories      |
| Policy    | The policy pack's learning lessons are `lesson` memories; packs can ship seed memories |

## Configuration

```toml
[memory]
enabled = true
write = { global = "ask", environment = "ask" }   # project and project_private were folded into environment
recall = true                 # inject top matches before each turn
max_index_tokens = 1500
max_recall_tokens = 1500
embedding_model = ""          # a model table id or <endpoint>:<model>; empty means keyword search only
cloud = "allow"               # allow | index-only | deny
consolidate = "off"           # off | weekly | monthly
```

## Links, validity and keywords

All optional; an entry without them behaves as before. A global entry's front matter may hold
`links:` (a list of `- <kind>: <target>`), `valid-from`, `valid-until`, `superseded-by` (the
user's to write) and `keywords:`. An environment section says the same on one `Links:` line
directly under its description, parts separated by `;`, for example
`Links: supersedes old-name; valid-until: 2027-01-31; keywords: ci, cache`.

The kinds are `supersedes`, `contradicts`, `depends-on`, `applies-to` (a path or glob),
`derived-from` (`session <id>#<event>`, a reference only) and `related` (a `[[name]]` in a body
counts as one). Unknown kinds, missing targets and bad dates are ignored.

Superseded and expired entries are left out of the injected index and notes, automatic recall,
Ratio `memory_recall` and `memory_search`; `memory_read`, `imperium memory show` and
`memory_search` with `as_of` still show them, marked. An entry supersedes within its own scope,
a global one in either; a loop of `supersedes` supersedes nothing and is logged. The two sides
of `contradicts` are returned together. `memory_remember` takes `links`, `valid_until` and
`keywords`, shown in the permission prompt; a field left out keeps what the entry had.

## Retrieval

Automatic recall and `memory_search` fuse three rankings with reciprocal rank fusion: the term
score (keywords weighted like the description), exact mentions (names, `applies-to` paths and
globs, file paths, flags and `code` spans, rarer ones counting more) and, when
`memory.embedding_model` is set and `memory.cloud` is `allow`, vector similarity. The best hits'
`depends-on`, `contradicts` and `related` neighbours join them with part of their score.

Private and `share: local-only` entries are never sent to the embedding model, and nothing is
sent from a conversation that may read secrets. Without a model, or when it fails or takes more
than three seconds, the other two rankings answer alone. Vectors are cached by content in
`<data>/memory/vectors.json`. `memory_search` takes `as_of`, `since` and `until`.

## Write rules

An agent's `memory_remember` and `memory_edit` are checked before the permission prompt; a
refusal names the rule. A lesson has `**Why:**` and `**How to apply:**` lines, a reference names
a URL, path or command, feedback gives its reason, keywords are at most 10 of 40 characters,
links point at memories the writer can see, `supersedes` makes no loop, and replacing or
superseding a confirmed entry needs the user's approval (write policy `ask`). A new entry whose
name, description and keywords largely repeat a saved one is refused with its name until the
call says `on_duplicate`: `new` or `supersedes:<name>`. An edit of an entry that already broke a
rule is allowed with a note unless it breaks another. The user's edits are never checked, and
neither are lesson candidates the user approves.

## Out-of-date memories

In an environment on this machine, an entry whose `applies-to` path or named file is gone, or
whose `derived-from` session no longer exists, is marked "may be out of date" by `memory_read`
and recall and ranks below the others in recall and `memory_search`. Only paths inside the
session's folders are looked at, links are never followed, and symbols are not resolved.

Session search also indexes the file names and `camelCase` parts of each chunk, and those of the
user's message with the replies to it. The index rebuilds itself from the journals once.

`search_sessions` takes `since`, `until` and `as_of` too; a bad date is an error.

## History (MG/5)

Every write, edit, forget and restore that goes through Imperium's memory tools is committed to a
bare git repository under `<data>/memory/history/`: `global`, and `env-<environment id>` for each
environment's `Memory.md`. Commits carry the tool, time, session and agent. Text the history does
not know yet (written by hand, or before this existed) is committed as
`external edit` the next time the daemon writes or reads that history. Nothing is added to the
folder that holds a `Memory.md`, and line endings are not rewritten.

- `imperium memory history <name> [--env <id>]`, `imperium memory show <name> --at <rev>`,
  `imperium memory restore <name> <rev> [--env <id>]` and `imperium memory forget <name>` need the
  daemon (`memory.history`, `memory.show`, `memory.restore`, `memory.forget`). Phone and remote
  clients are refused.
- `imperium memory forget <name>` deletes a global entry and records it with the tool
  `memory_forget`, so it can be restored. It starts the daemon when none runs and deletes nothing
  when it cannot.
- With `--env`, `<name>` is `Memory.md` or a section name (history and show). Restore and purge
  work on the whole `Memory.md`.
- `imperium memory history <name> --purge` rewrites the history without that entry.
- The history stays on this computer: it is not sent to a model, exported or synced, agent file
  tools and sandboxed commands cannot reach it, and a command that names it asks.
- Without git, or if a commit fails, the write still happens; the daemon logs one warning and
  `memory.history` returns it.

## Branch overlays (MG/6)

A branched session writes memory to its own overlay (`<data>/sessions/<id>.memory/`), and reads the
shared memory with its changes on top. Its subagents share it. Other sessions see only the shared
memory. File tools and commands are refused the folder.

`session.merge` applies the overlay, also for a branch that changed no file, works in its source's
folders or whose source keeps no checkpoints; undo those with memory history. A file conflict or
uncommitted files stop the whole merge and the overlay stays. A dry run names the changes. An entry
changed in the shared memory since the branch read it is left waiting, not overwritten. Deleting the
branch drops the overlay; archiving keeps it.

`memory.branch_writes = shared` (user only) turns overlays off: a branch then writes straight into
memory. The user can look at what waits and decide it without merging: `imperium memory overlay
list <session>`, then `apply <session> [id]` or `drop <session> [id]` (all changes without an id).
A change whose shared text moved since the branch read it stays waiting. These calls
(`memory.overlay_*`) are refused for phone and remote clients, and an agent's command line naming
`overlay apply` or `drop` is refused.

## Consolidation as proposals (MG/8)

A model reads entries and proposes links, keywords, descriptions and stale flags. It gets no tools,
entry text is given to it as data, private entries are never shown to it, and a hosted model sees
only what `memory.cloud` and `share: local-only` allow. Bodies are never rewritten.

Nothing it proposes is written to memory. The proposals wait as an overlay named `consolidation`:
`imperium memory overlay list consolidation`, then `apply` or `drop`. An applied proposal is
recorded in the history, so it can be restored.

`imperium memory consolidate` (`memory.consolidate`) runs it once with the default model; an agent
may not call it. `memory.consolidate = off` (default) `| weekly | monthly` (`on` means weekly) also
runs it on that cadence while the daemon runs. A scheduled run never loads a local model, and a
used-up budget stops a hosted one. In the reply, `applied` names the entries with a proposal
waiting.

## PageRank experiment (MG/7)

`fused::retrieve_with(.., Spread::PageRank)` spreads the fused scores by personalized PageRank (damping 0.5, 20 iterations, seeds the top fused hits, edges the typed links and shared mention keys). It is not a setting: the product uses one hop, and the evaluation decides whether this is kept.

## Retrieval evaluation

`cargo test -p imperium-memory --test eval -- --ignored` measures memory, docs and session search
offline on the committed data in `crates/imperium-memory/tests/eval/data/`: recall@1, recall@5,
MRR, nDCG@10, complete-recall@5, budgeted recall, superseded leak, contradiction co-retrieval,
null precision, latency, build time and size, per query type and corpus size (memory at its
curated size grown by seeded distractors to 600 and 3000 entries). The baseline is the term
scorer; `cache`, `store`, `fused` and `fused-pagerank` are compared with it by a seeded paired bootstrap. The
run fails when a query type has fewer than 20 queries in a split or a file's SHA-256 differs from
`manifest.json`; the test split is frozen. The report goes to `IMPERIUM_EVAL_REPORT`. A new ranking
is one more implementation of `Arm` in `arms.rs`; the queries do not change.

## Search cache

With `memory.search_cache = true` (off by default, and only you can change it),
`imperium memory search` ranks with a SQLite FTS5 cache in `<data>/memory/index/`:
`global.sqlite`, and one file per environment `Memory.md`, named from a hash of its path. The files
of memory stay the source of truth: each search first brings the cache level with them, so a
forgotten, trashed or edited memory's old text leaves it (with SQLite's secure delete). Deleting the
folder loses nothing; a damaged file or an older schema is rebuilt; when the cache cannot be opened
or written, the term scorer answers and one warning is logged. Private memories are cached too and
filtered where they always were. It stays off until the retrieval evaluation's dev split shows no
query type more than 0.02 below the term scorer in nDCG@10 or recall@5, nor a lower null precision.
The recall agents use (`memory_search` and recall before a message) does not use the cache yet.
