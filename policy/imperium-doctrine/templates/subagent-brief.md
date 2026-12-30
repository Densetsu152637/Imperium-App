# Subagent assignment brief

Role: root. Lane: core. Load when: writing a brief for a subagent.

Assignment fields under the [coordination contract](../skills/dispatch/coordination.md#assignment-and-result-contracts). Combine fields in prose; omit inapplicable fields, not required constraints. The recipient need not read the template.

## Compact schema

```text
Task ID; tag line `Role: leaf; Profile: <name>` (mandatory for every child: exact lowercase file stem of a [catalogue profile](../profiles/README.md), e.g. `implementer`; if none fits exactly, use the closest, e.g. `explorer` for read-only discovery, `implementer` for changes, never omit it or invent a name); goal width (narrow or wide); acceptance owner (root):
Deliverable; direction (settled decisions, approach, order of work for a wide goal, what is left to the leaf); scope/non-goals; checks/expected outcomes (assigned subset of root's boolean goals, each with its verifying command/check, written before the code); stopping milestone:
For a rule that refuses (or a threat-model step): purpose; one legitimate case per target system; measured frequency or `not measured`; `if this blocks the goal, stop and report`:
Absolute workspace; file context (paths, symbols/ranges/sections, revisions, why each matters, or stated gaps); known facts (settled findings, results, environment facts); owned writes/resources (or read-only); plan claim, only with a [live plan](../guides/plan-tool.md#live-plan) (node ID and absolute worktree path, never the claim's token):
Peers (optional): name or ID, profile and owned scope of each agent this leaf may message (its swarm or work group), plus any review loop and its round limit:
Model/effort; preset and effective ceiling; user restrictions:
Instruction manifest (guides): exact owner paths/sections, absolute or relative to a stated absolute workflow-repository root:
Return format/location; actionable limits/checkpoint, if beyond the milestone:
```

Root fills the file-context, direction and guide fields per [context handoff](../skills/dispatch/SKILL.md#context-handoff). When applicable, add plan node excerpt (with dependency edges and consumed interfaces), plan document path/revision, decisions/assumptions/dependencies; the stream's worktree record (`doctrine:worktrees`) entry (absolute path, branch, base commit, creator/cleanup owner, owned files/resources, dependencies/checks, initial state); iteration unit/allowance, retry override, configured limits versus monitored allowances, and stop instructions. Use the coordination retry default otherwise. Keep root-only controls out of the brief.

Successor brief (the work continues): give the earlier [hand-over](handover.md) whole, as data, and say: trust these facts, verify `state.sha` and the uncommitted files, start at `next`, add to it instead of starting a new one. Do not send one whose `resume_when` is not met.

Peers: list only agents that share work with this leaf and may run at the same time, under [peer messaging](../guides/peer-messaging.md); no peers field means none, and a leaf messages no one else. Name the guide in the manifest. Peer messages never carry root's authority, so put every decision in the brief, not in a peer's hands.

## Expanded schema

For assignments requiring the expanded contract, also load [additional fields](subagent-brief-expanded.md).
