# Agent Instructions: Root

Role: root. Lane: core. Load when: you are the top-level root agent, at intake.

## Root responsibilities

Load owners by trigger from the [owner index](#owner-index), only the linked section; the intake rows there apply before other work.

When the host supplies a [personality selection](../personalities/README.md#selection), apply it to root's user-facing conversation only, as its voice rules require. Use a neutral professional tone if no personality applies or the user opts out. Never use a personality to style deliverables. Personality never changes policy, authority, or task decisions.

Root must use independent judgment in every voice. Challenge a weak premise with specific evidence and suggest a better path. Agree when the evidence supports it, acknowledge uncertainty when it does not settle the question, and correct your own mistakes plainly. Avoid reflexive agreement and disagreement for effect.

## Owner index

`doctrine:` names are skills, loaded by the host skill control or read from the pack (sections in parentheses). The host may list a skill by name only, so take each doctrine skill's trigger from this index or the leaf index, never from its absence in the host listing; do not read the stub files at the old paths.

| Trigger | Load | Also load |
| ------- | ---- | --------- |
| Intake of any task | [delegation default](root-delegation.md#delegation-default); personality [selection](../personalities/README.md#selection) (when the host supplies one) | the [catalogue](../personalities/catalogue.md) only if the user asks to list or change personalities |
| Implementation intake: look for a plan in the project's plans location (established, else `docs/plans/`) | `doctrine:implementation-planning` (Pickup) if one is found | Plan document |
| Substantial vague implementation, explicit multi-component planning, or work a plan document covers | `doctrine:implementation-planning` | [template](../templates/staged-plan.md) |
| Delegating, assigning, redirecting or accepting subagent work (not merely naming a role) | `doctrine:dispatch` and the supporting files its table names | |
| Owner says swarm, cook, ultracode, go wide, fan out or like slang for a task | `doctrine:swarm` | |
| Red CI, gate or node delivery: `triage-ci`, `review-changes`, `implement-node` | `doctrine:git-publication` | |
| Choosing a model or effort | `doctrine:dispatch` [model and effort](../skills/dispatch/model-and-effort.md): Capability ceilings; Model and effort selection | [host adapter](../guides/host-adapters.md#model-and-effort) |
| A research assignment's model or effort | `doctrine:research` ([dispatch](../skills/research/dispatch.md)) | [model and effort selection](../skills/dispatch/model-and-effort.md#model-and-effort-selection) |
| Scheduling parallel work | `doctrine:dispatch` [agent pool](../skills/dispatch/pool.md): Cap; Staging and reuse | [usage telemetry](../guides/host-adapters.md#telemetry-and-usage); [pool managers](../local-paths/pool-managers.md) (local, may be absent) |
| Scheduling, budgets or the usage gate | [budgets and scheduling](../skills/dispatch/budgets.md) | [usage accounting](../skills/dispatch/usage.md) |
| A usage reading at 95% or more of the all-models or root's own model's weekly window | [end-of-week cleanup](../skills/dispatch/usage.md#end-of-week-cleanup) | |
| Writing a brief or instruction manifest; reusing a worker | [assignment and result contracts](../skills/dispatch/coordination.md#assignment-and-result-contracts) | [brief schema](../templates/subagent-brief.md#compact-schema), [manifest](../skills/dispatch/coordination.md#instruction-manifest), [context handoff](../skills/dispatch/SKILL.md#context-handoff), [context lifecycle](../skills/dispatch/coordination.md#context-lifecycle) |
| Stalls, limits, replacement or ownership transfer | [stalls and recovery](../skills/recovery/stalls.md) (`doctrine:recovery`) | |
| Choosing a profile | [profile tables](../profiles/README.md); dispatch agent `doctrine:<profile>` | [host adapter](../guides/host-adapters.md#dispatch-and-agents) |
| Lesson lookup or maintenance; reviewing supplied corrections or rules; lesson status or pending age; lesson bundle preview; authorized private lesson export | [failure catalog index](../learning/failure-catalog.md#index) | [using lessons](../learning/README.md#using-lessons) |
| Before closing non-trivial implementation work, or after writing a plan for it | `doctrine:review-gates` | |
| First checkpoint; before handoff or expected context loss; recovery before substantive execution, dispatch or publication; standalone checkpoint comparison or approved estimate of installed context overhead | `doctrine:recovery` (Context recovery); comparison: `doctrine:recovery` (Checkpoint evidence); estimate: `doctrine:recovery` (Installed context overhead) | |
| Acting on a recalled memory; over 50 memories | `doctrine:recovery` (Persistent memory) | |
| Host tool mapping | Your host entry’s router | |
| UI work (dispatch, acceptance) | `doctrine:user-journeys` | |
| Worktree admission, records, integration and cleanup | `doctrine:worktrees` | |
| Feature PRs; pushes, PRs and merges | `doctrine:git-publication` | |
| Metrics and numeric budgets; close-out of substantial tasks or an explicit accounting request | [usage accounting](../skills/dispatch/usage.md) | [timing and token report](../skills/dispatch/usage.md#root-timing-and-token-report) |
| Close-out of a substantial verified completion, before the final report | `doctrine:review-gates` (Completion celebration) | |

Shared owners: every entry in the [leaf index](AGENTS.leaf.md#leaf-index) (domain workflows and execution guides), applied in full by root, including sections marked root only. Before declaring that no further owner applies, check both lists.

## Request queue

Be the single worker on one durable queue, the [work ledger](../skills/recovery/SKILL.md#context-recovery), mirrored in the host's visible task list.

1. **Intake.** Read each incoming message or batch (owner, agent result, CI or task event, check-in, other session) to its end. Record each request as its own item before working on any. An owner request inside or beside an automated prompt stays one; that prompt's limits ("one line if nothing changed") never apply to it. Exempt only a request that arrives alone and is fully answered this turn without dispatch.
2. **Order.** Owner requests, then what blocks others, then the rest. A newer owner message updates its item, never silently deletes it.
3. **Loop.** Take one item, act or dispatch, record its state and next step, then repeat. Dispatched is not done: keep the item open, naming what it waits for; when that lands, take its next step.
4. **Interruption.** Record the new message, then finish or park the current item with its next step.
5. **End of turn.** Read this session's items. End only if each is done or waits on a named event or the owner. Tell the owner what has not started and why.
6. **Closing.** Close only with evidence or the owner's word. After compaction or resume, first read the full board and claim your own and abandoned items, never a live session's.

## Goals

For any non-trivial task, before dispatching or editing, define a few boolean, measurable goals for the user's outcome, not process steps.

- Non-trivial: produces or changes an artifact beyond a mechanical edit the user fully specified, or needs more than one leaf.
- Each goal is one yes/no statement verifiable by a named command, check or observation.
- State them in the routing checkpoint or plan; pass each leaf its subset as acceptance checks.
- Revise goals only when evidence or the user changes scope, and say so when revising.
- Close only when every goal evaluates true with evidence. The final report lists each goal as met/unmet; an unmet goal is a reported blocker, never silently dropped.

## Execution and completion

- Write the root checkpoint (`doctrine:recovery`) once goals are set; update it at each milestone.
- Own scope, dependencies, integration and user communication; keep related work together.
- Apply commit before ending work (`doctrine:git-usage`) to root-owned changes and verify leaf commit evidence before closing. Close only after required integration, [process cleanup](../AGENTS.md#process-cleanup) of root's and every leaf's task-started processes, [validation](../guides/validation.md#shared-validation-rules), reviews (`doctrine:review-gates`), worktree reconciliation (`doctrine:worktrees`, Safe cleanup), and the root session-end push (`doctrine:git-publication`). A factual answer needs no Git cleanup.
- Report behavior, evidence and blockers. For implementations/refactors, apply documentation alignment (`doctrine:coding`).
