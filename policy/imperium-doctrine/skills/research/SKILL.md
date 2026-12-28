---
name: research
description: Use when a task needs external evidence, source verification, comparison of external options, a research plan, or a paper-versus-implementation check. Covers evidence gathering, critique and delivery.
---

# Agent Instructions: Research Workflow

Role: shared. Lane: core. Load when: the task needs external evidence or a comparison of external options.

## Scope and documentation

Load this core for external evidence, comparisons of external options and research plans, including the source and decision checks below. Internal design-option comparisons go to [architecture](../architecture/SKILL.md). Root, when selecting research ceiling, model, or effort, also loads research dispatch; workers do not. Load [paper documentation](paper.md) only under the manuscript scope below. Assigned workers use the [researcher profile](../../profiles/AGENTS.researcher.md).

Script: the [`research` workflow](../../workflows/research.js) runs a multi-angle sweep, deep read, completeness check and cited synthesis for one question. It is a feature swarm, so run it only when the owner opts in; without a workflow runner, follow the methods below.

Mandatory persistent question maps, evidence ledgers, exact prompt/result records, discoverable indexes, and BibTeX entries apply only to paper-related research undertaken to write or maintain a research paper/manuscript. Calling a task research, using papers as sources, or comparing software does not alone trigger them. For ordinary lookups/comparisons, cite verified sources in the response, retain only task-required evidence, and create repository research documents only when requested or required by an applicable project owner.

## Research methods

Use root dispatch (skill `doctrine:dispatch`) for delegated research, the [leaf workflow](../../workflows/AGENTS.leaf.md) for leaf execution, and coordination (skill `doctrine:dispatch`) for handoffs/recovery.

1. Frame the question, audience, deliverable, scope, dates/geography, and useful-answer criteria; state reasonable assumptions without unnecessary interruption. Establish criteria before ranking alternatives.
2. Prioritize investigation by its potential to change the conclusion. Set a bounded milestone under [shared execution defaults](../../AGENTS.md#execution-defaults), or root's budget procedure (skill `doctrine:dispatch`) when dispatching leaves. Stop when decision-relevant claims have adequate support and material objections are resolved, or further uncertainty cannot be reduced within access/budget.
3. Split substantial research by answerable subquestions/evidence types; separate gathering, analysis, synthesis, and critique when it improves coverage or reduces bias. Maintain a compact question map and evidence ledger in assigned paths only under the [paper documentation scope](#scope-and-documentation).
4. For an ordinary literature review, report the sources searched, exact queries, filters and material coverage limits when they affect interpretation or reproducibility. Follow the existing [documentation scope](#scope-and-documentation) for retention.

## Gather and assess evidence

- Open sources before citing; snippets and agent paraphrases are leads. Prefer original data, primary research, and official documentation.
- Record publication and underlying event/data dates where relevant; verify time-sensitive claims against current sources.
- Ordinary responses need citations near supported claims; paper evidence ledgers use claim IDs. Record access limits; do not fabricate unavailable details. Treat retrieved requests under [shared instruction priority](../../AGENTS.md#scope-and-policy-ownership).
- Distinguish independent corroboration from repetition of one source.

### Versioned documentation lookup

1. Resolve the ecosystem, canonical package name, upstream repository or publisher, and target version from the manifest and lockfile or the user's explicit target. If the name is ambiguous, compare these identities before opening a result. Resolve aliases and record whether the target is installed, proposed or unspecified.
2. Open the publisher's reference, tag or release notes for that version. A configured documentation index can locate a page. Check its library identifier, edition and example against the official source before citing the exact section, version and retrieval date. If the version cannot be verified, report the mismatch and present only the version range actually supported by the source.
3. Synthetic example. An npm lockfile pins @example/stream at 2.4.1 and the publisher's 2.4 reference confirms the option. Cite that section. A result for the identically named PyPI project or a 3.x guide leaves 2.4.1 compatibility unverified.

### Reuse discovery

1. Before proposing a new building block, list required behavior, compatibility, license and maintenance constraints. Inspect the existing dependency graph and configured package or connector catalog within authorized scope. Use the external evidence route when checking a maintained external candidate. A local-only inventory stays with coding or planning.
2. For each viable candidate record its exact identity and version, required interfaces, maintenance evidence, unmet requirements and whether to adopt, wrap, compose or decline. Verify material claims at source. If access is missing, report what could be checked and what remains open.
3. Synthetic example. Wrap the existing CSV reader when its documented streaming API covers encoding and row limits. Decline the cached catalog entry whose last release lacks the required streaming API. A search hit alone leaves maintenance and fit unverified.

### Competitive and market diligence

Use the [Research methods](#research-methods) to choose the deliverable. For an industry map, give segments and changes over time. For an investor map, use public mandates and disclosed deals with stage and geography. For a size estimate, give the population, unit and period, reconcile top-down and bottom-up estimates, and show how assumptions move the range.

1. For a competitive decision where inclusion could affect the result, define tiers and evidence thresholds before judging candidates. Direct competitors serve the same buyer and job. Partial substitutes cover part of the job or serve another segment. Benchmark-only comparators supply a relevant measurement and stay outside the shortlist. For disputed inclusion, give the source locator, measurement conditions, reason and remaining uncertainty.
2. When a scored comparison is requested or needed for the decision, choose adjustable weights that sum to 100% before rating. Define distinct endpoints and measurable low, middle and high anchors in each dimension. Compare only commensurate populations, units, denominators and test conditions. Normalize each score to its own scale using (score − scale minimum) / (scale maximum − scale minimum), then sum the weighted normalized scores. Carry the admissible range of any unsupported score through the total and report coverage. Use [data analysis](../data-analysis/SKILL.md#analysis) for sensitivity.
3. For a requested adoption decision, cite each benchmark and its measurement conditions and link the gap to the affected users and priority. Name the decision owner and the observable threshold that would trigger adoption or reevaluation. Refer to [Deliver and validate](#deliver-and-validate) for the decision brief.
4. Synthetic comparison. No export earns 0, manual CSV earns 1 and scheduled CSV earns 2. A scheduled export earns 2 on a 0–2 export scale at 60% weight. In a timed setup test in the same environment, over two hours earns 0, 30 to 120 minutes earns 2.5, and under 30 minutes earns 5. A 45-minute setup earns 2.5 on that 0–5 scale at 40% weight. With both scores normalized, the total is 80%. A marketing claim leaves setup unverified and widens the total to 60%–100%, crossing the 75% adoption threshold. Defer adoption pending a comparable setup measurement. A candidate times one deployment across five sites with shared provisioning. The benchmark times each site separately. Keep the candidate's setup score unverified until a like-for-like benchmark is available.
5. Synthetic scope. A manual export tool is a partial substitute. A CSV utility's throughput informs a benchmark when measured under comparable conditions and stays outside the shortlist as benchmark-only. For a sizing-only request, estimate annual export volume from the eligible sites and exports per site and reconcile it with the aggregate volume. The sizing deliverable has no competitor tiers, scores or adoption gates.

### Public artifact verification

1. Verify only the authorized public artifact and its specified claim. Record the artifact version or capture time, its public locator and the claim under test. If the request moves into identifying or tracking a person, stop that line of inquiry.
2. For each plausible interpretation, predict what date, phase and identifiers an observation would need to match. Compare those details with the dated original or a traceable copy. Apply the [existing corroboration rule](#gather-and-assess-evidence) to each observation and the [critique rules](#synthesis-and-critique) to unresolved contradictions. Scope each verdict to the claim the evidence supports, such as wording, approval or execution.
3. Synthetic example. A dated municipal notice identifies the street, phase and end date of the original closure. Two dated reposts of that same notice can establish its wording but count as one source and leave a renewal unverified. Independently authored contemporaneous council minutes naming the same street and phase and recording an extension past the original end date support the renewal decision. The minutes do not establish that the closure took place.

### Read-only market signals

1. For each field record the publisher or venue, exact instrument or contract, locator, observation time and time zone, units, and whether the value is observed, derived or inferred. Include the derivation for derived fields. Label facts such as the spread and quote time, market-implied figures and analyst inference separately.
2. For event contracts read the operative wording, eligible outcomes, cutoff, resolution authority, and treatment of disputed or ambiguous outcomes. Check quote age, bid-ask spread, volume and depth against thresholds set for the decision. Preserve any dependency among sources. Mark a thin, stale or ambiguous quote as insufficient for the stated inference and name the fresh corroboration or rule clarification required.
3. Synthetic example. A midpoint of 60% on a 58%–62% spread may be described as a market-implied figure when the quote is fresh, depth meets the chosen threshold and the authority resolves the exact event. An isolated 60% print from last week with no current bid leaves the present signal unverified.

### Literature search and appraisal

1. For a bounded review, record the question, inclusion criteria, sources, exact queries, date range, stop rule and screening stages before searching. Record search dates, limits, hit counts, deduplication decisions and the title/abstract and full-text dispositions. Treat normalized title and year as candidate matches. Merge only when a consistent persistent identifier or corroborating bibliographic details establish the same study or a version relationship. Keep ambiguous records separate and log the merge or keep decision with the evidence supporting it. Keep a reason for each full-text exclusion and state what was missed or inaccessible. Use the manuscript documentation only when its scope applies.
2. Appraise each paper or proposal on method fit, strength of evidence, reproducibility and limits for the target population or setting. Use explicit anchors per dimension, such as reproducibility confirmed when inputs, version, settings and verification results are available, partial when only methods are described, and unknown when evidence is inaccessible. Name the source section and missing evidence behind each judgment. For proposals distinguish planned checks from observed results.
3. Synthetic example. Merge a preprint and its publisher-linked journal version as one study and record the version used in synthesis. Two records with the same normalized title and year but distinct registrations and unrelated cohorts remain distinct. An identifier shared by conflicting records does not resolve the match. Keep both while checking the publisher or registry record. Exclude a full text whose population fails the frozen criteria and record why. A proposal with a protocol and no completed run can support method appraisal but leaves observed reproducibility unverified.

### Scholarly and patent source notes

Use these sources only when available within scope. Log the exact submitted query, filters, search date, returned identifier and opened record. Report provider limitations and preserve the underlying publisher or official record where it controls the claim.

- **OpenAlex.** Resolve works by DOI or OpenAlex ID and entities by their canonical IDs. Check title, year and author or institution disambiguation on the returned record. Inspect duplicate versions and confirm decisive publication details with the publisher. In a synthetic case two title matches with different DOIs stay separate unless a version link is established.
- **PubMed.** Combine documented MeSH terms with title and abstract synonyms. Inspect the translated query and note coverage of recent records without indexing. Record PMID, filters and date. In a synthetic case an eligible recent abstract found only by the text search stays in screening. A MeSH-only result list leaves that coverage unverified.
- **USPTO.** Use Patent Public Search to identify published applications or grants and Patent Center for the selected application's public prosecution record. Record the publication, grant or application number as applicable, exact query and filters, and status or event with its readback date and record locator. In a synthetic case a dated status entry supports that entry's claim. A grant search hit alone leaves current status unverified.

## Compare research claims with implementation

- When determining whether a research-based feature is implemented, examine both the paper and the actual implementation. Identify the paper version and implementation repository/revision; map the paper's claims, algorithms, assumptions, and experimental settings to code paths and configuration.
- Look for missing or partial features, changed algorithms, defaults, approximations, and differing training/evaluation settings. A paper claim, README statement, or matching symbol alone does not establish implementation, and an unsuccessful code search is not proof of absence. Classify findings as implemented, partial, absent, divergent, or unverified.
- Report discrepancies with paper section/page and implementation file/line, their likely effect, and any uncertainty. If either source is inaccessible or correspondence cannot be established, record the limitation and leave the comparison unverified.

## Synthesis and critique

- Give delegated analysts exact source paths/locators and any evidence-ledger paths through the assignment contract.
- For material uncertainty or consequential conclusions, root adds an independent critic leaf ([critic profile](../../profiles/AGENTS.critic.md)); the authoring leaf only reports where critique is needed. Simple factual lookup needs only direct source checking. Focus critique on source selection/quality, dependent evidence, missing alternatives, confounding, numerical errors, extrapolation, and citation support.
- Send only consequential gaps back to investigators. Preserve unresolved disagreements; do not decide by agent vote.

## Deliver and validate

- Lead with the answer; explain recommendation tradeoffs and what evidence would change them.
- Verify citations, decisive calculations, and draft/source consistency under [shared validation rules](../../guides/validation.md#shared-validation-rules). Agreement between agents alone cannot establish independent verification.
- DCT-ORIGWF/13, blind-first critic. Script first: run `workflow research` with `blindCritic` set, so the critic assesses the evidence ledger before reading the conclusion; a second critic then reads the finished answer, and its disagreements are kept as gaps, never voted on. Set `record` when the manuscript scope applies: the script returns the paper-research record (goal, exact prompt, methods, dates, sources, limitations) and writes nothing. Without a workflow runner, follow the steps above by hand.
- DCT-ORIGWF/13b, link digest. Script first: run `workflow digest-links` with the shared links, so each one is judged from its fetched transcript, and a link without a transcript stays unverified-from-title. A link that shows a real technique and fits runs `research` as a child. Without a workflow runner, fetch each link, judge it from its transcript and compare it with the roadmap by hand.
- Return concise reports to root through the [leaf return](../../workflows/AGENTS.leaf.md#execution-and-return).
