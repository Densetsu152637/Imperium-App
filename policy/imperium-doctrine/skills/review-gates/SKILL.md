---
name: review-gates
description: "Root only. Review gates before closing non-trivial work or after writing a plan: critic brief, triage, improvement pass, self-check, learning (triage lesson candidates)."
---

# Root review

Role: root. Lane: core. Load when: before closing non-trivial implementation or refactor work, and after writing or revising a plan for it ([AGENTS.root.md](../../workflows/AGENTS.root.md#root-responsibilities) triggers).
Workers do not load this file; critics get the [critic profile](../../profiles/AGENTS.critic.md) plus their brief.

## Gates

Where the host lacks this guard, run `node scripts/hooks/doctrine-check.mjs result <report-file>` from the pack root before proceeding. Exit 2 indicates denial.

- Plan gate script: run `workflow plan-check` in `gate` mode (script: [plan-check](../../workflows/plan-check.js)). The graph lint runs in code and a critic always follows a clean lint; if no runner or not permitted, follow this gate by hand.
- Plan gate: after root writes or materially revises a [plan document](../implementation-planning/SKILL.md#plan-document), or plans two or more dependent implementation leaves, and before dispatching implementation nodes, dispatch an independent critic, who also checks that edges are hard dependencies, the graph is acyclic, every refined node is sized as exactly one of a minor set of related edits, a few (two to four) medium features or a single large feature, with one independently mergeable PR, no sub-PR slices and no root-only join rows (`unrefined` roadmap items are exempt until split), and groups carry no edges. The critic flags over-split plans (one tiny change per node, one-flag nodes, or several nodes that should collate into one minor set) and over-wide nodes (more than one large feature, more than four medium features, or unrelated work in one node), and names the merge or split that fixes each. Status and outcome updates, and splitting a node without changing goals, external edges or acceptance, do not retrigger the gate; changes to goals, edges or acceptance do. Single-leaf work goes straight to the implementation gate, after the pre-implementation threat model when it applies.
- Pre-implementation threat model: single-leaf work that hits a Frontier trigger from the closed list in [model and effort selection](../dispatch/model-and-effort.md#tier-selection) (a security boundary, persistence or migration, a public interface, concurrency or an irreversible operation; a failed lower-tier attempt does not trigger this step because it is known only after the implementation gate has run) gets one of two steps before its implementer starts, chosen by root: (a) a `doctrine:auditor` threat model of the change, when the attack surface is the open question; or (b) a `doctrine:architect` smallest prototype, when the core mechanism is not yet shown to work. Its brief states purpose, one legitimate case per target system, the measured frequency or `not measured`, and `if this blocks the goal, stop and report`. The items the step returns become the implementer's acceptance checks and the tester's cases. The implementation gate's critic then starts from that list (attack first, see the critic brief). The implementer may treat the list as a ceiling, and the critic treats it as a floor. Provisional: this step ships before its blind-falsifier check (DCT-ATTACK K3, a fresh auditor given only the original brief, compared with the round 1 to 3 defect classes) has run; the rule is dropped if that check's coverage is under half, and the changelog records the same status until the check is recorded.
- Implementation gate: before acceptance of non-trivial implementation or refactor work, after integration and local validation evidence exist and before the feature branch is pushed and its draft PR marked ready ([feature PR lifecycle](../git-publication/SKILL.md#feature-pr-lifecycle)), dispatch a critic on the branch diff against the goals and validation evidence. A converged gate covers only the head it reviewed: later fixes go through [CI fix rounds](#ci-fix-rounds). Script first: [`review-changes`](../../workflows/review-changes.js) accepts an explicit PR and head for handoff to the recorded critic. Standalone ranges retain their ordinary scripted review.
- Small diffs: the implementation gate uses root's [self-check](#self-check) instead of a critic when the [small-diff threshold](#small-diff-threshold) holds. Plan gates, gates on work bound for a pull request ([feature PR lifecycle](../git-publication/SKILL.md#feature-pr-lifecycle)) and CI fix rounds always keep a critic.
- Security relaxations: when root decides something that relaxes a security boundary (a guard, permission, sandbox, authentication or deny rule, a fail-closed path, a required check), it tells the user explicitly, naming the boundary, the decision and what it exposes, and offers a veto before the change merges or ships; a veto stops the change.
- UI work: the implementation gate checks that the diff updates the affected [user journeys](../user-journeys/SKILL.md); a UI change without them is a finding.
- Non-trivial is defined in [goals](../../workflows/AGENTS.root.md#goals); scale the critic's scope to the artifact.
- Gates complement, not replace, [validation](../../guides/validation.md#shared-validation-rules) and domain-mandated critique. Skip them for trivial direct answers and work with no plan or implementation artifact.

## Critic brief

- For the initial assignment, use a critic with fresh context, never a fork or inherited history. The author can never serve as gate critic. Reuse that critic for PR follow-ups.
- The brief carries only the artifact (plan document path and revision, or diff range/commit), the boolean [goals](../../workflows/AGENTS.root.md#goals), scope and non-goals, relevant paths, and [validation evidence locators](../../guides/validation.md#evidence-for-acceptance), plus, on a Frontier-trigger task with a threat-model or prototype step, that step's items (see the Attack first bullet below). For merge, sync or memory logic, the round 1 brief asks whether a weaker promise would do. In delta and CI fix rounds it also carries each accepted finding with its defect class and the closure artifact (see [triage](#triage)), so the critic can check the whole class. Omit root's rationale and preferred conclusions to avoid anchoring.
- Before a [merge evidence](../git-publication/SKILL.md#merge-evidence) merge, the evidence locators include the receipt, whose `affected` list the critic checks for missed dependents and test readers, and how each new check was seen failing; the critic confirms the pull request is ordinary; doubt means security.
- Per the critic profile, request acceptance-changing findings with location, impact, confidence and smallest fix or check.
- [Round-N task ID](../dispatch/SKILL.md#task-ids) `<node>/gate-<plan|impl>-r<N>`.
- Verify [exact outbound material, destination and scope](../../guides/validation.md#outside-provider-review) before outside-provider review.
- Model: the lowest tier that can judge the artifact, per [model and effort selection](../dispatch/model-and-effort.md#model-and-effort-selection): Economy for small non-boundary diffs, Specialist only when Economy cannot, and the brief states why. Frontier only on a trigger from the closed list in [model and effort selection](../dispatch/model-and-effort.md#tier-selection), which the brief names. The same critic must review a PR's delta and CI fixes.
- Attack first on a Frontier-trigger task: when a [pre-implementation threat model](#gates) or prototype ran, the brief carries its items verbatim and says to attack them first, then to report each defect class that is not on the list. The critic treats the list as a floor, not a ceiling.

## Agent pool

The gate critic does not count toward the [agent pool](../dispatch/pool.md) cap. Only one gate critic runs on a PR at a time. A replacement can start only after the previous critic has stopped and root has recorded the transfer. Critics on distinct PRs can run concurrently within host limits. If a PR critic is unavailable, report the blocker and keep its gate open. Standalone work follows the [self-check](#self-check) rules.

## Triage

- Root records each finding as accepted (fix it or assign the fix) or rejected with an evidence-backed reason; preferences may be declined without evidence. Plan-gate revisions stay with the plan's [single writer](../implementation-planning/SKILL.md#plan-document). Implementation-gate fixes and adopted improvements are routed by cost under [fix routing](#fix-routing).
- Each accepted finding gets a defect class: a short name for the kind of defect (for example, "unescaped shell argument" or "test loosened to pass"). The ledger is one `defect class:` line per accepted finding, with its file:line, in a `Defect classes` section of the gate record for the node: the plan document's section for plan gates, and, for implementation and review-changes gates, a `Defect classes` section in the `Defect classes` field of the node's [worktree record](../worktrees/SKILL.md#worktree-record) entry (the entry's own text, root-owned, mandatory from the first gate round). Root creates that entry at admission, before any PR exists, and keeps the section from the first gate round to publication. A review-changes gate on a branch with no worktree record entry (not admitted through the flow) keeps the section in the review record root holds for that gate, and root adds it to a worktree record entry if the branch is later admitted. Root reads that section back into each delta, fix or CI-fix brief, so findings of the same class are tracked together across rounds and a later round can check the whole class, not only the line it was first reported on, even after root's context is compacted. The PR body copies the section at publication.
- Closure artifact: the artifact a class-closure check covers, by gate. Plan gate: the whole plan document. Implementation and review-changes gates: the changed files of the diff range, the unchanged text those changes touch, and the direct callers of any changed export (one hop, not transitively). CI fix round: the fix diff, the files it touches, and the same unchanged text and direct callers. Briefs name the closure artifact by gate and do not widen it.
- After revisions, resubmit the revised artifact to the same critic by reuse, for a delta review. Repeat while rounds keep producing accepted acceptance-changing findings.
- Combined round: when root expects a delta round to converge (for example, the open findings had small, mechanical fixes) and an [improvement pass](#improvement-pass) would follow, it asks in that round for acceptance-changing findings and at most 3 improvements together ([critic rounds](critic-rounds.md#combined-rounds)). The improvements count as the improvement pass's first round only if the round converges; otherwise root discards them and triage continues.
- Stop when: (a) a round returns no open finding that could change acceptance (converged); (b) a round yields no newly accepted finding, or findings repeat or oscillate (no progress); or (c) a budget or allowance, a closed usage gate or a user limit is reached.
- Preferences never extend the triage loop; they go to the [improvement pass](#improvement-pass). On the third accepted round in one defect class, root decides before further fixes: a redesign, a weaker promise or a smaller scope; it records the decision with its reason.
- A fault that existed before the change becomes an issue and does not hold the gate, unless the change makes it reachable or worse. An unfixed security fault goes to a private record, never a public issue.
- For standalone work, a new artifact revision may earn a fresh-context critic if the first appears anchored. For PR work, root checks disputed findings against the evidence and sends the decision to the same critic.
- On (b) or (c) with open acceptance-changing findings, or a rejected acceptance-changing finding the critic maintains after root's rebuttal, report them to the user as blockers or open risks with both positions; never drop them silently or vote them away.
- The final report lists gate outcomes briefly: rounds, accepted/rejected counts, open items.

### CI fix rounds

<a id="ci-fix-rounds"></a>A required check that fails after the gate converged, or a merge conflict, reopens triage on the same PR. For an ordinary PR or standalone work, use [fix-round](../../workflows/fix-round.js) (`kind` `ci` or `conflict`, with `repoKey` when the owner caps writers), which hands the evidence to root to classify or use with the recorded PR pair. An independent classifier runs only when the caller explicitly identifies standalone work. Root proceeds with or without a runner:

- Several red checks or any failing job on a release-train head go through [`triage-ci`](../../workflows/triage-ci.js). It collects exact-head PR evidence and routes classification and independent confirmation to the recorded pair. Root still decides each fix and each flake-register entry. Without a workflow runner, handle each check with the steps below.
- Every release-head CI fix must have a three-role triage outcome, even for one check. Route all real failures on that head to the dedicated train-wide fixer and keep the recorded PR critic under [release trains](../git-publication/SKILL.md#release-trains).
- Root reads the failing job's log, or the conflict, and records the cause. A failure from outside the revision (runner outage, quota, a flaky test that passes on rerun at the same head, recorded in the [flake register](../ci-and-hardware/SKILL.md#flake-register), where a first occurrence gets a new entry) gets a rerun, not a fix; say so in the PR.
- Route real node PR failures to the recorded implementer with task ID `<node>/ci-fix-r<N>`. Include the failed SHA and each decisive excerpt or log locator. Collect missing evidence before dispatch.
- Send the fix diff since the failed head to the same gate critic. Root applies triage, stop rules and revision checks. Replace the PR critic only after irrecoverable loss and a recorded one-for-one transfer under the [feature PR lifecycle](../git-publication/SKILL.md#feature-pr-lifecycle).
- Root pushes only once the round converges, then waits for CI on the new head, or under `local-proof` [merge evidence](../git-publication/SKILL.md#merge-evidence) takes a new receipt. The loop repeats until CI is green, or under `local-proof` until the new receipt verifies. See the [validation-only exception](../git-publication/SKILL.md#validation-only-push).
- A merge of the base branch that resolves no conflicts needs no round. A conflict resolution goes through a round like a fix.
- Standalone fixes that require a critic must remain independently reviewed, including small fixes by root. The small-diff self-check never replaces a CI fix round.

### Fix routing

Route each implementation-gate fix assignment by cost; its task ID is `<node>/fix-r<N>` ([task IDs](../dispatch/SKILL.md#task-ids)):

- Read the [owner overrides](../../guides/owner-overrides.md). For node PRs the assigned implementer handles each fix, including mechanical edits. Release-head CI uses the dedicated train-wide fixer. For a standalone mechanical fix of about 10 changed lines or fewer, root may edit where permitted. Otherwise use an eligible [local mechanical fixer](../dispatch/pool.md#local-mechanical-fixer) or the assigned implementer. The assigned fixer must close every instance of the finding's defect class in the closure artifact, then re-validates.
- Send the same implementer a compact delta with each accepted finding, its location and decisive excerpt, and root’s decision. Reuse counts toward the pool while the worker runs.
- The fix brief names each accepted finding's defect class and asks the implementer to close every instance of that class in the diff and the rest of the revised artifact under review (its closure artifact, defined under [triage](#triage)), not only the cited line: search that artifact for the same pattern, fix each instance, and report the instances found and closed.
- Standalone work may use a fresh fixer for a small fix of up to 50 changed lines when the original context is about 150k tokens or more. Host compaction or a long idle period leaves PR ownership with the same worker.
- Replace a PR implementer only after irrecoverable loss and a recorded one-for-one transfer under the [feature PR lifecycle](../git-publication/SKILL.md#feature-pr-lifecycle). Preserve the original goals, accepted defect classes and validation evidence. Require the successor to search for and close every remaining instance of each accepted defect class in the diff and the rest of the revised artifact under review, then report the instances closed and re-validate.

## Improvement pass

- Script first: run `workflow review-changes` with `improve` set ([review-changes](../../workflows/review-changes.js)); its `combined` and `smallDiff` arguments cover the combined round and the small-diff self-check. A standalone run applies the skip rules below and returns proposals. In a PR handoff root asks the assigned critic for the proposals. Without a workflow runner, follow the steps below.
- Starts only when a gate's triage stops on (a) convergence, never on no-progress or limits. Reuse the same critic. Skip it for mechanical edits and for docs-only artifacts that carry no behavioural rules (policy and instruction text does carry them) unless the user asks. Also skip it for implementation diffs under 150 changed lines unless the user asks.
- Root adopts in-scope suggestions whose benefit outweighs cost and declines the rest with a reason. Out-of-scope suggestions are never adopted; collect them for the user.
- Apply adopted improvements: plan gate, into the plan document or the plan as stated to the user; implementation gate, implemented (by root or by assignment, per the [delegation default](../../workflows/root-delegation.md#delegation-default)) and re-validated. Then resubmit under [improvement rounds](critic-rounds.md#improvement-rounds); new defects return to [Triage](#triage).
- Stop when: (i) no more improvement: the critic returns no in-scope suggestion, none is worth adopting, or suggestions repeat declined ones or reverse adopted ones; (ii) scope convergence: only out-of-scope suggestions remain; (iii) a budget or allowance, a closed usage gate or a user limit is reached; or (iv) after one round, unless that round adopted a material improvement (behaviour, failure handling or interfaces) or the user asked for more. On (iii), validate or revert any applied but unvalidated improvement before close-out, and report it.
- Improvements never block acceptance. The final report lists adopted improvements, declined ones with reasons, and out-of-scope ones deferred to the user.

## Self-check

When a gate applies but no critic can be dispatched (a user no-subagent instruction, closed usage gate, host limits) or a dispatched critic fails to return, root runs a short self-check and discloses that the review was not independent:

- each goal met, with evidence
- consequential assumptions
- missing failure paths
- interface or compatibility breaks
- docs aligned ([documentation alignment](../coding/SKILL.md#documentation-alignment))
- validation actually supports the claims

<a id="small-diff-threshold"></a>Small-diff threshold: root also runs this self-check, in place of the implementation-gate critic, when the diff has at most 60 changed lines (insertions plus deletions in `git diff --shortstat` against the base), touches no security boundary, persistence or migration, public interface, concurrency or irreversible operation, and every required check is green. If any condition fails or is unknown, dispatch the critic. A self-checked change does not count as critic-reviewed, and the self-check is not a passed gate for the [default merge](../git-publication/SKILL.md#default-merge). Root merges a self-checked change without asking only after a critic gate; otherwise it holds the PR and asks the user.

## Learning

When a release train leaves, or at close, compare accepted findings with the [failure catalog index](../../learning/failure-catalog.md#index). A finding matching an existing entry adds evidence to it; a recurring or costly avoidable pattern becomes a candidate lesson under [maintaining lessons](../../learning/README.md#maintaining-lessons). One-off or preference findings are not recorded.

## Completion celebration

Only the root celebrates, once, a substantial verified completion (features, substantial refactors, difficult fixes, migrations) when a supported host tool and user preferences allow it. Never for routine lookups, small edits, subtasks, or partial/unverified work. Use the host's celebration control from [host adapters](../../guides/host-adapters.md); tool absence/failure does not block reporting.
