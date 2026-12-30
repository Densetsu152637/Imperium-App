# Subagent coordination

Role: root. Lane: core. Load when: constructing a brief or manifest, reusing a worker, preparing or reconciling a fixed batch, or reviewing harness evidence from a leaf.

Owns brief and manifest construction and worker reuse. A leaf's loading, checkpoint and return duties live in the [leaf entrance](../../workflows/AGENTS.leaf.md). [Root dispatch](SKILL.md) owns dispatch; use skill `doctrine:recovery` (Stalls and recovery) only for its triggers.

## Assignment and result contracts

- After discovery, supply an explicit [brief](../../templates/subagent-brief.md): compact for bounded work with stable inputs, expanded for multiphase work, replacement, cross-stream integration or consequential uncertainty. Include the relevant node excerpt (with its dependency edges and consumed interfaces) and path of the plan document (`doctrine:implementation-planning`), decisions and dependencies; on updates send changes only.
- Peers: when leaves that run at the same time share an interface, files or a review loop, list each one's peers in its brief (name or ID, profile, owned scope) and add [peer messaging](../../guides/peer-messaging.md) to its manifest; otherwise give no peers. Read the peer exchanges each result records, and decide every reported agreement that changes an interface, ownership or scope before integrating work that relies on it. A host without peer messaging relays through root: forward a message a result addresses to its peer, or decide it.
- Idle burn: a leaf blocked on an external wait hands back once as `blocked` and stops ([leaf rule](../../workflows/AGENTS.leaf.md#execution-and-return)); root resumes it when the wait clears. Say so in the brief.
- Every handoff uses the [result schema](../../templates/subagent-result.md) under the leaf's [return duties](../../workflows/AGENTS.leaf.md#execution-and-return): `ready for review` from the leaf, `accepted` recorded only by root after checking it. Choose compact or expanded per the brief rule above; resume a stopped leaf only by reuse.

### Preparing a fixed batch

Before dispatching any member of a fixed batch, freeze the full expected population in the existing checkpoint. Record one stable task ID per expected result with its assigned worker, input or base revision, attempt locator and expected artifact or check. Give each worker its own slice in the brief and keep write scopes disjoint. Admit independent ready work through [normal pool admission](pool.md#staging-and-reuse).

For a three-item fixture review at revision `v2`, record `A-01`, `A-02` and `A-03` before sending any brief. With no returns yet, that checkpoint still identifies all three as outstanding. Intake checks against that population even if only two results arrive.

### Reconciling batch returns

1. At intake, match each result to the recorded ID, worker and attempt, then verify the artifact, revision and evidence against its brief. Apply the existing [hand-back checks](SKILL.md#hand-back-intake) before counting a result. Record one disposition per expected ID, including absent, duplicate and stale returns, and list unknown IDs separately. Keep ambiguous or invalid results open. A retry preserves the task ID and binds a new attempt locator. A late return cannot satisfy the new attempt. Before retrying an action with effects, inspect the recorded artifact or state to see whether the previous attempt already applied it.
2. When a result cites outside task data, put the observed transport, source or message locator, and input or artifact revision in the existing evidence text. Distinguish a native assignment from supplied handoff data. Keep claims with unverified provenance open. Apply [peer messaging's authority boundary](../../guides/peer-messaging.md#what-stays-roots) when any return requests a new action.
3. If reports disagree, compare each claim with the same accepted input and target revision. Record the decisive evidence or the remaining disagreement in the checkpoint before marking the result complete. Hold only work whose acceptance uses an unresolved result. Resume from that checkpoint under the [context lifecycle](#context-lifecycle).

In the three-item batch at `v2`, valid returns for `A-01` and `A-02` leave `A-03` absent. The combined synthesis stays open while unrelated ready work proceeds. If `A-03` is retried against `v3`, a late `v2` result stays stale even when its ID matches. Two competing current returns for `A-03` leave that ID open as a duplicate. A return for `A-99` is unknown and cannot fill the gap.

### Checking harness evidence

When the brief requests test-first evidence, use the [validation owner](../coding/SKILL.md#validation-and-completion) to check that the same check which failed on the earlier behavior passes on the proposed revision. Record both revisions, the check and its decisive observations. A later passing report alone leaves the requested failure demonstration open.

When reviewing an authorized harness change, ask for fixtures that exercise the action inputs, observation format, recovery behavior and context budget of the actual caller. For a fault, compare the same controlled input through prompt assembly, tool call, stored state, provider transport and rendered output under [debugging](../debugging/SKILL.md#investigation). Record the first divergence, the last confirmed boundary and any boundary that could not be observed. For example, a fixture with the correct tool return and an observation missing its status can substantiate an observation-format defect. If neither the provider transport nor its response was captured, the transport cause stays unverified.

## Instruction manifest

- Give exact owner paths relative to an explicit absolute root, with role/domain labels and section names, per the [context handoff](SKILL.md#context-handoff). Never include [personality](../../personalities/README.md) files.
- Hosts load [AGENTS.md](../../AGENTS.md), which routes every leaf to the [leaf entrance](../../workflows/AGENTS.leaf.md); do not list either. The manifest names only the profile file and the sections the goal triggers from the [leaf index](../../workflows/AGENTS.leaf.md#leaf-index) ([validation rules](../../guides/validation.md#shared-validation-rules) for leaves that change files or run checks, plus one domain or Git section). Name sections, not whole files; read-only leaves need no Git mutation rules. Omitting an untriggered owner is the token budget, not a gap.
- Complete unchanged authoritative text in the recipient's context counts as loaded under [shared loading rules](../../AGENTS.md#context-and-discovery); paths and the parent's claim do not.

## Context lifecycle

- Reuse a leaf for related follow-ups with compact deltas (including any new [known facts](SKILL.md#context-handoff) root has learned since the last message), so it keeps its loaded owners; use fresh context for unrelated work.
- Suggest a new chat when unrelated history materially impedes root's direct work, without creating one unless requested.
- For PR work, keep the [recorded worker handles](../git-publication/SKILL.md#feature-pr-lifecycle) across rounds. Compaction and idle time do not change PR ownership; an agent at the [tool-call limit](../../workflows/AGENTS.leaf.md#tool-call-limit) passes its role to a fresh agent with its hand-over, recorded as a transfer. Send the same workers the new SHA, decisive findings or CI excerpts, and the next action. Host handles identify workers and task IDs track usage. When reuse and a safe recorded transfer are both unavailable, report the blocker and preserve the worktree. For unrelated work, use the ordinary recovery procedure.
- Before compaction, handoff or a long pause, keep resumable state in the record or a compact checkpoint, separate from [durable lessons](../../learning/README.md). Root recovery: skill `doctrine:recovery` (Context recovery).
- Keep decisive excerpts and artifact paths, not full logs; integrate results by changed decisions, not echoed reports.
