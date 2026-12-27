# Usage accounting

Role: root. Lane: core. Load when: metrics, aggregation, usage exports or numeric budgets are requested, for the timing and token report on substantial tasks, at the close of a substantial task (cost review), or when a usage reading shows a binding weekly window at 95% or more (end-of-week cleanup).

- Use actual exposed telemetry; state scope (prompt, goal, session or leaf), source and checkpoint. Never label goal usage as session usage.
- Include tool/wait time without summing concurrent durations. Aggregate each leaf's record once; do not add cumulative snapshots or recount cached/reasoning tokens.
- Quotas, context capacity, word counts and estimates are not token usage. If telemetry is absent, say so once. Only the root reports overall totals; children give local metrics only when requested.

## Root timing and token report

For substantial tasks or an explicit accounting request, report readily available measured elapsed time/token/subagent usage with scope. Routine responses need no metrics footer. Apply the rules above when collecting/aggregating metrics or enforcing a numeric budget. Use [private usage export](#private-usage-export) for a requested artifact and [budget reconciliation](#reconcile-application-budget-events) for supplied application records.

### Private usage export

On an explicit export request, use only observations already authorized for this task. State the reporting scope, cutoff, source and units before selecting rows. Apply date, session or observed-model filters only when the source provides those dimensions with the requested granularity. A session total with several models cannot answer a model-specific filter unless the source provides the breakdown. If a filter cannot be applied, report the unsupported dimension. Keep unknown fields explicit in an unfiltered report.

For cumulative records, keep the latest snapshot at or before the cutoff for each series. Identify a series by its source, scope type and entity ID, and the source-defined counter dimensions such as model, unit or counter generation. Count an identical replay at the same checkpoint once. Keep conflicting values at that checkpoint unresolved until the source identifies the valid observation. When a total and its breakdown overlap, use the total or the corresponding breakdown, or show both labeled without summing them. Apply the same overlap check across sources. To report a period, use recorded deltas or subtract comparable snapshots for the same series at the period boundaries. Where a reset or a missing boundary prevents comparison, leave the period quantity unknown.

Preview a local table with session, scope, source, checkpoint, observed model, quantities and units. Include measured spend only when it covers the exported population and period, including any selected model or narrower scope. Leave it unknown if the supplied spend covers a broader population or period. If the user requests CSV, use those columns and encode untrusted text as data, including quoting delimiters and newlines and neutralizing spreadsheet formulas. For a rendered summary, label sources and units and include the reporting cutoff. Check the rendered copy for session and project identifiers, paths and details that reveal private work. Remove or replace identifiers as needed, keep the artifact private and stop before any external handoff without separate authorization.

#### Export example

One authorized source supplies these token counters. It supplies USD 1.20 measured for all of session A through 10:30 UTC. The session totals are independent of each other. The two model counters form a breakdown of A's total.

| Receipt | Session | Counter | Checkpoint (UTC) | Cumulative tokens |
| --- | --- | --- | --- | --- |
| Earlier | A | all models | 10:00 | 600 |
| Later | A | all models | 10:30 | 900 |
| Replayed | A | all models | 10:30 | 900 |
| Breakdown | A | sample-a | 10:30 | 650 |
| Breakdown | A | sample-b | 10:30 | 250 |
| Unlabeled | B | all models | 10:35 | 200 |

1. At 10:45, retain A's 900 tokens once and B's 200 tokens. Label both A model counters as a breakdown. Adding them to A's total would count the same tokens again.
2. A's whole-session row through 10:30 has USD 1.20 measured spend. A sample-a-only export has 650 tokens with unknown spend. B's model filter is unavailable.
3. A used 300 tokens from 10:00 to 10:30, with unknown period spend. A model-filtered period quantity is unknown because there is no comparable model boundary at 10:00.
4. If the replay at 10:30 says 910 instead of 900, flag A's total at that checkpoint as unresolved and keep B's result. Ask the source owner to identify the valid observation before using that total.


#### Derived snapshots

When an existing authorized usage reader already uses a local derived snapshot, record the source identity and processed boundary at a complete record, with enough integrity evidence to verify the processed prefix. Resume only with the same source identity, sufficient length and unchanged processed prefix. An append beyond the verified boundary can be read from that boundary. Treat replacement, truncation or unverifiable prefix as a reason to invalidate the snapshot. Rebuild from the authorized source without blending prior totals, then record the new boundary. If rebuilding exceeds the authorized scope, mark the derived result unavailable. A pathname or timestamp alone cannot establish continuity.

For example, a snapshot through byte 240 may resume at byte 240 when an authorized 310-byte source retains its identity and the first 240 bytes. A 180-byte source is truncated. A different source at the same path with 310 bytes is a replacement. In either case, discard the snapshot and rebuild only within the authorized scope.

### Reconcile application budget events

Use this procedure for an application with an existing approved paid path. Establish the approval, scope and permitted route or fallback from the existing application owner's supplied records. Check the active [user limits and headroom](budgets.md) separately. A queue admission, dispatch allowance or reservation does not establish application approval.

Trace the original trigger and requested route to queue admission, reservation and each dispatched attempt. Record the request ID, attempt ID, authoritative billing identity when supplied, checkpoint, observed model and units, and reservation disposition. Compare the observed model on each attempt with the route or fallback authorized for that attempt. If the model is unknown or outside that approval, retain the observed charge and flag an unresolved route discrepancy. Keep reservations and unsettled attempts visible when reporting headroom. Reconcile release or settlement separately from consumption.

Count each confirmed usage or charge once by source and stable billing identity. A retry with a distinct confirmed charge consumes budget again. A duplicate delivery of the same billing record counts once. For ambiguous identities, conflicting values or usage without a trustworthy attribution, show the observations as unresolved and exclude them from the attributed subtotal. An otherwise attributable record with missing cost data can still contribute observed units.

For an unexpected charge, check for repeated triggers, missing admissions, mismatched or orphaned reservations, duplicate dispatches and separately recorded side effects. Close a discrepancy only when each billed record maps to an approved attempt with evidence that its observed model was permitted and the relevant control records reconcile. Document the unresolved evidence and refer it to the owner of the relevant record. Do not replay requests or change billing or reservations during reconciliation.

Report measured token counts by model and unit. Preserve the source's cache semantics and count inclusive cached input once. With a matching supplied rate for the model, unit, checkpoint and currency, compute the estimate from disjoint chargeable quantities. Report the estimate separately from billed spend. If a required rate or quantity is missing, keep known token counts visible and mark the corresponding amount unknown. Keep unattributed quantities in a separate subtotal when their units are comparable.

#### Budget incident example

The same authorized source provides these token observations. The application owner supplied approvals for sample-a on request A and sample-b on request B. Cached input is included in total input. For sample-a, the supplied rates in USD per million are 2 ordinary input, 0.50 cached input and 4 output. For sample-b, the supplied ordinary input rate is 3 and the output rate is missing. The records contain no billed amounts.

| Receipt | Request | Attempt | Billing ID | Model | Total input | Cached input | Output |
| --- | --- | --- | --- | --- | --- | --- | --- |
| First | A | 1 | bill-1 | sample-a | 1,000 | 200 | 200 |
| Retry | A | 2 | bill-2 | sample-a | 500 | 100 | 100 |
| Replayed | A | 2 | bill-2 | sample-a | 500 | 100 | 100 |
| First | B | 1 | bill-3 | sample-b | 400 | 0 | 60 |
| Unmatched | unknown | unknown | bill-4 | unknown | 400 | unknown | unknown |

The supplied control records trace each attempt and show a separate reservation with no application approval.

| Request | Attempt | Owner approval | Trigger | Queue admission | Reservation |
| --- | --- | --- | --- | --- | --- |
| A | 1 | approval-a | trigger-a | admit-1 | reserve-1 |
| A | 2 | approval-a | trigger-a | admit-2 | reserve-2 |
| B | 1 | approval-b | trigger-b | admit-3 | reserve-3 |
| C | 1 | missing | trigger-c | admit-4 | reserve-4 |

1. Match A's two attempts to their control records and retain each distinct billing ID once. A used 1,500 input tokens including 300 cached, and 300 output tokens, with USD 0.00375 estimated.
2. B contributes 400 input and 60 output tokens. Its estimate is unknown because the output rate is missing. The other 400 input tokens remain unattributed. Measured spend is unknown throughout.
3. A reservation exists for C. Record the missing approval as an unresolved discrepancy and keep its existing reservation visible. If A's retry instead lacks admit-2 or reserve-2, preserve the observed retry record but leave the admission or reservation discrepancy open. Refer the missing authorization or control record to its owner.
4. If the replay has a different quantity for bill-2, mark bill-2 unresolved and exclude it from the attributed subtotal until the authoritative source resolves the discrepancy.
5. If A's retry instead shows sample-b on bill-2 without an approved fallback, keep the observed charge and leave the route discrepancy open. If A's approval permits sample-b for that retry and the fallback conditions are documented as met, the route check passes.

## Close-time cost review

At the close of a substantial task, review cost only from what host telemetry exposes: window percentage deltas between readings, leaf counts by tier, and tokens where a leaf result returns them. Per-leaf cost is not exposed; do not estimate it.

- Flag leaves dispatched at a tier above their work shape ([tier selection](model-and-effort.md#tier-selection)) and critic rounds that returned no findings.
- A pattern seen across tasks becomes a lesson candidate under [learning](../../learning/README.md#capturing-candidates); a single occurrence goes in the timing and token report only.

## End-of-week cleanup

Run `node scripts/week-survey.mjs --repo <checkout> --memory-index <MEMORY.md> --process-record <file>` first (options in `scripts/week-survey/README.md`): it reports steps 3, 4 and 5's inputs read-only, and deletes, pushes and stops nothing. A section given no flag reads `not-given`, so pass all three. Do the steps by hand only when it cannot run.

Root reads usage telemetry using the host entry’s controls when it checks [parallel work admission](pool.md) and at each checkpoint update. When a reading shows a binding weekly window at 95% or more but below 100%, do this once per weekly period. A binding weekly window is the all-models weekly window, or the per-model weekly window of root's own model; a per-model window of a model only leaves use just removes that model from dispatch (choose another tier under [model and effort selection](model-and-effort.md#model-and-effort-selection)) (record the window's `resetsAt` in the checkpoint so a later reading in the same period does not repeat it); never for the 5-hour window, and not at 100% (the session then runs on usage credits or is stopped):

1. Tell the user once: weekly usage is at N%, resetting at <time>, so the session is pruning itself before the limit stops it.
2. Finish or checkpoint the current step instead of starting new work. Spawn no new leaves except the review-gate critic (`doctrine:review-gates`) for work about to be published; let running leaves finish and accept or record their results.
3. Commit finished work. Push only work whose review gates have passed, under `doctrine:git-publication`; keep the rest committed locally and list it as unreviewed in the handoff. Then reconcile worktrees under `doctrine:worktrees` (Safe cleanup).
4. Stop the processes root and its leaves started ([process cleanup](../../AGENTS.md#process-cleanup)); close out finished tasks and remove scratch files that are not handoff evidence.
5. Prune the persistent memory under [persistent memory](../recovery/SKILL.md#persistent-memory) (skill `doctrine:recovery`), so the next period starts from current entries. Run `workflow memory-prune` for the per-entry check at period start or at 50 entries, not at the 95% point; when it has not run, do this step by hand.
6. Update the checkpoint as a handoff: state, open items and the exact next step, so the work resumes after the weekly reset.
7. Then stop, unless the user asks to continue; their instruction overrides this section.
