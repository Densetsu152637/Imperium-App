---
name: architecture
description: "Use when designing or reviewing architecture, interface contracts, API compatibility, schemas or migrations: alternatives, rollout, decision records, handoff."
---

# Agent Instructions: Architecture and Design Review Workflow

Role: shared. Lane: core. Load when: the task involves substantial design, interface boundaries, migrations, or a product design decision, design retrospective or design-to-plan handoff.

## Scope and inputs

Use this workflow for substantial technical design, interface boundaries, migrations, or review of consequential design choices, including comparison and migration plans before implementation. It owns design reasoning and decision records; [coding standards](../coding/SKILL.md) own implementation conventions.

Assigned designers use the [architect profile](../../profiles/AGENTS.architect.md).

- Establish the problem, requirements, non-goals, compatibility obligations, operational constraints, and measurable acceptance criteria. Identify accepted decisions and the owner of unresolved choices.
- Map the current architecture from actual sources (contracts, dependencies, data ownership, deployment boundaries); distinguish implemented behavior from aspirational documentation.
- Load [research](../research/SKILL.md), [data analysis](../data-analysis/SKILL.md), or [security review](../security-assessment/SKILL.md) when the decision needs their methods; each scoped exception retains its own eligibility.

### Product evidence and scope

Use this procedure for a product design decision when the desired outcome or the scope still needs evidence. Work in the existing brief when possible. Record the intended user and job, how often the problem occurs, what users do today, the proposed change, the first observable value, and the release risks and exclusions. Define a go/no-go measure with its population, time window, and evidence source. Verify claims from available observations or [research](../research/SKILL.md) when external evidence is needed. Mark a claimed outcome without observations as a hypothesis. For each consequential capability, name the actor, starting state, successful transition, and failure or exception. Link that outcome and any locked choices to the node checks in the implementation plan.

For a requested brand discovery interview, cover the audience and its needs, the promise and its proof, and tone and constraints. Keep the last answered topic, the evidence source for each claim, the next unanswered question, and any stakeholder disagreement. On resumption, reuse the recorded answers. Compare the proposed positioning with the source statements and return unresolved claims to the decision owner. Continue reversible choices supported by current evidence and pause only the affected choice when a missing fact or approval materially changes the result.

Example. An expense-entry brief cites six observed monthly close sessions where staff rekeyed receipts. Compare an entry-and-list pilot with a bulk importer under the same time-to-first-saved-receipt measure. The pilot goal is four of five representative users finding their saved receipt within two minutes on the first attempt. Treat a claimed 30% time saving with no timed observations as unverified. Retain the importer advocate's concern about large batches and identify a timed batch trial that would change the decision. If consent for the trial is missing, leave the comparison open and continue the desk review.

For requested scored design iteration, name each criterion, weight, observable anchors and supporting evidence in the brief. For example, give entry clarity 60% and feedback clarity 40%, scoring each on 0–2. Entry clarity earns 2 when the user enters the amount unaided, 1 with a hint, and 0 when they cannot proceed. Feedback clarity earns 2 when the saved state identifies the receipt, 1 for a generic confirmation, and 0 for no feedback. Use the weighted score to compare iterations. If a receipt cannot be recovered after restart, the required [user journey](../user-journeys/SKILL.md#writing-a-journey) fails even when the design scores 2 on both criteria.

## Alternatives and decision

1. Compare a small set of viable alternatives, including retaining or minimally extending the current design, against the same requirements.
2. Describe contracts, invariants, dependency direction, ownership, failure handling, and concurrency boundaries. Specify versioning, rollout, migration, and rollback where they affect the design; inspect callers and consumers before changing a shared contract.
3. Resolve consequential uncertainty with the smallest useful prototype, measurement, contract check, or focused critique. Mark projected performance and cost as estimates until measured; do not build multiple full implementations merely to compare ideas.
4. Select the simplest viable design that meets the criteria. Record reasons, rejected alternatives, tradeoffs, unresolved risks, and revisit conditions. Escalate requirement changes to root rather than silently broadening scope.

For a Next.js 16 or later development bundler decision, prefer Turbopack. Use webpack only when a required option, plugin, loader, or behavior is incompatible with Turbopack. Apply the [React and Next.js compatibility checks](../debugging/SKILL.md#react-and-nextjs) before changing the selected bundler.

### Retrospective and change impact

For a requested retrospective, separate documented decisions from inferred behavior. Trace the current behavior through entry points, representative fixtures or observed checks and the commits that changed them. Record each gap with affected consumers, observed impact, priority, and a check that would close it. A comment saying an import is idempotent leaves the claim open if a replay fixture produces two records. Route approved forward work through the existing implementation plan.

For a cross-cutting design, map affected callers, schemas and contracts, their checks, and operational consumers before editing. Reconcile the map with the final diff and verification results. Add any newly observed consumer and its unmet checks, then verify it or report it open. For example, a receipt format diff that also touches the monthly export requires evidence from the exporter even when API contract tests pass. When considering a maintained starter or a new dependency, include current repository components among the alternatives and follow [reuse discovery](../research/SKILL.md#reuse-discovery) for material candidates.

## Contracts and persistence

Apply when a design changes a public interface, a wire or file format, or persisted data.

- Classify each interface change: compatible (additive, old clients unaffected), deprecating (old form still served, with a removal condition), or breaking (old clients fail). A breaking change needs a version boundary or a migration path and root's approval.
- Diff the schema or interface before and after (OpenAPI, protobuf, GraphQL, SQL or the type surface) and back each consumer obligation with a contract test that runs in CI.
- Justify each new index by the query it serves and its write and storage cost; name indexes that become unused.
- Change persisted data with expand, migrate, contract: add the new form alongside the old, move data and readers and writers to it, then remove the old form only after no reader depends on it. Each step is separately deployable and reversible until the contract step; executing a large migration follows [migrations](../operations/migrations.md).

### Mixed-version export contract

Inventory live and rollback reader and writer revisions. Diff the fields, types and required values in actual writer output. Run each supported reader over those bytes, including bytes retained across downgrade and a fresh write made after downgrade. Record revision pairs, assertions, output identity and result in CI. Keep the old shape until all active and rollback consumers have migrated. Remove it in a separate authorized step after verifying the recovery path.

For the [stock import rehearsal](../operations/migrations.md#stock-import-rehearsal), the old writer emits item and integer units. The new writer adds revision. CI should check the corrected K-04 export as follows.

| Writer | Reader | Expected values |
| --- | --- | --- |
| Old | Old | Item K-04, 11 units |
| Old | New | Item K-04, 11 units, unknown revision |
| New | Old | Item K-04, 11 units |
| New | New | Item K-04, 11 units, revision 2 |

During downgrade, keep the new writer's last export and check it through the rollback reader before resuming writes. Then verify a fresh old-writer export through every still-supported reader. If the rollback reader drops units from the retained export, hold the downgrade even if the new reader returned 11. Restore the supported read path or prepare and rehearse a compatible conversion. Keep removal blocked while any supported rollback reader needs units.

### Ports and adapters

When the project already uses ports and adapters, trace a use case from the entry adapter through the domain operation to the storage or external port and locate the composition root where it is wired. At a real substitution boundary use a narrow domain interface and run the same contract checks against the old and new adapters. Switch one entry point first, compare observable behavior, and retain a rollback switch until its consumers pass. For example, an expense service can switch its receipt lookup to a SQLite adapter after both stores preserve owner scoping and missing-receipt semantics. An adapter that returns another workspace's receipt fails the contract even when lookup is faster. Keep the previous adapter active until the scope check passes.

## Review and handoff

- Root adds an independent [critic](../../profiles/AGENTS.critic.md) leaf for consequential assumptions, hidden coupling, failure paths, migration feasibility, and operational burden; the authoring leaf only reports where critique is needed. Preserve unsettled disagreements.
- Produce a concise decision record plus affected interfaces, compatibility/migration plan, dependency-ordered implementation slices, ownership, and validation criteria. Use diagrams only when they clarify.
- Validate design claims and prototype evidence under [shared validation](../../guides/validation.md#shared-validation-rules). Design acceptance does not establish that the implementation works; hand implementation to the assigned editor and verify the integrated result separately.
- Set a bounded checkpoint under [shared execution defaults](../../AGENTS.md#execution-defaults), or root scheduling (skill `doctrine:dispatch`) for delegated work. Stop when decision-relevant uncertainty is resolved or cannot be reduced within scope; name the exact remaining decision/input.

### Decision records and dissent

For a consequential choice, compare viable options against the same criteria. Ask the assigned independent reviewer to surface the strongest disagreement, including its source and the observation that could resolve it. Keep the disagreement in the decision record even when root selects a reversible option. Use the existing plan gate when it applies. If a project already keeps multiple decision records, link them from a discoverable index with status and supersession in both directions. If a term changes an interface's meaning, link its glossary entry to the decision and identify any interpretation still disputed. For example, distinguish a saved receipt from an approved expense in the glossary before using either in a contract. Leave a gate that depends on the disputed term open until its meaning is settled.

### First persistent slice

For a greenfield plan, take the locked decisions, exclusions and observable outcome from the approved brief. Pick the smallest user journey that crosses the intended entry point, domain operation and persistence boundary. Give the node the exact run entry, setup from an empty store, expected output, persistence check after restart and stop condition before later slices. For consequential effects, record the trigger, expected observation, forbidden effect and how the check detects it. Use the existing implementation plan for node IDs and ownership. Validate hard dependencies before dispatch. A timeboxed view is a read-only projection from the canonical node records. Use a current plan view or a revision-labelled report selecting the sprint's stable IDs and showing their current status and unresolved dependencies. An omitted dependency still blocks readiness.

Example. The first slice of an approved expense-entry project runs through its declared `npm run dev` entry against a fresh local database. From the app, enter receipt R-001 with amount 12.34, open the receipt list, restart the app on the same database, and find R-001 once with the same amount. Capture the command and observed output. Submitting a rejected amount must leave the persisted count unchanged, which the same list after restart can verify. A scaffold that boots or shows R-001 in memory but loses it after restart fails the first-slice check. Stop later slices that depend on persistence until the create-and-list journey passes. This is an example acceptance scenario. Execute the actual command against the consuming project.

### Revision-bound plan feedback

During an authorized plan review, capture the revision from the canonical plan folder with `plan.mjs revision` before reading nodes. Use that same folder and guard the render and every supporting read with `--if-revision` set to that value. Write the view to a separate, new output path. If you label it with `view --made-from`, use the guarded revision as the label. A revision label alone is unverified. If a guarded operation reports a stale revision, leave the annotation unresolved and repeat the reads and render from a fresh capture before reconsidering it. For other plan formats, use a verified immutable snapshot associated with the canonical revision.

Keep the annotation in an authorized review record outside the plan and view. Identify the canonical plan as the artifact in the batch, and record its batch ID, exact revision, immutable reviewed snapshot reference, stable node ID, heading or check, and comment. Hand the canonical artifact reference, batch ID, revision, observed delivery state and review record reference to the existing check-in owner when it takes supplied review batches. Observe the current revision from the canonical artifact identified in the batch. If the reviewed revision is current and the feedback is undelivered, record it as pending. If the current revision or delivery evidence is missing, record it as unknown. A revision mismatch makes the batch stale and requires a fresh decision.

Example. On r17, attach a request for rollback evidence to node MIGRATE, heading Migration, and hand back its annotation record with delivery pending. On reopening r18, mark the r17 batch stale and leave it unapplied. If the current revision or anchor cannot be verified, leave the annotation unresolved. Preserve the plan and rendered artifact bytes during review. If root accepts a change, route it through the existing plan writer and evaluate any required approval against the resulting revision.
