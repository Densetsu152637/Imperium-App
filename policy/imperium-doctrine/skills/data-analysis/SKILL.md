---
name: data-analysis
description: "Use when a task involves datasets, statistical claims, numerical analysis or ML experiments: reproducibility, uncertainty, independent checks."
---

# Agent Instructions: Data Analysis Workflow

Role: shared. Lane: core. Load when: the task involves datasets, statistical claims or numerical analysis.

## Scope and inputs

Use this workflow for quantitative analysis, dataset transformations, statistical interpretation, or numerical conclusions, including plans to assess a statistical claim when its dataset is missing. It owns analytical methods; use relevant spreadsheet, database, plotting, or other artifact skills for implementation and presentation.

Load [research](../research/SKILL.md) when external source assessment or qualifying research interpretation is also required; its exception applies only to assignments meeting its eligibility. Assigned analysts use the [analyst profile](../../profiles/AGENTS.analyst.md).

- Define the question, intended decision, population, observation unit, metrics, and denominators before selecting methods; distinguish exploratory analysis from a prespecified test. When measurements will decide a choice or recommendation, first write the [comparison plan](#plan-a-comparison-before-measuring).
- Preserve source data; write transformations and outputs only to assigned paths/resources. Handle sensitive data under [environment configuration](../environment-configuration/SKILL.md#secret-handling).
- Record material data-quality issues (missingness, duplicates, coverage, selection bias, inconsistent units) before drawing conclusions.

For a recurring import interrupted during publication, use [recurring import recovery](../operations/migrations.md#recurring-import-recovery) to reconcile the checkpoint and published export before continuing analysis.

## Analysis

1. Build a reproducible transformation path from inputs to results. Record filters, exclusions, imputations, join cardinality, aggregation level, and manual changes. Never silently treat missing values as zero or discard inconvenient observations.
2. Report effect sizes, denominators, units, and uncertainty. Label assumptions needed for causal interpretation.
3. For predictive work, choose evaluation splits appropriate to time, entities, and deployment; keep preprocessing and tuning from leaking evaluation information; compare against a meaningful baseline. For training or fine-tuning runs, also load [ML experiments](ml-experiments.md).
4. Check sensitivity to consequential choices and account for multiple comparisons. Label post-hoc findings exploratory; do not select only favorable analyses.


### Plan a comparison before measuring

Use this when measurements will choose between options or support a recommendation.

1. Before the first measurement, save in the existing brief or results record: the comparison (baseline, candidates, metric, unit, direction); the sample (population, selection method, size, why these are enough and what they cannot represent); the exclusions (each condition and the evidence that shows it; anything unlisted stays in); and the decision rule (thresholds in metric units for adopt, keep the baseline and inconclusive, and how noise or uncertainty is measured). Adopt only when the gain meets the threshold and exceeds the measured noise; the noise gates in [performance work](../operations/performance.md#performance-work) and [ML experiments](ml-experiments.md) are part of the saved rule. Commit or version it so the order can be checked. If results were already seen, label the analysis exploratory and test its recommendation on a new sample under a saved plan.
2. Measure. Report planned, kept, excluded by reason and missing counts.
3. Apply the rule as written. A sample below its stated minimum is inconclusive.
4. Revisit a recommendation with the recorded criteria. To change one, save a new plan revision with its reason before new measurements, rerun the baseline and candidates under it and keep the earlier verdict. [Replay a selection](#replay-a-selection) owns withdrawal and history.

Check the result before relying on it. Reject it if a required plan field is missing, the plan was saved after the first measurement, planned does not equal kept plus excluded plus missing, an exclusion reason is unlisted, or the reported verdict differs from the saved rule applied to the kept values.

Synthetic routing comparison, plan p1. Current classifier A and candidate B label the same 40 tickets, every fifth ticket ID in June; this does not represent holiday load. A gain under 4 labels, 10% of 40, would not repay a switch, and earlier reruns of A varied by at most 2 labels, so 40 tickets, or at least 36 after exclusions, keeps that gain clear of the expected variation. Each classifier labels the tickets five times; a correct count is the median, and noise is the larger max minus min of the two classifiers' counts. The only exclusion is a ticket with no recorded final queue. Adopt B when it has at least 4 more correct labels than A and that gain exceeds the noise, otherwise keep A. Fewer than 36 kept tickets is inconclusive. The rows are independent reports.

| Report | Plan saved first | Kept | Excluded | Missing | Exclusion reason | A correct | B correct | Noise | Reported verdict |
| --- | --- | ---: | ---: | ---: | --- | ---: | ---: | ---: | --- |
| r1 | yes | 38 | 2 | 0 | no final queue | 28 | 33 | 2 | adopt B |
| r2 | yes | 40 | 0 | 0 | none | 30 | 32 | 1 | keep A |
| r3 | yes | 34 | 6 | 0 | no final queue | 24 | 31 | 2 | inconclusive |
| r4 | no | 40 | 0 | 0 | none | 28 | 36 | 2 | adopt B |
| r5 | yes | 38 | 2 | 0 | B answered badly | 28 | 33 | 2 | adopt B |
| r6 | yes | 37 | 2 | 0 | no final queue | 28 | 33 | 2 | adopt B |
| r7 revisit | yes | 40 | 0 | 0 | none | 30 | 32 | 1 | adopt B |
| r8 | yes | 40 | 0 | 0 | none | 28 | 33 | 6 | adopt B |
| r9 | yes | 40 | 0 | 0 | none | 28 | 33 | 5 | keep A |

Reports r1 to r3 and r9 pass the check. Reject r4 (late plan), r5 (unlisted exclusion), r6 (one ticket unaccounted for), r7 (a gain of 2 does not meet p1) and r8 (a gain of 5 lies within noise of 6).

### Metric reconciliation

1. Freeze the subject, observation unit, time zone, window, inclusion rules, denominator and definition owner. Require unique eligible keys and unique unresolved outcome keys. Check that completed and unresolved keys belong to the eligible set and do not overlap. Verify both directions of membership for eligible and unresolved keys. If cohorts differ, recompute both from the same eligible population or keep the comparison open.
2. Bridge each raw total to the common definition. Give every adjustment a direction, count and evidence locator. Verify the bridge against a count independent of the original aggregation.
3. Set a residual tolerance in the metric's units before inspecting the gap. Report raw counts, explained adjustments and each side's unmatched keys. Compute the signed balance as A's normalized count minus B's, and compare its magnitude with the tolerance. Send residuals beyond tolerance and any unmatched keys to the definition owner for source verification.

Synthetic June 1 UTC order reports. Ranges are inclusive order IDs. An event lists its joined order ID once per completion row. An independent order ledger lists one entry per completed order. For A it contains IDs 1..96, which verifies removing the extra event rows for 4, 17, 32 and 64.

| Report | Eligible IDs | Completion event order IDs | Unresolved order IDs |
| --- | --- | --- | --- |
| A | 1..120 | 1..96,4,17,32,64 | 119..120 |
| B | 1..120 | 1..95 | 119..120 |
| B with offsetting differences | 1..120 | 1..95,97 | 119..120 |
| B with higher total | 1..120 | 1..95,97,98 | 119..120 |
| B with shifted cohort | 2..121 | 2..96 | 119..120 |
| B with repeated eligible ID | 1..119,119 | 1..95 | 119..120 |
| B with out-of-cohort completion | 1..120 | 1..95,121 | 119..120 |
| Export only | 1..100 | 1..95 | none |

The declared residual tolerance is 0.5 completions. A moves from 100 event rows to 96 confirmed completions (80%). With both missing outcomes completed, its rate reaches 98/120 (81.7%). B gives 95 and a signed residual of +1. In the offsetting case, A alone has 96 and B alone has 97. The total residual is zero, while both keys still need investigation. With B's additional order 98, the signed residual is −1 and exceeds tolerance in magnitude. Reject the repeated key and out-of-cohort completion as invalid input. The shifted cohort and shorter export leave the comparison open.

### Benchmark variants

For performance claims, use the existing [performance procedure](../operations/performance.md#performance-work) for page, API and build workloads. For another quantitative objective, choose its unit, representative workload and minimum useful change up front. Keep revision, flags, data, environment and behavioral checks comparable. Record every attempted variant, the single change it tests, its measurements and eligibility against the same criteria. Verify the leading eligible result in a repeat of the original workload before reporting a winner.

Synthetic API case. Five p95 measurements in milliseconds use the same request replay and environment. Each attempt needs passing output checks and a median gain greater than the baseline spread.

| Revision | Attempt | p95 samples (ms) | Output checks |
| --- | --- | --- | --- |
| a0 baseline | reference | 100,102,101,99,100 | pass |
| a1 skip a join | initial | 76,75,77,76,78 | fail |
| a2 reuse a client | initial | 98,99,97,98,99 | pass |
| a3 add an index | initial | 90,91,90,89,90 | pass |
| a3 add an index | confirmation | 89,90,91,90,90 | pass |
| a4 preload a plan | initial | 86,85,88,86,87 | pass |
| a4 preload a plan | confirmation | 98,99,98,97,98 | pass |
| a5 batch lookups | initial | 88,87,88,89,88 | pass |
| a5 batch lookups | confirmation | 87,88,88,89,88 | fail |

The baseline median is 100 ms and its spread is 3 ms. Reject a1 for changed output and a2 for a gain within noise. Withhold a4 after its confirmation falls within noise, and a5 after its confirmation fails output checks. Confirm a3 with a 10 ms median gain in both attempts. Fresh data, different hardware or a different request mix needs its own baseline.

### Pipeline throughput

Use the [ETL guidance](../coding/performance.md#data-processing-and-etl) for tuning. Compare the same input snapshot and watermark. Record wall time and counts at extraction, load and transform separately. Reconcile counts at each handoff, identify rejected or deduplicated rows by key, and check the earliest and latest processed timestamps. Report freshness lag from the time the output is needed to the newest represented source timestamp.

Synthetic serial batch. Expected source window is 09:00 through 10:00 UTC inclusive. Cutoff is 10:05 UTC. Deduplication drops 2 rows, verified by duplicate keys in the extract.

| Run | Extract (s) | Load (s) | Transform (s) | Extracted | Loaded | Output | First source time (UTC) | Last source time (UTC) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- |
| Before | 6 | 8 | 4 | 1000 | 1000 | 998 | 09:00 | 10:00 |
| Batched load | 6 | 4 | 4 | 1000 | 1000 | 998 | 09:00 | 10:00 |
| Dropped row | 6 | 3 | 4 | 1000 | 999 | 997 | 09:00 | 09:59 |
| Shifted lower bound | 6 | 4 | 4 | 1000 | 1000 | 998 | 09:01 | 10:00 |

The valid batch takes 14 s versus 18 s with both expected timestamp bounds intact and 5 minutes of lag. The dropped-row result is short before deduplication and has 6 minutes of lag. The shifted lower bound invalidates its comparison even with matching counts and lag. Inspect the lost load key or the source window before comparing throughput.

### Billing reconciliation

Work from supplied, authorized records. Match each charge by timestamp to the effective product rule and code revision that computed it. Record rule inputs, currency, rounding, credits and rule output at the same scope as the ledger entry. Group unexplained differences by checked rule and revision. A repeat warrants investigation across that cohort. Reserve wider claims for records that establish the affected interval and coverage. Record unresolved entries and hand them to the billing owner for source verification.

Synthetic product schedule, independent of the usage ledger. Times are UTC and intervals include the start and exclude the end. The example has no credit or rounding.

| Rule revision | Effective from | Effective until | Unit price (cents) |
| --- | --- | --- | ---: |
| r7 | 2026-06-01T00:00Z | 2026-07-15T00:00Z | 200 |
| r8 | 2026-07-15T00:00Z | 2026-08-01T00:00Z | 230 |

| Charge time (UTC) | Eligible units | Charged (cents) |
| --- | ---: | ---: |
| 2026-06-01T10:00Z | 10 | 2300 |
| 2026-07-01T10:00Z | 10 | 2300 |
| 2026-07-15T00:00Z | 10 | 2300 |
| 2026-08-01T00:00Z | 10 | 2300 |

The first two rows have a recurring 300-cent difference under r7. At the July 15 boundary r8 applies and the charge matches. The August 1 charge remains unverified because the schedule has no rule for that time. Give the billing owner the timestamp and ask for its effective revision.

### Demand under stock constraints

Build a worksheet per item and period with observed sales, stock availability, a comparable in-stock baseline and a separately estimated event effect. Check missing dates, changes in assortment or event timing, and inventory coverage. Flag constrained periods before fitting the baseline. If availability is missing or no comparable in-stock days exist, report the gap and withhold a point estimate. Carry assumptions and uncertainty into the forecast and distinguish projected demand from stock available to serve it.

Synthetic worksheet for one item, matched day of week.

| Period | Event | Availability | Sales (units) |
| --- | --- | --- | ---: |
| Regular | none | in stock | 10 |
| Comparable event | promotion | in stock | 14 |
| Constrained event | promotion | stockout | 6 |
| Comparable event counterexample | promotion | unknown | 14 |

The baseline is 10 and the in-stock event gives a provisional increment of 4, or 14 units for a comparable event day. The stockout observation of 6 units is a lower bound on demand for that day. If the only comparable event has unknown availability, it cannot support the 14-unit estimate even with the same sales. Ask the inventory owner for stock history and more comparable dates before narrowing the estimate.

### Review supplied model evidence

1. Check the declared code, dataset, split and artifact revisions together. Verify that each feature uses values available at prediction time, including the join timestamp and any later label backfill. A post-prediction input feature or evaluation rows used in tuning invalidates the comparison.
2. Compare the candidate and heuristic on the same held-out records. Compute error costs in a declared unit and review error by slice with denominators and outcome coverage. Give pending labels an explicit status and measure outcomes after their documented delay. Keep a gate open when coverage is too thin to judge it.
3. Record the input schema, deadline and fallback with the service owner. In a rollout proposal, specify the owner, feature flag, acceptance and rollback thresholds, the monitored slice and the delayed-outcome checkpoint. Withhold promotion if a gate fails or evidence is missing.
4. For a supplied PyTorch artifact, record framework version, checkpoint and preprocessing revisions, seed, device, dtype and input shape. Check batch and feature dimensions against the service input contract. A parity claim needs paired outputs from the evaluation and serving paths on the same examples under a declared tolerance, including device and runtime differences. Repeatability evidence stays scoped to the tested configuration.

Synthetic offline ticket review. The declared service input contract is float32, batch 16, features 8. The service owner sets a 50 ms deadline and a heuristic fallback on timeout or invalid input. The held-out set has 100 tickets and a first-day slice of 10 priority cases. A missed priority costs 5 work units and a false escalation costs 1 work unit. After the 7-day label delay, the slice gate requires 10 mature labels and a miss rate at or below 20%.

| Manifest | Code | Dataset | Split | Checkpoint | Preprocessing | PyTorch | Seed | Device | Dtype | Batch | Features |
| --- | --- | --- | --- | --- | --- | --- | ---: | --- | --- | ---: | ---: |
| Expected evaluation | c3 | d2 | holdout-1 | w4 | p2 | 2.7.1 | 17 | CPU | float32 | 16 | 8 |
| Matching evaluation | c3 | d2 | holdout-1 | w4 | p2 | 2.7.1 | 17 | CPU | float32 | 16 | 8 |
| Wrong split | c3 | d2 | tuning-1 | w4 | p2 | 2.7.1 | 17 | CPU | float32 | 16 | 8 |
| Wrong feature count | c3 | d2 | holdout-1 | w4 | p2 | 2.7.1 | 17 | CPU | float32 | 16 | 7 |

For the parity check, each record below is part of the same one-example CPU fixture using the matched revisions. Require an offline evaluation record and a serving record for the same example ID. Both scores must be present and finite, with an absolute score difference at most 0.01. One paired example can satisfy this fixture gate. Claims about wider serving parity or repeatability across devices need their own evidence.

| Feature evidence | Prediction (UTC) | Feature available (UTC) |
| --- | --- | --- |
| Before prediction | 2026-06-01T10:00Z | 2026-06-01T09:59Z |
| Late label input | 2026-06-01T10:00Z | 2026-06-01T10:01Z |

| Output record | Path | Example ID | Score |
| --- | --- | --- | ---: |
| Evaluation | offline | T008 | 0.810 |
| Matched serving | serving | T008 | 0.815 |
| Wrong example | serving | T009 | 0.815 |
| Drifted serving | serving | T008 | 0.840 |
| Evaluation from serving | serving | T008 | 0.810 |
| Serving from evaluation | offline | T008 | 0.815 |
| Nonnumeric serving | serving | T008 | unavailable |
| Blank serving | serving | T008 | |
| Nonnumeric evaluation | offline | T008 | unavailable |
| Infinite evaluation | offline | T008 | Infinity |

| Model case | Missed priorities | False escalations | First-day misses | Mature slice labels | Manifest | Feature evidence | Offline output | Serving output |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| Heuristic | 6 | 4 | 2 | 10 | n/a | n/a | n/a | n/a |
| Slice failure | 4 | 6 | 3 | 10 | Matching evaluation | Before prediction | Evaluation | Matched serving |
| Eligible for review | 4 | 6 | 2 | 10 | Matching evaluation | Before prediction | Evaluation | Matched serving |
| Pending labels | unavailable | unavailable | 1 | 9 | Matching evaluation | Before prediction | Evaluation | Matched serving |
| Evaluation absent | 4 | 6 | 2 | 10 | absent | Before prediction | Evaluation | Matched serving |
| Split failure | 4 | 6 | 2 | 10 | Wrong split | Before prediction | Evaluation | Matched serving |
| Input failure | 4 | 6 | 2 | 10 | Wrong feature count | Before prediction | Evaluation | Matched serving |
| Late input | 4 | 6 | 2 | 10 | Matching evaluation | Late label input | Evaluation | Matched serving |
| Serving absent | 4 | 6 | 2 | 10 | Matching evaluation | Before prediction | Evaluation | absent |
| Serving mismatch | 4 | 6 | 2 | 10 | Matching evaluation | Before prediction | Evaluation | Wrong example |
| Serving drift | 4 | 6 | 2 | 10 | Matching evaluation | Before prediction | Evaluation | Drifted serving |
| Evaluation path failure | 4 | 6 | 2 | 10 | Matching evaluation | Before prediction | Evaluation from serving | Matched serving |
| Serving path failure | 4 | 6 | 2 | 10 | Matching evaluation | Before prediction | Evaluation | Serving from evaluation |
| Nonnumeric serving score | 4 | 6 | 2 | 10 | Matching evaluation | Before prediction | Evaluation | Nonnumeric serving |
| Missing serving score | 4 | 6 | 2 | 10 | Matching evaluation | Before prediction | Evaluation | Blank serving |
| Nonnumeric evaluation score | 4 | 6 | 2 | 10 | Matching evaluation | Before prediction | Nonnumeric evaluation | Matched serving |
| Infinite evaluation score | 4 | 6 | 2 | 10 | Matching evaluation | Before prediction | Infinite evaluation | Matched serving |

The candidate costs 26 work units versus 34 for the heuristic in the fully labeled examples. The 30% slice miss rate withholds the first candidate. The 20% case with timely inputs and matched finite scores is eligible for review with these synthetic inputs. Hold cases with pending labels, post-prediction inputs, wrong paths, missing or nonfinite scores, and other incompatible evidence. Review actual readiness with the service owner before any rollout, and monitor for rollback when the mature slice exceeds 20%.

### Replay a selection

1. In the existing experiment or results record, identify the candidate, code and fixture revisions, relevant settings, metric and eligibility rule. Record where a reviewer can obtain the fixed inputs and reproduce the check. Set the comparison rule before the trials.
2. Append each trial and its disposition in order. Keep rejected and superseded entries with their evidence. Record the input revisions, measured result, reason and any earlier trial the entry replays. A reviewer should be able to reconstruct the selection from the fixed inputs and that history.
3. Reopen a selection if the fixture, code revision or governing rule changes, or a replay fails to reproduce valid evidence. Append why the selection was withdrawn and retain the earlier decision as history. Leave the current selection unset until the relevant candidates are compared and the result is reproduced under the current inputs. A selection records an analytical conclusion and confers no authority to change a system.

Synthetic cache-size review. Code c1 and rule q1 stay fixed. The rule requires at most 8 cache entries and at least 75% hits on all 20 requests. The analyst compares 4 and 8 entries and confirms the qualifying candidate on the same archived fixture. The sequences below are supplied observations, with H for a hit and M for a miss.

| Entry | Check | Cache entries | Fixture revision | Observed requests | Replays |
| --- | --- | ---: | --- | --- | --- |
| t1 | trial | 4 | f1 | HHHHHHHHHHHHMMMMMMMM | — |
| t2 | trial | 8 | f1 | HHHHHHHHHHHHHHHHMMMM | — |

Append t2 while keeping the t1 rejection. The 8-entry trial is eligible for replay. Append t3 to confirm it. A later replay can take either alternative below, independently.

| Entry | Check | Cache entries | Fixture revision | Observed requests | Replays |
| --- | --- | ---: | --- | --- | --- |
| t3 | replay | 8 | f1 | HHHHHHHHHHHHHHHHMMMM | t2 |
| t4 | replay | 8 | f1 | HHHHHHHHHHHHHMMMMMMM | t2 |
| t5 | replay | 8 | f2 | HHHHHHHHHHHHHHHHHMMM | t2 |

Keep t3 in the record. Appending t4 withdraws the selection because 13 of 20 fails the gate. Appending t5 instead reopens the comparison because f2 differs from f1, despite the qualifying 17 of 20. Check the original evidence for t4 or compare the candidates on f2 for t5 before recording a new selection. This example replays a decision from supplied observations. It does not measure a running cache.

### Evaluate supplied records and retrieval

1. Freeze the supplied record snapshot, schema, expected IDs, query judgments and ranker revision/settings. Keep the judgments independent of tuning. Record missing inputs, schema changes and changes in ID coverage separately from quality scores. Run the evaluation offline using supplied, authorized records. A new source, scheduled acquisition or external enrichment requires its own [research scope](../research/SKILL.md#scope-and-documentation).
2. Normalize each record to a stable ID, source locator, searchable text and validated fields. Treat identical rows with the same ID as one record and count the repeats. Quarantine an ID with conflicting values or provenance until the source owner resolves it. Route malformed or ambiguous fields to human review. Preserve the original row and reason. Reconcile input, duplicates, rejected rows and searchable IDs before indexing.
3. Compare deterministic extractors on the same independently labeled fields. Report exact matches over all labeled fields, accepted fields over all labeled fields, and the exception IDs. Keep unknown fields unresolved. Record wall time, records processed and manual reviews per extractor on the same input and machine. Report missing timing as unknown and withhold the cost comparison.
4. Record the candidate contract at each step. Index the validated IDs and text with source spans. Keep the original ID and provenance through any deterministic local enrichment. Filter ineligible IDs before scoring. Preserve the ranked ID and score pairs, declared tie rule and selected top `k`. Replay on the same inputs with a different input order and compare ranked IDs. Where a reranker is in scope, compare before and after with the same judgments. Keep this evaluation read-only with respect to downstream systems.
5. Compute recall at `k` from relevant IDs returned over known relevant IDs for each query with positive labels. Record the question and any proposed answer and citation. Trace the cited ID through the actual ranked results and check its pinned source and chunk span against the evidence that supports the answer. Record supported citations over proposed citations separately from recall. Abstain when the retrieved passages lack sufficient support, even when the ranker returns a hit. Record abstention separately on judged insufficient-evidence queries. A missing judgment or source leaves the affected result unverified. Check source availability before classifying an absent ranked ID as a miss. Keep a missing judgment distinct from an explicit judgment of insufficient support. Inspect ambiguous source or chunk boundaries using [the evidence inspection procedure](../../guides/context-output.md#find-and-inspect-evidence).

Synthetic SQLite lexical replay with `k = 2`. Treat each record's full text as one chunk. IDs are numeric and break ties in ascending order. Citation spans use half-open UTF-16 offsets into the supplied text.

```json
{
  "records": [
    {"id": 10, "source": "handbook-a", "text": "wal checkpoint mode", "field": "topic=wal"},
    {"id": 20, "source": "handbook-b", "text": "wal checkpoint mode", "field": "topic=wal"},
    {"id": 10, "source": "handbook-a", "text": "wal checkpoint mode", "field": "topic=wal"},
    {"id": 30, "source": "handbook-c", "text": "retention duration unspecified", "field": "topic=vacuum"},
    {"id": 40, "source": "handbook-d", "text": "checkpoint", "field": "topic=vacuum extra"}
  ],
  "fieldLabels": {"10": "wal", "20": "wal", "30": "vacuum", "40": null},
  "queries": [
    {
      "text": "checkpoint",
      "question": "Which checkpoint mode is listed?",
      "relevantIds": [10, 20],
      "proposal": {"answer": "wal", "citation": {"id": 10, "source": "handbook-a", "start": 0, "end": 19}},
      "judgment": {"answer": "wal", "support": {"id": 10, "source": "handbook-a", "start": 0, "end": 19, "quote": "wal checkpoint mode"}},
      "decision": "answered"
    },
    {
      "text": "retention",
      "question": "How long is data retained?",
      "relevantIds": [],
      "proposal": {"answer": "30 days", "citation": {"id": 30, "source": "handbook-c", "start": 0, "end": 30}},
      "judgment": null,
      "decision": "abstained"
    },
    {
      "text": "restore",
      "question": "Which restore command is documented?",
      "relevantIds": [],
      "judgment": null,
      "decision": "abstained"
    },
    {
      "text": "mode",
      "question": "How often does checkpointing run?",
      "decision": "unverified"
    }
  ]
}
```

Compare a whole-field `topic=` parser that accepts only lowercase ASCII letters after the equals sign with a substring parser that takes the first matching `topic=` and lowercase letters. The whole-field parser recognizes 3 of 4 fields and matches all 4 judgments, including the unresolved field at 40. The substring parser recognizes all 4 but matches only 3. Send 40 for review and leave it out of the index while its required field is unresolved. Timing was not supplied.

The indexed IDs are 10, 20 and 30. The extra row at 10 is a duplicate. If its source changes, quarantine 10 before indexing and record the coverage change. “Checkpoint” returns 10 then 20 for recall of 2/2. Including ineligible ID 40 gives 40 then 10 because its single-word chunk ranks higher. Dropping 40 after the limit leaves only 10. Filter before scoring to preserve both eligible results.

The checkpoint answer cites a ranked ID with the judged source and full span for 1/1 supported. Replacing the source with handbook-b or ending the span before “mode” withholds the answer. “Retention” returns 30 but its text gives no duration, so withhold the proposed answer and record abstention. “Restore” also requires abstention because there is no hit and the judgment explicitly records insufficient support. “Mode” returns hits, but its judgment is missing. Keep that result unverified.

## Deliver and validate

- Check decisive computations independently where practical (join/count invariants, reconciliation to source totals, small known cases or an alternative calculation).
- Validate the delivered tables, formulas, charts, and conclusions under [shared validation](../../guides/validation.md#shared-validation-rules). Load [vision](../media-analysis/vision.md) for rendered visual acceptance; appearance alone cannot establish numerical correctness.
- Deliver the answer, reproducible calculation paths, dataset revisions, consequential transformations, uncertainty, and material quality/access limitations. Charts must expose labels, scales, and units; conclusions must trace to their calculations.
- Distinguish confirmed results from assumptions and analyses left unrun. Set a bounded checkpoint under [shared execution defaults](../../AGENTS.md#execution-defaults), or root scheduling (skill `doctrine:dispatch`) for delegated work; stop when more analysis cannot change the decision.
