# Report inbox

Role: shared. Lane: claude. Details for the report inbox that `result-gate.mjs`, `lesson-capture.mjs`, `subagent-start.mjs`, `session-start.mjs` and `scripts/inbox.mjs` share, listed in [the hooks README](README.md).

## Why

Claude Code injects only a subagent's final hand-back message into root's context (the `SubagentHandback` message, or the last assistant message when the leaf ends without one). Doctrine controls that message, so a leaf writes its full report to a file and hands back a pointer line of about 200 bytes. The host-neutral contract is the [pointer hand-back](../templates/subagent-result.md#pointer-hand-back); this file covers the Claude Code mechanics.

## Location

- Inbox: `${CLAUDE_PLUGIN_DATA}/inbox/<session_id>/`, else `~/.claude/plugins/data/doctrine-imperium-doctrine/inbox/<session_id>/`, the same data folder as `context/<session_id>.md` and `lesson-candidates.jsonl`. The session id is the root session's; subagent hook inputs carry it too, so root and its leaves share one inbox. The id passes through `safeSegment` (characters outside `A-Za-z0-9._-` become `_`).
- Result file: `<inbox>/<task-id>.r<N>.md` directly in the inbox (the pointer task ID through `safeSegment`, `N` from 1). The pointer task ID (`pointerTaskId`) collapses whitespace, turns `|` into `/` and cuts at 120 characters, so any task ID round-trips through the line, the file name and the consistency check.
- How leaves learn the path: `subagent-start.mjs` derives it from the hook input's `session_id` and names it in the header it injects into every `doctrine:` agent. Doctrine dispatches leaves only as `doctrine:` agents (host adapter, Generic agent types), so this reaches every leaf without root copying a path into each brief; a path in the brief template would need root to know its own session id, which the host does not give it in plain context. The gate's deny reasons also name the inbox, so a leaf that missed the header learns it on its first try.
- How root learns it: the SessionStart persona part adds `Report inbox (leaf result files) for this session: <inbox>/; rollup: node <plugin root>/scripts/inbox.mjs --session <session_id>`.

## Gate behaviour

`result-gate.mjs` treats a hand-back that starts with `RESULT ` and holds no fenced block as a pointer (`scripts/hooks/lib/report-inbox.mjs`):

- The line must be a single line of at most 400 characters matching `RESULT <task_id> | <status> | <passed>/<total> pass | <file>[ | open: <excerpt>]`, the excerpt at most 120 characters.
- The file must be an absolute path directly in this session's inbox (no subfolder, which the rollup would not list, and no `.` or `..` segment on any OS, since Windows resolves them lexically and POSIX through the real folders), named `<safeSegment(task_id)>.r<N>.md`, at most 64 KiB, and hold a valid `doctrine-result/1` block as its last fenced json block after at most 6,000 characters of prose.
- Task ID (in pointer form), status and pass counts must match the block, and `open:` must be present exactly when a verdict is false or null or the status is `blocked`.
- Fail closed and visible: a bad pointer (missing, unreadable or invalid file included) is denied with the problem, the inbox path and the line format, up to `POINTER_MAX_DENIALS` (3) times per agent; the third reason also offers the inline report or the `INVALID ` prefix. The fourth try writes an INVALID stub (`writeInvalidStub`: the task's next round file, or `invalid-<agent_id>` when the line names no task, holding the errors and no result block), so the rollup shows the task as INVALID, and is denied with a request for the `INVALID ` prefix, so the marker reaches root. A line with the prefix passes at once (stub written if not yet). The stub's path is kept in the agent's gate state; when a later pointer from that agent passes (the leaf fixed its file), the stub is renamed to `<name>.superseded`, which the rollup skips, so it no longer shadows the valid result (not when the valid file is the stub's own path, which the leaf overwrote). After `MARK_MAX_DENIALS` (2) more denials the line passes anyway, still recorded; every give-up is logged to `gate-misses.jsonl` with `via: "pointer"`, so a leaf is never stuck unable to return.
- A refused pointer gets the exact line to send only to repair its form (excerpt missing, extra or too long, trailing text): its first line parses, its path is a valid result file directly in the inbox, named for and holding the line's task ID uncut, the file's status and pass counts equal the line's, the file was written after this agent started (recorded at `SubagentStart`, else the transcript's birth time; unknown start: no line), and no later round exists (names compared without case; the agent's own INVALID stub does not count). Acceptance is weaker: a line that matches a result file in the inbox passes even when an earlier agent wrote that file. A refusal writes no result file, and no line is derived from an inline report or a name in prose. Every other format refusal carries the minimal block and the line form, which the `SubagentStart` text also shows. The resent line is checked like any other.
- On `SubagentStop`, a leaf with no result block (nor a fenced json block with `verdicts`) whose transcript shows an accepted `StructuredOutput` call after its last user text message passes: its caller reads that call, and a block would be a second format.
- A valid inline report is saved to the next free round file and denied once with the exact pointer line to resend; the resent pointer then passes. If saving fails, or the agent's single inline denial was already used, the inline report goes through (and is saved when possible), as before the inbox.
- Every reader of a result block reads a string `next_action` as root's action and a string `gaps` as a list; a string lesson is refused. A refusal of an invalid block shows a filled block that passes.
- [Hand-over](../templates/handover.md) (`lib/handover.mjs`): a `blocked` result without a `handover`, or one with a `handover` that does not fit its schema or exceeds 8,000 characters, is denied once with what a successor would miss; the resent report passes unchanged, and the rollup lists the gaps.
- SubagentStop (no hand-back): a final message that is a pointer is checked the same way and blocked at most once, and an invalid or `INVALID`-marked one left standing gets the INVALID stub; a valid inline final message is saved for the rollup and still reaches root in full.
- `lesson-capture.mjs` reads a pointer's lessons from its file after the same check; a pointer whose file is missing or invalid, or one marked `INVALID`, yields nothing.
- Fallback for a leaf that cannot write to plugin data: the full inline report, which the gate saves for it.

The pointer form needs no `updatedInput` support from the host (an untested route for rewriting the hand-back in the hook).

## Rollup

`node scripts/inbox.mjs (--session <id> | --dir <path>) [--open] [--since] [--peek] [--json]` prints one line per task (its newest round): `* <task> r<N> | <status> | <passed>/<total> pass[, k false][, k null] | next: <owner>: <action> | <file>`, then indented `open:` lines for each false or null verdict, a blocked status or an invalid file. `*` marks files changed since the last look, kept in `<inbox>/.last-look` and moved on each run unless `--peek`; `--since` shows only those, `--open` only tasks with open items. Exit 0, also for a missing inbox; 2 on a usage error.

`--findings <task-id>` lists the findings of that task's newest round, one line per id: `<id> | [severity |] <title> | at <locator>`. Ids come from the block's `findings` array when present (`F<n>` as written), else `V<n>` for each verdict not passed; a file with no result block lists its prose headings or list items that start `F<n>`, `D<n>` or `R<n>` (the first occurrence of each id, with the first `path:line` in its lines as locator). `--pointer <line>` compares the leaf's pointer with the same file (task, status, counts, the open excerpt, the path) and prints each difference; exit 1 when one differs. `--details` also prints the text of the block's optional `details` file, which is opened only with this flag; a named file that cannot be read exits 1. `--json` prints the same as JSON. Nothing is accepted by the script.

## Retention

Inbox files live in plugin data, are never committed and are not cleaned automatically yet; delete old session folders by hand.
