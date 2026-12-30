# Plan review hooks

Role: shared. Lane: claude. Load when: changing or diagnosing the plan review reminder or the open-point note.

Both are inert with a plan tool that has no `review` command. Every command and JSON form they use is in `review-tool.mjs` under `scripts/hooks/lib/`.

## Reminder

`scripts/hooks/plan-review.mjs`, Stop, Claude Code main session. It reads the plans named by `--plan` in the session's own `plan.mjs` commands (at most three; a value held in a shell variable is not read). Once per set of demands (a set already named is not named again when it is closed without a critic) it names the session's nodes that are not closed, or closed with no dispatch carrying their demand. It is silent for subagents, other sessions' nodes, review switched off and on any error. Codex has no reminder.

## Open points

`result-gate.mjs` tells an implementer whose brief names a plan claim, once, which `gaps` and hand-over `open` entries it did not record with `update --open`: at `SubagentHandback`, at `SubagentStop` when its report is the last message, and at `StructuredOutput` (workflow leaves; the deny there is not yet seen on a real host).
