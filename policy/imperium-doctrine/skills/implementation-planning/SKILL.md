---
name: implementation-planning
description: Root only. Plan pickup at intake, plans kept as data with forests, consolidation and completion.
---

# Root implementation planning

Role: root. Lane: core. Load when: substantial vague implementation prompts, explicit multi-component planning (including planning-only work), or intake for implementation work in a project whose plan document covers the request ([pickup](#pickup)).
Workers receive their node excerpt and the plan document path; they do not load this file.

## Node rule

<a id="forests"></a>A plan is a graph of forests. A **forest** is one pull request: plan nodes of one repository that have the same dependencies, with one branch, one implementer, one critic gate and one PR. A **node** is one part of it, with boolean acceptance checks and sized for one agent at up to [128 tool calls](../../workflows/AGENTS.leaf.md#tool-call-limit). Elsewhere "node PR" means a forest's pull request. Inside a swarm the meaning of one pull request is set by [one forest, one branch, one PR](../git-publication/SKILL.md#feature-pr-lifecycle).

- Forests need plan tool 0.5.0 or later ([commands](../../guides/plan-tool.md#forests)). Forests are not optional ([plans as data](#plans-as-data)); where the tool cannot run or is older, and in a small Markdown plan, each node counts as a forest of one. Start only what `ready --forests` lists; root runs forests in parallel, never the trees of one forest.
- At most one tree of a forest connects to a child forest; the tool joins trees when a child needs more.
- The implementer builds the nodes in the order the tool gives, with at least one commit per node. The critic reviews the whole forest once, after every node has evidence for its checks. Root accepts each node on its own checks.
- Forests may share a file up to the plan's `shareLimit` (default 3), each in its own worktree. Work that many trees need in the same files moves into a parent forest.
- Shared foundations (protocol, settings, stored formats, permission rules) come first, written by few agents; other forests do not touch those files.

Every forest, and so every PR, is exactly one of three sizes, judged by the features it delivers:

- **Minor set**: a collated set of related minor features or edits, delivered as one forest.
- **Few medium**: about two to four medium features, delivered as one forest.
- **Single large**: one large feature, delivered as one forest.

Line counts are a signal to check, not a criterion; the feature count decides the size. Size it so one critic can review it.

- Collate at planning time. Small changes are gathered into one minor set, or into a medium forest when they belong to it. A plan never carries one tiny change per pull request.
- A forest that grows past one large feature, past four medium features, or mixes unrelated work splits into several forests joined by hard edges; a node too big for one agent splits into nodes. The plan gate flags both ([review gates](../review-gates/SKILL.md)).
- Defects are not plan nodes. A bug found during work is filed as a GitHub issue in the affected repository (skill `doctrine:debugging`, Repair and validation). A node may reference that issue when its fix is planned work, and the fix PR says `Fixes #N`.
- Optional **feature or epic** groups collect nodes for orchestration and status rollups. A group is not a node: it has no PR, carries no edges (edges stay between nodes) and is `done` when all its nodes are `done`.

## Implementation planning

Root does the routing discovery, analysis and design it can hold in its own context, and delegates breadth discovery or independent design questions when that [pays](../../workflows/root-delegation.md#delegation-default). It integrates the results into a dependency-graph plan document proportional to the task, detailed enough that implementation agents need not repeat design work.

- Define the [goals](../../workflows/AGENTS.root.md#goals) first and record them in the plan, with intended outcome, scope, assumptions, and relevant paths. Resolve implementation decisions and interfaces directly, or delegate an independent question that needs breadth research or a clean-context opinion.
- The plan of record is a [plan](#plans-as-data) in the consuming project, not commentary or the host task list. Built-in planning/progress APIs track progress only. Do not enter a mode requiring a separate approval turn merely to record the plan.
- Plan as a dependency graph (DAG) of work nodes, not a numbered sequence: assign each node ownership, deliverables, and acceptance checks drawn from the goals, and add an edge only for a hard dependency. Pass each agent its node excerpt, the plan document path and revision, and assumptions through the [assignment contract](../dispatch/coordination.md#assignment-and-result-contracts).
- Hard dependencies only: a node depends on another when it consumes that node's output, interface or decision, or when both would write the same owned paths (add an edge or merge them). No edges for convenience or presentation order. The graph must be acyclic; a cycle means the split is wrong, so merge the nodes or extract the shared contract into its own upstream node.
- `done` means the node's PR is merged into the branch that dependents start from, so a dependent's base includes it. That is the integration branch, or the open release train branch when the node PR targets a train, as the release trains rule in git publication sets out. A node that is only in review is not `done`.
- Ready is derived, not stored: a `pending` node whose dependencies are all `done`, within the current request's goal nodes and their ancestors. Other nodes (for example consolidated roadmap items) stay `pending` until the user authorizes them.
- Root dispatches the whole ready set in parallel within the [agent pool](../dispatch/pool.md) cap and, whenever a node finishes, recomputes the ready set and starts newly ready nodes immediately, with no wave barriers. Dispatch remains subject to [worktree admission](../worktrees/SKILL.md#parallel-work-and-worktrees) and exclusive-resource serialization under [budgets and scheduling](../dispatch/budgets.md): a node deferred for overlap stays ready, queued behind the node it conflicts with, and each running node needs its worktree record entry.
- Each forest gets its own branch, draft PR, gate and merge under the [feature PR lifecycle](../git-publication/SKILL.md#feature-pr-lifecycle). Forests run in parallel when their edges and [shared files](#forests) allow; dependents start from the integration branch once the upstream PR has merged. A [swarm train](../swarm/train.md#what-a-swarm-train-suspends) replaces the draft PR, gate and merge per forest, and its forests start once their parents are built.
- Open PRs first: before starting new feature work, root updates and lands the open PRs (resolves conflicts, fixes CI, runs their gates and merges), so new feature nodes wait while an open PR still needs root's work. Work that unblocks an open PR counts as landing it, not as new work.
- Review before new writers: when the user or the plan sets a stabilization review (for example a full code review of the repositories against the current rules, after the open PRs settle), no new feature writers start until it reports. Fix PRs that come from its findings count as review work, not features. Tell running workers about any changed rules.
- Keep the plan current: when a node's PR merges, record its status, outcome and PR number in the same session (with the [plan tool](#plans-as-data); in a small Markdown plan, its row); reconcile every status against merged PRs when picking a plan up.
- When slots are scarce, prefer nodes on the critical path (longest dependency chain to the goals, by node count unless nodes carry estimates), then nodes that unblock the most dependents.
- Failure: dependents of a `blocked` node are not ready. A stopped or failed `in progress` node returns to `pending` (with handoff notes) or becomes `blocked` (with reason); independent branches continue.
- Make integration points explicit as either (a) a real node with its own deliverable and PR (an integration PR that depends on the streams it combines), or (b) a gate: a checklist of cross-stream checks root runs before starting the dependent nodes, recorded on the group or on the next node, never as a node with its own row. A root-only integration step is not a node.
- Split a node too large for one PR into several nodes in the same graph; its dependents then depend on the relevant nodes or an integration-PR node. Roadmap-scale items are groups (no edges, no PR) or are marked `unrefined`: not nodes and outside the PR-size check until split into PR nodes before dispatch.
- An ordinary plan is ready to execute under the user's existing authorization: implement or delegate the authorized nodes (the request's goal nodes and their ancestors) in the same turn, updating the document as each completes; nodes left incomplete stay documented for future agents. Planning-only work ends with the committed plan document. This is not actual user approval and does not bypass higher-priority instructions, mandatory host approvals, or unanswered material clarification.
- When the [plan gate](../review-gates/SKILL.md#gates) triggers, the plan passes it before implementation nodes are dispatched.
- Infer routine reversible choices; ask only for blocking missing scope, information, or authority, and continue independent authorized work. Revise the plan, goals (stating the revision), and affected briefs when material evidence changes decisions, dependencies, or acceptance.

## Plan document

- Markdown form, only for the cases [plans as data](#plans-as-data) names.
- Location: the project's established plans location if any, else `docs/plans/<topic-slug>.md`. One document per workstream or topic, not per session. Use the [dependency-graph plan template](plan-template.md).
- Header: goals, scope and non-goals, assumptions, relevant paths, related docs, last-updated revision.
- Node table directly under the header: `| ID | Status | Depends on | Owner | Paths | PR |`, one row per node, with the PR (number or link) filled in once one is open. It is the single authoritative store for status and edges; status maps to PR state: `pending` (no PR) | `in progress` (draft PR open) | `in review` (ready PR, gate or CI running) | `done` (merged), plus `blocked` (with reason) and `owner-deferred`; node IDs are stable short IDs (`N1` or a slug), never renumbered or reused.
- Node bodies (`## Node <ID>: <name>`) hold what a fresh agent with no conversation history needs: objective, edge notes (what each dependency consumes: interface, artifact or decision), a checklist of sub-steps, acceptance checks (boolean goals verifiable in the PR's CI, with a verifying command), outcome (commit SHA or evidence), and handoff notes (decisions, gotchas, open questions). They never repeat status or edges.
- Optional `## Groups` section: feature or epic headings listing member node IDs, with the rollup status (done when all members are done). Groups carry no edges, owner or PR.
- A `## Dependency graph` section holds a Mermaid `graph TD` (or plain edge list) derived from the node table, plus the ready set and critical path as a non-authoritative snapshot; update it with the table and recompute the snapshot from the table at pickup, never trusting it.
- Root (or the assigned plan owner) is the single writer. Workers report outcomes; root updates the node table and outcome at each node transition and commits the plan document with the task's commits under [git usage](../git-usage/SKILL.md#branches-and-commits).
- For stale Markdown rows, use the read-only [roadmap-sync](../../workflows/roadmap-sync.js) proposal or gather the PR facts manually. Root applies verified changes under the [canonical write procedure](../../guides/plan-tool.md#canonical-roadmap).

## Plans as data

Keep a plan as data with [forests](#forests) (plan tool 0.5.0 or later); a Markdown node table is only for a small plan that ends in one or two pull requests, or where the tool cannot run. Never turn a plan with forests back into plain nodes or a table, and put each new node into a forest when you add it. Start a new project or convert a Markdown plan with the [command sequence](../../guides/plan-tool.md#starting-or-converting-a-plan).

The data is a plan directory with `plan.json` and one `nodes/<id-slug>.json` per node, managed by the `scripts/plan.mjs` tool that ships with Doctrine (a pinned copy from [Imperium-Tools](https://github.com/Densetsu152637/Imperium-Tools); fix it there), run as `node scripts/plan.mjs` from the Doctrine pack root ([guide](../../guides/plan-tool.md)). The data is the plan of record; the Markdown (a node table per group, node bodies, Mermaid and DOT graphs) is generated by `plan.mjs render` and marked "generated, do not edit".

- Update nodes with `plan.mjs`, never by editing the generated Markdown or the JSON by hand: `set <ID> status <status> --pr owner/repo#N` at each transition (`done` with unticked checks needs `accept`, or `--force --note <why>`; `set --check`, `--uncheck` or `notes` needs `--if-node <revision>`, which `show` prints, as does every replaced value on a live plan, `status` included), `dep add|rm` for edges, `ready` for the ready set, `check` before committing the plan.
- To show a person the plan, write the interactive page with `view --out <file.html>` ([the page](../../guides/plan-tool.md#the-page)). It contains the plan's whole text, so keep it out of public repositories.
- Consolidate with the tool: `merge A B --as A` keeps every acceptance item with its origin and records the old IDs as aliases (it refuses nodes that are not pending, a security node mixed with others and any merge that makes a cycle); `split` is the inverse (`--part` needs `--if-node`); `oversplit` lists chains of tiny nodes worth merging and changes nothing; `move-to-issue <ID> owner/repo#N` turns a node into an issue.
- Root or the assigned plan owner stays the single writer. The tool's lock stops two writers at once and its writes are all or nothing.
- For the [canonical roadmap](../../guides/plan-tool.md#canonical-roadmap), root dispatches claims, schedules serial writes, collects hand-ins, and marks nodes done under the acceptance gates. The standalone [live-plan procedure](../../guides/plan-tool.md#live-plan) applies to other live plans. Use `roadmap-sync` only for Markdown tables.
- The node table of the [plan template](plan-template.md) imports as is with `import-md`.

## Plan review

With a plan tool that has `review` and a plan that switches it on, no new or changed node starts before a plan critic has passed it ([commands](../../guides/plan-tool.md#plan-review)). An older tool changes nothing.

- Review runs once per batch, at its end, never per edit: finish adding the forests, then close the batch.
- Root dispatches the critics the close prints in that turn: `workflow plan-check` in `gate` mode with `close` (from round 2 also `previous`, the earlier run's records; an unchanged node with a finding is not sent again, so when its repair is in another node, leave it out of `previous`), or one `doctrine:critic` per printed brief, given the checks in the next line. Root records each verdict, and after the last part dispatches the cross critic the record prints.
- A part critic checks that each promise of the request and title has an acceptance item and that each item is one yes/no with its way to verify it; a cross pass judges edges, gaps and duplicates between parts. Every node gets an answer: a node without a verdict stays waiting. After a second round with findings the question goes to the owner.
- Only the owner can order an unreviewed build: record it with `review record --waive <unit> --owner-words "<the owner's words>"`. Never adopt or waive on your own judgment.

## Consolidation

Before writing, search existing plan documents and related project docs (architecture or decision records, roadmap/TODO, `docs/`).

Run `workflow plan-check` in `consolidate` mode (script: [plan-check](../../workflows/plan-check.js)): it drafts one merged plan, lints and gates the draft, and writes nothing, so root writes the returned draft, then converts it to data with forests (`import-md`, `forest group`: [command sequence](../../guides/plan-tool.md#starting-or-converting-a-plan)) unless the [small-plan exception](#plans-as-data) applies. If no runner or not permitted, follow the steps above.

- If a plan already covers the scope, update it instead of creating another. Merge overlapping plans into one and replace or remove the redundant ones.
- Roadmap/TODO items become nodes with edges under the same hard-dependency rule; carry their order only as edges, not numbering.
- Link existing docs rather than duplicating their content.
- Resolve conflicts with existing docs explicitly: state which wins and update the stale one.

## Migrating existing plans

A plan kept as data is edited with the plan tool (`merge`, `dep`), never by hand. A converted Markdown plan is retired (deleted, or left as a pointer to the data), so it does not become a second source.

Consolidate sub-PR slices into PR nodes: merge slices that share files or would not merge alone, and keep the old IDs as aliases in the merged node's body (`Aliases: N3a, N3b`) so history and links resolve. Never drop acceptance criteria when merging: carry every check into the merged node's checklist. Rewire edges to the merged node, drop any that became internal, and regroup under feature or epic headings.

## Pickup

Run `workflow plan-check` in `pickup` mode (script: [plan-check](../../workflows/plan-check.js)): the ready set, the critical path and the stale in-progress rows come from code and read-only explorers, and nothing is edited. If no runner or not permitted, follow the steps below.

At intake for implementation work in a project, check the plan location for a plan covering the request. If found, resume instead of re-planning: re-verify the recorded state against the repo, read it (`ready --forests` and `show <ID>` for data, the node table of a small Markdown plan) and compute the ready set for the current request (goal nodes and their ancestors), then read only the bodies of ready and `in progress` nodes. Mark the nodes root starts by hand `in progress` (all ready nodes that pass task and worktree admission), and consolidate any new scope as new nodes and edges in the same plan. Script: [`swarm-roadmap`](../../workflows/swarm-roadmap.js) builds every forest the plan can serve as a [swarm train](../swarm/train.md); mark no node `in progress` for it beforehand. It is a feature swarm, so run it only when the owner opts in; otherwise start the ready nodes by hand, as above.

## Completion

When every node is `done`, fold durable decisions and behavior into the project's lasting docs under [documentation alignment](../coding/SKILL.md#documentation-alignment), then delete the plan document (git history keeps it) unless the project's convention keeps completed plans.
