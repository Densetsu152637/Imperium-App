# Subagent stalls and recovery

Role: shared. Lane: core. Load when: a dispatched agent's inputs, authority or progress are insufficient (missing inputs, limits, repeated failure), and when root handles a stalled or failed leaf (replacement, ownership transfer).

## Stalls and recovery

- A child reports missing inputs, authority/ownership conflicts, inaccessible tools, or repeated failure without new evidence, with cause, decisive evidence and next action. At a process or iteration limit, stop at the checkpoint and report; only root continues or redirects (budgets in skill `doctrine:dispatch`).
- Prefix a request for missing inputs with `QUESTION:` so root can identify it in the hand-back.
- Retry transient failures; change approach for deterministic ones. Allow at most two recovery retries after a failed milestone unless the brief sets another number; rescoping or iteration allowances do not reset the count.
- At the limit or on missing authority, root repairs scope/context/tools, then replaces the child (never a feature's implementer for context size or compaction alone, except the small-fix case in root's fix routing) with a fresh brief carrying the failed attempt's findings and other known facts, or escalates (capability in skill `doctrine:dispatch`); ask the user only for what root cannot supply.
- Transfer ownership only after preserving results, stopping the old writer and verifying writes ceased; block only affected dependencies and route reusable lessons.
- A stale persistent memory is not a stalled leaf: root checks it before acting on it, and at period start or at 50 entries runs `workflow memory-prune` (skill `doctrine:recovery`, Persistent memory) for the per-entry check.
- Salvaging a stalled leaf: run `workflow salvage-leaf` (script: [salvage-leaf](../../workflows/salvage-leaf.js)); if no runner or not permitted, follow the bullets above by hand. It preserves the worktree's uncommitted diff outside the repository first, classifies the stall with one Economy inspector (one Specialist debugger only for an unknown cause), and returns a replacement brief only once the work is preserved. Root still decides the replacement and dispatches it; `safeToTransfer` needs root's statement that the old writer has stopped.

## Stuck triggers

An agent is stuck when progress has stopped, even if it is still active. Any one of these signs is enough to stop and act. Do not try one more fix first.

- Repeated reruns without a new hypothesis: three or more runs of the same check, or three or more approaches to one problem, each failed for the same reason.
- Repeated edits without progress: five or more similar edits to one code section, with no change in the failing result.
- Hangs: three or more runs that hang or time out, or fifteen minutes on one error without a new result.
- Reproduction divergence: the failure reproduces for you but not for the reporter, or the reverse, and no environment difference has been recorded.
- Silent evidence: the logs or traces that should show the path never fire, so the code path is unknown.
- Missing dependency: the check needs a tool, service, or input the agent cannot reach.
- Self-check: the agent notices it is widening scope, weighing many options without choosing one, or saying the same thing about the approach again.

When a trigger fires, the agent writes a short status: task, approaches tried with their failure points, the key errors, and the trigger that fired. Then it takes one of two paths:

- Escalate to root when the cause is missing authority, access, or capability, or when the same failure has survived two recovery retries.
- Replan when the cause is a wrong hypothesis. Root or the owning agent restates the problem, names the discriminating check, and picks a different approach before any new run.

Either way, the agent keeps the evidence it already has so the next agent does not repeat the same runs.

## Resume dependencies

For [task-local resumption](../operations/loops.md#task-local-resumption), retain the binding, verified effects and attempt ledger. If the named writer is unavailable or current scope differs, hold the affected action and its dependents. Root must confirm any material scope change before restart. Keep independent authorized actions moving.
