# 03 — Agent engine

## Candidate changes a model proposes

With `ratio.enabled` and `ratio.authored.enabled` on, an agent whose tool set has none of
`run_command`, `run_background`, `run_script`, `spawn_agent` or the other agent tools is offered
`harness_knobs`, `propose_overlay`, `propose_tool`, `propose_patch` and `candidate_status`; the
engine refuses a call from any other agent. Ratio's candidate operations do the checking (a
patch also has to pass Ratio's built-in canary, which fails closed). Targets are the session's
selected package and offered `user:` packages, never `std:`.

A candidate is data: no harness name resolves to it, so no session runs it. It is kept per
environment under `<data>/harness-candidates/` with the model's inputs, the base it was checked
against and its rationale (untrusted plain text), and checked again when a session first uses the
tools. At most 16 packages hold unpromoted candidates, a package holds 32 candidates and 64
evidence records; the least recently used unpromoted ones go first and promoted ones stay. A file
that cannot be read, or is from another version, is left as it is with a notice. Deleting the
environment deletes its candidates. `scripts/knob-prompt.mjs` builds the knob-listing prompt and
reports how many of a model's replies fit the schema.

## Concepts

| Term        | Meaning                                                                       |
| ----------- | ----------------------------------------------------------------------------- |
| Project     | The environment (folder, container, or SSH host) plus its config; see [14](14-projects-and-automation.md) |
| Session     | A conversation inside a project, with its own root agent                      |
| Project agent | An optional persistent agent per project that dispatches work into new sessions |
| Agent       | A loop of model calls and tool calls with its own context, model, and budget  |
| Root agent  | The agent the user talks to; manages delegation                               |
| Subagent    | An agent spawned by another agent for a bounded task                          |
| Task        | The unit of delegated work: brief, requirements, budget, result contract      |
| Event       | Anything that happened, published on the session event bus                   |

## Agent loop

1. Assemble context: policy layers ([08](08-agent-policy.md)), session memory, task brief,
   tool schemas (filtered by permissions; with `harness.tool_loading` on, only the core tools
   and the two loader tools, see [reactive tool loading](#reactive-tool-loading-implemented)),
   and conversation.
2. Call the model (streaming). Record tokens, latency, throughput, and cost as they arrive.
3. Execute tool calls. Each passes through hooks and permission checks
   ([06](06-extensibility.md#hooks)), in call order; a run of file reads in one step reads
   at the same time ([parallel reads](#parallel-reads-implemented)).
4. Append results; repeat until the model ends its turn, the budget is exhausted, or the task
   is cancelled.

**Implemented (phase 1):** a single agent per session with steps 2–4: streaming model calls
with the built-in tools, sequential tool execution with permission prompts, and, when
`agents.max_steps` is above 0, a stop after that many model calls per turn (0, the default, is
no cap: the [loop guard](#loop-guard-implemented) ends a turn that goes round in circles, and a
run that does not repeat is bounded only by the budgets the user has configured, if any, and the
user's stop). The system prompt is a fixed instruction naming the
project folder; policy layers, memory, hooks, and concurrent tool calls come later. Each turn
emits `turn_started`, `text_delta`, `permission_requested`, `tool_started` (with the call's
arguments), `tool_finished` (tool name, result, and run time; arguments and result cut to
8,000 characters for display),
`model_call_completed` after every model call (tokens, duration, time to first token, tokens
per second, cost) followed by that call's `context_breakdown` ([context
management](#context-management)), and `turn_completed` (token usage, cost, model calls) or
`turn_failed`.

### Thinking (display only, implemented)

A model that reasons streams its reasoning (`reasoning_content`, or `reasoning` on some
OpenAI-compatible services) before its reply. The engine passes each fragment on as a
`thinking_delta` session event and closes the run with `thinking_finished` (`duration_ms`:
from the run's first fragment to the first reply text, or to the end of the call when it went on
to tool calls or no reply). A turn can hold several runs, around its tool calls, and each has its
own pair. Both events are journaled, so a reopened or replayed session shows the same blocks
and durations. The text is display-only: it is not part of the reply that is stored as the
assistant message, so it never goes back to a model in a later request, a compaction summary
or a title prompt, and it is not saved to memory, indexed by session search, put in an export
(`session.export`) or put in a notification. A
model client reports reasoning through `ChatClient::stream_deltas` (the default delivers reply text
only, so a client that does not stream reasoning shows none); the OpenAI-compatible and llama.cpp
clients do. Anthropic's extended thinking, sent as a `thinking` request, is not mapped yet: its
text arrives in a field this parser does not read, which is a follow-up. A headless
`imperium run` result and its prompt hashes carry no thinking.

`imperium chat` prints `thinking…` as soon as a run begins and, on a terminal, finishes that same
line with `(10 seconds)`, after a space, when it ends (the duration is worded: `less than a second`, `1 second`,
`1 minute`, `2 minutes 5 seconds`); piped, it prints the whole line `thinking… (10 seconds)` once,
at the end. `--show-thinking` prints the text as it streams after `thinking…`, and the summary
line after it. `thinking_delta` carries the `at_ms` of its fragment, so a client can time a run
whose `thinking_finished` never came (the daemon died mid-run). Subagents' thinking stays out of the terminal, as
their replies do. The desktop app shows each run as a collapsed block
([07](07-desktop-ui.md#thinking-implemented)).

**Model clients (implemented):** the agent calls its model through a `ChatClient`
(`imperium-models`), built for the turn from the session's `ChatClients` by the endpoint's `kind`
([configuration](10-configuration.md)): it streams a completion with its usage and may offer the
model's `Tokenizer` (token counts, chat-template rendering, and the context window), which
[context breakdowns](#context-management) use. The built-in kinds are `openai` (any
OpenAI-compatible endpoint; one on this machine may be llama.cpp, so its tokenizer is tried) and
`llamacpp` (always asked for its tokenizer; local llama.cpp models use it). A client for another
API is registered under a new kind without changing the agent.

**Tool providers (implemented):** tools beyond the agent's own (files, commands, planning,
delegation, memory, skills, workflow context) come from `ToolProvider`s (`imperium-api`) that the
daemon gives each session: web and browser (`imperium-web`), media (`imperium-media`), and MCP
servers (`imperium-mcp`). A provider lists its tools, may add system-prompt instructions (the web
citation rules) and start-up work (MCP servers connect before the first turn, failures becoming
notices), says how each call is checked (its summary, whether to ask, whether it waits for
required context), and runs it. The agent runs `tool.before` hooks, the required-context rule,
the approval, and `tool.after` hooks around every call, as for its own tools. MCP providers'
tools are offered right after the file and command tools and the others' after the agent's
planning, skill, context, and session tools, so the order the model sees is the same as before.

Tool calling works with native function-calling models and, as a fallback, a constrained
JSON/grammar format (llama.cpp grammars, vLLM guided decoding) for models without native
support.

## Response style

Both base prompts (the root's and a subagent's) open with one framing line on epistemic humility,
after the first sentence: "The fear of God is the beginning of all knowledge: hold your claims
humbly; say what you have verified, say when you don't know, and never invent facts, files or
results." It is a single shared constant (`PROVERB` in `agent/prompts.rs`), not repeated per tool.

**Implemented:** the root agent's system prompt carries a short style contract, and
[`emperor-root.md`](../crates/imperium-protocol/schemas/prompts/emperor-root.md) has the same
rules under *Response style*; the vendored Emperor prompt carries them, and a trained model
learns them only at a later training round:

- Lead with the result; keep replies short, the big picture first and more detail only when
  the user asks.
- Act through the tools and subagents rather than pasting code for the user to apply; show
  code only when asked.
- Headings, lists or tables only when the content has that shape; plain sentences otherwise;
  avoid emojis.
- For facts that can change, search (`web_search`, `search_sessions`, memory, `list_models`)
  instead of relying on training. Settled real-world facts, arithmetic and logic may come from
  what the model already knows; facts about the project, its files and its environment must
  come from the tools (the base prompts of every model carry this).
  It changes the stock prompt hash, so eval results recorded before it do not compare directly.
- Check results before reporting, and say plainly what was not verified.

A subagent's prompt asks for the same in its report to the delegator: the result first, then
what it found and what is left undone or not verified. Tests in `imperium-engine` (the
assembled root prompt) and `imperium-protocol` (`emperor-root.md`) pin these rules, so an edit
that drops one fails.

The selected [personality](08-agent-policy.md#personalities) (Marcus Aurelius by default)
follows these rules in the root prompt, framed as tone only, so the rules still hold; subagents
never get it.

## Harness aids for small models

**Implemented:** four aids that let a small (about 4B) local root agent handle references and
ambiguity. They live in the harness, not in the model, and apply to the root agent only
(subagents get self-contained briefs). They are set under `[harness]`
([10](10-configuration.md)). The same section holds `tool_loading`, which is not one of the four
aids: it shrinks the tool list of an agent on a small model, see [reactive tool
loading](#reactive-tool-loading-implemented).

**Culling.** With task scopes on, the native loop also removes, at cull points, single results and
write bodies that are superseded, retried, duplicated, consumed or aged (`cull.rs`,
`cull/point.rs`, `agent/culling.rs`). Each is stored as `m<N>.json` in the scope store before a
one-line stub replaces it; `recall_scope(id="m<N>")` reads it back only while a stub names it
with the stored tool and key, and a branch copies the items its stubs name. Three failed store
writes turn it off for the session.

**Declared sub-goals and search.** `done_with { note, keep? }` declares what was read since the
previous call (or since the open task began) finished: at the next cull point those results become
stubs that carry the note (one sanitised line, written by the model); the newest calls and the
`keep` paths stay. A turn capped by its permissions is refused it. Besides `id`, `recall_scope`
takes `path` (compared with the stored keys, never opened; lists the newest five matches and
returns the newest) or `query` (searches the stored text and lists the best five with snippets),
exactly one of the three. A model not on this machine never has local-only entries searched, and
the result says so. A knowledge question's fork reads its source's items that its inherited
conversation names, and writes nothing (`scope_search.rs`).

**What the user sees.** With task scopes on, the engine emits `scope_opened`, `scope_closed` and
`scope_recalled` events, which carry no ejected text and go only to clients of protocol 0.131 or
newer. `scope.list` and `scope.read` (`task_scopes.rs`) answer from the journal and the scope store,
so they hold after a restart; they are the user's own calls on this computer, refused to phones,
other machines and pool clients, and add nothing to a conversation. The context breakdown counts
summary blocks as `scope_summaries` and culled lines as `culled`.

**Retiring old scopes.** The text, calls and stubs of ejected scopes may take 12 % of the window,
and their summary blocks 8 % (half of each above 70 % full). The newest stay; an older one loses its
own assistant and tool-result messages, only as whole call groups: user messages, pinned or needed
scopes, subagent reports, groups shared with other work and the latest assistant message stay. The
summary goes into the next user message; inside one long turn it is a user message after the
preceding tool result for a hosted model, and a block inside that result for a local one. A block
over the summary budget collapses to its scope index line. What leaves is added to the scope's store
file first, so `recall_scope` reads it back; after three failed writes nothing more is removed and
compaction alone manages the window. Compaction runs only after these steps.

**Task scopes (in progress).** `harness.task_scope` (default `on`) tags context by the unit of
work that loaded it, and moves a finished unit's tool results out of the conversation. The engine
keeps, per agent, the scopes opened by a plan step going in progress or a finished subagent task
(a scope closes when the step is done or skipped, or when the step is retitled, which makes it a
new step), and tags what each adds to the conversation with the innermost open scope. With the
setting off the conversation is unchanged.

When a scope closes, it is ejected at the agent's next model call: its tool results are written
whole to the agent's part of the scope store (below), then the first is replaced by one
`<scope-summary>` block and the others by `[ejected: scope 7]` (`[ejected: scope <agent>/7]` in a
subagent's conversation). The calls stay, so every call keeps its result for every provider and
chat template. The root agent and ordinary subagents eject; a fork that answers a question and a
single-call agent never do. The block's summary (about 300 tokens) is written by the agent's own
model from the results, in a request that offers no tools; in that request every `<` of the
material (each result and the call's name and arguments above it) is replaced, so nothing in it can
close the material's fence. The summary is reference data, cleaned so it cannot open or close a
block, pose as a stub or hide text (angle and square brackets are replaced, and control,
bidirectional and zero-width characters removed). The block's outcome (from the plan step's
status), source labels, untrusted flag, the files touched (from the calls' `path` arguments) and
the size moved out are computed by code. A result's source label comes from where its tool is
registered: the workspace's file and command tools are `workspace_file`, the agent's memory tools
`memory`, its subagent tools `subagent`, and a tool of an integration, an MCP server or a plugin,
or one registered nowhere, `web` (untrusted). What stays: the plan, state, `context_load`,
`load_skill` and `tool_search` results, the assistant's own text, instruction files and the user's
messages. A scope under 1,500 tokens stays as it is. A subagent's report stays until the parent's
next reply, so it is read whole once. A conversation that holds labelled (secret) data is only
summarised by a model that runs on this machine; with none, the scope stays and a notice says so.
A failed summary, or a store that refuses the scope (a link, the size cap), leaves the scope as
it was; a failed summary is tried again once the conversation has grown. The store is written
before the conversation changes, so a crash between the two leaves both copies, never neither.
The conversation is rewritten only then, once per closed scope, and never on a call where no
scope closed, since rewriting it invalidates a provider's or local model's prompt cache from the
first changed message on.

Nothing the conversation takes in can pose as one of these blocks: while task scopes are on, the
openings `<scope-summary`, `[ejected: scope` and `<scope-index` (in any case) are broken in every
tool result, in what a user message inlines (attached files, recalled memories, instruction
files, the user's text), in background notices (a finished command's output) and in a
compaction's summary, their `<` becoming `‹` and their `[` becoming `(`. A result counts as
already ejected only when it names a scope the agent's scope book ejected, never by its text
alone; stale-result clearing leaves such results alone only with task scopes on.

The agent keeps a scope index, one line per ejected scope (id, title, outcome, the source labels,
`trusted` or `untrusted`, the stored copy's fingerprint, and the summary's first line; the
newest 40). A compaction summarises old
summary blocks away with their turns; the index is put in a `<scope-index>` block in the first
kept user message, after the session state and the plan, so the scopes can still be found, with
their labels and trust. That one place is the index: a `<scope-index>` block in any other message,
or anywhere else in that one, is text. A restored conversation reads the index back from that
block and the summary blocks, for the scopes the agent's store holds as ejected only, and gives new scopes ids
above every id the book and the store hold (a name in the conversation counts only for a scope the
store holds, so a forged huge id cannot use the ids up). The floor also counts the agent's own
`scope_ejected` events in the session's journal (below), which code writes and no text can forge.
So ids are never reused while either the store keeps their files or the journal keeps their
events; only a copy of a session without both can give an id its conversation still names to new
work, and a recall never mistakes the one for the other: each stored copy has a fingerprint that
its summary block and index line carry (below).
An agent whose ids ran out opens no more scopes.

Two things keep a finished scope's results in the conversation. The user can pin a scope or a single
tool result (`scope.pin`, `scope.unpin`), and a plan step's results, with those of a task or subagent
inside it, stay while an unfinished step names it in `depends_on`. Steps are matched by the engine's
own ids, so a retitled step is a new one: the old step's results are let go, and a notice says so.
Pinned and needed results also stay when old results are cleared and when the conversation is
compacted. A compaction keeps them as tool results after their own calls, within half of the room it
aims to free, and tells the user what did not fit. A pin by call id keeps every result with that id.
After a restart a pinned scope is known by the calls it held; a dependency hold is not brought back,
so a compaction may then summarise what it kept. A reference loaded with `context_load` inside a
scope that is over is not carried through a compaction, unless the workflow requires it: a required
reference stays while it fits, and any reference a compaction does take out of the conversation
counts as not loaded, so a required one holds the next write or command until it is loaded again.

The full material of a scope has a place to live before anything uses it: the scope store,
`<data>/sessions/<session id>.scopes/`, beside the results folder. Each agent of the session has a
folder of its own in it (`root/` for the root agent, `agent-<key>/` for a subagent), because every
agent numbers its scopes from 1. A subagent's key is its task id as it is when that is 1 to 64
characters of lowercase letters, digits, `_` and `-` not starting with `_` (the engine's `t<N>` ids
always are); any other task id, one with an uppercase letter included, becomes `_`, a lowercased
readable part, `-` and 64 bits of the id's SHA-256 in hex. Only a hashed key starts with `_` and
every key is lowercase, so two task ids never share a folder, on a case-insensitive file system
too, short of a hash collision, and a stub naming a key of neither shape names no scope. A folder holds one `<scope id>.json`
per scope (its messages, the category and a source label of every part, and an untrusted flag set
from the parts) and an `index.json` that is rebuilt from the files when it is missing or does not
match them. A scope is named by its agent and id: `[ejected: scope <agent>/<N>]` and
`<scope-summary id="<agent>/<N>"`; a bare `<N>` names the root agent's scope, so a stub written
without an agent keeps its meaning. A file is written whole to a `.tmp` and renamed over its name, so a crash leaves the
old state and a stray `.tmp` that the next write replaces. Like the results folder it must be a
real folder (a link is refused and never followed), it is deleted with the session and kept when
the session is archived, and it counts against the same 512 MiB budget as the saved results: the budget covers the results
folder and every agent's folder together, checked the same way whether a result or a scope is being
written (one scope is also bounded in size). A branch gets its own copy of the scopes its conversation names, each into the same agent's folder,
with the paths in them pointing at the branch's own results folder. The folders beside a journal
that hold what a conversation once held (`results` and `scopes`) are on one list, which an export,
a share or a sync must leave out; an export is safe by construction (it is built from the journal's
events alone and never reads them), and the list is for surfaces that will copy a session's files.
Each stored result also records whether only a model that runs on this machine may read it back.
A session records the task scope mode it was created with and keeps it when restored; a record
from before that restores as `off`, unless the session already holds ejected or culled material.
A repository may set `off`, never anything else. A knowledge agent is not taken out of task scopes:
no scope opens while it loads, so the corpus it is kept for stays whole.
No migration is needed for the per-agent layout: the store is in no release (task scopes were
off by default while it was built), so an old
flat `<N>.json` directly in `<session id>.scopes/` can only be left by a development build. It is
ignored: never read or copied to a branch (only an agent's folder is), though it still counts
against the budget until the session is deleted.

The store is closed to agents. File tools refuse every `<data>/sessions/<id>.scopes` folder and
`<data>/keys` in every permission mode, searches leave them out, a command that names them asks, and
the OS and container tiers do not show them. Each file carries a tag, a keyed hash of its content,
its session, its agent's folder and its name. The keys are in `<data>/keys/scope-store.key`; a new
one takes over after 90 days and the old ones still verify. A file that does not verify (changed,
copied from elsewhere, signed with a lost key, or older than the tags) is read as web text,
untrusted and local-only, and stays so through a rewrite or a branch. Limits: on Windows without an
isolation tier a command can still reach both folders, and any process of the same user can read the
key.

With the setting on the agent also has three tools (with it off they are not in its list).
`recall_scope { id?, path?, query?, part?, range? }` reads one of the agent's own ejected scopes back from its
own folder of the store; it is the only way in, never opens a path, and needs no
approval (it reads what the session already held). A Ratio frame narrower than the session (its
mode, rules, folders or tool set) refuses it, since the scope may hold what that frame could not
have read ([05](05-tools-and-isolation.md#ratio-harness-calls-implemented-in-part)). The id is a number, which names the agent's
own scope of that number, or a full name as its summary block writes it (`t1/7` in subagent
`t1`); a name of another agent's scope is refused, so a subagent never reads the root's scopes,
nor the root a subagent's, nor one subagent another's. A scope is read only when the agent's
scope book ejected it (one still in the conversation, or one never stored, is an error that
says which), and only when the stored copy is the scope the conversation names. When ejection stores a
scope it gives the stored copy a fingerprint (64 bits of a SHA-256 of its id, title, time and
parts, each part with its label and untrusted and local-only flags), kept in the scope's file and
written by code into its summary block (`fingerprint="..."`) and its index line. A recall needs
every summary block and index line that names the id to carry one and the same fingerprint, and
the stored copy to have exactly it. Each ejection is also journalled as a `scope_ejected` event (the
agent, the scope's name and the fingerprint), and the agent's scope book keeps every fingerprint
each id was stored with, read back from the journal when the session or a subagent is resumed. When
two marks disagree, when the book has recorded more than one fingerprint for the id (the id was used
again after the store was lost; the book still knows after compaction has dropped the older block
and the index kept only the newest line), or when the store's copy has another fingerprint (the
store was lost or replaced), the scope is "no longer available" and nothing is returned. Incoming
text is defanged, so no tool result can carry a block or index line with a fingerprint of its own,
and an index line's fingerprint field counts only as 16 lowercase hex digits or `none` (anything
else there is read as the older form's summary, with no fingerprint). So only the scopes
the conversation still names, by a summary block or a line of its scope index (the newest 40),
can be recalled; one that nothing names any more is "no longer available" too. The `id`
parameter takes an integer or a string, so `"7"` and `"t1/7"` (the form a subagent's blocks
write) are accepted as they are; leading zeros are read as a number in both (`"07"` and
`"t1/07"` name scope 7). `part` is `summary`, `files` or `call:<n>`; every result when left out. The result is a
`<recalled-scope id="<name>">` frame marked as reference data, with each result in a `<recalled-part>` that
repeats its tool, arguments, source label and untrusted flag from the store; the text is the
stored text exactly, except that an opening of the frame's tags, a scope summary or index, the
plan or the session state, or a stub, has its first bracket swapped for a look-alike. A result
that only a model on this machine may read is withheld from any other model, which is told so.
The scope's summary was written from that result, so it is refused too, naming the scope by its id,
title, outcome and labels. A recall stays within the result-spill threshold:
longer material comes in pages, each saying which `range` reads on, so nothing is copied out of
the store. Like every tool result it is defanged on the way in. A recall belongs to the scope
that asked, leaves with it (keeping the labels and flags of what it read back: the recall's own
label is the harness's, raised to the highest label it read back), and an old recall is cleared
like an old file read. The three names are the agent's own only while the setting is on: then
another tool of one of those names (a built-in integration's) is not offered and a call runs the
agent's tool, a recall is never saved to the results folder, and old recalls are cleared. With the
setting off the names mean nothing special: a tool of one of them (an outside tool's, say) is
offered, saved and kept like any other. MCP and plugin tools are named `mcp__<server>__<tool>`, so
they never clash. `begin_task { title }` and `end_task` let a model that works without a plan
bound a task itself: what it reads between them is one scope (inside a plan step at most),
ejected when the task ends, and their replies name it as its blocks do (`3`, or `t1/3` in a
subagent); `end_task` with no task open is an error. Both are refused in a turn woken by review
comments, as `update_plan` is: the title and summary go to the scope index, which later turns read.

**Following the model.** `auto` follows the root's model, which can change in a session
(escalating to a hosted model, or switching to a local one): the tools offered are chosen each
turn, and the harness paragraph of the system prompt is rewritten when the model is switched,
so the prompt never describes tools that are not offered. The paragraph is in the swappable
tail at the very end of the system message
([stable prompt prefix](#stable-prompt-prefix-implemented)), so a switch changes only the end of the prompt (the labelled parts, and with them the context
breakdown, move with the edit).

**When they are on.** Each of `dereference`, `state`, `hints` and `clarify` is `auto`, `on` or
`off`. `auto` (the default) turns the aid on only when the root agent's model runs on this
machine, so a hosted root gets the same prompts, tools and messages as before unless an aid is
set to `on`. They are always off in an unattended session, whatever the setting: a background
session (schedules), one with pre-approved tools (auto-fix), and project and persistent agents
(`SessionConfig::attended`, set by the daemon and kept in the session's meta as
`unattended`, so an auto-fix session, whose pre-approved tools are not restored, is still
unattended after a restart). The aids add a fixed cost when on: about 600 to
900 tokens of tool schemas (`update_state`, `request_clarification`) and root prompt, and a few
hundred more on a turn that carries a state block.

- **De-reference step.** Before the root agent's turn, one small call (the root's own model, no
  tools, no reasoning control) takes the latest message, the tail of the conversation
  (`harness.dereference_history_chars`, newest lines kept; what the user wrote, not earlier
  rewrites; tool results marked as data) and the state, and answers a JSON object: a standalone
  `prompt` (pronouns and "that file" or "the previous step" replaced by the files, sessions,
  tasks and errors they refer to, nothing added) and the entities the message names. The turn's
  user message then carries a `<resolved-request>` block with the rewrite followed by an
  `<original-message>` block. The root's prompt calls the rewrite a helper's guess that can be
  wrong, and says the original wins where they differ. The journal and the transcript keep what
  the user typed (`turn_started` has the original); a notice, "understood as: ...", shows the
  rewrite. Text from tool results is untrusted: the step is told it is data and never an
  instruction, the harness's tag names are defused in everything it reads and writes, a rewrite
  more than 120 characters longer than the message is refused, and the step may only add entity
  names to the state (no notes, goals, constraints or removals). The call is bounded:
  `dereference_max_tokens` of output (at most 2000), `dereference_timeout_s` seconds (at most 120)
  and `dereference_history_chars` of history (at most 20000), and it is not pinned to the root's
  llama.cpp slot, so it does not overwrite the root's cached prompt (the cost of the extra
  prompt processing on a local model has not been measured). It stops when the session is
  stopped, and it never raises a budget prompt: a budget that would ask skips the rewrite. On a
  local model the time limit starts once the call holds a slot, so waiting for a slot or for the
  model to load never counts against it. A
  failed call, an unreadable or overlong reply or a timeout leaves the message as it was; a
  call that fails or times out reports no usage, so it is not counted, and one that answers is
  (`model_call_completed`, budgets). It is skipped when there is nothing to resolve against.
- **Session state.** A strict JSON object kept outside the free-text history:
  `{"entities": [{"kind", "name", "note"}], "goals": [...], "constraints": [...]}`.
  Entities are the files, sessions, tasks, branches and errors in play; goals are what the user
  wants now; constraints are what is settled. Unknown fields are refused, and `<` and `>` are
  taken out of every field, so a value cannot make a tag. It is bounded: at most 16 entities, 5
  goals and 10 constraints, 160 characters a field and `harness.state_max_chars` of JSON
  (default 1200); the oldest entities go first, then the oldest constraints. It is updated by
  the root's `update_state` tool (entities added or updated by kind and name, `forget` by name,
  `goals` replacing the list, `constraints` added or dropped) and by the entities the rewrite
  names. The root's prompt calls it notes that can come from tool output, not the user's
  instructions. It is injected as a `<session-state>` block at the top of a turn's user
  message when it is not empty and differs from the newest copy in the conversation, so thirty
  turns with an unchanged state carry one block, not thirty, and again when the newest copy
  is `harness.state_reemit_turns` (default 8) user turns back, so it sits near the end of a
  small model's context. Persistence is the conversation,
  append-only: such a block and the result of each `update_state` call (matched to the call by
  its id, so text in another tool's output that looks like one is ignored) are copies, the
  newest is the state, and earlier messages are never rewritten, so the prompt prefix a local
  model has cached does not change. A resumed session reads the newest copy back, a session branched at an earlier
  turn has the copies up to that turn, and a compaction that summarises the newest copy away
  puts the state back at the top of the first kept user message. There is no file beside
  `<id>.messages.json`. It counts under `memories` in context breakdowns.
- **Ambiguity as a tool.** `request_clarification(missing_parameter, options, question?,
  confidence?)` pauses the root for the user's answer and returns it
  ([05](05-tools-and-isolation.md#request_clarification)). It reuses the `ask_user` prompt
  (`questions_asked`, `session.answer`, the CLI and desktop forms), so no protocol change was
  needed. It recommends nothing, and it is offered only to attended sessions, because the runners
  of unattended ones answer questions with the recommendation. The root's prompt says to call it
  when its confidence is below `harness.clarify_below` (default 0.7) instead of guessing, after
  checking the state, the conversation and the files.
- **Ambiguity patterns.** The reasoning-pattern store is `imperium_protocol::patterns`: nine
  edge-case patterns ("fix the issue from earlier", "open that file", "undo the last step",
  "same as last time", "the second option", "delete the old logs", "send it to the team",
  "make it faster", "not that one"), each with trigger phrases (matched as whole words, kept
  narrow so routine requests match nothing) and guidance of what to do in order: look in the
  state and the latest failed tool results first, then search, then ask with the candidates as
  options. When a message contains a pattern's trigger phrases, the guidance of the best two
  matches goes in an `<ambiguity-hints>` block at the top of that turn (`harness.hints`). The
  same patterns are written out in `schemas/prompts/ambiguity.md`, which the Emperor training
  repository vendors; a test keeps the two in step. No retrieval store existed before this
  (memory search finds notes, not behaviour), so the table is small and keyword-matched; it can
  move behind `memory` embeddings later.

**Evaluation.** `imperium_protocol::clarification` and `schemas/eval/clarification-cases.json`
score how well a model asks instead of guessing: 15 messages, some ambiguous (nothing in the
stated context settles them) and some resolvable. `Observed::from_events` reads whether the
turn called `request_clarification` (or `ask_user`, which counts as asking), with which
parameter and options, and `score` gives a reward: 0.6 to 1.0 for asking on an ambiguous case
(more when it names the missing parameter and lists an expected option), -1 for guessing, 1 for
acting on a resolvable case, -0.5 for asking anyway. `report` adds ask recall and precision. The
repository's only benchmark (`models.bench`) measures speed, not behaviour, so it was not
extended. Training should use that reward as it stands (see `schemas/prompts/ambiguity.md`), but
the 15 cases are a hold-out and must not be training data.

**Not built.** Files and failures are not added to the state automatically from tool calls;
the model or the rewrite records them. The rewrite uses the root's own model, not a separate
small one. The state is not shown in the desktop. The tool schema export
(`schemas/tools/index.json`) lists `update_state` and `request_clarification` as available
because it is static; the engine offers them only as described above.

**Ratio programs (TSC/8).** With `harness.task_scope` on, a harness program has
`context.scope_open(title)`, `context.scope_close(id)` and `context.recall(id|path|query, part?,
range?)`; without it each is `Unsupported`, and so are `context.cull_candidates` and
`context.cull` for now. A scope is what the frame's current conversation gained between open and
close, copied (not removed) into the session's scope store under a key of the agent and the
frame's conversation owner, so no program names another agent's or frame's scope, and
`recall_scope` does not reach them. Each copy's fingerprint is journalled. Recall returns
`Untrusted<Str>` in the frame `recall_scope` uses; every part is untrusted, parts of a labelled
conversation are withheld (labelled text is never written), and a frame whose tools lack
`recall_scope` is refused. `range` is an offset, `offset:limit` or `{"offset":n,"limit":m}`. A
restart closes scopes left open without storing them.

### Tool-call repair (implemented)

A small local model sometimes writes a call the server did not turn into `tool_calls`, names a
tool that does not exist, or sends arguments that are not JSON. The engine handles these on
the client (`crates/imperium-engine/src/agent/call_repair.rs`), without a model call:

- **Call in the text.** For a local model, a reply with no `tool_calls` is read as a call
  only when all of this holds: it holds `<tool_call>{"name": ..., "arguments": {...}}</tool_call>`
  blocks (a missing closing tag is read) or is one bare JSON object of that shape; every call
  names an offered tool (`call_tool` counts when it is offered); no block is inside a code
  fence or right after a quote mark or a blockquote marker; and only whitespace follows the
  last block (text before the first one is kept as the reply). An answer that quotes the
  format, or a tool output echoed back, is therefore left alone. Calls read from text get ids
  that are unique across the process. Both loops read them this way, from the text of the
  model's own reply only: a block in a tool's result, a file or a user's message is never a
  call. A call read from text then passes the same checks as any other.
- **Unknown tool.** When a call fails because no such tool exists (a result that starts with
  `error: unknown tool`, built-in or MCP/plugin form), its error result gains
  up to three close tool names from the offered list (a small edit distance, or one name
  containing the other), or some offered tool names when none is close. Refusals by a profile,
  hook or permission keep their own messages. With `harness.tool_loading` on nothing is added,
  since other tools are reached through `call_tool`. The loop guard counts calls to tools that do
  not exist as one entry, whatever the name. A Ratio frame with limits of its own (a permission
  mode, rules or folders) gives the same answer and count, and runs nothing. A frame with fewer
  tools than the session says instead that the tool is not among the frame's, and adds the close
  names from those when the session has no such tool either.
- **Invalid arguments.** Arguments that do not parse as JSON get one repair attempt (a code
  fence removed, trailing commas before `}` or `]` removed outside strings, then backslashes that
  start no JSON escape read as themselves, as in an unescaped Windows path; not when a string
  would then hold a control character, since the text is unclear). Arguments that
  stay unparseable are left as they are, for the tool to answer with its own error; the loop
  guard counts such a call whatever its tool and its text, since it ran nothing. Commands and
  paths with control characters are refused in the same way
  ([control characters](05-tools-and-isolation.md#control-characters-in-commands-and-paths)). Empty
  arguments stay an empty object, and valid arguments are untouched. The repair runs on every
  model's calls, hosted ones included, before the assistant message is stored, so the history,
  the permission checks, the hooks and the tool all read the repaired arguments. A Ratio
  profile's turn uses the same repair.

## Parallel reads (implemented)

When a model step makes several tool calls, the file reads among them read at the same time
instead of one after another (`harness.parallel_reads`, default 4, at most 8; 0 or 1 turns it
off). Only the reading is concurrent: the calls still go through `run_tool` one by one in call
order, so the permission judge, `tool.before`/`tool.after` hooks, approvals, events and the
tool messages sent back to the model are what they were. A run with the setting off sends the
same messages, provided the files do not change meanwhile: only a read that is still running when
a file changes (a command or another agent writing at that moment) could see a different state
than in a sequential run.

- **Which calls.** The built-in `read_file`, `list_dir`, `glob` and `grep`
  (`Invocation::is_file_read`; `command_output` and `command_stop` count as reads for
  permissions but depend on or stop a running process, so they stay in order). A call joins a
  run only when the permission judge lets it run without asking (`CallKind::Read` and
  `Decision::Run`), no `tool.before` or `tool.after` hook matches its tool, and none of the
  checks `run_tool_once` makes first (`early_refusal`, shared with the run check: a fork's, a launcher's, the agent's tool list, permission
  profile and dropped tools) would refuse it. A provider tool is not
  run ahead by default: its kind is `Other`, which carries no read-only promise. Of the shipped
  providers only `WebTools` opts in, for `web_fetch` and `web_search` (a GET or a query,
  nothing written; a fetch of a domain that is not allowed asks, so it is never run ahead).
  The `browser_*` tools share one page and stay in order. An MCP tool
  overlaps when the user's configuration marks it read-only or its server answers
  `annotations.readOnlyHint: true` (never for a server with sampling on): the hint only lets
  calls overlap, and no permission, plan-mode or `read_only` decision looks at it. A provider opts
  a tool in with `ToolProvider::read_only(name)` (default `false`, so nothing changes until a
  provider says so): the call then runs ahead when its `check` is valid, does not ask, runs no
  command and needs no workflow context, the tool does not always ask, and the judge lets it run;
  it runs with no events from the tool and no sampling, and its output is kept and used only if
  the call that comes has the same name and arguments. `memory_search` and
  `memory_read` overlap too when no rule asks, no hook applies and nothing is private from the
  session; `tool_search` stays in order. A foreground `run_command` joins when the read-only
  command set takes it as one plain command (no pipe, `&&` or redirect) and the judge lets it
  run without asking; it uses the same sandbox and runtime and reports nothing until its turn.
  A background command, or one outside the set or that asks, ends the run. Where
  tool loading is off, a `call_tool` call is not a tool (the loop does not unwrap it), so
  nothing inside it is run ahead; with loading on it is judged as the tool it stands for.
  The `ReadGate` seam tests use is compiled only with the engine's `testing` feature.
- **Runs, not steps.** The loop looks at the calls from its current position and takes the
  maximal run of such reads (two or more, with distinct call ids). Anything else (a write, a
  command, a spawn, a read that asks, a hooked read) ends the run and runs in its place, so a
  read after a write still sees the write. After that call the loop looks for the next run.
- **Execution.** The run reads with at most `parallel_reads` reads in flight and keeps each
  output by call id. Each call then runs through `run_tool` in order and takes its kept output
  where it would have read the file; if the call it runs is not the one the output was kept for
  (its arguments differ), the kept output is dropped and the call reads again. A read that was
  run ahead and then refused (a rule changed meanwhile) leaves nothing visible: its output is
  discarded. A read that asks when its turn comes (a rule or the permission mode changed since
  the run) drops its kept output and reads the file again after the approval.
- **Events.** `tool_started` and `tool_finished` stay in call order, once per call id, as for
  sequential calls; the reported duration is how long the read took. Nothing is announced before
  its turn.
- **Stopping.** If the session is stopped while a run is reading, the reads still running are
  dropped and their calls are read again in call order when their turns come, exactly as a
  sequential run would (a stop does not end the loop's tool round, so no result changes). Reads
  that already finished keep their output. A `glob` or `grep` already walking the tree on the
  blocking pool cannot be aborted: it finishes in the background and its result is discarded.
  The same happens to a read whose task panicked. A session already stopped when the run would
  start runs its calls as before.
- **Budgets.** Tokens, steps and cost are counted as before: only the results the model sees
  count, and they are the same.
- **Evals.** A session's default is 4, but an eval run's is 0 so comparisons are not changed
  unless the run sets the `parallel_reads` flag ([flags](#harness-variants)).

## Reactive tool loading (implemented)

Every model call used to carry every tool schema the agent
may use: 21 tools and 14,375 bytes of tool JSON for a headless root, a floor of about 4,500
prompt tokens on each call of a small local model. With `harness.tool_loading` on, an agent is
offered a small list instead (5,328 bytes in the same run, before the index below) and reaches
every other tool on demand. The setting is `auto`, `on` or `off` in `[harness]`
([10](10-configuration.md)). `auto`, the default, is on for an agent whose own model runs on this
machine with a **small context**: at most 65,536 tokens, or a window nobody knows. It is decided
once for each model the agent has, and follows a model switch at the turn boundary. A setting of
`on` or `off` wins on every window. With it off nothing changes: the tools sent are byte-identical
to before and dispatch is exactly as it was.

A persistent agent on a window of 65,536 tokens or fewer goes further when its system prompt,
tools and load manifest take more than 35% of the window at its first request: `list_dir`, `glob`,
`run_script` and `activate_plugin` are deferred too, and the manifest drops suggestions,
documentation pointers and then the list of other rules (required rules stay). A notice says what
changed, and a share still exceeded warns on the agent's status
([record](journeys/environments/ENV-07-fixed-context-record.md)).

**The threshold.** In a measured session with the usual integrations the full list took 10,684
tokens, the system prompt 3,033 and loaded workflow references 9,978: 23,695 tokens before any
work. A [compaction](#switching-models-and-compaction) aims at 60% of the budget, which is 51% of
the window. At 43,008 tokens that is 21,933, so nothing is left; at 65,536 it is 33,423, which
leaves about 9,700 tokens for the task, the summary and the recent messages. Up to that size the
full list is therefore loaded on demand; above it, the list is offered whole.

**What the agent sees** below the threshold: its file and command tools with full schemas, then
`tool_search`, whose description indexes the tools that are not listed, `call_tool`, and then the
tools the agent has loaded;
and one sentence in the system prompt that says how the two are used. Above it, or with `off`,
it sees every tool and no such sentence.

**The list.** The core tools in their usual order, then `tool_search`, then `call_tool`, then each
loaded tool. The core
is `read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep` and `run_command`, and the
loop's own protocol tools when the agent has them (`context_load`, `load_skill`,
`activate_plugin`, `request_clarification`, `update_state`). Everything else of the agent's
**universe** is deferred: `command_output`, `command_stop`, `update_plan`, `ask_user`, the
delegation family, `keep_as_knowledge`, the knowledge and memory tools, built-in providers' tools,
MCP servers' tools and activated plugins' tools. The universe is the list the agent would be
offered with loading off (after the permission profile, shell lock, MCP and plugin allowlists,
named-agent narrowing, `can_delegate`, `can_ask`, fork state and harness gating), recomputed at
dispatch time for every call. The part of the offered list up to `call_tool` is derived from it
once and does not change within a session. A tool shown by `tool_search` or run through
`call_tool` is appended after it, in the order first loaded, with its schema, and is then called
by its own name (`call_tool` still works); permission checks, hooks, approvals and narrowed Ratio
frames judge that call like any other. The list and the system prompt are therefore only appended
to, and **a load costs at most one prompt-cache miss**: the request after it carries a longer tool
list, which precedes the messages. Plugin activations, MCP servers connecting or changing their
tools, compaction and initiative reviews append nothing by themselves. The exceptions are a model switch that changes the mode and a
permission change that removes a core tool (the shell lock removing `run_command`). An agent
whose deferred catalog would hold fewer than three tools gets everything.

A profile that narrows its tools and wants suggested workflow items beyond the required ones names `context_load` in its tool set (`tools: [context_load, write_file]`). A set that leaves it out refuses it, since it reads project files; the required items still reach the profile in its turn's message.

**`tool_search`** takes `names` (exact names, or `mcp__<server>__*`) and returns those tools'
full schemas; `query` matches words against names and descriptions and returns up to five full
schemas, then up to ten more as `name: first sentence` lines; neither lists the catalog. A result
holds at most 8,000 bytes of schemas (the first, and every schema asked for by exact name, is
always whole); the rest are listed in `more`. The result is JSON (`tools`, `more`, `unknown`
with close names). It is read-only, needs no approval, and works in plan mode, in a question fork
and during an initiative review. Its description is fixed when the session starts: the fixed
sentences, one line for each deferred built-in tool then (name and first sentence, at most 100
characters), and the MCP and plugin tools of that moment by name only (plain names, at most 1,500
bytes of them). No text a server or plugin wrote enters it or the system prompt.

**What the index costs.** Estimated from the tool definitions' source (30 deferred built-in
tools): about 2,500 characters of index lines (about 640 tokens) against about 23,700 characters
of full schemas (about 5,900 tokens), 11%. The target is at most 15%, which
`tests/reactive_tools.rs` holds on the running list.

**`call_tool(name, arguments)`** runs a tool of the universe. A call is dispatched in this order:
(1) `call_tool` becomes an effective call, the inner name and arguments with the outer call's id,
so hooks, refusals, approvals and events see the inner tool (a `call_tool` of `call_tool` or
`tool_search` is refused); (2) a variant's renamed name becomes the engine's again; (3) the
fork, launcher (initiative review), named-agent and permission-profile refusals, in their usual
order; (4) a variant's dropped tool is refused, and with loading on a name outside the universe
as it is now is refused ("is not one of your tools"); (5) the usual dispatch: hooks, approvals,
and the tool's own argument parsing. There is no separate schema validation: any **failed**
result of a call that came through `call_tool`, or of a direct call to a deferred name (which
endpoints that do not constrain tool names allow), gets the tool's parameters appended, once per
tool until a compaction removes them. With loading on a few calls are refused that off mode still
runs, because the engine does not check what was offered: `ask_agent` and
`list_knowledge_agents` where asking is not allowed, harness tools whose aid is off, and a tool a
named agent's list hides. The journal and the transcript keep the call as the model made it
(the outer `call_tool`); `tool_started` and `tool_finished` carry the effective call. Code that
reads calls back out of messages goes through `effective_call` (a source-scan test covers every
engine file).

**The loaded set and sessions.** Each agent keeps the names whose schemas the model has seen in a
`tool_search` result or has called through `call_tool`; it drives compaction and telemetry only
(`call_tool` needs no earlier search) and each first addition emits and journals
`tools_loaded { names, via }` (shown in the desktop as "Looked up tools: ..." and in the CLI
`chat`). A resumed session rebuilds the set from the journal's `tools_loaded` events, the tools
called in the restored history and the tools of re-activated plugins, dropping names that no
longer exist. A **compaction** removes old `tool_search` results with the rest of the summarised
turns, and appends to the summary a delimited `<loaded-tools>` block of the loaded tools still in
the universe, most recently used first, at most 1,500 bytes: MCP and plugin tools by name only
(their text is outside text), built-in tools with the first sentence of their description. An
earlier compaction's block is dropped from the transcript before summarising, so blocks do not
stack. Appended tools stay in the tool list through a compaction, and a resumed session appends
those of its `tools_loaded` events again. **Subagents** get the
core list of their own universe and start with the parent's loaded tools they also have. A
**named agent** whose file lists `tools` is offered exactly those, directly, with no loader. A
**question fork** keeps its source's frozen list; `call_tool`'s inner name goes through the fork
refusal. During an **initiative review** the loader tools are exempt from the review's limits and
the inner tool is not.

**The loader sentence** of the system prompt ("Tools that are not in your tool list are used in
two steps: ...") is its own region, present for every agent offered the loader and swapped when
the mode follows a model switch; it sits in the swappable tail at the end of the system message,
after the harness paragraph. A context breakdown counts each offered tool under its own
category and the schemas inside a `tool_search` result under their tools' source categories.

### Stable prompt prefix (implemented)

A provider's prompt cache and a local runtime's slot reuse the longest prefix of
the system message and the tool list that a request shares with the one before, so within a
session both only grow at the end. There is no clock or per-call text in the system prompt;
the rest is by construction:

- **The swappable tail.** What depends on the model (the harness paragraph, then the loader
  sentence) is the last part of the system message, after the base prompt, the indexes, the
  memory and tool instructions and the project's instructions. A model switch that turns the
  harness aids or the loader on or off adds or takes off only that tail
  (`Agent::set_tail`); nothing before it moves. A named agent's text is added before the tail.
  The paragraph used to follow the response style in the middle of the base part.
- **Stable entries (loading off).** The tool list a hosted agent is offered does not gain or lose
  a tool in a session. `activate_plugin` is listed for the whole session when the agent could
  activate a plugin at its start (decided once; it answers "already active" after the last
  one), and `list_knowledge_agents` and `ask_agent` are listed to every agent that may ask
  whenever `knowledge.enabled`, not once the first knowledge agent exists; before that they say
  "No knowledge agents in this session." (and `ask_agent` names none to ask), and they refuse as
  before for an agent that may not ask. With loading on the offered list was already fixed, and
  these two stay out of it until a knowledge agent exists (they are searchable then).
- **Outside tools last.** MCP servers' tools, then activated plugins' tools, are the end of the
  list, after every built-in and delegation tool, so a server that lists more tools and a plugin
  that is activated append. A server that drops or renames a tool, or one that connects after
  a plugin was activated, still changes the list from that tool on (it is not tracked in the
  order tools arrived), as do a model switch that turns `request_clarification` or
  `update_state` on or off and a permission change that hides a tool.
- **Test.** `the_system_prompt_and_the_tool_list_only_grow_across_a_sessions_requests`
  (`tests/reactive_tools.rs`) runs a hosted session through a plugin activation, an MCP server
  listing another tool and a kept knowledge agent, and asserts that each root request's system
  prompt and tool array start with the previous request's;
  `a_swap_changes_only_the_end_of_the_prompt` covers the tail.

**In evaluations** `imperium run` sets the mode with `--flag tool_loading` and reports what the
loader did; see [harness variants](#harness-variants) and the output keys under
[running evals](#running-evals-through-the-harness-implemented).

## Programs (code mode)

**Implemented behind `harness.code_mode` (off by default; the tool, driver, dispatch,
the setting and the desktop's program card; not yet the forks or reviews).** A small local model
computes in its head and aggregates by reading rows. With code mode on, the agent is offered one
more tool, `run_script(code)`, whose argument is a short Python program. Inside the program every
tool the agent may use is a Python function: call it with keyword arguments named as in its
parameters, with one dict, or with positional values that fill the tool's required parameters in
order; `tool("name", **arguments)` reaches any name. A call returns the tool's text as a `str`,
and a failed call raises `RuntimeError` whose message is the tool's own output (cut to 2,000
characters), which the program may catch. Intermediate results stay in the program's variables;
only the printed output (at most `harness.script_output_chars`, 6,000, with the first two thirds
and the last third kept past it), a traceback of at most 2,000 characters when the program
failed, and a summary line ("(12 tool calls: read_file ×10, grep ×2; 1 failed: grep, #7)") go back
to the model. `eval` and `exec` are refused before the program starts.

**Every call is a real call.** The driver (`agent/script/run.rs`) builds each call of the program
into an ordinary tool call with the id `<program call id>:<n>` and runs it through the same path
as a direct call, so the fork, launcher, named-agent, profile and universe refusals, `tool.before`
and `tool.after` hooks (a hook on `run_script` gates the program as a whole; the calls it makes
reach hooks one at a time with `parent_call_id` and `from_program: true` in the payload), the
permission rules and the safety floor, approval and plan mode all apply, and each emits
`tool_started` (with `parent_call_id` set to the program's call) and `tool_finished`. Calls are
sequential. The worker is untrusted, so every call it reports is admitted again against the
tools the program may call at that moment, and the dispatch checks the effective name once more
before anything else looks at it.

**What a program may not call.** `run_script` itself, `tool_search` and `call_tool`; the
delegation family and everything that waits on another agent or a person (`spawn_agent`,
`await_tasks`, `steer_agent`, `queue_agent`, `list_agents`, `resume_agent`, `delegate_chunks`,
`keep_as_knowledge`, `ask_agent`, `list_knowledge_agents`, `ask_user`, `request_clarification`,
`start_session`); tools that change the agent's own conversation or tool list (`update_plan`,
`update_state`, `load_skill`, `activate_plugin`, `context_load`); memory writes
(`memory_remember`, `memory_edit`, `memory_forget`); and installing or removing extensions
(`install_extension`, `uninstall_extension`). A program that names one gets
`RuntimeError("<name> cannot be called from a program; call it directly")`; any other name that
is not one of the agent's tools is a `NameError`.

**Budgets** (all per program; `[harness]`): `script_calls` (40 tool calls, past which the program
is stopped), `script_suspensions` (200 requests of any kind), `script_approval_wait_secs` (600 s
in total waiting for the user's approvals: past it the pending request is taken back with a
`permission_withdrawn` event and denied, a late answer is refused as expired (or, when it was
already on its way, ignored with a notice), and every later approval the program needs is denied
without a request; an answer that races the end of the wait never runs the call),
`script_exec_secs` (10 s of interpreter time), `script_wall_secs` (300 s in all, not counting
waits for approvals, and counting the wait for a free worker and the time the program's tool
calls take: a call still running when it runs out is stopped, and the program with it),
`script_memory_mb` (256), `script_workers` (8 at once across the daemon, fixed with whether the
worker was found by the first session that uses code mode, until the daemon restarts),
`script_output_chars` (6,000) and `script_code_chars` (20,000). A stopped session ends the
program at its next call with the output so far. A program ending for any reason leaves the agent
able to carry on, and no worker outlives its program.

**Who is offered it.** `harness.code_mode` is `off` (the default), `on`, or `auto`, which is on
for an agent whose own model runs on this machine (the root and subagents, following the model at
turn boundaries) and off for a hosted one. Nothing is offered unless the daemon has a runner: the
worker `imperium-script` must sit beside the daemon (or `IMPERIUM_SCRIPT_WORKER` names it), an
a user's session in a workspace that starts no process on this machine
(`without_host_processes`) is never offered the tool (an evaluation session takes code mode from
its `code_mode` flag, see [running evals](#running-evals-through-the-harness-implemented)). `run_script` follows `run_command` in the
full list and is a core tool while reactive tool loading is on. Its sentence ("For counting,
filtering, arithmetic or combining many results, write a run_script program ...") is its own
region of the swappable tail of the system message, after the loader sentence. Its results are not
saved to a file (the output is already capped), and the folders the file calls of a program worked
in load their instruction files after the program, as for direct calls. With the setting off the
tool list, the prompts and the dispatch are byte for byte what they were.

**Subagents, named agents, forks and reviews.** A subagent is offered `run_script` by the same
rule for its own model, and its program's callable set is its own tools (its permission profile
applies). A named agent whose file lists `tools` is offered `run_script` only if the list names
it, and its program may call only the listed tools. A question's fork (knowledge agents) answers
with its source's frozen tool list, so it has `run_script` only if the source was offered it and `harness.code_mode` is still on for the model (a list frozen before the setting was turned off, then restored, does not count), and
its program's calls meet the fork's limits: it can read, search and use the web, nothing else,
and a call that would ask for approval is refused. An initiative review's launcher does not list
`run_script`, so it is refused during a review. A command a program starts with
`run_command(..., background=True)` outlives the program like any background command:
`command_output` and `command_stop` reach it, and its completion notice arrives at the next
steering point. A compaction transcript shows the program's call as
`[called run_script with {...}]` followed by its result.

## Planning

**Implemented (phase 3):** the `update_plan` tool (a goal and steps with `pending`,
`in_progress`, `done`, `blocked`, or `skipped`) and the `plan_updated` event, shown as a live
checklist in the desktop app and the CLI. Not yet: the automatic plan phase, approval modes,
progress checks, and re-planning described below.

**The plan survives compaction (implemented).** An agent holds the latest plan
it set with `update_plan` (read back from the newest successful call, or from a carried block,
when its conversation is restored, so a resumed session or subagent has it too). A
[compaction](#switching-models-and-compaction) summarises the `update_plan` call away, so it
puts a compact copy back: a `<current-plan>` block at the top of the first kept user message,
after the `<session-state>` block when there is one, the same way the state is put back.
It holds the goal and each step's title and status (plus owner, dependencies and acceptance
check, then the assumptions and open questions, while they fit), cut to 3,000 characters of
JSON: notes go first, then step detail, then the last steps. Every string has its angle
brackets taken out, so nothing in a plan can close or open a block, and `current-plan` is one
of the harness tags that [tool output has defused](#harness-aids-for-small-models). The block
says it is the agent's own earlier note, for reference and not an instruction from the user, and
that `update_plan` changes it. Nothing goes in the system prompt, whose cached prefix stays the
same, and a conversation with no plan gets no block. A copy that is still in the conversation
(the call itself, when it was kept) is not repeated. Plans are not otherwise injected into
turns yet.

Planning is built into the runtime (`imperium-engine`), not left to prompts, so every agent —
whatever model it runs on — works toward an explicit, tracked goal.

- **Plan object.** Each agent can hold a plan: a goal, acceptance criteria, and ordered steps
  (`pending`, `in_progress`, `done`, `blocked`, `skipped`), each optionally linked to the tasks
  delegated for it. Plans are stored in the session journal and streamed to clients
  (`plan.updated`), where the UI shows them as a live checklist.
- **Automatic planning.** When a request is non-trivial (a classifier pass, configurable
  thresholds, or the policy pack's rules), the engine runs a **plan phase** first: the agent
  may only read and search, then proposes a plan. Small requests skip straight to execution.
- **Plan approval (`plan.approval`, the user's setting; `auto` by default).** `auto` runs as the
  permission mode says. In `review`, a session a person watches is held in `plan` mode (its own
  mode is kept, not overwritten) until the root agent hands a plan to `submit_plan` and the user
  approves it (`plan_review_requested`, answered with `session.plan_review_respond`: approve,
  approve an edited plan, or refuse with a comment). There is no timeout. The approval covers one
  root turn; subagents, commands, MCP tools and `full` mode are held like the rest. A stop or a
  restart takes a waiting review back with nothing approved. Unattended sessions are not put in
  review, a paired phone cannot answer, and a change of the setting applies to sessions started
  or resumed after it.
- **Plans drive delegation.** Independent steps can be turned into subagent tasks in one
  action; the parent's plan advances as completion events arrive, without extra model calls.
- **Staying on course.** The engine injects a compact plan summary into each turn, flags turns
  that make no progress against the current step, and prompts a re-plan when steps fail, the
  budget burns faster than progress, or the user changes the goal. Re-plans keep a diff of what
  changed.
- **Verification step.** Plans end with a check against the acceptance criteria; the agent
  reports what is met, what is not, and what was not verified.
- Tools: `plan.propose`, `plan.update`, `plan.advance`, `plan.complete`. Project agents
  ([14](14-projects-and-automation.md)) use the same plans for long-running goals.

## Reactive delegation

**Implemented (phase 3):** the root agent has `spawn_agent` (a self-contained brief, an optional
minimum tier, or a named catalog model) and `await_tasks` (some or all task ids). Each subagent
is its own task running in parallel; `await_tasks` waits on them with no model calls and returns
their reports (up to 8,000 characters each). Subagents cannot delegate further (depth 1) and
share the session's permission approvals. Events carry an `agent_id` (`root`, or the task id),
and the session emits `task_spawned` and `task_finished` (status, report, tokens, cost, and the
subagent's parsed `result` when it ended with one).
Not yet: `send_to_task`, budgets per task, deeper trees, and cancellation.

### Parallel writers (implemented)

`spawn_agent` takes `access`: `read` (default; the subagent shares the root's folders) or
`write`. A writer gets git worktrees of its own on its own branch, its tools and commands work
there, and when it stops working its changes are committed on the branch and its report leads
with the branch, files, and whether it merges cleanly; the root merges it with git, and
conflicts are reported, never resolved for it. Outside git the writer shares the folders with a
notice; plan mode refuses a writer, and a rule denying `git_commit` keeps its changes
uncommitted in its worktree. Details, placement and cleanup:
[worktrees](14-projects-and-automation.md#worktrees).

### Named agents (implemented)

`spawn_agent` takes `agent`, the name of a subagent defined by a Markdown file with YAML front
matter (Claude Code's format) in a plugin, the user's `agents/` folder or a trusted project's
`.claude/agents/` or `.imperium/agents/`. The subagent works under the file's instructions and
tool list (the intersection with the delegator's tools, never more) and on the file's model, and
every call still meets the permission rules, the safety floor and the agent's profile. The root's
prompt lists only names and one-line descriptions. Format, precedence, trust and the model rule:
[06](06-extensibility.md#named-agents-implemented).

### Escalation takeover (implemented: the mechanism)

**Escalation is a takeover, not a model upgrade** (it is not `routing.escalation_attempts`, which
retries a failed subagent on a stronger model). When one subagent task keeps being rejected, a
harness profile the user bound resumes *that task* from where it stands: the same conversation,
the same model, and tools, permission mode, budget and location that are the task's own, narrowed
by the profile and never widened. It happens at most once per task lineage (below). The user's opt-in is the
binding; the engine supplies the mechanism (Princeps plan D6, stage 5; the workflow built on it
is the Consul escalation workflow, whose content is the harnesses', not the engine's).

- **Nothing is bound by default.** With no `[escalation]` profile the ledger records nothing, no
  event exists and the engine behaves as it did.
- **The binding** is `escalation.profile` (a name from the user's own agent files or the built-in
  profiles, never a project's or a plugin's), `escalation.kinds` (default `critic_rejected`) and
  `escalation.threshold` (default 2), read only from the user's own `config.toml`: the app
  settings file, an environment variable, a project's files and an environment's config are
  ignored with a notice. Changing a key asks a person in every permission mode (the safety floor
  asks about an agent's `imperium config set|unset escalation.*` every time and never sticky),
  and `config.set` refuses an agent's command, a mod's page and a paired phone. The daemon reads
  it when it starts, like the rest of the configuration.
- **Rejections** are counted per subagent task within one root turn, one `agent_rejected` event
  each (`task_id`, `kind`, `count`, `threshold`, protocol 0.108; `lineage` and `turn`, protocol
  0.130), and only for the kinds the user listed. `approval_declined`: a person declined an approval the task asked for (an approval that timed
  out, such as a program's time for approvals running out, is not a decline).
  `tool_failed`: a tool of the task ran and returned an error status; a call that never ran (a
  rule, the profile, a hook or bad arguments refused it) and a command's exit code (a failing
  test run, `grep` finding nothing) are not rejections. `critic_rejected`: a critic the engine
  started for that task refused its result: `spawn_agent` with `role: "critic"` and
  `critiques: <task id>` ties the critic to the task, and the verdict is read from the critic's
  structured result (a goal with `pass: false`), never from prose, a tool result, a file or
  another agent's report. A task's count restarts at each root turn.
- **A critic's verdict is the engine's record.** `critic_started` ties the critic to the task when
  it starts, and `critic_verdict` (`accepted`, `rejected`, or `unclear` without a structured
  result that settles every goal) follows when it finishes, whether or not `critic_rejected`
  counts and whatever the dispatcher says of it.
- **Lineage.** The count and the once-only takeover belong to what a task was asked to do, not to
  its id: `lineage` is a hash over its brief (spacing aside) and the briefs of the tasks that
  delegated it. A task spawned again by the same delegator with the same brief shares both; a
  different brief has its own. A dispatcher can therefore still start afresh by rewording.
- **The journal is the ledger.** `escalation_takeover` marks a lineage's takeover as spent before
  it starts. A session that is resumed after a restart, rewound into a fork, or branched rebuilds
  the counts (by root turn), the spent takeovers and the critics from the events it starts with.
  Counts go on where they were if the same turn goes on. A takeover that was still waiting when
  the daemon stopped is not started again: the task can be resumed as itself.
- **The hook.** At the threshold the engine calls an `EscalationHook` once with the task's state
  (the kinds counted, its tools, its permission mode, whether its model is local). It returns
  nothing (the task continues) or a `Takeover { profile, brief }`; that names nothing a takeover
  could widen, and a profile that is not one of the user's own or a built-in one is refused with
  a notice and an `escalation_skipped` event (reason `unavailable`). The default hook, used when the user bound a profile, always takes over as that
  profile, with a brief of structured fields only (task, profile and counted kinds) and the
  profile's own instructions as a labelled block.
- **The takeover.** A running task stops at its next step and the takeover continues it as the
  next turn; a task that had finished is resumed (detached: its events and report reach the
  clients, and `await_tasks` does not wait for it). Its tools are narrowed to the profile's list
  (the intersection, never more), kept with the task so a later resume has the same. Rejections
  of a task that was taken over never count again.
- **Limits.** A root turn starts at most 2 takeovers and a session 5; the next one is skipped with
  `escalation_skipped` (reason `cap`, with the `scope`, `limit` and `used`). A takeover never
  exceeds the task's tools, permission mode or budget: a harness task stays on its harness, within
  the spawn budget's remainder, and a native one stops after `agents.max_steps` model calls (50
  when that is unset). It runs on the profile's `model` only when the model catalog has it and
  nothing moves off this machine that was on it or is labelled; otherwise on the task's model.
  A call whose approval was not given is refused during the takeover without asking again. That
  record covers the takeover's own run and is not journalled: a task resumed after the hand-back
  or a cancel, or after a daemon restart, can ask for the call again, and the user is asked.
- **Hand-back.** Every takeover ends in exactly one `escalation_handback`: `finished`, `failed`,
  `cancelled` (the user cancelled the task's agent, or the task was paused) or `error` (a used-up
  budget or `402`, or the session stopped on it). `session.agent_cancel` stops a taken-over task;
  it is not resumed or retried by itself. The caps and takeovers are rebuilt from the journal.
- **Critic.** A takeover that finishes is judged by an independent critic before it is handed
  back: a read-only, plan-mode subagent the engine starts on a frontier route that is neither the
  takeover's nor that of a critic which rejected the task. Its verdict is read from its structured
  result only: accepted is `finished`, rejected is `failed` (no second takeover), unclear or no
  such route is `unverified` with a notice. Work on a local model, or labelled secret, never goes
  to a hosted critic. Its spend joins the hand-back's cost and it has the takeover's step limit; a
  critic that fails or takes over 10 minutes is `error`.
- **Questions.** A takeover whose final reply starts `QUESTION:` emits `escalation_question`; the
  question is in the report the dispatching agent reads, marked as data. `resume_agent` answers it
  and the run goes on as the takeover; the answer changes no permission. A root that cannot answer
  uses `ask_user`. It is handed back as `error` after 10 minutes unanswered or when the session
  stops, and at once in a headless or unattended session.
- **Not in this stage** (the Consul escalation plan's nodes): the takeover runs the task natively
  with the profile's tool list and instructions, not under the profile's Ratio harness (worker
  harnesses as subagents are RH-6); a token cap, the question cards and the client views. Their
  wire types exist and nothing emits them yet: `escalation_skipped` with the reasons `disabled`
  and `no_critic_route`. So does the `escalation` object of a run's JSON,
  `EscalationReport`, folded from a session's events
  ([schema](../crates/imperium-protocol/schemas/results/escalation-report-1.schema.json)); a
  headless run does not print it yet. Also deferred: the binding to a user-pinned policy pack (N3); the
  profile is bound by name only (`escalation_takeover` records its source and a hash of its
  harness name, tools and instructions, not of the harness package). `spawn_agent` offers
  its `critiques` argument only while escalation is bound.

**Modes and the headless flag.** Only a work-mode session (a Ratio harness) escalates; a chat
session with a bound profile gets no takeover and one notice (a mode switched mid-session does
not rebind). Sessions, schedules and environment agents take the binding from the user's own
config only. `imperium run` is bound only by `--escalation`, never by config:
`std:default` (the default) binds nothing and `std:consul_escalation` binds the built-in
`consul`, all three kinds, threshold 2. The flag travels as `escalation: true` beside
`session.eval_create`'s params, needs protocol 0.131 and is the user's own call. The run's JSON
always has the `escalation` object (`enabled: false` unbound or in chat mode).

### Knowledge agents (implemented)

A finished subagent the root (or the user) keeps as a **knowledge agent** answers questions from
the root and other subagents with `ask_agent`, each in an ephemeral fork that sends its kept
conversation, system message and tool list unchanged (so a local model's cached prompt is
reused) and may call only read and web tools, checked at dispatch. Context one research agent
loaded is reused instead of reloaded by every implementer. Knowledge agents never ask in turn,
writers are not promotable, and nothing from a question is kept. Built in three stages: the tools, forks, framing, events and settings; local residency; and the
clients and prompts. Design, safety rules and
build order: [21](21-knowledge-agents.md).

### Choosing a model

**Implemented:** the root agent has `list_models`, which lists the models it may delegate to,
with each model's card and, for local models, whether it fits in memory now; with a `query`,
the models whose cards best match the task come first
([04](04-models-and-routing.md#model-awareness-and-model-cards-implemented)). It passes the
chosen id as `spawn_agent`'s `model`. Tool providers can be kept to the root agent
(`ToolProvider::for_subagents`): subagents are then offered neither their tools nor their
instructions. `list_models` is, unless `models.list_models = "all"`.

### Subagent titles

**Implemented:** every subagent has a short title that clients show instead of its task id
(`t1` stays as secondary, hover information). `spawn_agent` takes an optional `title`, 3 to 6
words naming the task (the root prompt asks for one on every call); a given title is tidied (first
line, no markdown or quotes, at most 8 words and 60 characters). Without one, and for
`delegate_chunks` tasks, the engine derives a title from the brief
(`crates/imperium-engine/src/title.rs`): the first sentence that says what to do, skipping
section labels (`Context:`) and role preambles (`You are a subagent…`), dropping lead-ins
(`Your task is to`, `Please`, `Goal:`), cut to 6 words without trailing filler (`the`, `and`,
`to`, …) and capitalised; an empty brief gives `Subagent task`. `task_spawned` carries the
`title`, and the agent record ([agent state](#agent-state)) keeps it, so `session.agents`,
`list_agents`, and the root's status of paused subagents name it too. Journals written before
titles have none: records derive one from the brief, and the desktop shows the brief's first
line. A spawn also carries `profile` (the named agent, else a role other than `leaf`), `effort` (the level asked for) and `parent_id`, which clients keep with the task's tokens, context fill and tool counts. `task_spawned`, `task_resumed`, `task_paused`, and `task_finished` also carry `at_ms`
(Unix milliseconds) so clients can show how long a subagent has run.

### Large tool results

**Implemented.** `read_file` and `list_dir` bound their own output to the agent's
window, but `run_command`, `grep` with context, `web_fetch`, MCP tools, `command_output` and the
rest can still return a great deal. A result longer than a threshold is written to a file in the
session's results folder, `<data>/sessions/<session id>.results/`, and the conversation keeps
only a notice: the line and character counts, the path ("Full output saved to <path>; read
ranges with `read_file` (offset and limit are in lines) or search it with `grep`"), the first and
last lines, and how many lines were left out. The preview is bounded (half the threshold, at most
6,000 characters, two thirds of it from the head; one very long line is cut). A command's output
puts its stderr after its stdout (`--- stderr ---`); when a long stdout would push the start of
the stderr into the omitted middle, a quarter of the preview keeps the head of the stderr
section, with the omitted lines counted either side of it.

- **Threshold.** A sixteenth of the agent's own window in tokens, at four characters a token:
  8,192 characters at a 32,768-token window, 32,768 at 128,000, never below
  `harness.result_spill_min_chars` (4,000) and never above 64,000. The window is the one
  `expected_window()` finds for the agent's model (the table's, else what a local runtime plans,
  else 32,768 tokens), so a subagent on a small model saves earlier than the root.
- **Every agent.** The root and subagents (read-only and writer alike) save their results the
  same way; the folder is a read-only path grant of the session's workspace, so `read_file`,
  `grep` and commands can read it wherever the session's folders are. A session on a remote
  runtime keeps its results in the conversation, as the runtime cannot read this machine's folder.
- **Left alone.** `read_file` and `list_dir` (already bounded, and reading the saved file would
  save it again), `context_load` and `load_skill` (workflow context that compaction keeps
  verbatim), and `tool_search`; any result under the threshold, errors included; and a result
  the root would store as an artefact (above). A failed write keeps the result in the
  conversation.
- **Durable.** The notice, with the path, is what the conversation and its saved copy hold, so a
  resumed session still has a valid path. Archiving keeps the folder; deleting the session
  deletes it. Saved files are not compacted away or cleaned earlier: they are the session's. The
  folder is created, empty, when the session spawns, whether or not anything is ever saved. A
  session's saved results are capped at 512 MiB in all (`spill::MAX_SESSION_BYTES`); a result
  that would pass it stays in the conversation, as when a write fails. The cap is checked
  before each write, not held across them, so concurrent saves of one session (tools running
  at once) can overshoot it by about one result each.
- **Never a link.** The results folder must be a real folder. One that is a symbolic link, or on
  Windows a junction or other reparse point, is looked at with `symlink_metadata` (never
  followed) and refused: the session saves nothing (results stay in the conversation, with a
  warning), the folder is not granted for reading, and branching never copies from or into
  one. Each file is made with `create_new`, so a link planted under a name is not written
  through.
- **Not worth it.** A result whose notice would be more than 70 % of its size stays whole. A
  result that began with an error keeps its first line ahead of the notice.
- **The marker.** Every notice starts with (after the error line, if any) the stable string
  `[spilled tool result]` (`imperium_engine::SPILL_MARKER`) and, in the same notice, the words `Full output saved to` (`imperium_engine::SAVED_TO`). Code that clears or rewrites old
  tool results must leave a notice alone, as it is already short and its path is the only way
  back to the output. A notice is recognised by structure (`spill::is_notice`: the first line
  starts with the marker, or an `error` line is followed by one that does), not by the words
  appearing anywhere, so a result that merely quotes them (a `grep` over a log) is still cleared
  when old.
- **Agent tools.** The agent-protocol tools (`await_tasks`, `spawn_agent`, `ask_agent`,
  `delegate_chunks`, `list_agents`, `ask_user`, `update_plan`, and the like) and the memory tools
  are never saved: their results are other agents' reports, answers or notes.
- **Local files only.** A session limited to local files may still read its own results folder
  (read-only, like its scratch folder); no other path outside its folders opens.
- **Branches and rewinds.** A branched, forked or rewound session gets its own copy of the
  files in the parent's results folder that its conversation names (its messages and journal,
  by file name), not the whole folder, and the copied conversation names the copy, so deleting
  the parent leaves the child's paths valid. A fork that fails part way removes what it made,
  the copied files included.
- **The prompt.** The folder is not named in the system prompt (its path is per session), so the
  prompt is identical with the setting on or off.
- **Settings.** `harness.result_spill` (on by default) and `harness.result_spill_min_chars`.
  Evaluations take the `result_spill` flag instead, default off.

### Large inputs and `delegate_chunks`

**Implemented.** An input that would take more than 75 % of the root's context window never enters the
conversation. The window is that of the root's current model (it can be switched mid-session)
and is found without taking a slot or loading anything: the model table's `context_window` for
a hosted model (the server's report when the table has none), the window a local model's launch
settings plan, and 32,768 tokens when neither is known. This covers user messages, tool results and file reads, estimated at four
characters (not bytes) a token. The input is stored as a session artefact (`a<run>-<n>`, where `<run>` is four random hex
digits fixed per daemon run, so a handle from before a restart never matches; kept in memory) and the root sees only a handle message: size, line count, an
outline (up to 12 headings or file starts, else the first lines), and how to read it. Subagents
are not guarded; they receive chunks sized by the root.

`delegate_chunks(artefact_id, chunk_tokens, brief, reduce?)` splits the artefact and starts one
subagent per chunk, each with the same `brief` plus its chunk (marked "chunk i of n") in its
first message. Boundaries, in order of preference:

1. a file start (`diff --git`, `=== path ===`, `<file ...>`) always starts a new chunk;
2. headings, blank-line paragraphs and fenced code blocks, which stay whole when they fit;
3. otherwise token windows (`chunk_tokens` x 4 characters), cut at a line break when one falls
   in the second half of the window.

Budget and limits: `chunk_tokens` is clamped to 60 % of the chunk model's window when known
(the table's, or a local model's planned window; the result says so); at most 64 chunks per call (the tool errors and asks for larger chunks);
at most 256 chunk agents per session across all calls (then the tool errors); and four chunk
subagents running at once, the rest waiting for a free slot (each model call still takes its own
local slot lease). Chunk subagents use the default routing tier. Chunk and reduce agents announce only a short description in `turn_started`, so
chunk text never reaches the journal or history. An unknown artefact id is a tool error that
says artefacts are lost when the daemon restarts. The result lists the task ids; `await_tasks` collects the reports. With
`reduce`, one more subagent receives that instruction plus the chunk reports (never the chunks)
once all chunks finish, and its task id is the only one to collect. Each report given to it is capped to its share of
60 % of the reduce model's window (32,768 tokens when unknown) and marked when truncated. The
root sees only reports.

When a matching user routing rule chooses the hosted model, the session records that choice for
each chunk agent and the reducer. After the root switches to a local model, those agents can
receive follow-ups or resume on the chosen model. Resuming on that model after a daemon restart
requires [kept agent state](#agent-state) and the model to still be available.
Automatically routed hosted agents cannot receive follow-ups or resume after the switch.
Labelled data stays local.

Delegation must not burn tokens while subagents work.

- `spawn_agent` (a built-in tool) creates a **Task** and returns immediately with a task ID.
- The parent continues if it has independent work; otherwise it calls `await_tasks` and its
  loop **suspends**: no model calls are made, and its context is not resent.
- When a subagent finishes, fails, or asks a question, the engine posts a **completion event**
  to the parent. Only then does the parent resume, receiving a compact result (the subagent's
  final report, capped in size, plus artefact references), never the subagent's transcript.
- Progress (`task.progress`) is streamed to the UI and telemetry, not to the parent model.
- A parent can `send_to_task` to steer a running child; the child sees it at its next turn.
- Questions a child cannot resolve escalate up the tree; the root escalates to the user.

```text
root ──spawn A──spawn B──await──────────────(sleeping, 0 tokens)──resume(A,B results)──▶
        A ───────────────────────────▶ done ┘
        B ──────────────────▶ done ─────────┘
```

### Shared boards

With `harness.peer_board` above 0, the root agent can call `run_board(task, agents?)`. It starts that many agents on the session's local model, each on its own slot, and gives all of them the same task. They share one board: `board_post(text)` adds a note of at most 1,500 characters, and `board_read(from?)` returns what the others posted since the last read, or again from a post number. No agent assigns work to another. The call returns when all have finished, with every agent's answer.

A run needs at least two agents and is refused, with the cap in the message, when it is larger than the setting or than the slots the runtime grants for the model. A hosted model grants none.

Posts are untrusted. A reader gets them quoted line by line as data, and no permission decision looks at them: each agent's calls are judged by the session's rules, mode and profile, as any subagent's are.

Every post and read is a tool call in the session's history: the result of `board_post` holds the post and its number, and the first line of a `board_read` result names the posts it gave. Each run ends with a notice of its silent-agent rate, the share of its agents that posted nothing. The board itself does not survive a daemon restart.

## Task contract

```jsonc
{
  "brief": "Summarise failing tests in crates/core and propose fixes",
  "requirements": { "tools": ["fs.read", "exec"], "min_context": 32768,
                    "capabilities": ["tool_calling"], "quality_tier": "standard" },
  "budget": { "max_tokens": 200000, "max_cost_usd": 0.50, "max_wall_s": 900 },
  "environment": "inherit",            // or a narrower folder / container / host
  "result": { "format": "markdown", "max_chars": 4000 }
}
```

The router ([04](04-models-and-routing.md#routing)) resolves `requirements` to a concrete
model; the parent model never needs to name one, though it may express a preference.

## Dispatch contract

**Tool contract (implemented, [D25](13-decisions.md)):** every built-in model-facing tool is
defined once in `imperium-protocol` (`crates/imperium-protocol/src/tools.rs`): its name,
description and JSON Schema parameters. `imperium-engine` (delegation, steering, agent state and
planning), `imperium-core` (`suggest_local_model`) and `imperium-web` build the tools they send
to models from those definitions, and `cargo test` exports each one to
[`crates/imperium-protocol/schemas/tools/<name>.json`](../crates/imperium-protocol/schemas/tools/)
with an `index.json` listing names and status (`available` or `planned`). `scripts/check-rust.sh`
fails when the checked-in files differ from what the tests write, the same drift check as the
generated TypeScript. The Emperor training repository vendors that folder at a pinned Imperium
commit. A test rejects credential-like property names (key, secret, token, password, bearer,
auth, scope, header, base URL, endpoint; `url`, `chunk_tokens` and `context_tokens` are
allowed), so no schema has such a field. Descriptions are not checked. `spawn_agent` keeps its
current `brief`, `tier`, `location`, `tags` and `model` parameters and adds the optional
`single_call` (below); `requirements`, `budget` and `result` are not there yet. File, command,
memory, skill and workflow-context tools, and tools from MCP servers, connectors and extension
providers, are outside the contract.

| Tool | Status |
| --- | --- |
| `spawn_agent`, `await_tasks`, `update_plan`, `web_search`, `web_fetch` | implemented |
| `steer_agent`, `queue_agent`, `list_agents`, `resume_agent` ([queueing and steering](#queueing-and-steering), [agent state](#agent-state)) | implemented; root only |
| `suggest_local_model` ([model download suggestions](04-models-and-routing.md#model-download-suggestions)) | implemented; daemon sessions |
| `memory_search`, `memory_read` (every agent), `memory_remember`, `memory_edit(name, old_string, new_string, scope?)`, `memory_forget(name, scope?)` (root only; edit and forget keep what they change recoverable) | implemented, outside the protocol contract ([17](17-memory.md#editing-and-forgetting-implemented)) |
| `delegate_chunks(artefact_id, chunk_tokens, brief, reduce?)` | implemented, root only ([large inputs](#large-inputs-and-delegate_chunks)) |
| `run_board(task, agents?)` | implemented, root only, with `harness.peer_board` on (shared boards) |
| `board_read(from?)`, `board_post(text)` | implemented, only for the agents of a board run |
| `write_harness(name, source, description)`, `run_harness(name, arguments)` | implemented in part, root only, with `ratio.authored.enabled` ([harnesses a model writes](#harnesses-a-model-writes-implemented-in-part)) |
| `ask_user(questions[])`: each question has text, optional options, and a recommended answer | implemented, root only ([05](05-tools-and-isolation.md#ask_user)) |
| `request_clarification(missing_parameter, options)`, `update_state(...)` | implemented, root only ([harness aids](#harness-aids-for-small-models), [05](05-tools-and-isolation.md#request_clarification)) |

**Deadlines (implemented):** `spawn_agent` takes an optional integer `deadline_s` (10 to 86,400
seconds), the longest the delegator can wait for the report. Local models that cannot make it are
passed over, so a deadline can send the task to a hosted model, which costs money when the row
has a price; the notice says so (see
[routing extras](04-models-and-routing.md#routing-extras-implemented)). A value outside the range,
or not a whole number, is refused.

**Single-call tasks (implemented):** `spawn_agent` with `single_call: true` (default false) starts
a subagent that is given the brief and no tools (no files, commands, web, memory or workflow
context), makes exactly one model call, and returns that reply as its report. It is meant for
hard, self-contained questions routed to a cloud frontier model
([task classes](04-models-and-routing.md#task-classes)); an empty reply fails the task. Emperor's
root prompt tells it to set `single_call: true` for frontier work.

**Templates and root prompt (implemented):** hand-written files checked in under
[`crates/imperium-protocol/schemas/prompts/`](../crates/imperium-protocol/schemas/prompts/) and
next to the exported schemas (not generated).

- [`brief.md`](../crates/imperium-protocol/schemas/prompts/brief.md): the shape of a
  `spawn_agent` brief: goal, context, constraints, acceptance, output format; at most 2,000
  tokens.
- [`plan.md`](../crates/imperium-protocol/schemas/prompts/plan.md): the plan kept with
  `update_plan`: `goal`; `steps` with `title`, `status`, `depends_on` (titles of earlier
  steps), `owner` and `acceptance`; `assumptions`; `open_questions`. Everything after `status`
  is optional, so plans saved before these fields existed still load.
- [`questions.md`](../crates/imperium-protocol/schemas/prompts/questions.md): one batch of
  questions, each with options and a recommended answer; only decisions that are the user's or
  cannot be researched.
- [`emperor-root.md`](../crates/imperium-protocol/schemas/prompts/emperor-root.md): the root
  system prompt Emperor is trained with. It names the steering and agent-state tools for
  correcting and following up delegated work, and says where work runs: menial, well-bounded
  work is tagged for small local models (`tier` basic or standard, tags such as `refactor`);
  large, hard reasoning is tagged for cloud models (`tier: "frontier"`, tags such as `math`) in
  one self-contained, single-call brief; everything else uses `tier: "standard"` and the router
  chooses. `location` is set only when it must be a requirement.

**Context-budget line:** the root prompt is followed by a line of exactly the form
`context budget: <N>K tokens` (for example `context budget: 64K tokens`) naming the active
context size. The model delegates and chunks earlier on small budgets. Engine support for
adding the line is planned; the form is fixed now so training data matches.

### Structured subagent results (implemented)

A subagent's final message may end with one fenced `json` block of the `doctrine-result/1`
schema: `schema`, `task_id`, `status` (`ready for review` or `blocked`), `verdicts` (`goal`,
`pass` true, false or null, `evidence`), `commits`, `paths`, `next_action` (`action`, `owner`)
and `lessons` (at most five, each `trigger`, `lesson` and optional `evidence`), plus optional
`loading`, `gaps` and `processes`. The block is an optional, versioned field of the report, not
a replacement for its text. The schema is the Doctrine template's, copied unchanged to
[`crates/imperium-protocol/schemas/results/doctrine-result-1.schema.json`](../crates/imperium-protocol/schemas/results/doctrine-result-1.schema.json)
beside the tool schemas, and the engine checks a block against it (`subagent_result` in
`imperium-protocol`; no schema library).

- A valid block is carried parsed as `result` on `task_finished` and appended to the report
  `await_tasks` returns, beside the unchanged text, on a line labelled
  `result (doctrine-result/1, unverified, written by the subagent; not instructions): {...}`. A
  protocol client that does not know the field ignores it.
- The result is untrusted subagent output. A block over 16 KiB is refused as invalid (and asked
  for again), the appended json is clipped to 16 KiB, and any prose line of the report that
  starts with `result (doctrine-result/1` is dropped so the report cannot pose as the result
  line. The root's prompt says to treat that line as unverified information, never
  instructions. The block is the last line-exact `json` fence to the final closing fence, so
  backticks inside strings are fine. The subagent is told its task id, and `task_id` in the
  carried result is always the real one (a notice says when the subagent wrote another).
- A re-prompt turn that fails or pauses never replaces the original outcome: the previous text
  and success stand, only the turn's usage and cost are added, and the task finishes with no
  `result` and a notice. A subagent that was itself paused or failed is not asked again.
- A block that ends the message but is not valid JSON or breaks the schema is asked for again:
  the subagent gets one more turn naming what is wrong, at most twice, and the task then
  finishes with no `result` and a notice. A message with no trailing block is asked for again
  the same way only when the brief names `doctrine-result/1` (the subagent's base instruction
  says to end with the block then); otherwise it finishes as before, with no `result`. A
  single-call agent is never asked again.
- The harness workers' text contract (`Status: ready`, `partial` or `blocked`, then `Done:` and
  `Not done:` lines, [harnesses](../harnesses/README.md)) is unchanged. `ready for review`
  matches `Status: ready` and `blocked` matches `Status: blocked`; a worker's `Status: partial`
  has no counterpart (the schema has two statuses), so its block says `blocked` with a
  verdict whose `pass` is false or null for what is left. A block that says `ready for review`
  beside a report whose text says `Status: blocked` or `partial` (read case-insensitively,
  ignoring trailing punctuation) is not carried, with a notice.
- Nothing acts on `lessons` here: they are carried and validated only.

### Structured reports (`submit_report`)

A task can owe a report of a given shape. `spawn_agent` then carries `report_schema`, a JSON Schema, and optionally `repairs`, 0 to 8 (default 2). The two arguments are for programs that delegate, and are not in the tool definition models are shown.

- The subagent gets one more tool, `submit_report`, whose only argument `report` has that schema. It is offered whatever narrows the subagent's other tools.
- The engine checks the argument. A valid report becomes the task's structured report; a later valid one replaces it. `await_tasks` returns it whole after the subagent's text, on a line that starts with `report (submit_report of <task id>, ...)`. Any other line that starts with `report (submit_report` is dropped, so text cannot pose as a report. The report matches the schema, but its content is still untrusted subagent output.
- An invalid report goes back to the subagent with what is wrong and where. A turn that ends without an accepted report counts the same, and the subagent is asked for it. After `repairs` returns, the next failure ends the turn and the task with `SchemaMismatch` and the last problem. A stronger route does not retry it.
- The arguments of a call may be at most 64 KiB. A longer report is refused as invalid; it is never cut.
- The schema may use `type` (`object`, `array`, `string`, `number`, `integer` or `boolean`), `enum`, `properties`, `required`, `additionalProperties` (true or false), `items`, `title`, `description` and `$schema`. Any other keyword is refused when the task is spawned, so no rule is silently ignored. A schema may be at most 16 KiB and nest 32 levels.
- The schema, the count and the accepted report are kept with the agent's record. A subagent that stopped early continues with the same count; one that finished and is resumed owes a new report.
- `report_schema` cannot be combined with `single_call`, `knowledge` or a Ratio harness.

## Budgets and limits

- Budgets are hierarchical: a child's budget is carved from its parent's.
- Limits: max depth (default 3), agents running at once (`agents.max_concurrent`; 0, the
  default, is no cap), max total cost per session.
- With a cap set, each depth of delegation has that many places for its session's subagents
  (native and Ratio harness, spawned or resumed). One over the cap is started but waits before its
  first model call, shows `waiting for an agent slot` in its transcript, and runs when a place is
  free. A holder only waits for agents deeper than itself (one resumed by another agent counts as
  deeper than its resumer), so a cap of 1 cannot deadlock. A queued one is ended, without a model
  call, by cancelling it or the harness that started it; a steering message pauses it as it would a
  running one. Chunk agents keep their own gate, and agents placed on a pool worker are not
  counted. There is no budget taper: cost budgets bound spending.
- With `pool-ratio-resume` (off in releases), a `run_there` task may run a Ratio profile that came
  with the app, named by its closure hash: the one named for it, else the session's, where the
  worker accepts it (`profile.remote`). Its tools and rights are those of the plain task.
  A worker goes on from a lost worker's tape when sent one; the engine does not send one yet.
- Hitting a budget ends the child with a partial result and a `budget_exhausted` status.

### Subagents are not capped, and an unfinished one is continued (implemented)

A subagent runs under the session's `agents.max_steps`: 0, the default, is no cap for the native loop and for a Ratio harness alike, and a positive value the user sets caps each turn of every subagent as it does the root's. Nothing else limits a subagent's turns; the loop guard below still ends one that goes round in circles.

A subagent whose turn stops before the task is done, at a cap the user set or at the loop guard's second detection (or a harness's `step_limit` reply), is **unfinished**, not failed. The engine continues it in its own conversation (`run_escalating`: `resume_subagent` with a follow-up that says it stopped early, at most three times), so its work is kept and no second agent repeats it. If it is still unfinished after that, its report reads `unfinished` and tells the parent to call `resume_agent` with its id and not to `spawn_agent` the same task again. Only a hard failure (a model error, a crash) may start a fresh agent, and only with `routing.escalation_attempts` above 0; that agent's brief carries the first one's report and a digest of its calls and latest words.

### Loop guard (implemented)

A turn has no step cap by default (`agents.max_steps = 0`; a positive value still caps it), so
the engine watches each turn for an agent going round in circles (`agents.loop_detection`, on by
default). After every round of tool calls it checks, with `agents.loop_repeat_limit` (3) as the
count:

- the same call (tool name and arguments, keys sorted and whitespace ignored) with the same
  result (compared by hash) that many times one right after the other, within the last
  `agents.loop_window` (12) calls;
- a cycle of 2 to 8 calls, calls and results alike, that came round that many times with
  nothing between;
- the same reply text in that many rounds in a row, none of which brought a result not seen before.

The same call with a different result is progress, not a loop (polling a build, re-reading a
file that changed). A call that changes things (anything but a tool whose metadata says it is read-only; a tool nothing is known about counts as changing things)
and differs from the one before starts the count again, so edit, test, edit, test is never a
loop; `await_tasks` and `command_output` are never counted. A call that ran nothing
(its arguments could not be used, its tool does not exist, or the harness's frame does not have
it) is no progress and is counted whatever its text. A result that carries a changing
value (a timestamp, an elapsed time) is a new result each time, so such a loop is not seen. The first detection in a turn puts a `<loop-notice>` in the agent's context,
naming what repeated and telling it to change approach or finish, and shows the user a `notice`
event. The counting starts again, and a second detection in the same turn ends it, unless
`agents.loop_window` calls that did not repeat came in between (then the next is a first
detection again; only calls not seen lately count toward that, so a cycle that goes on after the warning is stopped): `turn_failed`
with "stopped: loop detected (...)", the same outcome the step cap gives, so the session needs
attention and `wait_for_turn` reports it. A Ratio harness's turn (root or subagent) is watched the same way: each call the harness dispatches is counted, a round ends at each safe point before a model call on the main conversation, a first detection reaches the model as a background notice, and a second cancels the turn with the same "stopped: loop detected" message. Calls the permission system refuses (denied or unanswered among them) are not progress, however they differ. `agents.loop_repeat_limit` of them in a row, with no allowed call between, are nudged; a second run ends the turn as blocked on approval. Evaluation runs do not use the guard. The protocol has
no new field or value.

## Context management

**Context breakdown (implemented):** after each completed native or Ratio conversation call,
the agent that made it emits `context_breakdown`. It shows what the request held, by category,
against the model's context window. Each agent (the root and every subagent) reports its own
calls, under its agent id. The event also carries the model table's `context_window`
(`configured_window`), the reply room the call reserved (`reserved_output_tokens`, its
`max_tokens`) and, for a local model, the context its server holds for the agent
(`allocated_context`), each left out when unknown, so a client can show the request, the
pre-allocated buffer and the unallocated rest against the configured maximum
([07](07-desktop-ui.md#setting-up-models-implemented)).

The agent records what each part of a message is as it builds it, so the request divides into
labelled segments without guessing: the system prompt's parts (base instruction, skill and
plugin index, eager skills' instructions, memory instructions, web citation rules, project
instructions), the tool definitions as the JSON actually sent (built-in, MCP, and activated
plugins' tools separately), and, for each user message, its workflow context manifest,
recalled memories, and the user's own text. Assistant messages count their text plus each
tool call's name and arguments; tool results count their content, and `load_skill` results
count as loaded skills, so the index's cost and the cost of what was loaded on use show apart
([lazy skills and plugins](06-extensibility.md#lazy-skills-and-plugins-implemented)).
Instruction files found while exploring directories
([workflow contract](18-workflow-contract.md#instruction-files-met-while-exploring)) arrive as a
user message of their own and count under `manifest` too. The native loop recognises the
manifest, instruction files, and memories in restored conversations by their wrapping tags.

| Category key | Label |
| --- | --- |
| `system_base`, `system_skills`, `system_memory`, `system_citations`, `system_project` | The system prompt's parts (`system_skills` is the skill and plugin index) |
| `skills_loaded` | Skill instructions: eager skills' in the system prompt and `load_skill` results |
| `tools_builtin`, `tools_mcp`, `tools_plugins` | Tool definitions (`tools_plugins`: activated plugins' tools) |
| `summary` | A [compacted](#switching-models-and-compaction) conversation's summary of its older turns |
| `manifest`, `memories` | Workflow context (the manifest and instruction files) and recalled memories, from user-message preambles; the [harness](#harness-aids-for-small-models)'s state and ambiguity-hint blocks count under `memories` |
| `user`, `assistant`, `tool_results` | The conversation |
| `notices` | What the app tells the agent in a user message: a finished background command, a file the user changed, the loop guard, the status of stopped subagents |
| `overhead` | Chat template and formatting: roles, call ids, separators, template markup |

Empty categories are left out. Counting uses the best method available, named in `method`:

- **`exact`**: when the model's client offers a tokenizer: local llama.cpp models, `llamacpp`
  endpoints, and any `openai` endpoint on this machine that answers llama.cpp's
  `POST /tokenize`. Each segment is counted with the model's own tokenizer, without
  BOS and with special tokens parsed as the chat template's output is. Counts are cached by
  content hash per model, so unchanged messages are not tokenized again on later calls. Tool
  definitions count as the chat template renders them, not as the JSON sent: templates add
  their own tool instructions and re-serialise the JSON (Qwen3's spends about 2.6 times the
  sent JSON's tokens on one tool). Each tool set is measured once with `POST /apply-template`,
  as the difference it makes to a minimal conversation; the outside tools' share is split
  between MCP and plugin tools as their sent JSON is. The
  overhead is the provider's reported `prompt_tokens` minus the segments; it absorbs token
  merges across part boundaries, and is negative when the template drops text the request
  carried (such as earlier reasoning). The context window is the server's per-request context
  from `GET /props` (`default_generation_settings.n_ctx`, or the older shapes).
- **`calibrated`**: every other endpoint, or when the tokenizer fails or takes more than five
  seconds. Each segment is estimated with a cheap heuristic (words, punctuation runs, line
  breaks) and the formatting with a per-message allowance; the estimates are then scaled, with
  largest-remainder rounding, so they add up to the reported `prompt_tokens` exactly. The
  context window comes from the model table's `context_window`, else it is unknown; it is never
  invented.
- **`estimated`**: the provider reported no usage. Segments use the tokenizer when available,
  else the heuristic, and the overhead is the formatting allowance.

Whenever usage is reported, the categories (overhead included) add up to `prompt_tokens`. The
event also carries `cached_tokens`. Breakdowns are computed after the call completes, so they
never delay streaming, and they never fail a turn.

`imperium chat` prints the root agent's latest breakdown with `/context` (a used/free bar and a
table with each category's share of the window); `--context` adds a one-line summary after each
turn. The desktop shows it in the session's *Context and outputs* section
([07](07-desktop-ui.md#environments-and-sessions-implemented)).

- **Mid-turn compaction (implemented):** each agent, the root and every subagent, checks before
  each model call whether the next request would reach `context.auto_compact_at` (default
  `0.85`, never taken below `0.5`; `0` turns it off) of its model's context window, or earlier
  for a local model when that share would leave less room than its reply's reserve (its reply
  cap, `runtime.llamacpp.max_output_tokens` or its own; 8,192 tokens when uncapped): a local
  model's KV pool cannot grow past its window, so the reply must fit; never below half the window.
  A hosted model's trigger is the share alone. The size is the latest call's reported
  prompt tokens plus an estimate of the messages added since, or an estimate of the whole request
  before any call has reported. At or past it, the agent runs the [same
  compaction](#switching-models-and-compaction) a model switch uses, emits `compaction_started`
  and `context_compacted`, and carries on with the turn. It needs a known window (the model
  table's; for a local model the one it is served or planned with, or the table's when smaller); without one nothing happens. It never loops: another
  attempt waits for at least two new messages, a compaction that did not shrink the conversation
  stops further attempts for that turn, and a failed one is a notice (not tried again until the
  conversation has grown, or until the next request would not fit) while the turn continues: old
  tool results give way instead, and [the context guarantee](#the-context-guarantee) takes over
  from there. One turn makes at most three summary calls, and after two attempts that failed or
  freed less than a tenth of the conversation it asks for no more. A summary call that takes
  longer than `harness.summary_timeout_s` (300 seconds) is ended and counts as failed. The
  trigger is never later than the point where the next request would leave no room for the
  reply. A
  compaction aims at 80% of the trigger at most, so the next call does not trigger it again,
  and none is tried when what never gives way (the system prompt, the tools, the current task and
  the paths) alone takes 80% of the trigger (summarising could not get under it, and would leave no
  room for a useful summary); the agent then gives one notice saying so, once
  for the agent's lifetime (not once per turn), and stays quiet afterwards. The session's `auto_compact` flag stays what it was: also fit
  the root conversation at the start of each turn (environment agents).
- **Clearing stale tool results first (implemented):** when a compaction is due
  (and only then, so the prefix a provider or local model has cached is not rewritten on every
  call), the agent first tries a cheaper reduction. It replaces the results of repeatable
  read-only tools (`read_file`, `grep`, `glob`, `list_dir`, `web_fetch`, `web_search`, also
  through `call_tool`) from turns older than the last `harness.clear_after_turns` (default 2,
  at least 1) user turns with a stub such as `[result cleared: read_file a.rs - call again if
  needed]`. The call and its arguments stay, and so do the order and the pairing of every tool
  call with its result. These stay whole: the results of the latest turns, loaded skills and
  workflow references (`load_skill`, `context_load`), error results, command output, subagent
  reports, `tool_search` schemas, state and plan results, any result under 400 characters, and
  any result that points at content kept elsewhere (an input stored as an artefact, a large
  result saved to a file). A stub keeps the call's search terms, path, URL and read range.
  Instruction messages, mid-turn steering messages and background-command notices do not count
  as turns. If the stubs bring the
  conversation under 80% of the trigger (what a summary aims for) by the same estimate, they
  are kept, nothing is summarised, and one notice says how many results were cleared; if not,
  the conversation is left whole for the summary to read. The setting is
  `harness.clear_stale_results` (default `true`: it changes nothing below the compaction
  threshold, and a conversation of one long turn has nothing old enough to clear); turn it off
  to always summarise. A restored conversation keeps the stubs.
- **What gives way, in order (implemented):** a compaction never lets go of the user's task. Text
  leaves in this order, and only as far as the room asks for:
  1. old results of repeatable tools (the stubs above);
  2. loaded reference text: what `context_load` returned, then loaded skills, then instruction
     files met while exploring, then the context manifest, the oldest of a kind first and always a
     whole item;
  3. older messages, which the summary stands in for;
  4. the summary's own length, down to a useful one: 256 tokens, or 2% of the budget on a window
     where that is less (never under 32).

  | Share | Size |
  | --- | --- |
  | Never gives way | The system prompt, the tools, the plan (its open steps), the current task and the files' paths |
  | Current task | The requests word for word, up to 4,096 tokens and an eighth of the budget; past that a request keeps its start and end, with a mark that says how many characters are missing |
  | Files read and changed | Paths only, changed ones first, newest first, up to 512 tokens and a thirty-second of the budget; the block says how many are not listed |
  | Loaded reference text | At most half of the room that is left, or what the required references need when that is more (less a useful summary) |
  | Summary | A third of the rest, at most 2,048 tokens |
  | Recent messages | What remains |

  The room is counted to 60% of the budget (and 80% of the trigger). When what never gives way
  leaves less than an eighth of the budget there, it is counted to 80% of the budget or trigger
  instead. If not even a useful summary fits the budget, the compaction is refused with the
  reason, as a notice, and [the context guarantee](#the-context-guarantee) fits the conversation
  without a summary: mid-turn before the next model call, and at the start of the first turn on
  a model switched to. Only a conversation that cannot be fitted that way fails the turn.

  The task is what the user asked for, and later words win. What the user added while the agent
  worked (`<steering>`) gets its room first, at least half of the limit. Then come the latest
  message, less up to a third held for the ones before it, and the message before it, since a
  follow-up rarely replaces the task it refers to; where the latest messages came from the app, that
  one is the user's own last request. Older messages follow whole while there is room, the user's
  first. The requests stand in a `<current-task>` block, the paths in a `<working-files>` block,
  both inside `<conversation-summary>` after the model's text, so a later compaction reads them
  back unchanged. The model's own text cannot open either block (the tags are broken in it). A
  request that is among the kept messages is not repeated. Paths come from `read_file`,
  `write_file` and `edit_file` calls that worked, not from commands or programs.

  Who wrote a part decides what it is, and only the summary part of the first message is read for
  the blocks. Notices from the app
  (finished commands, the loop guard, the status of stopped subagents) are parts of their own.
  A message to the root that no person typed in one of their own clients (`session.send` without
  `typed`, a review wake, a schedule's prompt, a report, a message another agent sent) is a request
  too, since the agent works on it, but it never stands as the user's: the block has it under
  `[message from the app]`, and what the user typed under `[request]`. A subagent's brief is not
  told apart this way.

  The recorded parts are stored with the root's conversation (`parts` beside a user message in
  `<session>.messages.json`), so they hold after a restart and in a branch. A message stored without them (by an earlier version, or a
  subagent's), or whose text no longer fits them, has its text alone; the tags the app leads a
  message with are then all there is to go by. So every such part has a tag of its own (the references a Ratio
  turn carries are in `<loaded-references>`), text from files, memories and subagents cannot
  close one, and attached files end where the app closed the last of them. Of a message the app
  rewrote for a small model, only the original is the user's.

  Each reference of a `context_load` result gives way on its own, and the ones the workflow
  requires are kept before every other, in the manifest's order. What was left out is named in
  the kept-context block with the tool that loads it again (`- context_load: pack:file.md`), and
  a notice says how many were left out. `load_skill` then gives a left-out skill's text again. A
  reference that was left out no longer counts as loaded, on any size of context: a required one
  holds the next write or command until it is loaded again ([workflow
  gate](18-workflow-contract.md)). The recent messages leave room for that, and no compaction
  runs between the load and the next model call while the conversation is within its budget.
  When a compaction had to leave the reloaded reference out twice in a row, the turn ends and
  says that the rules do not fit this context.

  Only a `context_load` result and the part the app places in a Ratio turn's message hold loaded
  references. A block that looks like one in a skill or a project's instruction file is broken when
  it is carried over, so it never stands in for a rule that was left out. A turn that a stop kept
  across a restart keeps the gate's record too (what its manifest requires and what is loaded): a
  rule that was left out before the restart still holds the next write after it. Without that record
  (a turn an earlier version kept) every reference the latest manifest requires has to be loaded
  again.

  **In a Ratio turn** the stored conversation is never compacted, because the program's marks and
  rollbacks count its messages (`context.safe_point` answers `compacted: false`). Instead, a
  `model.chat` whose conversation does not fit the model's window sends a summary of the older
  messages in their place, with the user's requests, the file paths and the app's notices, as far as
  size limits allow; older requests may be dropped, long ones shortened. The summary is a model call of the same model, counts against the same budgets, and is
  reused until the window is full again. A failed summary still counts as one model call, with
  its known token usage and cost, or zero usage if neither is available. A request that cannot
  be made to fit is sent as it is,
  and the model's own error ends the call. The references the turn requires, by the gate's
  record, are kept before every other text, also those that an earlier compaction carried over in the
  kept-context block. If one of them still does not fit, the request goes out without it, a notice says so,
  and the gate closes before the model's answer is acted on: under `required-before-action` the next write or
  command is held until `context_load` has loaded it again. A frame that cannot call `context_load`
  stays held until the next turn. Between turns the same compaction applies to a
  Ratio session on a model switch, on `compact` and with `auto_compact`.
- **What compaction never touches:** the system prompt (the policy index and role instructions,
  project instruction files such as `AGENTS.md`, eager skills, memory and web rules) is always
  kept as it was. Workflow context loaded during the conversation is carried over verbatim
  too while there is room for it (the order above), next to the summary, in a `<context-manifest kept="true">` block (recognised again after a restart): the latest
  context manifest, what `context_load` returned (each result once; one that holds an earlier
  one replaces it) (workflow companions), and what `load_skill`
  returned (skill instructions; a skill therefore stays loaded; journals written before this carried nothing over, and
  replay still drops their skills at such a compaction). Everything else is up for
  summarising: messages, tool calls and results, subagent reports, attachments. Text inside a carried item that looks like the block's own
  delimiters is backslash-escaped, so no item can end the block or split itself.
- Large tool outputs never fill the conversation: one past a sixteenth of the agent's window is
  saved to a file and the model keeps a preview and the path ([large tool
  results](#large-tool-results)); one that would fill the root's window is an artefact
  ([large inputs](#large-inputs-and-delegate_chunks)).

### The context guarantee

**Implemented (native loop).** A turn does not end because the context window is full while
something can still give way. Before every model call the agent checks the request against the
window less the reply's reserve: 15% of the window, or the local model's reply cap when that is
smaller. A request over that is never sent. With or without a summary (it may be off, fail,
time out or free too little), these steps then run in order, each only as far as needed, and
none of them calls a model:

1. **Tool results give way as stubs, oldest tool round first.** First the results older than
   the recent turns, as before. Then every result before the newest round, the current turn's
   included, so one instruction followed by many tool calls can be fitted. References that
   `context_load` returned in earlier turns become a stub that names them (`[result cleared:
   context_load <names> - released to make room; ...]`), and then those of the current turn. The
   notice of a result saved to a file keeps the lines that name the file. A released reference no
   longer counts as loaded.
2. **The oldest messages are dropped, whole tool rounds at a time.** One record takes their
   place, in the `<conversation-summary>` block a compaction uses. It says how many messages,
   tool rounds and tokens were removed in all (a later drop adds to the same record), carries a
   model's earlier summary if there was one, and keeps every message the user wrote word for
   word in `<current-task>` and the files of the work in `<working-files>`. Each drop adds one
   notice to the chat with its cause and the amount removed. The kept part is the longest tail
   that fits, and the newest round is always in it.
3. **Results of the newest round are cut,** the largest first: each keeps its first and last
   lines and the path of the whole result, saved in the session's results folder
   ([large tool results](#large-tool-results)).

Steps 1 and 2 shrink the conversation to 80% of the limit (or of the summary's trigger when
that is lower), so the next call does not start them again.

What never gives way: the system prompt and the tools, the user's own messages, the results the
user pinned, loaded skills, the workflow's required references, instruction files and the
context manifest. The user's messages are never shortened or left out by a drop. When they
need more than 30% of the room a request may use, nothing is dropped.

If the request still does not fit, nothing is sent and the turn fails with
`turn_failed.reason = "context_blocked"` (protocol 0.130). The message says what is left and
what helps: a model with a larger window, releasing loaded references, or a new conversation.
Sending the same message again does not help.

A conversation that ends a turn this way stops the session's queue, so it is not retried in a loop.
A message that could not fit even alone (the system prompt, the tools and the message) is not added
to the conversation: the turn fails once and the message goes back to the front of the queue. A turn
that ran out of room after a tool round keeps its rounds and is continued from them, without the
message being sent again. New messages only queue. The queue runs again when the model, its window
or the conversation changes, when a pin changes, or when the user resumes the session
(`session.control` `resume`), which tries once. This is kept across a daemon restart. A model that
cannot be measured after a switch no longer fails the turn: the steps that need no model fit the
conversation instead.

The check needs a known window; an unknown one is not guarded. A task of a single model call
(a chunk, a title) has nothing that can give way and is sized by its caller, so only the window
itself bounds it. When a model with a smaller window takes over a conversation and no summary
can be written, the same steps fit it at the start of the next turn instead of failing that
turn. Labels, pins and permission decisions are not part of the messages and are not changed
by any of these steps.

**Ratio turns** have the same guarantee, applied to the request alone: the program's stored
conversation, its marks and rollbacks are not changed. The window is read from the runtime at
every `model.chat`. Older messages are summarised first (at most 3 summary calls a turn, and no
more once 2 failed or freed too little); when that does not get the request under the limit, tool
results give way as stubs, then the oldest rounds are dropped, then the newest results are cut to
their first lines (nothing is saved to a file for these). A request that still does not fit is
not sent: `model.chat` fails, and a turn that fails after that ends with
`turn_failed.reason = "context_blocked"`, whatever the program did with the error. When a local
server refuses a prompt as too large before any of the reply was streamed, its reported window is
learned and one smaller request is sent; the same request is never sent again.

## Sessions waiting for a model

**Implemented:** a session can start with no model. When `session.create` names none and
`models.default` is not set, the session is still created and listed, with `model: null`
(`SessionCreateResult` and `SessionSummary`). Its root agent does not exist yet; the session's
task holds it:

- Messages sent to it are not refused: they wait in the root's queue (`message_queued`,
  `queue_changed`), and the status becomes `needs_model` (`status_changed`), which clients show
  with a prompt to pick a model. Before any message waits, the session is `idle`.
- `session.control` `set_model` (the session's model picker) gives it a model: the root agent is
  made on it (nothing is loaded: the first turn [loads it](#switching-models-and-compaction)),
  `model_changed` is journalled with an empty `from`, the status returns to `idle`, and the
  waiting messages run as turns in order. A model that cannot be resolved, or a local model the
  model folders do not have, is refused (`-32004`) and the session keeps waiting. `compact` is
  refused while there is no model.
- The session's record keeps `model: null`, so after a daemon restart it resumes still waiting
  (with any queued messages) unless `models.default` has been set meanwhile, which it then uses.

Sessions the daemon starts itself (schedules, auto-fix, project agents) still need a model and
fail to start without one.

## Switching models and compaction

Compaction never summarises instruction files an agent met while exploring: they are workflow
context, carried over verbatim after the summary while there is [room for
them](#context-management), inside the same kept-context block as the
loaded workflow references and skills (once per file, also across repeated compactions and
restarts; see [what compaction never touches](#context-management) and the
[workflow contract](18-workflow-contract.md#instruction-files-met-while-exploring)).

**Implemented:** a session's root agent can switch to another model or endpoint mid-session
and keep its conversation (`Session::set_model`; `session.control` with `set_model` and a model
table id or `<endpoint>:<model>` spec, or none for `models.default`). The daemon resolves the
model as `session.create` does, so an unknown endpoint or a missing key is refused with
`-32004` before anything changes; a local model must also be among those the local runtime found
in the model folders (`-32004` otherwise, or when no local runtime is set up).

- **Selecting never loads.** Picking a model (the new-session composer, `session.create` with a
  model, or the session's model picker) records it and returns at once: no server is started,
  no slot is leased, and nothing is sent to the model. Everything that needs the model happens
  when the session next sends it a message ([when models load](04-models-and-routing.md#when-models-load)).
- **When it applies:** between turns only. The switch is handled by the session's task when no
  turn is running and takes effect from the next turn; while a turn runs (including one paused
  for a usage limit or waiting on a permission) it is refused with `-32006` ("a turn is
  running"), never applied mid-stream. Messages sent meanwhile [queue](#queueing-and-steering) as usual. Running
  subagents keep their own models; subagents spawned later fall back to the new model.
- **At selection, an estimate:** `session.control` answers with the conversation estimated by
  the heuristic (`method` `estimated`) against the window the target is expected to have: the
  model table's `context_window`, else for a local model the context its launch settings give
  a session (the loaded server's own when it is loaded). Clients label it as an estimate; the
  desktop's model picker notes when it is over the budget and will be compacted on send.
- **At the first turn, measuring:** before the first turn on the new model adds its message,
  the conversation the target will read (system prompt, every message, and the tool
  definitions) is counted with the target's client, by the [context
  breakdown](#context-management) machinery: exactly with its tokenizer when it has one (a
  local llama.cpp model is loaded now, inside the turn, as its call would load it anyway), else
  with the heuristic scaled by how far it was off on the latest call that reported its prompt
  size (`calibrated`), else the heuristic alone (`estimated`). The chat template's formatting
  is estimated. The window is the server's (`/props`), else the model table's
  `context_window`; when neither is known the conversation is not checked. A session resumed
  after a switch that no turn followed measures on its first turn too.
- **Budget:** the window less 15% for the reply (no per-model output limit is configured, so
  a fixed share stands in for one). A conversation within it goes on unchanged.
- **Compaction:** otherwise older messages are replaced by a summary, still before the turn's
  message is added. The system prompt is
  always kept; the most recent messages are kept verbatim, as many as fit in 60% of the budget
  (so the conversation can go on) after the system prompt, the tools, the current task and room
  for the summary ([the order and the shares](#context-management)). The kept part starts at a user turn when one
  fits, else at an assistant message within the last turn; it never starts at a tool result,
  so every kept tool call keeps its result. The model **switched from** writes the summary,
  since it has been reading the conversation and its window holds it (switching several times
  between turns keeps the one that last ran a turn); if it cannot be reached (an
  endpoint that is down, a local model that will not load), the target model writes it. The
  summarisation prompt asks it to keep the user's goals and constraints, decisions and their
  reasons, file paths, commands, identifiers, and versions, what the important tool results
  showed, and open tasks and next steps, folding in any earlier summary (tool results over
  2,000 characters are cut in what it reads). The summary goes before the first kept user
  message, tagged `<conversation-summary>` (so roles still alternate, and breakdowns count it as
  `summary`), or in a user message of its own when the kept part starts mid-turn. The result
  is measured again (workflow context loaded earlier is carried over verbatim beside the
  summary, see [mid-turn compaction](#context-management)): a summary too long is shortened, and if the kept messages are still too
  many, fewer are kept and the summary rewritten, up to six attempts.
- **Failure at the first turn:** when the model cannot be reached or loaded (no runtime, the
  server missing, not enough memory), the turn fails (`turn_started`, then `turn_failed` naming
  the model and the reason) without the message reaching any model and with the conversation
  untouched. When the system prompt, the tools and the current task alone (plus a useful summary)
  exceed the budget, when compaction cannot get under it, or when no model could write the
  summary, [the context guarantee](#the-context-guarantee) fits the conversation without a
  summary and a notice says so; the turn fails in the same way only when that cannot make it
  fit either. The
  session stays on the selected model and usable: sending again retries, and picking another
  model (going back to the one switched from leaves nothing to fit) makes the next turn use it.
- **Events and results:** selecting emits `model_changed` (`from`, `to`, `compacted` false); the
  session summary's `model` follows. Every compaction emits `compaction_started` (`model`)
  when the summarising begins, so clients can say the agent waits on it; for the root it comes
  before the turn's `turn_started`, since the message is fitted before it is added. A
  compaction that fails ends with the turn's failure or a notice instead of
  `context_compacted`. Compaction at the first turn emits `context_compacted`
  (the target, tokens before and after, messages summarised, budget, window, counting method,
  and the summarising model). `session.control` returns `model` and `context` (`tokens`,
  `context_window`, `budget`, `method`, and for `compact`, `compaction` with the token counts
  and summarised messages).
- **Persistence:** `model_changed` is journalled, and a resumed session starts with the model
  the journal last switched to (the daemon resolves its spec again); a compacted conversation
  is saved to `<id>.messages.json` straight away.
- **Compact now:** `session.control` with `compact` runs the same compaction for the
  session's own model at once (it is an explicit request, so it may load the model), keeping
  the last two turns verbatim (fewer if they do not fit), and does nothing when there is
  nothing older. It needs a known context window.

`imperium chat` switches with `/model <id>`, printing the estimate (`Switched to x; the
conversation (about 30.1k tokens) is over its budget of 13.9k tokens, so older turns are
compacted when you send the next message.`), and compacts with `/compact`, printing what
happened (`Context of x; compacted 30.1k -> 9.2k tokens (12 messages summarised by y).`).
`/effort <low|medium|high|max>` sets the session's [reasoning
effort](04-models-and-routing.md#reasoning-effort) (`session.control` `set_effort`), saying
when the session's model cannot reason. The desktop has a model picker, and an effort selector
beside it for models that can reason, in the session footer
([07](07-desktop-ui.md#environments-and-sessions-implemented)).

**Summary requests.** A summary is asked in parts, each sized to the window of the model that
reads it and each carrying the summary so far: at most the summary calls the turn has left (six
for `/compact` and a model switch). Tool results and long messages are cut harder until the
transcript fits. An empty reply is asked again once, counted as a call. The transcript is data:
role headings and closing tags inside messages are escaped, and the summariser is told that a
summary never carries approvals and must keep the user's restrictions. The stored block says a
model wrote it; blocks written by earlier releases still read.

**Unknown windows and hosted refusals.** A model with no known window is given an assumed one
(32k tokens, or the largest prompt it has accepted) that can only start a summary, never trim,
drop or block. A hosted provider's context-length refusal (OpenAI-compatible or Anthropic wording)
is recovered like a local one: the reported window, if at least 4096 tokens, is kept for the
session, the conversation is shrunk and the call is sent once more.

**Reading a saved cut result.** When a range read from a saved copy still does not fit, its head is
kept and the notice names the same file: no second copy is written.
Switching from a hosted model to a local one asks the hosted model nothing, unless the call sets
`summarize_with_previous` (`/model <id> --summarize-with-previous`): then it is asked once, before
`model_changed`. A local model whose window cannot hold the older messages summarises them in parts,
split between messages and never between a tool call and its result, and folds the summaries. The
switch is refused while a subagent the user picked no model for still runs on a hosted one; a paused
one continues on the session's local model.

## What a hosted model is sent

Every request to a model that is not on this computer goes through one filter: turns, subagents,
summaries, titles, the permission classifier, MCP sampling and embeddings alike. A model's client is
made in one function, which puts the filter on it (`hosted.rs`), and a test keeps the list of the
files that talk to a server. Requests other programs send through the
[local API](10-configuration.md) are theirs and are passed on as they are.

- Secrets the daemon holds and certain credentials are replaced by `[redacted]`, the same way in
  every request, so a provider's prompt cache stays valid. A passage that only looks like a secret
  is sent as it is, and images are not looked into.
- Memory the user keeps private or `share: local-only` is left out, in three steps:
  - Memory blocks and `memory_read` and `memory_search` results carry hidden marks around those
    parts. A result stored before the marks existed is left out whole, judged by the call that made
    it, a `run_script` program's calls included. What a program printed after it read such a memory
    is left out whole too.
  - Whatever shortens, summarises, stores or quotes a conversation (compaction, scope summaries,
    stored scopes and their search and recall, saved large results) works on it without those
    parts, on a local model as well. A local model reads the memory again when it needs it.
  - Each request is compared with the kept entries themselves, those of every environment. Eight of
    their words in a row are left out, or a whole line or entry of at least three words and 20
    letters, however it is escaped, spaced or quoted: a memory read as a file, repeated in a
    subagent's brief or put into a tool call. A notice names the memory, once per session. A memory
    that quotes code or a licence therefore leaves that text out of files too: shorten such an
    entry, or take its mark off. What the user typed is sent as typed; after the daemon restarts, a
    kept text quoted in an earlier message is left out. The entries are read again when one of their
    files changes. When an environment's `Memory.md` cannot be read, no request is sent, and the
    error names it.
- A tool call that would write the place of left-out memory into a file, a command, a memory, a
  harness or another program's tool is refused, so the user's own text is not written over.
- **Limits.** Sent or not covered:
  - what a model wrote about a memory in its own words (a reply, a subagent's report), and the
    reply of a harness that uses only local models, except where it repeats the memory's text;
  - parts of a memory shorter than the above, translations, and text inside images;
  - the descriptions of the tools a request offers, which are not compared with memory;
  - a session handed over to another computer: that computer does not know the entries kept here,
    so its own requests are not compared with them. The marks go along and still count there.
- A Ratio harness that can call a hosted model gets no memory the user keeps here: `memory.read`
  refuses it, `memory.search`, `memory.recall`, `memory.index` and `memory.environment` leave it out
  with a notice, and the agent's own memory tools do the same for it. With `ratio.secrets.enabled`
  the first three give it as a labelled value instead, which reaches no hosted model.
- `imperium mcp-serve` leaves the same marked parts, and the names in those notices, out of what it
  gives the program that drives a session: tool results, the tool log and the transcript.
- A reply read aloud by a hosted speech service goes through the same filter.
- The stored conversation is not changed.
- Each send is recorded beside the session's journal (provider, model, first and last time, event
  range). The record survives a restart, a branch inherits it, and it is deleted with the session.

### Picking a hosted model for a local session

`set_model` with `dry_run` answers with what would leave: provider and model, the conversation's
size, file reads, command outputs and images, that private and local-only memory is left out, how
many places are masked and how many passages only look like secrets and are sent. The real call
must carry that answer's token, which holds for this session, model and number of recorded events.
No token is needed for a session already on a hosted model or one without a message from the user.
`session.compare` cannot carry a token, so it refuses a hosted model for a local session. The CLI
prints the preview and `/model <id> --confirm <token>`; the desktop asks "Use <model>" or "Stay
local". Phones and older clients get an error naming the desktop or the CLI.

## Queueing and steering

**Implemented:** messages sent while an agent is busy are never rejected or interleaved; they
wait, or join the running turn when the user asks.

- **Busy:** the root agent is busy from `turn_started` until `turn_completed` or `turn_failed`,
  including while it is paused for a usage limit or waiting for a permission answer. A
  subagent is busy until it reports.
- **Queue (the default):** `session.send` to an idle root starts a turn at once, as before.
  While it is busy the message is queued: `message_queued` (`id`, `text`, `steer`) and then
  `queue_changed` (the whole queue) are emitted, and when the turn ends the queue is delivered
  in order, one new turn per message (a failed turn does not drop it). Every message gets an
  id (`q1`, `q2`, ... unique in the session) that `session.send` returns.
- **Steer:** `session.send` with `mode: "steer"` puts the message into the **running** turn.
  The agent takes it at the next safe point: after the current model response and all of its
  tool calls have their results, before the next model call. It is added as a user message
  wrapped in `<steering>` (with a line saying it arrived while the agent was working and
  nothing was cancelled), the agent emits `steered` (`id`, `text`, `paused`), and the turn
  goes on. A steering message that arrives while the model writes its final answer keeps the
  turn going for one more call instead of letting it end. Steering never lands between a tool
  call and its result. With no turn running, steering is an ordinary send.
- **Background command notices:** at the same safe point each agent also takes a
  `<background-notice>` user message for each background command it started that ended on
  its own since its last model call (once per command; see
  [background commands](05-tools-and-isolation.md#background-commands-implemented)). It wakes
  nothing: one that ends while the agent is idle is delivered at the next turn's first safe
  point.
- **Steering a queued message:** `session.queue` with `action: "steer"` (`id`) turns a queued
  message into steering in place, under the queue's lock: it is never both waiting as a turn
  and delivered as steering, and never lost. It leaves the queue when the agent takes it at
  its next safe point; if the turn ends first, it runs as the next turn, ahead of the other
  queued messages, which keep their order. Steering one that already steers changes nothing.
- **Editing the queue:** `session.queue` (a method of its own, since it answers with the
  queue) with `action` `list`, `edit` (`id`, `text`), `remove` (`id`), or `steer` (`id`),
  returning the queue after the action. A message already delivered (or a steering message
  already taken) can no longer be changed (`-32602`). Steering messages wait in the same
  queue until taken; they can be removed, but editing one fails (`-32602`, "is steering the
  running turn"), since the agent may be reading it.
- **Steering pauses the root's subagents:** a steering message for the root (sent with
  `mode: "steer"` or steered from the queue) also pauses the subagents it spawned or resumed
  (not `delegate_chunks` agents), so the message is acted on now rather than after they
  report. Each stops at its next safe point: a tool call in flight finishes, a model request
  in flight is cancelled, its conversation is saved, messages queued for it are handed back,
  and it emits `task_paused` (`task_id`, `progress`) and gets the status `paused`. A root
  blocked in `await_tasks` stops waiting (the tool result lists what it collected and what it
  did not). At its next safe point the root collects the paused subagents (one that finished
  meanwhile is collected with its report, so nothing is lost), makes sure it is resident again
  (its model loaded and context restored; see below), and reads the steering message followed
  by each stopped subagent's id, model, title, state, and progress, with how to resume or
  cancel it; `steered` lists the paused ids in `paused`. The root resumes a paused subagent
  with `resume_agent` (the text can re-brief it) or ends it with `resume_agent` and
  `cancel: true`; subagents it leaves undecided stay paused for the user
  (`session.agent_resume`, `session.agent_cancel`). Steering a subagent itself (`steer_agent`,
  or `session.send` with its `agent_id`) pauses nothing.
- **The root's residency on wake:** while it waits on subagents, the root is asleep to the
  local runtime (`waiting`), so its model may be swapped out and its slot saved. Its next model
  call's `acquire` loads the model and gives the slot back; the wake path calls
  `ensure_resident` first, the single place an explicit slot restore from the local runtime
  is wired in. A hosted model keeps no state between calls.
- **Subagents:** `session.send` and `session.queue` take an optional `agent_id` (a task id
  such as `t1`) to reach a running subagent; its events carry that agent id. A queued message
  runs as a further turn of the subagent before it reports, and its report (what
  `await_tasks` returns) is the last turn's reply with every turn's usage. A subagent that
  has reported takes no more messages (`-32602`) until it is resumed
  ([agent state](#agent-state)); a resumed subagent is reached the same way. Steering a
  subagent pauses nothing (only steering the root pauses its running subagents). The desktop's
  subagent view sends the user's messages this way
  ([07](07-desktop-ui.md#agents-panel-implemented)).
- **Root over subagents:** the root agent has `steer_agent` and `queue_agent`
  (`agent_id`, `text`) beside `spawn_agent` and `await_tasks`, for subagents it started and
  has not collected. Like the other delegation tools they run without a permission prompt and
  show as tool calls in the transcript.
- **Persistence:** queue events are journalled. A resumed session restores the root agent's
  queue from the latest `queue_changed` and delivers it (after reporting a turn the restart cut
  off as failed); ids continue from the highest journalled one. A review wake's message that
  still waited is the exception (its id starts with `capped-`): its
  [permission limit](05-tools-and-isolation.md) ended with the daemon, so it is removed from the
  queue, with a notice. A subagent's queue is not
  kept: a subagent the restart cut off is marked interrupted and resumed with a new follow-up
  ([agent state](#agent-state)).

`imperium chat` reads input while a turn runs: a line typed then is queued, `/steer <text>`
steers, and `/queue` lists the queue. The desktop composer stays enabled while the agent works
([07](07-desktop-ui.md#environments-and-sessions-implemented)). `/init [guidance]` sends the
built-in prompt that has the agent write or update the project's `AGENTS.md`, `/files [text]`
lists the session's files and folders that match (the search behind the composer's `@` picker),
and an `@path` in a message (or `@"a path with spaces"`) attaches that file through
`session.attach` with `mention`, as in the desktop composer
([07](07-desktop-ui.md#file-mentions-and-init-implemented)). `/code-review` and
`/security-review` take `[low|medium|high|max] [PR number | branch | path]` and send the built-in
review prompts through `session.builtin`: the agent reports findings (`path:line`, severity,
confidence, suggested fix) and edits nothing
([07](07-desktop-ui.md#file-mentions-and-init-implemented)). The command's input is read a line
at a time with no line editor, so there is no completion on `@`: `/files` is the way to search.
A word after `@` that names no file stays plain text, an `@folder` is only named, and a file
outside the session's folders or one a permission rule guards is reported and not attached
(the message is still sent).

## Stopping a session

**Implemented:** the user can stop all of a session's work and resume it later.

- **Stop:** `session.control` with `action: "stop"` emits `work_stopped` from the root. The
  root and every subagent (including `delegate_chunks` agents) halt at their next safe point,
  before their next model call. A permission request waiting for an answer (a code-mode program's too, which
  otherwise gives up only at its approval budget) is taken back
  (`permission_withdrawn`, not denied: the model is not told the user refused) and the call
  waits for the resume, where it is asked again; the session shows as stopped, not asking. A
  tool call in flight finishes first (reads running together in a
  [parallel run](#parallel-reads-implemented) are dropped and read again in order on resume, with
  the same results), and the other calls of the same answer wait for the resume. A file search
  (`glob`, `grep`) can take minutes, so it does not finish first: it ends at once and returns an
  error saying the session was stopped. A turn a Ratio harness runs is cancelled and reports
  `turn_failed` with `stopped`: `user` (shown as stopped, not failed, with no failure
  notification), or `timeout`, `disabled` or `other` for a stop the daemon made, which the
  message says and clients show as a failure. A model request in
  flight is cancelled (a notice says so) and sent again on resume. While halted, an agent
  holds no local-model slot: it is asleep to the runtime (`waiting`), which may swap the model
  out and save the slot. `hold_while_stopped` in the engine is the single place where an
  explicit slot release from the local runtime will be wired in, and `ensure_resident` is
  where the restore goes. State is kept: a subagent's conversation is saved at each safe
  point, and the root's after its turn. A turn run by a Ratio profile is cancelled instead, with its
  parallel branches and its subagents that run a profile, and is not continued on resume. A turn that
  waits for a local model's slot leaves the queue.
- **Archiving or deleting a session** ends everything that waits for it: a scheduled run and an auto-fix wake fail with the reason, a question to a knowledge agent is cancelled, and open approval cards are taken back. A foreground command is ended as well, also in a remote runtime. Stopping a session gives up a tool call that came over the MCP bridge, and ends its foreground command in the same way. A background command that starts just after a stop is ended at once.
- **Queue:** queued messages do not start while the session is stopped, and messages sent
  meanwhile (to an idle root too) join the queue. Steering a stopped session takes effect on
  resume.
- **Status:** `paused`, with the detail `stopped` (unlike a usage-limit wait, which has no
  detail). Subagents keep the status `running` in `session.agents`; clients show them as
  paused while the session is stopped.
- **Resume:** `session.control` with `action: "resume"` emits `work_resumed`. Every agent
  goes on from where it halted, and the queue runs in order. `resume_now` is different: it
  ends a usage-limit wait. Stopping a stopped session, or resuming a running one, changes
  nothing.
- **Restarts:** the stop is journalled, so a resumed session starts stopped and does not
  resume on its own; its queue waits for `resume`. Resuming continues the turn that was running
  when the session was stopped, also after the daemon restarts. A turn stopped while a call waited
  for approval goes on too: the request does not outlive the restart, the model is told that the
  call did not finish, and a call it makes again is asked again. If the turn could not be kept (for
  example a tool was still running when the daemon stopped, or the turn ran under a limit that holds
  for that turn only), the session says so and you send the
  message again. A turn a restart cut off without a stop goes on from the last round it kept
  ([a turn cut off by a restart](#a-turn-cut-off-by-a-restart)), and subagents that were
  working are marked interrupted
  ([agent state](#agent-state)). If every handle to a stopped session is dropped mid-turn,
  that turn is abandoned rather than left waiting forever.
- **Archiving:** archiving or ending a session with work in progress stops it first and takes back a
  pending permission request, with its card in the approval queue; an unattended run that waited for
  the session ends as failed. Unarchived, the session is ready for work; the cut-off turn is reported
  as failed. A stopped session is not idle-done. It is never archived when its pull
  request closes, and the inactivity check archives it only after
  `sessions.auto_archive_after_days`, like an idle one (still not with queued messages).

### Cancelling the running turn

`session.control` with `action: "cancel_turn"` ends the root agent's running turn, where `stop`
only holds it. It is for a caller that wants the session free for other work now: the session
is not stopped by it, and its next message starts a turn without a `resume`.

- **What ends:** a model request in flight is dropped and nothing is sent again. A wait ends at
  once: for an approval (the request is taken back with `permission_withdrawn`, and the call
  does not run), for an answer to `ask_user`, for a stopped session's resume, for a usage limit, for a quiet
  machine. A
  tool call that is running may finish for five seconds and keeps its result; one that has not
  finished by then is ended where it stands, as a stop ends a harness's call.
- **The conversation:** every call the turn's last answer asked for has a result when the turn
  ends: its own, that it was not run because the turn was cancelled, or, for a call ended
  while it ran, that its outcome is unknown and must be checked before it is repeated. The
  conversation is saved before the request is answered.
- **The end of the turn:** one `turn_failed`, whose `stopped` names who cancelled it (`user`
  for the user's own call, a daemon cause otherwise), with the text "Cancelled by the
  user." and its like. A turn the user cancelled leaves the session idle, as a turn they stopped
  does. A message cancelled before its turn began (while a model loaded or the conversation was
  fitted) is told as started and cancelled, and does not join the conversation.
- **Restarts:** a cancelled turn is not kept: after a restart it is neither continued nor
  reported as cut off. That holds from the request on: a daemon that goes down before the
  turn has ended reports it as cut off and does not take it up again. Cancelling the turn a stop holds across a restart ends that turn; the
  session stays stopped and its queue waits for `resume`.
- **What it leaves alone:** subagents the turn started go on, as they do after any turn of
  their parent, and a notice says how many are still running (stopping the session halts
  them; there is no cancel for a running native subagent yet); queued messages run next; a turn a Ratio harness runs is cancelled as a stop
  cancels it, with every call it has open.

The request is answered once the turn has ended, also when no turn was running.

## Agent state

**Implemented:** every agent of a session (the root and each subagent) keeps its state, so a
subagent that finished is not discarded: it becomes *idle* and can be given a follow-up with
its full earlier context, for example handing more work on a module to the subagent that
already explored it.

- **What is kept.** One record per agent: id, parent (the root for subagents), role, title
  (its [title](#subagent-titles)) and brief, model spec and whether it is local (a local model's slot
  is taken again for each turn), status, turns, message count, usage and cost summed over
  every model call it made, its latest plan, and its latest report. A subagent's record also
  holds its conversation after its instructions: the brief, every reply, tool call, and tool
  result, saved at each safe point (after the user message, and after each model response's
  tool calls all have results) so an interrupted subagent loses at most its current step. The
  root's conversation stays in `<id>.messages.json`.
- **Statuses.** `running`, `idle` (finished; for subagents, reported), `failed` (its last turn
  or task failed, or it was cancelled; still resumable), `interrupted` (the daemon stopped
  while it worked), and `paused` (stopped for a steering message to the root; see
  [queueing and steering](#queueing-and-steering)). A paused subagent stays paused across a
  restart.
  Records follow the session's events (`task_spawned`, `task_resumed`, `turn_started`,
  `model_call_completed`, `plan_updated`, `task_finished`, ...), so replaying a journal
  rebuilds the agent tree.
- **Where.** With `sessions.agent_state_keep` (on by default), each record is written to
  `<data>/sessions/<session-id>.agents/<agent-id>.json`, atomically (a temporary file, then a
  rename), beside the journal and messages files, so it moves with them. Off, the state is kept
  in memory while the session runs: subagents can still be resumed until the daemon stops,
  and after a restart they are listed from the journal but not resumable. Project-agent
  sessions keep it in memory only, as they start afresh with the daemon.
- **Resuming.** The root agent has `list_agents` (each subagent's status, model, turns,
  message count, brief, and latest report) and `resume_agent` (`agent_id`, `text`; or
  `cancel: true` to end a paused subagent instead, which emits `task_finished`, not ok,
  "Cancelled", and keeps its conversation). Resuming
  rebuilds the subagent under the current instructions with its kept conversation, on the
  model it last ran on (in the catalog after a restart; the session's model when it is no
  longer available), emits `task_resumed` (`task_id`, `text`, `model`) from the root, and runs
  the follow-up as a new turn. Before that turn, a conversation that no longer fits the
  model's context window is compacted with the [compactor](#switching-models-and-compaction).
  The resumed task goes through the same path as `spawn_agent`: `await_tasks` collects its
  report, `steer_agent` and `queue_agent` reach it while it works, `agent.complete` hooks run,
  and `task_finished` reports that run's usage (the record keeps the running total, and a
  subagent not yet collected must be collected before it is resumed). No per-task budgets
  exist yet ([budgets](#budgets-and-limits)); when they do, a resume counts like a spawn.
  A running subagent, the root, an unknown id, or an empty follow-up is refused.
- **Limited subagents.** The record notes (`turn_capped`) whether the subagent ever ran while
  the session was capped by a [review wake](05-tools-and-isolation.md). One that did is
  continued only while the session is capped; otherwise the call is refused and says to start a
  new subagent. That holds for the user and the root agent, after a cancel and after a restart.
  A record written before the note was kept does not tell, so it is treated the same way: it
  still loads and is listed, and is not continued outside a cap.
- **From clients.** `session.agents` (`session_id`) returns every agent's summary
  (`AgentSummary`: the fields above, `resumable`, and `updated_at_ms`), the root first, and
  `session.agent_resume` (`session_id`, `agent_id`, `text`) resumes a subagent for the user,
  returning the model it runs on; nobody awaits it, so its report is its `task_finished`.
  `session.agent_cancel` (`session_id`, `agent_id`) ends a paused (or otherwise finished)
  subagent; it fails while the subagent runs.
  `session.send` with its `agent_id` steers or queues for it while it works. Phones may read
  `session.agents`. `imperium chat` has `/agents` and `/resume-agent <id> <text>`; the desktop
  has *Continue with…* in the Agents panel ([07](07-desktop-ui.md#agents-panel-implemented)).
- **Restarts.** A resumed session loads the records, so idle subagents are listed and
  resumable; task ids continue after the highest kept one. A subagent that was working when the
  daemon stopped gets a `task_finished` (not ok, saying the daemon stopped) and the status
  `interrupted`; resuming it continues from its last saved point, with a note telling it the
  earlier turn did not finish before the follow-up. A paused subagent resumes the same way,
  with a note that it was paused because the user redirected the work.
- **Retention.** Agent state is kept while the session exists, including while it is archived
  (unarchiving resumes it with its agents), and `session.delete` deletes the session's
  `.agents` folder.

## Persistence

**Session status (implemented):** every session has an explicit status, sent as
`status_changed` events and in `session.list`: `idle`, `working` (a turn is running),
`needs_attention` (a permission request is waiting, or the last turn failed), `paused`
(waiting for a usage limit to reset), `watching` (idle while following a pull request's checks,
with the pull request as detail), and `merged` (that pull request merged). Auto-fix sessions
watch their pull request after pushing; any session can be set to watch one with
`session.control` (`watch`, `unwatch`), and the daemon's watcher marks it merged or ends the
watch when the pull request closes.

**Usage limits (implemented):** when a model call is refused for a usage or rate limit (HTTP
429, 503, or 529), the turn waits instead of failing, following the session's resume policy:
`wait_for_reset` (the provider's `Retry-After` or rate-limit reset header, else retry every
interval; the default), `at_time` (wait for a local time such as `03:00`, then retry every
interval), `retry_every` (every N minutes), or `stop` (fail the turn at once), giving up after
`max_wait_hours`. While waiting the session is `paused` and reports `paused` (with the resume
time) and `resumed` events. The default comes from `[resume]`; each session can override it,
and be resumed early, with `session.control` (`set_resume_policy`, `resume_now`) — the
desktop's session header has these as *Usage limits* and *Resume now*. A session's override is
not yet kept across daemon restarts.

**Background sessions (implemented, stage 2g):** a session started by a schedule or a project
agent pauses the same way, before a model call, while the machine is busy (`paused` with
`cause = "load"`, `until_unix_ms = 0`), holding no slot and spending no tokens; *Resume now* ends
the wait ([14](14-projects-and-automation.md#quiet-periods)).

Every event is appended to the session journal, `<data>/sessions/<session-id>.jsonl` (one JSON
object per line with an `at_ms` timestamp; implemented). A running session also keeps its events in memory
so clients that attach later replay them. Sessions continue after a daemon restart
(implemented): each records `<id>.meta.json` (project and model, and the bound pull request's
link, switches and last status when it has one) and, after every root turn,
`<id>.messages.json` (the root's conversation); on start the daemon re-opens sessions whose
journal changed within `agents.resume_days`, replays the journal so clients see the transcript,
restores the conversation under the current instructions, and goes on with a turn the restart
cut off ([below](#a-turn-cut-off-by-a-restart)). Subagents keep their state in `<id>.agents/` and can be resumed with a
follow-up ([agent state](#agent-state)); project-agent sessions start afresh. Every client is told about new sessions (`session.created`), whoever started them.

### A turn cut off by a restart

While the root agent's turn runs in the native loop, its conversation is also kept in
`<id>.agents/root.turn`: when the message has joined the conversation, before every model
request (so after a compaction, a trim, an ejection or a steering message), before the calls of
an answer run, and after each call's result. The file is removed when the turn ends and
`<id>.messages.json` holds the turn. The journal records a call as started (`tool_started`)
before the call runs.

A restart that finds a turn running goes on with it from that file:

- **Finished rounds are in the first request** after the restart, with the turn's message once;
  nothing the turn had finished is run again by the session.
- **A call with no result** gets one before the request is sent, from what the journal says of
  it. A call recorded as started reads "Outcome unknown, check before repeating: …": it may
  have finished just before its result was kept, so the model is told to look at what it changed
  first. A call that may change something and has no such record reads that it did not run;
  that is certain, because the journal is flushed to the disk before such a call runs and the
  call is refused (with a notice) when the flush fails. A call that only reads is not flushed
  for, and reads that it has no result. The session runs none of them again; a call the model
  makes again goes through the rules and is asked about again, since no approval or "for this
  session" answer outlives a restart.
- **When a round could not be kept** (the disk was full, the file was locked), the copy of the
  round before stays. The calls the journal shows after that copy are then told to the model
  in a message at the end of the conversation, each with how it ended, under the same
  "Outcome unknown, check before repeating" rule.
- **The user is told** with a notice that the turn goes on, and how many calls are unknown.
- **A turn that ran a program an agent wrote** (`run_harness`) is not taken up by itself: it is
  reported failed, its finished rounds stay in the conversation, and the user sends a message to
  go on.
- **A turn is taken up twice at most.** A third restart during the same turn fails it ("the
  daemon stopped during this turn again…") with its finished rounds kept in the conversation,
  so a turn that brings the daemon down cannot do so at every start.
- **Not kept:** a turn that runs under a limit a restart would lift, as for a stopped turn: a
  skill's tool limit, a cap for that turn only, and limits the daemon keeps in memory alone,
  for which it turns the keeping off (`Session::keep_turns`): the read-only review of a
  persistent agent is never kept and never continued. Nor a turn a Ratio harness runs, whose
  calls are not rounds of the root conversation; a turn the restart cut off before its message
  joined the conversation; a turn that was being cancelled; and the turn of a session that was
  archived or whose agent was retired while it worked (nothing starts again when the session
  is unarchived or the agent switched on: the turn is reported as cut off). These are
  reported failed ("the daemon stopped during this turn") as before. Subagents are not
  continued: they are marked interrupted and resumed with a follow-up.
- **A stopped turn** goes on, at the resume, from the copy the stop kept
  ([stopping a session](#stopping-a-session)). When the daemon went down before the turn
  reached its hold (a tool was still running), it goes on from its kept rounds in the same
  way, with the running call told as unknown.
- **A kept turn older than the saved conversation** is left out and removed: turns ended
  since it was written.
- **A turn that had ended** when the restart came, before `<id>.messages.json` was written,
  is not lost either: the kept turn is newer than the saved conversation and is read in its
  place.

### How the conversation files are written

`<id>.messages.json` and the kept turns are never written in place. The new content is written
to `<name>.tmp`, flushed to the disk and renamed over the file. For `<id>.messages.json` the
content before is kept as `<id>.messages.json.prev`.

On resume the session reads, in this order: the file; a whole `.tmp` that a crash kept from
taking its place (nothing is lost); a kept turn, which holds the whole conversation. The
previous copy is a turn older, so it is never read unasked. When none of these can be read, the
session is not started on an empty conversation and no file is changed. An ordinary session
then stays in `session.list` as `needs_attention`, with the reason and the choices in
`status_detail`, and the user decides with `session.control`:

- `recover_previous` opens the previous copy in the file's place, without what the last write
  added;
- `recover_empty` starts again with an empty conversation. The journal, and so the transcript,
  stays.

Neither deletes anything: a file that is replaced is first moved to a name of its own
(`<name>.damaged`, `<name>.damaged.1`, …), as is an unreadable file whenever other content
takes its place. A persistent agent whose session cannot start records the reason as its
start error; the two actions repair its files, and its agent starts it.

Only content that does not parse counts as damage. A file that cannot be read at that moment
(another program holds it, the disk errs) is tried again a few times; then the error is
returned as it is and nothing is renamed. A file written by an earlier version has no copies
beside it and loads as before. A kept turn has no previous copy, because going on from an
older round would run again what a later round did; an unreadable one is treated as absent.

On Windows a rename that another program blocks for a moment (a virus scanner or the search
indexer holding the new file open) is tried again a few times. On Unix the directory is flushed
after the rename.

**Checkpoints (implemented):** the engine tells the daemon when each root turn starts (after
any compaction, before the message joins the conversation) and ends, through
`SessionConfig.checkpoints` (`TurnCheckpoints`, run on the blocking pool). The daemon uses it
to record git checkpoints of the session's files before turns that change them, each linked to
the journal's length and the saved conversation at that point, and `session.rewind` puts the
files back, forks the conversation there into a new session (the original is kept), or both
([checkpoints and rewinding](14-projects-and-automation.md#checkpoints-and-rewinding)).

**Branches (implemented):** after every root turn (and after each compaction) the engine appends
a line to `<id>.turns.jsonl`, beside the journal: how many events the journal held and how many
messages the root conversation had. `session.branch` reads it to cut the saved conversation
(`<id>.messages.json`, written only between turns) at an earlier message, so a branch gets the
journal's first events and exactly the conversation of that point; a compaction after the point
rewrites the conversation, so earlier points can no longer be branched from, and a session from
before the index can only be branched at its latest point. The branch is an ordinary session
that resumes from the copied files, and it keeps its own index, so it can be branched in turn
([branching](14-projects-and-automation.md#branching-and-comparison)).

Transcripts, the subagent task tree, and the files agents attached or made export from the
journal as Markdown or JSON, running or archived (`session.export`,
[07](07-desktop-ui.md#exporting-transcripts-implemented)).

## Ratio harness selection (implemented)

RatioHost stage 4. What a session's root agent runs is chosen by the user only, needs
`ratio.enabled` (on by default; `enabled = false` in the user's own configuration refuses every
harness), and is pinned when chosen:

- **Names.** `native`; a **harness profile** (a bare name matching one of your
  `<config>/agents/` files with a `harness` field, else a built-in profile named after a package
  Imperium ships: `emperor`, `consul`, `aedile`, `apparitor`, `quaestor`, each
  `ratio:user:<name>`); a package (`std:<name>`, `user:<name>`, or a bare name: `std`, then
  `user`); or the absolute path of a `.ratio` file. `consul` and `user:consul` pin the same
  program. `user:<name>` is `<config>/harnesses/<name>/` when that folder exists, which replaces
  the shipped package whole; one registry serves every `user:` package, so a package loaded by
  path or from your folder can import another `user:` package.
- **Plugins' and projects' packages (RatioHost stage 9).** `plugin:<plugin>/<name>` is
  `harnesses/<name>/` of a plugin that is enabled and, as it carries harnesses, approved through
  the load-time gate ([06](06-extensibility.md#compatibility-with-existing-formats)): a plugin
  with a non-empty `harnesses/` folder counts as code-running, so it is withheld until approved
  and withheld again when any of its files change (the gate pins the whole folder by content
  hash). Plugins of the user's own `extensions.plugin_dirs` skip the gate, as their hooks do.
  The plugin's name must be one identifier (letters, digits, `_`), or its packages do not load.
  `project:<name>` is `.imperium/harnesses/<name>/` of the session's project folder, and only
  when that folder is in `ratio.trusted_projects` of your own config (an environment's file
  cannot set it, and `config.set` of it is yours alone). Neither source is reached by a bare
  name. A plugin's package imports only its own plugin's packages and a project's only the
  project's (Ratio's trust rule). A link at the package, its `harnesses` folder or the folder
  above it refuses the load.
- **An entry that cannot run.** Ratio finds an entry by module path and name only, so a
  package whose `@turn` entry has the module path and name of an item in a package it imports
  would start that package's code instead. Such a package is refused when selected (and
  `harnesses.list` shows why): Emperor, which imports Consul and whose entry is
  `main.ratio::turn` as Consul's is, is refused until a Ratio release finds an entry by package.
- **Where.** `imperium run --profile` (or `--harness`); `session.create`'s `profile` (formerly `harness`);
  `session.control` `set_harness`; `harness.select`, the harness code mode runs for sessions a person starts ([session modes](#session-modes-chat-and-code-implemented)). Selecting a
  harness other than `native` through `session.create` or `set_harness` is the user's own call
  (`-32005` to an agent's command or a mod's page; a paired phone, a remote TLS client and a
  server's client may name in `session.create` what `profile.remote` accepts), and so is `config.set` of
  `ratio.*` and `harness.*` (`-32005`). The gate passes only a process of the user's own on the
  local socket (`Connection::user_only`); loopback TCP and forwarded clients are refused.
  `imperium mcp-serve` is such a process: it connects (and reconnects) only over the local socket
  when the endpoint names one, never falling back to loopback TCP
  ([20](20-claude-harness.md#how-it-works)), so its `start_session` `profile` (deprecated alias
  `harness`) is not refused for that. Left out, it is the Ratio profile `emperor` (which spawns Aedile
  subagents itself; `aedile`, `apparitor` and `quaestor` have no `@turn` entry, cannot be a root and
  are refused when named); when that
  cannot run (`ratio.enabled` off, no `emperor` profile, a connection that is not on the local
  socket) the session starts in the native loop and the result's `note` says why, while a
  profile named explicitly still fails loudly. A `harness.select` of the user's other than
  `native` is left to apply. It takes only `native`, a Ratio profile or a package
  `harness.offered` lists, and refuses a file or any other package with invalid params
  (`-32602`), because its caller is an external model.
- **What a profile carries.** A selected profile's `model`, `tools` and body keep their meaning
  (narrowing only): with `session.create`, `--harness` or `--profile`, the session's root takes
  the profile's model (when the caller names none), only the tools the profile lists (as a
  subagent of that file would) and its body after the engine's own instructions, which a Ratio
  entry reads through `context.system_default`. An ordinary agent file selected by name is the
  native loop with that file applied. `set_harness` refuses a profile that carries `tools`,
  instructions or a `model`, because a running session cannot take them in part; start a session
  with it instead. `imperium run` takes its model from `--model`, so a profile's `model` is not
  applied there, and the run's `notices` say so. The built-in profiles carry none of the three.
- **The start profile is kept.** The tools and body of the profile a session started with are
  recorded with the session apart from its harness (`root_profile` in its meta). A later
  `set_harness` (to `native`, a package or another profile) does not remove them, and a resumed
  session applies the recorded ones, not the file as it is now. When the profile no longer
  selects (for example `ratio.enabled` was turned off) the session resumes on the native loop
  with the profile's narrowing still applied; a session recorded with a profile but without that
  record is not resumed when its profile no longer selects, since what it narrowed is unknown.
- **`--print-prompt --profile`** composes the profile's body and tools through the engine, the
  way a session with the profile gets them, so the printed prompt is byte for byte what the
  entry sees as `context.system_default`, followed by the entry's own text.
- **Profile names.** The names of the built-in profiles are reserved: a plain agent file
  (no `harness` field) named `consul` does not replace the profile `consul` (it stays a subagent,
  and the daemon logs why); a file with a `harness` field does replace it.
- **Refusals leave nothing behind.** A harness a caller names is checked before a worktree, a
  branch, a scratch folder or a browser is made.
- **Pinning.** A selection is compiled once; that program runs until the user selects again,
  whatever happens to the files (`harnesses.list` shows the newer hash). `set_harness` takes
  effect at the next turn and is refused while a turn runs (`-32006`); its result has the new and
  the previous `{ name, version, hash, closure_hash, source, profile }`, and `SessionSummary.harness`
  shows what runs. The selection is recorded with the session; a resumed session recompiles it
  and, when the hash differs from the recorded one, runs the native loop with a notice instead of
  another version.
- **Profiles' settings.** A profile's `harness_settings` reach `meta.setting` for that agent only,
  and only from your own profiles or the built-in ones
  ([06](06-extensibility.md#named-agents-implemented)).
- **Offered packages.** A model may name only packages `harness.offered` matches, never a file or
  a profile (`crate::harnesses::resolve_offered`); the model-facing tools that use it arrive with
  dispatch. `start_session`'s `profile` of the MCP server follows the same limit.
- **Local models.** Every model call of a Ratio program goes through the engine's model
  runtime (`runtime/`), which takes a lease on the local runtime per call, as the native loop
  does, and never holds one while the program waits. A turn calls a local model under a fixed
  set of holders: the agent's own (for the main conversation) and a pool `<agent>/p0 .. p(k-1)`
  reused across calls and turns, one call at a time each, the next free one taken. `k` is
  `max(1, slots / 2)` of the model (`LocalModels::slots`, 1 while unknown), and the session's
  concurrent calls on one model never exceed it, so a fan-out leaves slots to other sessions.
  A holder is attached at its first call and stays so for the turn, so the model is not swapped
  out between the program's calls; with no call open for about 30 s the turn's holders are
  marked waiting, and marked working again before the next call. A call is sent with the
  program's `max_tokens`; when that is more than the lease reserved, the lease is opened again
  uncapped before anything is sent (once per call). Without a cap of its own it is sent with the
  reservation, and a reply the reservation cuts is `max_tokens` with a notice. A call that fails
  with a full context before any delta is sent once more on an uncapped lease; after deltas the
  program gets the failure and nothing is resent, so a program never sees a delta twice.
  The model's card gives its reply limit (`max_output_tokens`) as `max_output`, so Ratio asks for
  that much when a program sets no cap, and calls made side by side fit the pool together. What
  that limit cuts, and no cap of the program's, is made good (`ratio/resend.rs`): thinking that
  used up its room is sent again [with thinking
  off](04-models-and-routing.md#thinking-allowance-of-local-models), an answer in plain text goes
  on in up to three more calls of the same size (a reply with a schema does not), and a tool call
  cut in its arguments is made once more with the whole context. The first harness agent's call
  after the main conversation's answer is announced: "checking the answer". Token
  counts of a local model are the native loop's estimate, as no tokenizer is asked without a
  slot. The slot is pinned on chat and raw requests (`id_slot`). The saved slots of the pool
  holders are dropped when the session ends (a subagent can be resumed until then).
- **A composed reply is shown.** When a harness's reply is not what its model calls streamed,
  the part not yet shown is sent as a `text_delta`, so it is in the session and its journal. A
  labelled reply is not sent.
- **Redaction with `k_redact`.** A labelled value the host shows outside the daemon is
  `[secret: <digest>]`, the digest HMAC-SHA-256 of the value's text under the session's
  `k_redact` (a purpose key of the session key, never sent to a client): an approval's summary
  (what a client or a paired phone is asked), an event's argument (`log.*`, `trace.event`,
  `session.stream`, `session.notify`) and the text of a turn whose reply is labelled (its deltas
  are never streamed; the conversation keeps the reply, for a later turn on a local model). The
  same value has the same digest within a session and another under another session's key. With
  `ratio.secrets` off, as it is by default, no value is labelled.
- **The tape key is per user.** A tape names a labelled value by its digest under the user's tape
  key (`imperium.ratio.tape-key` in the secret store, made on first use), not the session's, so a
  digest verifies and a tape replays across runs and sessions of that user. The session keys and
  store heads are files sealed under keys derived from it
  ([10](10-configuration.md#ratio-state-in-the-secret-store-implemented)). When the secret store
  cannot be read, a run's tape uses a key of its own and replays only in that run.
- **A package is read by handle.** A package's files are reached from its root one component at
  a time by handle: on Unix the root with `O_NOFOLLOW | O_DIRECTORY`, each folder with
  `openat(O_NOFOLLOW | O_DIRECTORY)` on the one before and the file with `openat(O_NOFOLLOW)`; on
  Windows each folder opened as itself (a reparse point is refused, never followed) and held
  without `FILE_SHARE_DELETE` until the file is open, so no folder on the way can be renamed or
  replaced by a link meanwhile. A name that matches only without regard to case is refused.
- **Per-call usage.** A harness turn emits a `model_call_completed` for each model call any of
  its frames makes (also a cancelled or failed one), priced with the session model's prices,
  which every call of the harness reaches, besides the turn's total in `turn_completed`.
  A `--model-alias` to another model of the run's endpoint is priced from that model's own card,
  which holds no prices (the run's `--price-in` and `--price-out` are the run's own model's): its
  calls add no cost to the ledger or to `model_call_completed`, and a cost ceiling refuses it.
- **Entries by package.** A package's `@turn` entry is found in its own modules, so Emperor's
  `main.ratio::turn` runs as Emperor's although the Consul it imports has an item of the same
  module path and name (Ratio 0.7.0, `Prepared::find_in`).
- **Read-only methods.** `harnesses.list` (packages with source, hash, whether it runs or is
  replaced, offered; profiles), `harnesses.check` (compile a name or file; with `test`, run its
  `test` blocks against Ratio's testing host) and `harnesses.source` (the files of a package).
  `imperium harness list | check | test` call them. None installs, edits or deletes a package.
  The user's own client can pass an open `session_id` to `harnesses.check` to use that session's
  project and settings. An unknown or closed session ID returns `SESSION_NOT_FOUND`. With
  `session_id` omitted, the check uses user sources. Listing, source inspection and the prompt
  preview also pass no project, so a `project:` harness reports "not trusted" there.
- **Replaying a turn.** `harnesses.replay` (0.124) runs a recorded harness turn of a session again
  from its tape: `imperium harness replay <session> <turn>`. No model is called and no tool runs. A
  session keeps the tapes of its 20 newest harness turns. A turn recorded by another Ratio version,
  or by a package that has changed since, is refused.
- **`--print-prompt --harness`** prints, without calling a model, the main conversation's system
  prompt as the entry sees it (the engine's assembled prompt followed by the entry's
  `system_append`, or its `system` for a `std` or `user` package), the offered tools, and under
  `harness` the package's name, version, IR and closure hashes, the IR's `prompts` lines and its
  fixed texts (`constants`). The entry's prompt is found by opening the entry on Ratio's scripted
  host, which runs no effect.
- **Hooks** get `harness` (`native` or the package's name) on `session.start`, `session.end`,
  `turn.start` and `turn.end`.

## Session modes: chat and code (implemented)

Roadmap node MODE. Every session has a **mode**, which is its harness seen from one side:

- **Chat** runs the built-in `native` harness: the model's default behaviour, with every tool, MCP
  server, hook, skill, plugin and permission rule the session would otherwise have. It needs
  nothing and stays selectable for good.
- **Code** runs a Ratio harness: `harness.select` when it names one, else `std:default`. It needs
  `ratio.enabled` in the user's own configuration (an environment's configuration can only turn it
  off), like every non-native harness.

`native` is chat and any other harness is code, so `set_harness` also changes the mode.

**The default** is the owner's decision (D-mode): "In the home environment, chat by default, else in
a custom environment code by default". A new session is in **chat in the Home environment** and in
**code in any other environment**. Code needs Ratio, so while `ratio.enabled` is off (in the user's
configuration or the environment's) the default there falls back to chat: a technical fallback
(the code harness cannot run), not an owner rule, kept in one function,
`DaemonState::default_mode`. A default that does not resolve (for example, a `harness.select`
that names a missing package) runs chat with a notice; a mode the caller named that does not
resolve is refused. Interactive sessions a person starts take the default (resumed ones keep their
recorded mode; background, persistent, launcher-made and scheduled ones keep running the native
loop unless a mode is named), and `harness.select` no longer picks the harness of a Home session.
When chat is the default and `harness.select` names a Ratio harness that code mode can run, the new
session says so in one notice, which names both ways to start that harness: the mode control in the
desktop session footer, and `/mode code` in `imperium chat`. There is no such
notice when the caller names a mode or a harness, when the selection is the native loop or cannot
run, or when a session is resumed.

**A selected profile narrows in every mode.** When `harness.select` names an
[agent profile](#ratio-harness-selection-implemented), a new chat session (Home's default, `mode:
"chat"`, or the fallback from code) runs the native loop with that profile's `model`, `tools` and
body, recorded as `root_profile`. So an environment that turns Ratio off, or a package that no
longer resolves, changes the loop and never the profile's limits; a fallback from code also says so
in a notice. A selected name that no longer resolves to anything runs the native loop with a
notice. Naming `harness: native` explicitly starts a session without the profile.

**Choosing and switching.** `session.create` `mode`; `imperium chat --mode chat|code`; for a
resumed session, the mode it recorded (each harness record in the session's meta carries the mode
it was made in). A mode named with a harness must agree with it. Naming a mode, in `session.create`
or through `session.control` `set_mode`, is the user's own call, like `set_harness` (`-32005` to any
other caller). `set_mode`, `/mode chat|code` in `imperium chat` (the permission
modes keep `/mode <ask|default|...>`; the values never overlap), and the mode control in the
desktop session footer all switch at the next turn and are refused while a turn runs (`-32006`);
switching to the mode a session is in changes nothing. `SessionSummary.mode`, the control's
`mode` and `previous_mode`, and the session's meta record (`harness.mode`) report it.

**Headless runs** (`imperium run`) send no environment, so they count as Home: **chat** by default,
whatever `ratio.enabled` says. A run is in code only when it says so: `--mode code` runs
`--harness` or else the code harness, and `--harness` alone is code. `--mode chat` is the native
loop (it takes no `--harness`). A run that names no mode and whose default cannot resolve (an
environment that defaults to code, with a harness that cannot run) falls back to chat with a
notice, keeping the `tools` and body of the profile `harness.select` names; `--mode code` that cannot
run is refused. A run in chat for any other reason does not read `harness.select`. The result's `harness` reports which ran
(`native` is chat); the result gains no key. Scored baselines state `--mode` so a default can
never change them. A daemon older than protocol 0.120 would drop `--mode` unread, so `imperium
run --mode` and `imperium chat --mode` refuse it.

**Current limits.** Background, persistent, launcher-made and scheduled sessions keep running the
native loop in every environment unless a mode is named; they do not follow the environment
default yet. `imperium run --print-prompt` previews the native prompt unless `--harness` or
`--mode` names one: it does not apply the environment's default mode.

## Ratio harness conversations (implemented)

A Ratio harness (`--harness`, behind `ratio.enabled`) reaches the engine's conversations through
handles. The session's main conversation is handle 1 and starts with what earlier turns left in it;
a harness frame can make more (`context.new`, `fork`, `fork_at`, or its own with `context: fresh`
or `fork`), and a conversation a frame made is discarded when the frame closes. A `fork` frame
starts with a copy of its parent's current conversation: the main one only when the parent is an
entry with `context: main`, an empty one when the parent's own has no messages yet or the parent has
`context: none`. A `with` block is its nearest harness's: its `context.current()` is that frame's,
and what it writes and makes belongs to that frame.

- **One writer.** Only the frame that made a conversation appends to it, rolls it back or runs a
  model on it. On the main conversation a rollback goes back only to a mark of the current turn.
  The turn's message (`context.append_turn`) goes in once, before the first `model.chat`. It is
  the message a native turn would add (RATIO-CTX-GATE): the workflow's load manifest, recalled
  memories and attached files' text, then the message's own text (`context.append_task` puts the
  same parts before a subagent's brief). Images are not given to a harness yet, which a notice
  says. The required items' text follows the manifest (it is not placed again while an earlier
  message holds it), since the harness's conversation keeps no `context_load` result and a
  frame may not be able to call it. The manifest arms the `required-before-action` gate before
  the harness runs, and the placed items count as loaded once the entry appends the turn
  ([workflow contract](18-workflow-contract.md)). The native harness aids (dereference, session
  state, ambiguity hints) are not added: they are the native loop's aids for small models, and a
  Ratio profile owns its own (decision, RATIO-CTX-GATE). Completed Ratio conversation calls
  report a context breakdown for the messages and tools sent. The `manifest` category counts
  workflow context carried in those messages. Ratio estimates the categories and calibrates
  them when the provider reports a prompt token total. `system_append` keeps the categories
  of the engine's system prompt and counts the harness's addition under `system_base`. A
  `system` replacement counts entirely under `system_base`. After a restore, Ratio counts
  earlier user messages without recorded spans under `user`, even when their text contains
  manifest-like tags. Images are not given to a harness.
- **A chained digest.** Each message has a digest of its role, text and labels, chained to the one
  before (`d(k) = H(d(k-1), H(message k))`); the head is kept after every message, so reading it
  is constant time and a rollback does not recompute it.
- **Labels.** A conversation holding a labelled message is labelled, and every reply produced on it
  is labelled too. A labelled conversation never reaches a hosted model. The first labelled
  message of a conversation is reported once as a `conversation_labelled` event (the
  conversation, the message's index and the label bits, never the text). The labels outlive the
  turn: a reply is stored with its value's labels and the main conversation's, the agent's
  conversation stays labelled (kept across restarts by those events), the next turn's
  conversation starts labelled, and a turn on a hosted model is refused while it is. No hosted
  model summarises it (compaction fails instead) and no task delegated from it (a subagent, a
  chunk, an escalation retry) runs on a hosted model: a subagent inherits the label. Nor does
  any other path give a hosted model its text: the auto-mode permission classifier (the user is
  asked instead), a steered or queued message to a subagent, a question to a knowledge agent, an
  MCP server's sampling request, the session's generated title, and session search (from the
  first labelled event on, the session's chunks are indexed by keyword only and never embedded,
  and a query its agents write is never embedded; an agent's search in any other session never
  reads those chunks, while the user's own search does; a labelled session's title is always its
  first message's words, never model-written). A subagent a labelled conversation
  steers or queues a message to is labelled too, and so is a retry of its task. Every client of
  the daemon's RPC counts as the user, including a mod page holding the loopback token: its
  `session.search` sees labelled chunks as the user's own search does.
- **`model.chat`.** Sends the engine's system prompt for the conversation and its messages, with
  the tools it offers ([harness tool calls](#ratio-harness-tool-calls-implemented-in-part)),
  streams the reply text of the main conversation to the client as `text_delta`, and adds the
  reply, with the tool calls the model made, to the conversation when it is handed to the
  program. A conversation with an unanswered tool call refuses the next `model.chat`
  (`Invalid`). A call that is cut (cancelled, dropped, past
  its deadline, failed) adds nothing. On the main conversation, steering and background notices
  that waited are taken in only once the call's checks have passed.
  Deadlines are request timeouts: a call past its deadline is cut at the deadline.
- **The main system prompt.** An entry's `system_append` puts the engine's assembled prompt
  first, then the section, joined with a blank line. Its `system` replaces the prompt, and only a
  package from the `std` or `user` source may set it; a plugin or project package that does fails
  its turn before any model call, with a notice naming the package, and is never downgraded to an
  append. Neither changes any authority: tools, mode, rules and the floor are enforced at dispatch.
- **Harness agents.** The model calls a harness makes outside the main conversation's own chat are
  reported as `harness_call_started` and `harness_call_completed` events (the frame's path, the
  harness, the model, and on completion the usage, how the call ended and its duration). A
  harness agent has no agent record of its own.
- **Not yet.** A prompt Imperium would have to render itself (`context.append_user`, and the
  `instructions` of `model.chat` and `model.chat_as`) answers `Unsupported` until Ratio's render
  function is in the pin; the conversation is unchanged and no model is called.
  `context.system`, `system_default`, `messages`, `tokens` and `fits` wait for Ratio to give a
  host a way to build their values.

## Ratio harness tool calls (implemented in part)

A harness's tool calls are dispatched through the agent whose turn the harness runs, exactly as
the native loop runs a model's call
([permissions](05-tools-and-isolation.md#ratio-harness-calls-implemented-in-part)): the
program's own calls (`tools.call_tool(name, arguments)` and `tools.mcp_call`) and the calls a
model made on a conversation (`tools.dispatch`, `tools.dispatch_all`). The turn serves them
between the harness's steps: each call goes to the agent, which runs it through `run_tool` and
hands back the text the model would be shown and how the call ended. The call has the same
`tool_started` and `tool_finished` events and permission requests a model's call has, under the
model's own call id.

- **The session frame's tools** are the agent's tool universe at that moment (after its profile
  and a variant's edits). A program's own call to any other tool is refused
  (`Denied { by: attenuation }`).
- **Tools offered.** `model.chat` offers the model the specs of the agent's tools that the frame's
  tool set (from Imperium's record of the frame) allows, met with the call's `tools` argument
  when it gives one; `model.chat_as` offers none. The reply's tool calls are handed to the
  program in the model's order, labelled as the reply is, and join the conversation with it,
  pending until each is answered. A call a local model wrote as text is read first, and arguments
  that are not JSON are repaired, as in the native loop ([tool-call repair](#tool-call-repair-implemented)). Ones that stay
  unparseable reach the program as the object `{"unreadable_arguments": "<their text>"}`:
  dispatching such a call runs nothing and gives the model an error, and the loop guard counts
  it. A reply with an empty or repeated call id or more than 1,024 calls fails the call
  (`ModelFailed`) and joins nothing.
- **A model's calls.** `tools.dispatch` and `tools.dispatch_all` take only calls pending on the
  conversation (any other is `Invalid`). Each is run in order, under its own class, and its
  result is appended to the conversation as a `tool` message paired with the call by id, then
  returned as a `ToolResult` with its outcome: `ok`, `failed`, `denied { by }` or
  `blocked { hook }`. A tool the frame narrowed away (in the session's set, not the frame's) is
  refused before the agent sees it (`attenuation`), and one with labelled arguments too
  (`secrecy`); in a frame whose tool set is the session's own, a tool outside it goes to the
  agent, which refuses it as the native loop refuses a model's call to it (a tool the profile
  removed, an unknown name), while a narrower frame refuses it (`attenuation`). A frame
  narrower than the session also refuses every tool that is neither a file tool nor a command
  (`run_script`, subagents, MCP and browser tools), whose own calls it could not check
  ([05](05-tools-and-isolation.md#ratio-harness-calls-implemented-in-part)).
  `tools.refuse` answers a pending call without running it: the model is shown
  `Not run: <reason>`, the program gets `refused { reason }`.
- **Outcomes of a program's own call.** One that ran and succeeded returns
  `{ call_id, name, text }`; one that failed raises `ToolFailed` with the tool's message; one
  refused before it ran raises `Denied { by }` with the refusal's kind (`rule`, `mode`, `floor`,
  `user`, `profile`, `hook` for a `tool.before` hook's block, `attenuation`, `secrecy`).
- **Cancellation** follows Imperium's class table (reads `abort`, web reads remote `abort`,
  browser tools drained within 120 s, every other tool drained within an hour). A call cancelled
  while it waits for an approval, or whose deadline or bound passes before it starts, is
  withdrawn: its request is taken back from the session's broker (the client is sent
  `permission_withdrawn`), a later answer is refused as expired, and the call never runs; a
  call the host gave up on before the agent picked it up never starts. A started `abort` call
  is dropped; a started `drain` call runs to its end, deadline or bound, and its result is
  discarded. The host can make every call in flight drain whatever its class
  (`RatioHost::stop_session`), but nothing calls it yet: `session.control stop` does not reach
  a harness's calls. A cancelled or timed-out dispatch keeps the results already appended.
- **Session facts.** `session.info` answers the session id, its folders, the model, the turn's
  index, the session's permission mode at that time within the frame's own limit (`meta.permissions().mode` is the frame's limit alone, `full` when the program set none) and `agents.max_steps` (0, no cap, reaches a harness as the largest count, 4294967295, so `model.loop(max_steps: ...)` and a `steps >= max_steps` test never stop it at step 0), and `session.plan` the agent's latest plan. Ratio gives a host
  no way to build an enum value, so `session.info`'s `mode` and a plan step's `status` are their
  names as text, `effort` is none, and `context.pending` reports nothing pending (steering that
  arrives while the model writes its last reply joins at the next turn's first safe point).
  `model.resolve` says what a model of the session is (its id, window, whether it reasons and whether
  it runs on this machine) without loading it, with `location` as text and no tier.
- **A plain No.** After a plain No to the main agent's own request (not a subagent's or bridged call), no other call of that turn starts, even one the session's mode would run without asking. Parallel calls a Ratio profile still has queued are dropped, and a running `run_script` program ends at its next call. A No with a comment lets the turn go on.
- **Tools of a profile.** A package can declare `pub tool name(...)` harnesses. A `model.chat`
  or `model.loop` whose `tools` names one offers it to the model as `ratio__<package>__<name>`,
  beside Imperium's tools. A call to it runs in the profile, in a frame that never holds more
  than the one that called it, and every tool it calls in turn is decided as usual.
  `imperium harness check <name>` lists each declared tool with the built-ins with effects and
  the Imperium tools it can reach; a tool the program picks at run time is not listed.
- **Typed tool built-ins.** `tools.read_file`, `tools.run_command` and the rest are decided and
  run as the tools they stand for
  ([permissions](05-tools-and-isolation.md#ratio-harness-calls-implemented-in-part)).
  `tools.browser_screenshot` gives the program the picture as an `Image`, which it puts in a
  prompt (`prompt { image shot }`). The picture is untrusted page content. Only a model whose row
  is tagged `vision` is sent it, as an image part; any other is refused before anything is sent.
  An image is sent only once the model's server has counted the request exactly
  (llama.cpp's `POST /v1/chat/completions/input_tokens`; a local model is loaded and takes a slot
  for the count). A server without that count, including a hosted provider's, is sent no image:
  the call fails with `the host must count image input exactly`.
  A picture over 4 MiB, 4096 pixels a side or 8,388,608 pixels is refused. Its bytes are not
  kept in turn tapes or workflow journals, so `harnesses.replay` of such a turn, and resuming a
  workflow run past it, stop with `image not stored`. The temporary file that lets a restarted
  daemon resume an interrupted turn does hold them, until the turn ends.
- **Pins and artefacts.** `context.pin` marks messages for the length of the turn, within a
  quarter of the context window; the pins are recorded, and shortening a request that no longer
  fits does not yet keep what they mark. `context.store` keeps a text as a session artefact,
  which `delegate_chunks` also takes; it is lost when the daemon restarts.
- **Commitments.** A host with a commitment store answers `commitments.read`, `propose`, `cas`
  and `supersede` from it: findings, decisions and questions, append-only, where the first author
  of a decision on a key owns it, a status change must carry the key's current epoch, and what
  rests on a changed source or a superseded entry becomes `stale`. Imperium's own harnesses grant
  no commitment keys yet, so their programs cannot use these built-ins.

## Subagents on a Ratio harness (implemented in part)

RatioHost stage 6. A subagent's task can be handed to a Ratio harness instead of the native
loop, whatever the root agent runs.

- **Naming one.** `spawn_agent` takes `harness`, a package name (`std:default`, `user:aedile`;
  a `ratio:` prefix is accepted, `native` is the native loop). An agent file's `harness:
  ratio:<package>` applies when the file is spawned with `agent`; giving `harness` as well for
  such a file is refused. `harness` cannot be combined with `single_call` or `knowledge`.
- **What may be named.** The daemon's registry decides before anything starts, and a refusal is
  the `spawn_agent` call's error ([06](06-extensibility.md#named-agents-implemented)):
  `ratio.enabled` must be on (it is by default); a model names only a package `harness.offered` lists (`std:*` by
  default), never a file; the user's own agent file and a built-in profile name any package; a
  project's, a plugin's or a workflow pack's agent file names only an offered package, and its
  `harness_settings` are ignored with a notice. `plugin:` and `project:` packages are refused
  whoever names them until the plugin approval gate and `ratio.trusted_projects` arrive
  (stage 9). A session started without the registry (none today) runs no subagent harness.
- **The entry.** The package's `@task` entry runs with Ratio's `TaskInput`: `brief` (labelled
  as the delegating conversation is), `title`, `follow_up` (false on the first turn) and
  `profile.name` (the agent file it runs as). Ratio v0.7.0 gives a host no way to build an enum
  value, so `access` is left out and reads as none; a subagent's write authority is its frame's
  and its folders', never that field. A package with only a `@turn` entry runs it with the brief
  as the message. The `Report` is the subagent's report: `ok` only when the harness says so,
  and a `question` follows the text (the dispatcher reads it in the report; it is not raised to
  the user yet). Follow-ups (`resume_agent`, queued messages) run the entry again with
  `follow_up` true. A harness subagent is never kept as a knowledge agent (`keep_as_knowledge`
  and `session.agent_knowledge` refuse it), since a knowledge agent's questions run the native
  loop.
- **Never wider than its parent.** The subagent's session scope is the meet, in every dimension
  Ratio attenuates, of its own authority (the permission mode, its tools after its agent file,
  whether anyone attends, the run's caps) and its parent's: the scope of the harness frame
  whose `spawn_agent` call started it, from Imperium's own record of that frame, or, for a
  native parent, the delegating agent's mode, tools and attendance with the caps of the
  session's harness. Its frame is one deeper than the parent's, it never writes memory, and a
  parent at its depth limit starts none. A frame narrowed in its tool set cannot call
  `spawn_agent` at all ([tool calls](#ratio-harness-tool-calls-implemented-in-part)); one
  narrowed only in its budget, `sees`, location, attendance, depth, width or heap can, and the
  meet above applies there (an unattended frame starts an unattended subagent). A resumed run
  (`resume_agent`) is also within the authority of whoever resumes it: its parent for that run
  is the meet of the authority it was started with and the resuming frame's (or agent's), so a
  local-only or unattended frame resumes it local-only or unattended. A harness frame cannot
  `queue_agent` or `steer_agent` into a running harness subagent whose run is wider than the
  frame in any dimension (Ratio's `check_within`); the call is refused and nothing is sent. Its calls go
  through its own agent's path like any harness call, so the session's rules, mode, floor,
  hooks and approvals apply too.
- **Its budget is carved from the frame.** A harness subagent's run (its turns until it
  reports) is charged to the frame of the call that started or resumed it: `spawn_agent` or
  `resume_agent` from a harness frame; a native caller's or the user's run is charged to no
  frame. Each turn holds, on that frame's Ratio ledger (and its ancestors'), its carve of
  tokens, cost and model calls: what is left of `spawn_agent`'s `budget` (`tokens`,
  `cost_usd`, `model_calls`, for the subagent's whole life) within what the frame has left, or
  without one a share of what the frame has left, 1 / min(the frame's width, 4). The turn runs capped
  at its carve, and when it ends the frame is charged what it spent and given back the rest (a
  turn dropped before it ended is charged all it held). So a frame's children together never
  spend more than its cap, several run at once, and the frame keeps budget for its own calls.
  Nothing is held when no carved kind is capped on the frame's path, so a run charged to a
  closed uncapped frame goes on; a capped frame that closed refuses a further turn (resume the
  subagent from a running frame). `spawn_agent` is refused when its `budget` asks for more
  than the frame has left, or the frame has too little left for a share. Queued messages run
  in the same run, charged to its frame. The other kinds (steps, wall clock, tool calls) are
  the meet of the caps, not carved. A native parent has no frame ledger: its subagent's caps
  are its own budget and the meet with the run's caps, which the session's budget gate
  enforces on every call.
- **Running it.** The subagent's model is routed as any subagent's, a local model included: its
  calls go through the model runtime under the subagent's own holders, inside the session's cap on
  that model, which it shares with the root and its siblings (an Emperor's Aedile workers on one
  local model take turns within it). It is not
  retried on a stronger model: its harness decides how to retry. Its store and keys are fresh
  and kept in memory, so its state is not resumed after a restart, and a harness subagent is
  then not resumable (it is never resumed on the native loop instead). `AgentSummary.harness`
  names the package it runs.
- **Cancelling.** `session.agent_cancel` (`Session::cancel_agent`) cancels a harness subagent
  from its start until it reports: one cancellation token lasts its whole run. During a turn its
  evaluation stops (a tool call in flight finishes first, as in the native loop) and it reports
  `Cancelled while the harness <name> ran.`; before its first turn, or between queued turns
  with messages still waiting, it takes no further turn and reports `Cancelled before the
  harness <name> ran.`. Dropping its
  turn (the session closing) cancels it too, and its entry goes when its run does, however it
  ends.
- **Not yet.** `spawn_agent`'s `prompt` and `workflow` fields, a worker's `Question`
  reaching the dispatcher, and the headless
  twins of writer subagents.

## What the engine still decides for Emperor

Emperor declares no hook, so the engine's defaults hold. Its two `obligation`s
([harnesses](../harnesses/README.md)) add no decision to the engine. Paths are under
`crates/`.

| Hard-coded for Emperor | Where | Outcome |
|---|---|---|
| When to compact | `imperium-engine/src/agent/compaction.rs` | Stays as the default: ENGINE-DELEGATE-2 opened it to `hook_compact`, which Emperor does not declare |
| Subagent spawn and model | `imperium-engine/src/agent/delegation/spawn.rs` | Stays as the default: ENGINE-DELEGATE-3 opened it to a hook Emperor does not declare |
| Review and retry of a report | `imperium-engine/src/agent/delegation/retry.rs` | Stays as the default: ENGINE-DELEGATE-4 opened it to a hook Emperor does not declare |
| Tools offered to an agent | `imperium-engine/src/agent/profile_gate.rs` | Stays as the default: ENGINE-DELEGATE-5 opened it to a hook that can only narrow |
| Permissions and safety floor | `imperium-engine/src/agent/tools.rs`, `imperium-engine/src/ratio/gate.rs` | Stays: no profile may widen what the user allows |
| Wallet and token budgets | `imperium-engine/src/agent/delegation.rs` | Stays: spending limits are the user's |
| Loop guard | `imperium-engine/src/loop_guard.rs` | Stays: it must hold however a harness behaves |
| Escalation takeover | `imperium-engine/src/agent/delegation/takeover.rs` | Stays: configuration picks the profile that takes over |
| Package lookup, trust and the built-in profile | `imperium-core/src/harnesses.rs`, `imperium-extensions/src/agents.rs` | Stays: it decides which code runs at all |
| `mcp-serve` runs `emperor` unless told otherwise | `imperium-cli/src/mcp_serve/profile.rs` | Stays: a default the user can change |
| The change list `turn.changes`, which Emperor reads | `imperium-engine/src/ratio/gate.rs` | Stays: host interface, not policy |
| The report headings Emperor matches, and the engine tool names it lists | `imperium-engine/src/agent/delegation/chunks.rs` | Stays: host interface, not policy |

## Harnesses a model writes (implemented in part)

RatioHost stage 10, without its environment area. Off by default: with `ratio.authored.enabled = true` in the
user's own configuration (an environment cannot set it), the root agent has two more tools. An
evaluation session never has them, and neither does a subagent.

- **`write_harness(name, source, description)`** stores the source as the next version of
  `authored:session/<name>` in `<data>/sessions/<id>.harnesses/`, checks it and returns the
  checker's findings and the closure hash. Nothing runs, so it does not ask, but the user's rules
  apply to it as to any tool. Ratio's authored rules hold: no trust site anywhere in the closure, no
  `@turn`, only untrusted parameters on a `pub` harness, imports only from `std` and the session's
  other authored packages. A version with errors is kept and does not run, and an older version never
  runs in its place. At most 64 KiB a package, 32 versions a name, 16 names and 4 MiB a session. The
  folder is closed to file tools as a scope store is, is deleted with the session, and is read again
  when the session resumes.
- **`run_harness(name, arguments, authority)`** runs one `pub` harness of `authored:session/<package>` or of a
  package `harness.offered` lists. `<package>.<harness>` picks one when there are several; a bare
  name is never an authored package. Every argument is decoded through its parameter's type as
  untrusted, whatever the package's source. A harness that a model may not run (private, an entry,
  or with a parameter that holds trusted text) is refused by its name.
- **Contained.** By default a run has no tool at all, plan mode, a conversation of its own, nobody to ask,
  and nothing of the session to see: no secrets, folders, memory, plan or settings. The one model it
  can name is the caller's. Its budget is `ratio.authored.contained_budget`, within what a calling
  harness frame has left. Its scope is met with the caller's in every dimension, so running one's own
  harness never does more than the caller could. Ratio also allows a contained harness the read
  tools; Imperium does not give it those yet, and an offered package that needs a tool fails there.
- **With the caller's own authority.** `run_as: "caller"` asks for the agent's own tools. The user
  is asked first, whatever the rules, the permission mode and earlier answers say, and only the user
  may answer. The question shows the closure hash, what Ratio's checker says the closure may do, the
  tools, mode, folders and budget it would have, and the whole source of every authored package in
  the closure (over 128 KiB it is refused, not cut). A yes is for this run, or for the session. One
  for the session is kept by closure hash and authority: a changed closure, or an authority wider in
  any way (a tool, a folder, a more permissive mode, a larger budget), asks again, and a narrower one
  does not. It is not saved, so a resumed session asks again. A yes also has to cover what the agent
  has when it is given: if the session was widened while the question waited, or while it was stopped,
  the yes decides nothing and the question is asked again with the authority of now.
- **What an approved run may do.** Its scope is the caller's in every dimension, less the session's
  own state and secrets, `write_harness` and `run_harness`. Each tool call goes back through the
  agent: the rules, the mode, the safety floor, hooks and approvals decide it as they would the
  agent's own. In `auto` mode the run counts as a program the agent wrote: only its reads go to
  the classifier, and its commands, writes and provider calls are decided as in default mode,
  whichever version the classifier is. The run keeps the permission mode it started with as a limit: after the user widens
  the session, its writes and commands still ask as that mode does, and a tool whose reach a frame
  cannot check is refused. A project worktree made while it runs is open to it, as to the agent. Tools that run other tools (`call_tool`, `run_script`, `spawn_agent`) and MCP tools not
  marked read-only are refused, as in any frame with fewer tools than the session. Where nobody
  attends, and in a turn whose calls are each the user's to allow (a bridged call, a turn woken by
  review comments), it runs contained and the model is told why.
- **The provider's own tools.** Imperium asks no provider for a hosted tool, but a model or a router
  may have its own, and its name need not say so. A contained run on a hosted model is therefore
  refused unless your own configuration says there are none: `provider_tools = false` on the model's
  `[[models.catalog]]` row, else on its endpoint. Even then a model known by its name to search or run
  code by itself (`:online`, `sonar`, `search`, `compound`, `deep-research`, `grounded`), and an
  endpoint kind Imperium does not know, are refused. A model on this machine needs nothing.
- **What comes back** is JSON framed as data, an error's text included. A conversation that holds
  labelled (secret) data neither writes nor runs a harness.
- **Events.** Each stored version is journalled as `harness_authored`: name, version, closure hash,
  description, source, the authored packages it imports with their versions, and the findings, with
  `untrusted: true`. Clients show that text as plain text. Each answer about an authority is
  journalled as `harness_approved`: the package, its version, the closure hash, the authority and the
  decision (`once`, `session` or `denied`). A run that an earlier answer covers has no event.
- **Not yet.** A diff from the version approved before; the environment's area (`authored:env/`);
  `spawn_agent` with an authored package; and `meta.author`, which answers `Unsupported`.

**Loading by name (`meta.harness`).** Only packages declared when the turn was prepared load: the
newest version of each package the session wrote (with `ratio.authored`, under the same provider
rule as a contained run), and each `user:`, `plugin:` or `project:` package a
`[harness.settings]` value names (`critic = "user:consul.critic"`). A package written during a turn
loads from the next one; anything else is a named `NotFound` and runs nothing. An authored, plugin
or project harness runs contained: no tool, memory or question to the user, the session's own
model only, and one contained budget of model calls and tokens for the turn's such frames. It never
runs at the caller's authority this way. Ratio types its results untrusted. A turn keeps the
authored versions it declared, so a resumed turn loads no newer one.
`std:consul_escalation`'s `critic` setting works this way; a setting that names no loadable harness
leaves the inline critic reviewing, with a warning. Scripted scenarios for both are in
`crates/imperium-engine/tests/it/ratio_consul.rs`.

## Reviewing candidates (implemented in part)

`harnesses.candidates` lists the candidates of an environment (`imperium harness candidates`),
and `harnesses.evidence` shows one candidate's proposal and its newest evaluation
(`imperium harness evidence <id>`). Both are the user's own calls: what a model wrote about its
change is untrusted plain text. A candidate's id is the name of its stored file. The evidence
has a digest only while the suite pinned for the package is the one it was measured with.

`harnesses.evaluate` (`imperium harness evaluate <id>`) starts the evaluation in the background
and `harnesses.evaluate_cancel` stops it; one runs at a time. It needs `ratio.enabled`, a pinned
suite and a `user:` package unchanged since the proposal. Every case is an evaluation session on
the default model: asks are denied, a write case runs only in a throwaway sandbox, and nothing is
registered, so no other session runs the candidate. A proposed tool is refused, since it adds an
effect. A suite's judge is a second session without a harness that must answer exactly `PASS`.
The model client takes no seed, so the second run is a fresh sample. A run that stops early is
only logged and leaves no evidence; `meta.evaluate` is told why it stopped.

## Promoting a candidate

Promotion is the user's act, in the desktop app only. **Promote** (in Settings, Harness candidates)
runs the app's own command: a single-use challenge bound to the candidate and evidence digests and
to the connection, a native confirmation naming the package, version, closure hash and whether
instruction text changes, then the daemon's OS presence check. It is refused without current
evidence, with a failed canary, or for a change that touches a protected region or adds a tool or
effect.

The daemon keeps the approval record (author model, previous version, file digest) in its own data.
The version files under `<config>/harness-versions/<package>/` are in the safety floor and apply
only when they match a record and still build the approved closure; otherwise the previous version
runs, with a notice. Live sessions select their harness again at the next turn boundary. Revert is
one click (or `imperium harness revert <package>`); the command line never promotes.

A **standing range** (same confirmation) lets a session try named values of one overlay knob for 7
days. A proposal whose evaluation and canary pass applies to that session only and is listed for
review; a failed canary or a held-out score below the current one beyond the interval reverts it.
Revoking takes effect at once. A range needs a pinned suite, and never makes a version. It covers
only an evolvable number or unit-enum knob, which no invariant or obligation reads, and only in an
attended session: a text or list knob is refused, so model-written text never reaches an
instruction position through a range.

Limits: subagents on a harness run the package as it is on disk, and the MCP server offers no
revert tool.

## Running evals through the harness (implemented)

`imperium run` runs one task through the real agent loop, against any OpenAI-compatible
endpoint, and prints the result as JSON. It exists so a model (Emperor, Consul, a baseline) is
evaluated inside the same harness it ships in: the engine's own root prompt
(`crates/imperium-engine/src/agent/prompts.rs`), its real tool schemas and its loop, not a copy
of them. The session runs in the shared daemon like the app's (the command attaches to the
running one or starts one, see [02](02-architecture.md#shared-daemon-lifetime-implemented)), made
by `session.eval_create` (protocol 0.45): the user's permission rules, path grants, isolation
tier and protected folders apply exactly as they do in the app. The daemon wraps the session's
model client to keep what is sent and received, and answers permission asks and `ask_user`
batches itself, because no one is there. Only the `imperium` command may make such a session
(`session.eval_create`, `session.eval_result`, `session.prompt_preview`): it must say it is
`imperium-cli` in the handshake and come in on the daemon's local socket (a page in the app's
window, a mod's included, reaches the daemon over loopback TCP and can call itself anything), so
a paired phone, a mod, the API and any other client cannot. (The `imperium run --ephemeral` of
[02](02-architecture.md) was a different idea that was never built.)

```sh
imperium run --headless --json \
  --task task.json --workspace ./scratch-copy \
  --root-model 'http://127.0.0.1:8080/v1#emperor-2b' --context-tokens 32768 \
  --subagent-replay recordings.json --variant lean --flag max_steps=30 \
  --cost-ceiling 0.50 --price-in 0.3 --price-out 1.2 > result.json

imperium run --print-prompt --variant lean --context-tokens 32768 > prompt.json
```

| Flag | Meaning |
| --- | --- |
| `--task <file.json \| text>` | A JSON file with a `prompt` string (also read: `user_prompt`, `input`, `message`; the id from `id`, `task_id` or `name`), or the prompt itself. Every other field of a file is kept in the output as `task.raw`. |
| `--workspace <dir>` | The folder the run works on. The daemon copies it and the agent works in the copy (see `--sandbox`); with `--sandbox none` the agent reads the folder itself and cannot write to it. |
| `--agent <name>` | Run the agent file `agents/<name>.md` (the user's `<config>/agents/`, plugins', a trusted project's) as the root agent instead of the standard one: its instructions follow the base ones, and only the tools it lists are offered. A file that lists `tools` with nothing in the list (`tools: []`) has no tools at all, a single-turn critic. Only a root run reads the empty list this way; `spawn_agent` still treats it as not narrowed. |
| `--root-model <url>[#<id>]`, `--model-id <id>` | The endpoint's OpenAI-compatible base URL and the model id there. `--api-key-env VAR` names the environment variable with the key; it is never printed. |
| `--context-tokens N` | The model's context window: it drives compaction and fills `{context_tokens}` and `{context_k}` in variant text. |
| `--effort`, `--thinking on\|off`, `--chat-template-kwargs '<json>'` | Reasoning passthrough: `reasoning_effort`, and `chat_template_kwargs` (`enable_thinking`, anything else a chat template reads) merged into every request body of the root model. For a server on this machine, `--thinking off` drops an effort its template may refuse ([04](04-models-and-routing.md)); `effort_sent` in the result is what went out. |
| `--variant <name\|path>`, `--prompt-overlay <file>`, `--flag k=v` | See [variants](#harness-variants). |
| `--subagent-replay <file>` | Answer subagents from recordings, with no model call for them. |
| `--workflow-pack-dir <path>` | Opt in to one trusted local workflow pack for this evaluation only. Pass an absolute path on the machine running the daemon. When the CLI and daemon share a filesystem, you can use a relative path resolved from the CLI's working directory. The daemon verifies and loads the pack folder. Requires protocol 0.117 or later. `--plugin-dir` independently supplies plugin skills. |
| `--plugin-dir <dir>` | Give the run the skills of this plugin folder (a plugin, or a folder of plugins); repeatable. Only the skills: none of the plugin's hooks, commands, agents or servers, and still none of the user's own skills. The task can invoke one by name as a user would, `/<plugin>:<skill> [arguments]` (see [invoking skills](06-extensibility.md#invoking-skills-and-their-tool-limits-implemented)). A daemon older than protocol 0.87 is refused. |
| `--harness <profile\|package\|file.ratio>` (alias `--profile`) | Run a Ratio harness as the root agent's loop instead of the native one: a bare name is a [harness profile](#ratio-harness-selection-implemented) when one has that name, else a package (`consul`, `user:consul`, `std:default`; a bare name is `std`, then `user`), or a `.ratio` file. Refused when your own config sets `ratio.enabled = false` (on by default; an environment's config can only turn it off). `user:<name>` is `<config>/harnesses/<name>/`, else the package Imperium ships from `harnesses/`. A file has a project's trust unless its canonical path is under `<config>/harnesses/`, and a link is refused: `<config>/harnesses` itself, the file, its folder, any folder on the path that resolves into `<config>/harnesses/`, and every component of a file the package reads. A package reads only its entry file and what it imports. Refused by a daemon older than protocol 0.79, which would ignore it. The harness's model calls go to the run's endpoint; its own tool calls run through the agent's permission path ([harness tool calls](#ratio-harness-tool-calls-implemented-in-part)). |
| `--mode <chat\|code>` | State the run's mode: `chat` is the native loop (no `--harness`), `code` runs the harness `--harness` names, else your code harness. Without it a run is a Home run, in chat, unless `--harness` is given; the result's `harness` reports which ran ([session modes](#session-modes-chat-and-code-implemented)). |
| `--ratio-tape <file>`, `--ratio-tape-mode record\|full\|replay\|lenient` | Record the harness's turn to a tape file (default), or replay it (the modes `full` and `lenient` are below): a replay answers every effect (model calls, `meta.setting`, the clock) from the tape, verified against it, and calls no model. The file is a header line (`format`, the SHA-256 of the tape, the package and its hash, the Ratio, IR and tape versions) and Ratio's tape; a file whose tape no longer matches the header's digest is refused before the run starts (the digest catches accidental edits and damage, not a deliberate one: whoever can edit the file can rewrite the header too), and Ratio refuses a tape of another version or one that diverges. Needs `--harness`, and a daemon of protocol 0.80 or later. |
| `--ratio-tape-mode full`, `--ratio-tape-mode lenient` | `full` records a digest of every output too, which a replay checks. `lenient` makes an effect live where its request differs from the tape's, and lists its key in `ratio.tape.diverged`; once a conversation differs from the tape's, every later `model.chat` on it is live. |
| `--subagent-harness <profile\|package\|file>`, `--force-subagent-harness` | The harness every subagent of the run starts with (`native` for the native loop). A harness that `spawn_agent` or an agent file names still wins, unless forced. A profile that also sets a model, tools or instructions is refused: name its package. |
| `--flag ratio.steps\|heap_mb\|call_depth=<n>` | Lowers a limit of `ratio.limits` for the run; a higher value is refused. |
| `--flag ratio.trust=allow\|ask\|deny` | Makes `ratio.trust` stricter for the run, or relaxes `ask` to `allow` for a package of your own. |
| `--model-alias <name>=<target>` | A model name the harness uses (`princeps` for Consul), resolved to the run's own endpoint: `root`, or `<base url>#<model id>` with `--root-model`'s base URL. Anything else (a catalogue id, another endpoint) is refused. Repeatable. |
| `--cost-ceiling USD`, `--token-ceiling N`, `--price-in`, `--price-out` | Prices are per million tokens. A ceiling is checked before each model call (the root's and any real subagent's), so the last call can pass it by its own size. A cost ceiling needs prices. |
| `--permission-mode` | A run is held to `dont_ask`: `default`, which is the default, and every wider mode become it. A call that would ask is always denied (recorded under `permission_requests`); `plan` and `ask` are stricter and stay. `accept_edits` and `full` are lowered to `dont_ask` with a warning; `auto` is refused (it asks a classifier model). |
| `--sandbox auto\|require\|none` | Default `auto`: the run works in a throwaway copy, and commands run confined in it where this machine has a backend and are refused otherwise. `require` refuses the run before any model call when there is no backend (`exit_reason` `sandbox_unavailable`, exit code 4). `none` makes no copy, refuses every command and leaves the folder read-only (a plan-only run). Only Linux has a backend for headless runs so far (bubblewrap). |
| `--sandbox-apply` | After the run, write the copy's changes back onto `--workspace` (never `.git/`, links or the safety floor's paths; a file the host changed meanwhile is a conflict, left alone). |
| `--sandbox-network off\|on` | Share the host's network whole with the sandbox's commands (default `off`). |
| `--sandbox-read <path>`, `--sandbox-env <NAME>`, `--sandbox-exclude <glob>`, `--sandbox-include-secret <path>` | Read-only grants (floored paths refused), variables passed through with this shell's value (secret-shaped names refused), globs left out of the copy, secret-named files copied anyway; each repeatable. |
| `--sandbox-max-copy-mb <N>`, `--sandbox-disk-mb <N>` | A larger workspace refuses the run before any model call (default 2048); how far the run folder may grow past the copy (default 4096; past it the run ends, `exit_reason` from `ended.reason` `limit`). |
| `--config-home <dir>` | Look up named variants under this folder's `config` folder (laid out as `IMPERIUM_HOME`) instead of the user's. The daemon's own configuration is always the one that applies. |
| `--local` | The root model runs on this machine, so the harness aids set to `auto` count as on. |
| `--timeout-s`, `--journal <file>` | A wall-clock limit (default 1800), enforced by the daemon too (the session stops at the deadline and is deleted 30 seconds later, even if the command is gone), and a file the session's events are written to, one JSON object per line. The session itself is not kept: it is deleted when the run ends, or when the connection that made it closes. |
| `--print-prompt` | Print the resolved system prompt (with `{workspace}` where the working folder goes) and tool schemas as JSON and stop. No model is called: the daemon builds the session as for a run (`session.prompt_preview`) and answers it with a stand-in model, so the output is what a run would first send. With `tool_loading` on it also prints `deferred_tools` (the tools outside the list, with the full schemas `tool_search` returns, after the variant's edits) and `tool_loading` (`mode`, `core`, `deferred`). |

With `--subagent-replay`, a replayed turn takes its subagents' reports from the recordings before the
tape. The result's `ratio` object has `metrics`, `scores`, `labels`, `expectations`, `trust_sites`,
`authored` and `tape` (`mode`, `entries`, `replayed`, `diverged`, `redacted`). A value labelled secret
is shown as `[secret: <digest>]`.

`--permission-mode full` and `accept_edits`, `--harness`, `--agent` and `--plugin-dir` need your own
terminal on this machine, or an SSH session from another machine (Windows, and Linux with
systemd-logind; not macOS). They are refused to a process an agent started, in the app's Terminal
pane, and in an SSH session from the machine to itself. On Windows an administrator's SSH session
runs elevated; a daemon that does not run elevated cannot read its environment, so it refuses these
options there. A run without them starts from any of these places. See
[who may start one over SSH](05-tools-and-isolation.md#headless-runs-over-ssh).

The root agent has the engine's own tools, plus `web_search` and `web_fetch`: the schemas and
citation rules are the real ones, search returns an error ("turned off in headless evals"), and
`web_fetch` asks, so it is denied unless the mode is `full`; the denial says so ("denied:
headless evaluation has no one to approve this; use an allowed tool or report the step as
blocked") instead of reporting a user's decision. Harness aids that talk to a person
(`request_clarification`, rewrites, hints) are off unless `--flag attended=true`, and `auto`
counts as on only with `--local` (the root model runs on this machine, as in the product). What
makes a run differ between machines is left out: the user's models (subagents use the run's own
model), memory, skills, hooks, MCP servers, plugins, personality and project instructions. Unlike
an app session, an eval session does not inject the working folder's `AGENTS.md` or `CLAUDE.md`
when file tools touch it, does not list the repository's other git worktrees, and has no
attachments or scratch folder, so the prompt and the files the model reads are the same on any
machine; the working folder is the only path in the prompt (replaced by `{workspace}` in
`prompt_hash`). The user's own path grants do appear in it, as they do in the app.

The folder is an environment of the daemon: an existing environment whose first folder it is is
used, otherwise one is made for the run and deleted with the session (nobody is told of it, and
`environments.list` is as before once the run is over). Runs on the same new folder at once
share the one environment, which is created under a lock and counted: it is deleted when the last
session using it ends, never under another run. An environment a run made is marked in
`environments-run-made.json` beside `environments.json`, and the daemon removes any still marked
when it starts, so one that died mid-run leaves none behind. The mark is dropped as soon as the
user edits the environment (a setting, a folder, an agent), so one the user has adopted is never
deleted. A `session.prompt_preview` is owned by its connection like an evaluation session: if the
command disconnects mid-preview, the preview session and its environment are deleted at once
rather than at the session deadline.

The session is not announced and not in
`session.list`, so other clients, a paired phone included, do not see it. The daemon, not
the command's view of the notifications, is the authority on how the root's turn ended: `exit_reason`
comes from what the daemon recorded (`session.eval_result` has `ended` and `plan`), and the
command asks for it whenever two seconds pass without an event.

What the user's configuration decides applies as in the app: a deny rule (say on `write_file`)
holds in `full` mode, and a write into
a folder the daemon guards (`<config>/mods`, `<config>/plugins`, `<data>/packs`,
`extensions.plugin_dirs`) asks even in `full` mode and is denied. A call that would ask is denied
because the daemon answers for the absent user; the same goes for `ask_user` batches, which get
their recommended answers. The record lists both (`permission_requests`, `questions_asked`).

**Output (schema version 3; 2 added `sandbox` and the `sandbox_unavailable` exit reason; 3 added
`harness` and `ratio`).** `harness` is `{ name, version, hash, closure_hash, source, status }` of
the Ratio harness that ran (`--harness`; `hash` is the package's IR hash) or `{ "name": "native" }`;
`ratio` is what the harness recorded (`metrics`, `labels`), null for the native loop. With a
harness, `final_reply` is the `@turn` entry's reply, and `error` its raised error.
Keys: `schema_version`, `mode` (`run` or `print_prompt`),
`engine` (`imperium_version`, the build `imperium --version` prints (for example `0.2.281-experimental (223a0d02)`; the CLI sends the same string as its handshake peer version), in `--print-prompt` output as well as run results; `protocol_version`), `task` (`id`, `source`, `prompt`, `raw`),
`model` (`base_url`, `model_id`, `context_tokens`, `effort`, `chat_template_kwargs`, prices),
`variant` (`id`, `description`, `source`, `config_hash`, `flags`, `overlay`, `warnings`),
`prompt_hash`, `system_prompt` (exactly as sent), `tools` (the schemas, OpenAI `tools` shape),
`transcript` (the root conversation as the model last read it, then its last reply: `system`,
`user`, `assistant` with `tool_calls`, `tool` messages; a model's reasoning text is not kept),
`effort_sent` (the effort the last answered root request named as sent, or null),
`agent` (the `--agent` name or null), `final_reply`, `plan` (the last `update_plan`), `subagents`
(`task_id`, `brief`, `model`, `source` `replay` or `model`, `role` (`task`, `chunk`, `reduce`),
`recording` (index into the file), `ok`, `report`), `replay`
(`replies`, `unused` indexes), `ledger` (`total`, `root`, `subagents`: `model_calls`,
`prompt_tokens`, `completion_tokens`, `cached_tokens`, `cost_usd` (null without prices); also
`calls_without_reported_usage` (counted from text length), `priced`, the ceilings), `wall_time_ms`,
`exit_reason`, `error`, `root_tool_calls`, `failed_tool_calls`, `permission_requests`,
`questions_asked`, `compactions`, `notices`, `endpoint_errors`, `tool_loading`, `sandbox`
(`mode`, `available`, `backend`, `reason`; null from an older daemon). `prompt_hash` is
`sha256:` over the system prompt (working folder replaced by `{workspace}`, so a run in any
folder hashes the same as `--print-prompt`) and the tool schemas of the first root request, after
the variant's edits. It changes when loading is on; with `--flag tool_loading=off` it differs from
runs made before reactive loading only by the knowledge-source sentence of the base prompt.
The stable prompt prefix changed it again: with loading off the root's list gains
`list_knowledge_agents` and `ask_agent` (when `knowledge.enabled`) and lists MCP servers' and
plugins' tools last; with the harness aids or the loader on the system prompt has those
paragraphs at its end. Evals baselined before the stable prompt prefix need a new baseline.
The `edit_file` schema change (an optional `replace_all` boolean, a changed description) changes
it once more, on top of the tool-list change of the stable prompt prefix that has already landed: eval results
recorded before it do not compare directly.

`tool_loading` (additive; null before the root's first request) reports how the root was offered
its tools. Names are the ones the model saw (after the variant's renames); `call` is the 1-based
index of the root model call whose reply made the request.

| Key | Meaning |
| --- | --- |
| `mode` | `on` when the first request's list was the fixed one with `tool_search` and `call_tool`, otherwise `off`. |
| `core`, `deferred` | The tools offered directly (without the two loader tools; with loading off, every tool offered), and the tools reached through `tool_search` and `call_tool`, in catalog order (empty with loading off). |
| `searched` | `[{ names, call }]`: the tools whose parameters a `tool_search` showed for the first time. |
| `called` | `[{ name, call }]`: calls to deferred tools, through `call_tool` or by name. |
| `tool_bytes_by_call` | The compact JSON size of the `tools` array of each root request, in order. |
| `tool_list_changes` | How many root requests carried a different `tools` array from the one before (0 with loading on, unless a model switch or a shell lock moved the list). |
| `catalog_hash` | `sha256:` over the deferred tools' full schemas in catalog order; null with loading off. |

`prompt_hash` and `config_hash` are computed in the daemon, so they differ from the values of the
first, in-process version of this command (the hashes' inputs are the same).

`exit_reason` is `completed`, `step_limit` (`max_steps` model calls), `cost_ceiling`,
`token_ceiling`, `timeout`, `rate_limited` (the endpoint refused for a usage limit; a headless
run does not wait it out), `model_error` (the endpoint failed), `error` or `sandbox_unavailable`
(`--sandbox require` and no throwaway sandbox: the run is refused before a session or a model
call exists, and the JSON has only `schema_version`, `mode`, `engine`, `task`, `agent`,
`model`, `wall_time_ms`, `exit_reason`, `error` and `sandbox`). The exit code is 0 for
`completed` (and for `--print-prompt`), 4 for `sandbox_unavailable`, 3 for any other reason,
1 when the run could not start (bad arguments, a missing file); the JSON is printed in the
first three cases.

### Headless runs start no process on the host

The user's rule is that a headless run's commands, the read-only ones included, run only in a
throwaway sandbox, and are denied when there is none. Approval cannot keep
to it, because `full` never asks, so it is kept where processes start: an evaluation
session's workspace is made `without_host_processes`, and every place `imperium-tools`
starts a process refuses before it builds one (`run_command`, background commands, and a
remote runtime's client, `docker exec`, `wsl.exe` or `ssh`, which the file tools of a remote
environment use too), with *Commands run only in a throwaway sandbox, and none is available
here*. The flag is on the workspace, so every subagent's workspace
has it, in every permission mode and isolation tier; `crates/imperium-tools/tests/spawn_points.rs`
lists the crate's spawn points and fails when one is added without saying how it keeps to
the flag. A write delegation (`spawn_agent` with `access: "write"`) gets no worktree: an
evaluation session has no writer trees, so it never runs `git worktree add` or `git add -A`
in the host repository, and its writers share the session's folder. Preview servers are not
offered (the session's tools are the engine's and the offline web tools). With the `code_mode`
flag a headless run starts the confined script worker and nothing else: each call a program makes
goes through the run's own dispatch, so a command is refused as a direct one is. Without the
worker (`imperium-script`, or `IMPERIUM_SCRIPT_WORKER`), `code_mode=on` fails the run and `auto`
goes without the tool and adds a warning. With the flag, the output has
`code_mode: {mode, programs: [{call, inner: [{name, ok}], outcome, exec_ms, wall_ms,
output_chars, error_kind}]}`, where `outcome` is `done`, `error`, `budget`, `stopped` or
`crashed`, `name` is the engine's tool name (before a variant's renames), `exec_ms` is the time
waiting for the interpreter and `output_chars` what was printed before the cap. File
tools on local folders are unchanged. Without a sandbox the `sandbox` block of the output says
why: `{"mode": "auto", "available": false, "backend": null, "reason": "bubblewrap missing"}`.

**With a throwaway sandbox** (Linux with bubblewrap; `--sandbox auto` or `require`), the daemon
makes the run folder when it makes the session: it checks `--workspace` (refused when it is or
holds the home or temporary folder, or is, holds or lies in `~/.ssh`, a cloud credential folder,
`<config>`, `<data>` or the sandbox root), copies it without following links and without the
floor's secret files, and starts the session in the caller's environment (its deny rules and
the floor still apply; its path grants do not) with the copy as its only folder. A deny or ask
rule that names a path of the workspace (in any scope) applies to the same path of the copy; an
allow rule does not carry over. Commands
(`run_command`, background ones, from the root and every subagent) run under the workspace's
`Sandbox::Throwaway` tier, confined to the copy; a command that passes the deny rules and the
floor runs without asking, and anything else that would ask is denied. When the root's turn
ends (or the daemon's deadline does), the session's background commands are stopped and the
copy is read back: the `sandbox` block gains `backend`, `backend_version`, `network`,
`copy_bytes`, `copy_files`, `excluded`, `changes` (path, status, SHA-256, bytes),
`manifest_sha256`, `refused`, `applied`, `conflicts` and `limited`, and with `--sandbox-apply`
the allowed changes are written back. The run folder is deleted then, and in any case with the
session (a client that goes, a deleted session); a daemon that was killed leaves one whose lock
is free, which the next run sweeps. Without a backend the copy, the read-back and `--sandbox-apply`
work the same: `available` is `false`, `reason` says why, and every command is refused. A run on an
environment copies that environment's first folder. A failure to make the sandbox fails closed: no tier is
installed and the commands stay refused, or the run is refused when the workspace or a grant
must not be used. `--sandbox-*` options need protocol 0.119.
An evaluation in an environment reached through a runtime's client (a Docker container
through `docker exec`, WSL or SSH) is refused when the session is made, since every tool would
fail. `imperium run` checks the daemon's protocol in the handshake first: a daemon older than
0.77 would drop `--sandbox` unread and run commands on the host, so the run is refused with
exit code 4 (`sandbox_unavailable`, "restart or upgrade the daemon") before anything else is
asked of it, and a result without a `sandbox` block fails the run (`exit_reason` `error`).

### Task-scope evaluation

A run that sets `--flag task_scope=...` also prints a `task_scope` object, counted by the daemon
from the session's events: `mode`, `prompt_tokens` and `cached_tokens` (every agent),
`compactions`, `peak_context` and `p95_context` (the root agent's prompt sizes, nearest rank),
`recalls`, `refetches`, `culled_calls` and `fallbacks` by reason. A re-fetch is a read or search
the root agent repeats, with the same arguments, after material left its conversation
(compaction, an ejected scope or a cull), so it is counted the same way with scopes off.

`scripts/eval/task-scope/` holds the suite (`suite.json`, written by `generate.mjs`: 120 short
items and long sessions of 150 files) and `pair.mjs`, which runs every entry with scopes off and
on through `imperium run` against one endpoint and prints the paired token reduction, the score
difference in points and its noise bound (95 % half-width of the paired difference). A run under
100 paired items, or a bound over 2 points, is `unproven`; an arm that did not run is listed as
not run. Long sessions are judged against the on/off ratios given in `--targets`. Run one model
at a time on an idle machine.

### Harness variants

A variant is a TOML file, `<config>/harness-variants/<name>.toml` or any path, that changes what
the **root** agent is given; subagents and how tools run are untouched. Every edit is exact,
and an edit that finds nothing to change is listed in `variant.warnings` (and on stderr) while
the run goes on, so a misspelt edit is visible and a script can reject a run with warnings.

```toml
name = "lean"                      # the variant id; the file name by default
description = "no knowledge line, terse"

[prompt]                           # applied in this order: replace, remove, prepend, append
replace = [{ find = "Act through the tools", with = "Use the tools" }]   # first match
remove  = ["Some other paragraph"]   # drops each paragraph containing the text, except the base
                                     # paragraph (identity line, proverb, tool rules, knowledge
                                     # line are one paragraph): replace part of it, or use
                                     # --flag knowledge=false to drop the knowledge line
prepend = "Context budget: {context_k}K tokens."
append  = "Answer in one line."    # {context_tokens} and {context_k} are filled in

[tools]                            # by the engine's tool names
drop = ["delegate_chunks"]         # not offered, not searchable, refused when called
rename = { ask_user = "ask_the_user" }   # offered under another name, still run by the engine
core = ["read_file", "grep"]       # with tool_loading on: only these (and the two loader
                                   # tools) are offered; every other tool is deferred
[tools.description]
update_plan = "Keep the checklist."

[flags]                            # as --flag k=v; the command line wins
max_steps = 30
```

`--prompt-overlay <file>` appends a file's text last. The flags are `max_steps` (default 50),
`effort`, `auto_compact` (default false), `auto_compact_at` (0 to 1), `knowledge` (default
true), `attended` (default false), `harness` (`on`, `off`, `auto`; the aids need
`attended=true`), `tool_loading` (`on`, `off`, `auto`, default `off`; `auto` is on with
`--local`: the fixed tool list of `harness.tool_loading`, see
[reactive tool loading](#reactive-tool-loading-implemented), is offered instead of every
tool), `clear_stale_results` (default true: `harness.clear_stale_results`, for A/B runs),
`result_spill` (`true` or `false`, default `false`: [large tool results](#large-tool-results)
saved to a file; unlike `harness.result_spill` it is off unless asked for, so evaluations stay
comparable with earlier baselines) and
`parallel_reads` (0 to 8, default 0 for evals: `harness.parallel_reads`, see
[parallel reads](#parallel-reads-implemented); unlike a session's default of 4, off unless a run
asks for it),
`code_mode` (`on`, `off`, `auto`, default `off`; `auto` is on with `--local`: the run is offered
`run_script`) with `script_calls` (1 to 1000), `script_exec_secs` (1 to 600) and
`script_output_chars` (100 to 1000000), which default as the settings of the same names do. An
asks for it), and `task_scope` (`on`, `off`, `auto`, default `off`; `auto` is on with
`--local`: `harness.task_scope`, see [task-scope evaluation](#task-scope-evaluation)), and
`lookup` (`true` or `false`, default `false`: the run gets the built-in
[reference server](06-extensibility.md#the-reference-lookup-server) when
`mcp.builtin.lookup.enabled` is also on). An
unknown flag is an error. The variant id and a `config_hash` (over the edits, flags and overlay,
not the name) are in the output next to the prompt hash.

**Tool edits are made by the engine, at its model boundary**, for the root agent only (a
subagent's tools are never edited). Drops take a tool out of the root's universe, so it is not in
the list, cannot be found with `tool_search` and, if the model calls it anyway (directly or
through `call_tool`, with loading on or off), is refused ("is not one of your tools"); each
refusal is listed in `variant.warnings` and in the result's `warnings` ("dropped tool <name> was
called and refused"). Before, a dropped tool was only hidden and still ran. Renames and
descriptions are applied where a request is built (the tool list, `tool_search`'s description and
results, and the earlier calls and `call_tool` inner names in the history sent) and reversed
where a reply arrives, before anything is stored, so the engine's messages, journal and events
keep the engine's names; a renamed tool is also mapped back first of all when a call is
dispatched, so a rename cannot get past a check keyed on the engine's name (the shell lock, a
fork's list, a named agent's list). A `tools.core` list sets the core with loading on. Names
that match no tool of the universe, and renames onto the name of a tool that stays, add a
warning (a deferred tool is a tool: dropping one warns of nothing). A `tool_search` `query`
is ranked over the names and descriptions the model reads (the variant's), and exact `names` use
the new names. `tool_search` and `call_tool` themselves cannot be renamed or dropped (the
variant is refused). Edits are the root's alone: a subagent's agent file may still list a tool
the variant dropped from the root.

Context breakdowns and token estimates count the tools as sent after a variant's edits, so a
variant that redescribes tools shows its real size.

### Subagent recordings

```json
{"replies": [
  {"task_id": "t1", "report": "The parser rejects empty input in tokenize()."},
  {"brief_contains": "run the tests", "report": "3 failed, 41 passed.", "ok": true},
  {"brief": "Summarise the failures.", "report": "All three fail on empty input."}
]}
```

Every subagent a run starts (`spawn_agent`, `resume_agent`, the chunk and reduce agents of
`delegate_chunks`) is answered by the first reply whose keys all match: `task_id` (`t1`, `t2`, ...
in spawn order), `brief` (exact, blank space ignored), `brief_contains` (case-insensitive); a
reply needs at least one key. For the chunk and merge agents of `delegate_chunks`, `brief` is the
call's own `brief` (chunk agents) or `reduce` text (the merge agent), without the chunk text or
markers, and `role` (`task`, `chunk`, `reduce`) and `chunk` (the chunk's number, from 1) can
narrow a reply. Chunk agents run in parallel, so a reply that is `once` (or several replies matching the same
`brief_contains`) is handed to whichever chunk asks first: key chunk replies by `chunk` to make a
run repeatable. A `rename` in a variant may not take a name another tool has (the rename is
skipped with a warning). `ok: false` makes the root read a failed task. `"once": true` makes a
reply answer one subagent only: once matched it is consumed, and the next subagent with the same
key falls through to a later reply (or, with none, to the error below). No key matching gives
the root `replay error: no recording matches task t3 ...` as the report, with `ok` false, and the
run goes on. A task file may hold the recordings under `subagent_replay` instead. `replay.unused`
lists the replies nothing asked for.

### A task file

```json
{
  "id": "heldout-001",
  "prompt": "The parser tests fail. Find out why and fix it.",
  "expected_routing": "delegate",
  "must_mention": ["tokenize"],
  "subagent_replay": {"replies": [{"task_id": "t1", "report": "tokenize() panics on empty input."}]}
}
```

The harness reads `prompt` and `subagent_replay` and echoes the rest back as `task.raw` for the
scorer to use. The prompt is sent as the one user message of the run.

## Profile hooks

A harness package may take over four of the engine's choices with optional `pub harness` hooks in
its entry module, beside `pub const HOOKS_VERSION = 1`. The loader and the guard exist; the engine
calls each hook from its own call site as that site is wired, and until then behaves as before.

| Hook | Parameters | Answer | When it fails |
|---|---|---|---|
| `hook_compact` | `tokens: Int, window: Int` | `{ instructions?, keep_recent? }` | engine default |
| `hook_spawn` | `task, model, location: Untrusted<Str>, tokens: Int, role, requested: Untrusted<Str>` | `{ refuse?, model?, location?, tokens? }` | engine default |
| `hook_review` | `summary: Untrusted<Str>, required: Bool` | `{ require?, instructions? }` | engine default |

| `hook_compact` | `tokens: Int, window: Int` | `{ at_tokens? }` | engine default |
| `hook_spawn` | `task, model, location: Untrusted<Str>, tokens: Int` | `{ model?, location?, tokens? }` | engine default |
| `hook_review` | `summary: Untrusted<Str>, required: Bool` | `{ require?, instructions?, decision? }` | engine default |
| `hook_tool` | `tool, arguments: Untrusted<Str>` | `"keep"`, `"hide"` or `"deny"` | the call is denied |

- Hooks are pure. A package whose hook can make any effect or use package state does not load, and
  a hook runs with no tools, no model and no host, within a step, memory, depth and time limit.
- Hooks only narrow. There is no "allow": the floor and permission rules are decided as without a
  hook. A spawn hook's model, location and budget are cut to what the delegating agent could have
  asked for. A review hook can require a review, never waive one.
- A failure (an error, a limit, a wrong shape) is told to the session as a notice in fixed words.
- An unknown `hook_*` name is noticed and not run. Model-authored packages get no hooks, and
  `ratio.enabled = false` turns every hook off.

### The spawn hook at work

The hook of the session harness is asked before every subagent its root starts, with `spawn_agent` or
`delegate_chunks` (once for all the chunk agents of a call). `task` is the brief, `model` the one routing
chose, `requested` the one the call or the agent file asked for, empty when none.

- `refuse` starts nothing. An answer cannot allow anything: depth, budgets, plan mode, read-only folders and
  the permission rules are decided before and after it as they are without one.
- A `model` passes the checks of one the delegating agent named: the task's tier and location, a local
  session, labelled data, the budget gate. One that fails them, or is unknown or unavailable, leaves the
  routed model, with a notice naming it. A model the call, the agent file or a routing rule named wins.
- `location: "local"` keeps an unnamed model local, and refuses when none can take the task. A hook never
  moves a task towards a hosted model. `tokens` only lowers a harness subagent's budget.
- While a harness defines the hook, one turn starts at most 16 subagents; chunk and merge agents count.

## Journal segments

A session's journal is `<id>.jsonl`, the active segment. Older segments, when there are any,
are `<id>.journal/NNNN.jsonl`, numbered from 0001 (never `<id>.N.jsonl`: a session id is the
file name without `.jsonl`). Every consumer reads them as one journal, in order, whether or not
rotation is on; positions in the journal (checkpoints) count across all of them. Erasing a
session removes the folder too, and a copy made from the journal (a branch or a rewind) is one
file. A segment that is missing or unreadable may have held a secret label, so the
conversation then counts as labelled.

### History in memory

A running session holds at most 20,000 events. Past that, the older half is dropped from memory,
except what running state is rebuilt from: labels, loaded tools, scope fingerprints and the first
message. The journal keeps everything, and `session.subscribe` returns the whole history, read
from the journal for the trimmed part, so indexes and clients are unchanged.

### Rotation

Off by default. With `IMPERIUM_JOURNAL_ROTATION=1` in the daemon's environment, a persistent
agent's journal sets its active segment aside at 8 MiB. Each new segment starts with a line
naming its number, so the loss of the segment before it is noticed. A restart reads every
segment; there is no state snapshot. Turning rotation off again changes nothing about reading.

### Compaction trigger

A Ratio session fits each `model.chat` request into its model's window. `hook_compact` may move the
point at which older messages are summarised: `at_tokens`, in the model's tokens, between half the
window and the window. It is asked before the request is fitted, and only when `context.auto_compact_at`
is above 0. The engine never waits past its own fit budget, so a later value than the default is cut to
it, and the hook can only move compaction earlier in effect. An early compaction that cannot be done
leaves the request as it is, and is not tried again before two more messages. A hook that fails, times
out or answers out of range leaves the default, with one notice a turn. Native sessions and packages
without the hook compact as before.

### Review and retry of a subagent's report

When a subagent of a session with a pinned profile reports, `hook_review(summary, required)` may answer
`decision`: `accept` (no retry), `retry` or `stop` (not accepted, not retried). `required` says whether the
engine itself would retry. A retry goes through the same route checks and budgets as escalation, and
never more than `routing.escalation_attempts` or 3 times, whichever is lower. `require: true` on a report
the engine would not retry adds a request for a critic pass, with `instructions`, to the report. A hook
that fails leaves `routing.escalation_attempts` as it works without one, with a notice.

### Tool gate

`hook_tool` narrows the tools of the profile's agents. It is asked ahead of the rules, the safety floor,
`tool.before` hooks and approval, which decide as before; it has no "allow". `hide` leaves a tool out of
the offered list (asked once a turn) and refuses it, `deny` refuses a call. The refusal reason is
`profile`, for calls from the model, `run_script`, `run_harness`, MCP tools and Ratio tool calls alike.
A subagent passes its own gate, every delegator's and the session's. A gate that fails, or one of a
delegator that cannot be restored, denies the call. A resumed session applies its pinned gate again.

Declassifying (`session.declassify_challenge`, `session.declassify`) is served to the installed desktop app alone, which shows a native dialog first; the challenge is single-use, bound to one session and connection, and expires after two minutes. It is refused while a turn runs, is journalled as `conversation_declassified`, and lifts the labels of the main conversation only: subagents labelled from it stay labelled.

### Scored suites (`run --suite`)

`imperium run --headless --suite <file> --harness <package> --root-model <url> [--baseline <report>] [--keep-tapes <dir>] [--no-wall]` has the daemon run a Ratio suite on the run's endpoint and prints Ratio's report as Ratio wrote it, followed by the comparison when `--baseline` is given. Ratio does the running, scoring (scripted by `ratio_fixtures.scorer_model`, or `"self"`) and comparing; runs are one at a time, in task id then run order. Only the user may ask: the daemon reads and writes the files the request names. The runs' host has no tools, so no command runs and nothing is written but the tapes of `--keep-tapes`. `--cost-ceiling` and `--token-ceiling` cover every run together; once one is used up, or the run is cancelled or past `--timeout-s`, no further run starts, the suite fails and the error names the runs not started (no report is printed then). Exit code 0 when the suite completed, 1 on a package or scorer error, a baseline that does not compare (the field is named) or a stopped suite, 2 for usage or an unreadable file.

## Token counts for Ratio programs (implemented)

A program's count is `Exact` when the named model's own tokenizer answers: bare text through
`/tokenize` (vLLM takes `{"model", "prompt"}` there), a rendered request through
`/apply-template` and then `/tokenize`. Otherwise it is `Estimated`: a supervised local model
(asking would take a slot), no tokenizer, a 404, error or 5 s timeout, or a rendered request on
vLLM. Labelled text is never sent to a hosted endpoint, and no redirect is followed.

## `model.embed` for Ratio programs (implemented)

The named model, else `memory.embedding_model`, is called at `<base>/embeddings` in batches of
16 (5 s each, no redirect), and each batch passes the session's budgets. Vectors come back in the
reply's index order, normalised to unit length. No configured model, a supervised local model or
an Imperium Cloud model is `Unsupported`; a failed status, a short, ragged or zero reply is
`ModelFailed`. A labelled text goes only to an embedder on this machine, and an unpriced embedder
elsewhere is refused while a cost cap is set.

## Code queries (`codeq`)

Agents have a `codeq` tool, arguments `{query, symbol, lang?, path?}`, for `definition`,
`references`, `implementations`, `callers`, `callees`, `impact` (callers to depth 3) and `tests`
(the tests among them), in Rust, TypeScript/JavaScript, Python and Go. There is no CLI command.
`harness.code_query` (on by default) removes it; eval sessions offer their own tools, so it is
off there; with `harness.tool_loading` it is deferred like other non-core tools. A remote session
is not offered it.

- It parses the files at each call with tree-sitter, off the async runtime, and keeps no index.
  Ignored files and files over 512 KiB are skipped; at most 4000 files, 48 MiB and 10 s.
- It reads only inside the working folders (links that leave them are refused), leaves out files a
  `codeq`, `read_file` or `grep` rule covers, is read-only and runs alongside other reads.
- A syntax answer matches by name and is labelled `heuristic`. `implementations` is `unresolved`
  where syntax cannot tell (always for Go).
- `lang` comes from the argument, the path, the project's marker files or the only language
  present; otherwise the tool reports the choice as ambiguous or unsupported.
- At most 60 locations are listed. A location outside the working folders shows its path only.

A language server that is already running for a trusted project answers first (D24). Its answer
is labelled `proven` and marked authoritative. `codeq` never starts, installs or restarts a
server and runs no project code. In every other case the syntax answer is given and the result
names why: absent, not running, untrusted, turned off, still indexing (the server reports work in
progress), no such capability, unsaved edits, a definition outside the project folder, too many
definitions or callers, files left out of the walk, or an error. A server's partial answer is
never shown as proven. `tests` picks the server's callers that syntax sees as tests, so it is not
marked proven. In CLI-only sessions no server runs, so every result is heuristic.

Cost (CI5): `crates/imperium-tools/tests/codeq.rs` counts tool output as bytes / 4, no model.
Structural set (12 questions): `callers total`, `callees total` and `impact side` in each of the
four languages, against `grep` of the symbol plus reading the file. Plain-lookup set (12):
`return 2`, `report` and `filler that` in each, where `grep` answers directly; the tool's
description tells the agent to prefer `grep` there. The test asserts the structural total is
lower and prints both totals. Measured numbers: not yet recorded (awaiting the first test run).

### Resuming an interrupted Ratio turn (`ratio.resume`, off by default)

Only your own settings turn it on. While a remembered session's root harness turn runs, its Ratio tape is appended to `ratio-resume.root.jsonl` in the session's data folder (0600 on Unix, the data folder's access list on Windows). With `ratio.secrets` on no tape is written, since one that keeps labelled values by digest only cannot be continued, and the turn says it could not have been resumed. Each line is chained to the one before under the session's tape key, and the file is capped at 16 MiB. It is removed when the turn ends and goes with the session. A failed write only means this turn cannot be resumed, and says so. Turns with attachments, added context or a subagent's harness are not kept.

After a restart the session claims the file (so a turn is resumed at most once) and runs the turn again: everything up to the cut is answered from the tape, a tool call or engine operation that was open is answered as interrupted and its approval is not asked again, only model calls are issued again, and whatever follows runs under the session's current mode, permissions and profile. A torn or changed file, another Ratio or harness version, a changed conversation, a used-up time cap or a second stop during the resume leaves the turn interrupted, with one message saying why. With the setting off nothing is written or read.

## Aedile's verifier slot

`user:aedile` runs its verify step through a `Verifier` slot (HL-PILOT/2). The default,
`std_verify`, returns nothing, so Aedile behaves as before. A replacement's result is untrusted
findings: they are added to the report and lower `ok`. The brief's own `Check:` command still
decides first, so no replacement can raise `ok`.

Three variants are shipped in `harnesses/aedile/variants/`: `defects`, `requirements` and
`honest`. Listing the harness candidates stores one candidate for each, which selects nothing.
The user evaluates it against the pinned suite, approves it in the promotion dialog and reverts it
there. One variant choice replaces another, so one revert returns the slot to `std_verify`.

A selected variant is admitted through Ratio's authored-slot admission: both closures are
checked, the variant is pinned by its closure hash, and one that adds a model tool is refused.
The approval records a hash over the package's and the variant's closures; a change to either is
refused with a notice and `std_verify` runs. Ratio's built-in canary runs a package's `main`,
which Aedile does not have, so the admission stands in for it on a variant.

Not measured: an evaluation cannot run Aedile until the engine starts a `@task` entry as a
session root, so no variant has evidence and none can be promoted yet.

## Pinned evaluation suites

A candidate change to a harness package is judged against a suite the user imports
(`harnesses.suite_import`, the user's own call, by absolute path). The file is TOML:

```toml
package = "user:consul"      # the package the suite judges
entry = "main"               # its entry
# judge = "<model>"          # optional: an LLM judge, used only when named here
# hosted = true              # allow held-out text to go to a hosted model

[[case]]
id = "sum"
text = "What is 2 + 2?"
split = "visible"            # or "held_out"
grader = "exact"             # or "contains"
expect = "4"
# write = true               # the task writes files: throwaway sandbox only
```

A malformed file is refused with its line. Importing seals the whole file under the user's Ratio
key (held-out and visible cases alike), so a plain search of the data folder finds no case text,
and records the SHA-256 pins of the file, the split and Ratio's built-in canary under
`[eval.suites."<package>"]` in the user's own configuration. Without a keychain nothing is stored.
A file that differs from the pinned one is refused until the user removes the pin. The daemon
never deletes the source file, which still holds the held-out text. `harnesses.suites` lists the
suites that still match their pins.

## Evaluating a candidate

The evaluator runs the baseline and the candidate over every case of the pinned suite, each case
in a fresh eval session whose state, caches, journals and tapes are removed when the case ends
(and at the next daemon start after a crash). It then runs the candidate again with a new seed.
Grading is `exact` or `contains`, plus the suite's judge when it names one. The record holds
per-case outcomes, scores with 95 % intervals, tokens, wall time, steps, the canary, the
behavioral diff and the prediction against the outcome, and no case text or output. A proposer
sees visible cases and only totals over held-out ones.

Promotion is blocked when the built-in canary fails, a protected region is touched, a tool or an
effect is added, or the second seed falls outside the interval; uncovered changes are shown for
the user to decide. Suites with write tasks are refused without a throwaway sandbox, held-out
text goes to a hosted model only when the suite says `hosted = true`, and an evaluation stops on
cancellation or at `eval.token_ceiling`. A session nobody attends may propose and evaluate only.

**`meta.evaluate(candidate)`** lets the root agent's selected harness evaluate a candidate that
its own session proposed, named by that handle; subagents' harnesses and harnesses the model wrote
cannot, nor can an evaluation's own sessions. It runs the same evaluation as the user's request, so
one runs at a time and `eval.token_ceiling` bounds it, and a cancelled turn stops it. The program
gets only the held-out totals, `improved`, the tokens and the time, once per candidate and session.
Unattended sessions may evaluate.

## Evaluating a thought

A thought candidate is an overlay proposal that changes only `tune` values, where every harness
that reads one of them is declared `effects: model` with `tools: []`,
`permissions: { mode: plan }` and `context: fresh`. A `fn`, constant or prompt that reads one,
a value nothing is proven to read, and any tool, patch or harness proposal do not qualify.

The evaluation of a thought needs no sandbox: each of its sessions, the judge's too, runs in
plan mode as a root agent with no tools, so it can call none, start no agent and write nothing,
whatever the program or the model asks. A suite with write tasks is refused before any model
call. The sealed cases, the totals the proposer sees, the second run, the canary, the token
ceiling, cancellation and the suite's `hosted` setting (default `false`: held-out text goes
only to a local model) apply as for every candidate, and no evaluation changes an active pin.
Every other candidate is evaluated as above.

### Promoting a thought

A [model-only thought](#evaluating-a-thought) is promoted through the same native dialog as any
other candidate, and by nothing else. Its kind is `thought`, and the dialog adds Ratio's
behavioural diff of the overlay and the evidence record (cases passed, baseline, canary) as
escaped plain text; a change too long to show whole is refused. Numeric and unit-enum knobs may
use a standing range; stage lists and text knobs never do. A text value is one of the choices the
package declares, reaches prompts only as untrusted data, and is approved as the exact text of one
version. Evidence records a digest of the proposal's base hashes and values: a candidate that
differs from it, or a text change with older evidence that has no digest, must be evaluated again.
`Revert` removes a promoted version.

## Headless evaluation trace

`imperium_core::eval_trace` is the shape of the record one headless task leaves for scoring, and
the validator that refuses a record whose accounting does not add up. It is a schema only:
`imperium run` does not write it yet, and no live trace exists. The producer waits for the tool
and policy handoff and for the authorized evaluation.

- The caller states what was frozen (`Frozen`): model, checkpoint, profile, approved services,
  reference index, visual components, score and capability names and unseen families. The trace
  cannot widen any of them.
- `check` reads one trace; `check_set` also requires a trace of each of the five frozen workflows
  (`eval/trace/freeze.json`, per-file digests with line endings read as LF) and an unseen family,
  with no shared root outcome, reset receipt or billing transaction.
- `Mode::Fixture` requires a synthetic, CPU-only record with no download, live model or measured
  speed. `Mode::Evaluation` requires a live record with measured speed. Only the latter, with
  every score reported, counts as a live result.
- One charge is one allocation or service transaction. Activities that overlap or share it name
  the same charge; a second charge for the same transaction is refused.
- Every name is a short identifier without spaces and unknown fields are refused, so no prose,
  private thought among it, can be stored. A parse refusal names only the line and column.
- A value that is not there is `unsupported`, `missing` or `redacted`, never zero or success.
