# Subagent result record

Role: shared. Lane: core. Load when: returning a result or choosing a result form.

Owns result fields; leaves return them under the [leaf return](../workflows/AGENTS.leaf.md#execution-and-return), and root chooses compact or expanded under coordination (skill `doctrine:dispatch`).

Lifecycle values: `in progress | ready for review | accepted | blocked | cancelled`. A leaf returns only `ready for review` or `blocked`; root alone records `accepted`.

## Compact schema

A result is the fenced `json` block, last in the report, after the prose (link deliverables, do not copy them). The block must match [`subagent-result.schema.json`](subagent-result.schema.json) (id `doctrine-result/1`); a host hook validates it. Logs go in a `details` file, which root opens only on need.

The prose states the changes, the tested revision and, if work stopped early, where writes stopped; for an owned worktree, the handoff gate (`doctrine:worktrees`) evidence and, if retained, its path, cleanup owner and condition.

Fields (required unless optional; see the [example](#example)):

- `schema`: the constant `doctrine-result/1`.
- `task_id`: the assigned task ID.
- `status`: `ready for review` or `blocked`.
- `verdicts`: one `{goal, pass, evidence}` per assigned goal or check (at least one); `pass` is `true`, `false` or `null` (unverified); `evidence` names the check, exit status and decisive output or locator, seen failing.
- `commits`: commit SHAs (7 to 40 hex characters); `[]` for read-only work.
- `paths`: artifact paths changed or produced.
- `next_action`: `{action, owner}` with `owner` one of `root`, `leaf`, `user`, `none`.
- `lessons`: at most 5 `{trigger, lesson, evidence?}` (up to 200, 500 and 300 characters); `[]` when none. Only reusable lessons; these become lesson candidates.
- `loading` (optional): the loading checkpoint, one string.
- `gaps` (optional): later reads, coverage gaps, material limitations.
- `processes` (optional): processes still running, with ID and who stops them.
- `details` (optional): absolute path of a file holding longer evidence, logs or expanded fields, outside the deliverables; root reads it only when a verdict, gap or acceptance check needs it.

## Example

```json
{
  "schema": "doctrine-result/1",
  "task_id": "N4",
  "status": "ready for review",
  "verdicts": [
    { "goal": "Template example validates against the schema", "pass": true, "evidence": "node check, exit 0" },
    { "goal": "Links resolve", "pass": null, "evidence": "not run; no checker yet" }
  ],
  "commits": ["a1b2c3d"],
  "paths": ["templates/subagent-result.md"],
  "next_action": { "action": "Review and merge", "owner": "root" },
  "lessons": [
    { "trigger": "Editing a template that other files link into", "lesson": "Grep inbound links before renaming headings.", "evidence": "grep over repo" }
  ],
  "loading": "manifest owners loaded; no extra reads",
  "gaps": [],
  "processes": []
}
```

## Unfinished work

A result that stops before its work is done carries `handover` (optional for the schema): the object of the [hand-over](handover.md).

## Pointer hand-back

Root's context receives only the final hand-back message, so the report lives in a file and the message points at it.

- Pointer task ID: the task ID with whitespace runs made one space, `|` made `/`, cut to 120 characters (ending `...`); the file name and the line use this form.
- Result file: one per task ID and round, `<inbox>/<task-id>.r<N>.md` directly in the inbox, where `<inbox>` is the session's report inbox the host names, `<task-id>` is the pointer task ID with every character outside `A-Za-z0-9._-` replaced by `_` (`N4/fix` becomes `N4_fix`), and `N` starts at 1 and takes the next unused number when the same task hands back again. It holds the whole report: prose of at most 6,000 characters, then the block last.
- Pointer (`doctrine-ref/1`): the whole hand-back is one line of at most 400 characters, `RESULT <task_id> | <status> | <passed>/<total> pass | <absolute file path>`. Append ` | open: <excerpt>` (at most 120 characters: the first false or null verdict's goal with `(false)` or `(null)`, else `blocked: <next action>`) exactly when a verdict is false or null or the status is `blocked`. Task ID, status and counts must match the file.
- Example: `RESULT N4 | ready for review | 1/2 pass | <inbox>/N4.r1.md | open: Links resolve (null)`.
- Fallbacks: a leaf that cannot write the file, or a host without an inbox, takes the report inline, with at most 150 words (1,200 characters) of prose. A leaf that cannot make its file valid prefixes the line with `INVALID `; the host records the task as INVALID, and root never accepts it. An assigned record still holds state notes; the result file is the hand-back.

## Expanded schema

For expanded handoffs, also load [additional fields](subagent-result-expanded.md).
