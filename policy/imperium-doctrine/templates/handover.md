# Hand-over of unfinished work

Role: shared. Lane: core. Load when: you stop before your work is done (limit, block, interruption), or you continue another agent's work.

A successor re-reads what you do not write down. Put the fenced `handover` object in the result block of the [result record](subagent-result.md) (`"handover": {...}`); it must match [`handover.schema.json`](handover.schema.json) (`doctrine-handover/1`). A host hook names what is missing once; it never blocks a second time.

## Core

Required: `schema`, `task`, `profile`, `stop`, `state`, `done`, `open`, `next`, `unchecked`, and your [part](#parts). Arrays may be empty. Every word is read again: facts only, no chat text, no secrets.

- `stop`: `reason` `limit | blocked | interrupted | error`, `detail`; `blocked` needs `resume_when`, the condition without which continuing only repeats the stop. A tool-call limit is reason `limit`, even though the result status is `blocked`; use reason `blocked` only when a fresh agent would hit the same stop.
- `state`: `uncommitted` files (`[]` when clean), `branch`, `worktree`, full 40-hex `sha`, `compiles` `yes | no | unrun`, `pushed`, `pr`.
- `done`: `{item, ref}`, one line each, the evidence as a SHA, `path:line` or command.
- `open`: `{item, do, at}` in order. `next`: the very next step, a file or command.
- Under a [plan claim](../guides/plan-claim.md), also record each `open` item on your node with `update --open` before the claim ends, where the plan tool has it.
- `map`: `path:lines - what is there`, including the spec and plan lines you read, so nobody searches again.
- `decisions` `{what, why}`, `dead_ends`, `traps`, `running` (processes, leases, temporary folders), `unchecked` (limits of what you checked), `round` (1, then up by one).

## Continuing

Trust these facts. Check `state.sha` with `git rev-parse HEAD` and the uncommitted files with `git status`, then start at `next`; do not survey again. If `stop.resume_when` is not met, return it at once. When you stop too, add to this hand-over instead of starting a new one: raise `round`, keep decisions, dead ends and traps that still hold, and shrink finished items to one line of `done`.

## Parts

`part` holds the fields of your profile; `?` marks an optional one. Writers (`implementer`, `tester`, `documenter`) also need `state.branch` and `state.sha`; an `implementer` also needs `map`.

- `analyst`: `data` {path, version}, `calculations` {path, result}, `assumptions`?.
- `architect`: `options` {name, verdict}, `leaning`, `constraints`?.
- `auditor`, `critic`: `covered`, `uncovered`, `candidates` {claim, proof `proven | suspected | refuted`, at}.
- `debugger`: `reproduction`, `ruled_out` {hypothesis, by}, `hypothesis` (the current one).
- `documenter`: `updated`, `pending` {path, why}, `source_revision`?.
- `explorer`: `read`, `claims` {claim, support}, `questions`.
- `implementer`: `acceptance` {check, state `met | partial | open`, code?, test?}, `half_done` (edits begun and not finished), `interfaces`? (names and shapes others rely on), `conflicts`?.
- `innovator`: `ideas` {name, tier, status}, `unexplored`.
- `inspector`: `inspected` {artifact, range, verdict}, `remaining`.
- `model-scout`: `measured` {model, result}, `downloads`?.
- `navigator`: `app` (how it runs: URL or command), `journeys` {journey, verdict `pass | fail | partial | unrun`, evidence?}.
- `researcher`: `sources` {ref, supports}, `questions`, `rejected`?.
- `tester`: `tests` {name, state `passing | failing as expected | failing | unrun`}, `uncovered`, `run`?.
- `validator`: `checks` {check, result `pass | fail | unrun`, how}.

## Example

```json
{
  "schema": "doctrine-handover/1", "task": "EXPORT/2 CSV export", "profile": "implementer", "round": 1,
  "stop": { "reason": "limit" },
  "state": { "branch": "node/export-csv", "worktree": "worktrees/export-csv", "sha": "4f2c9a1e7b3d5c8a0f6e2d4b9c1a7e5f3b8d0c2a", "uncommitted": ["src/export/csv.rs"], "compiles": "unrun", "pushed": false },
  "done": [{ "item": "writer for flat rows", "ref": "4f2c9a1 src/export/csv.rs:20-88" }],
  "open": [{ "item": "quote embedded newlines", "do": "extend escape() and add the test", "at": "src/export/csv.rs:91" }],
  "next": "Finish escape() at src/export/csv.rs:91, then run its test.",
  "map": ["docs/plans/export.md:40-63 - node spec", "src/cli/export.rs:12 - caller to wire"],
  "decisions": [{ "what": "CRLF line ends", "why": "RFC 4180, the spec names it" }],
  "dead_ends": ["serde-based writer: cannot keep column order"],
  "unchecked": ["nothing compiled yet"],
  "part": {
    "acceptance": [{ "check": "quotes round-trip", "state": "partial", "code": "src/export/csv.rs:91", "test": "tests/export.rs:quoting" }],
    "half_done": ["escape() handles quotes, not newlines"],
    "interfaces": ["export::write_csv(rows, out) -> Result<()>"]
  }
}
```
