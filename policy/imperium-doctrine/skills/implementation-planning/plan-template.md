# Dependency-graph plan

Role: root. Lane: core. Load when: writing or restructuring a Markdown plan document.

Owns the dependency-graph plan document skeleton for [root implementation planning](SKILL.md#plan-document). Use it only for the cases [plans as data](SKILL.md#plans-as-data) names; every other plan is data with forests. Keep it concise; link related docs instead of copying them.

````markdown
# Plan: <topic>

Revision: <date or commit SHA> (last updated)
Goals: boolean goals, each with its verifying command or observation
Scope / non-goals:
Assumptions:
Relevant paths:
Related docs: links, with which wins on conflict

## Node table

Single authoritative store for status and edges; node bodies below do not repeat them.

| ID | Status | Depends on | Owner | Paths | PR |
| -- | ------ | ---------- | ----- | ----- | -- |
| N1 | pending | none | leaf / root | owned paths | |
| N2 | pending | none | | | |
| N3 | pending | N1, N2 | | | |
| N4 | pending | N3 | | | |

A forest is one pull request and a node is one part of it ([node rule](SKILL.md#forests)). Status: `pending | in progress (draft PR open) | in review | done (merged) | blocked (with reason) | owner-deferred`. Name the PR once open.

## Groups (optional)

Feature or epic headings for orchestration and rollups: a group lists node IDs, has no PR and no edges, and is done when all its nodes are done.

- Group A: N1, N2

Integration gate (not a node): cross-stream checks root runs before starting dependents, listed on the group or the next node. An `unrefined` roadmap item is not a node and is outside the PR-size check until split.

## Dependency graph

Derived from the node table. Ready set and critical path are a non-authoritative snapshot; recompute from the table at pickup.

```mermaid
graph TD
  N1 --> N3
  N2 --> N3
  N3 --> N4
```

Ready set: pending nodes whose dependencies are all done, within the request's goal nodes and ancestors
Critical path: longest dependency chain to the goals (by node count unless nodes carry estimates)

## Node N1: <name>
- Objective:
- Checklist: sub-steps inside this PR (not separate nodes)
- Aliases: old IDs merged into this node, if any
- Edge notes: what each dependency consumes (interface, artifact, decision)
- Acceptance checks: boolean goal verifiable in the PR's CI; verifying command
- Outcome: commit SHA / evidence
- Handoff notes: decisions, gotchas, open questions

## Node N2: <name>
...
````
