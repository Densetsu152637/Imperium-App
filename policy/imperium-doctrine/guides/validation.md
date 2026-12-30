# Validation

Role: shared. Lane: core. Load when: validating work or planning checks and CI.

This guide owns common validation evidence. Discover applicable methods through the [leaf index](../workflows/AGENTS.leaf.md#leaf-index). Load skill `doctrine:containers` (Compose validation sequence) only for container/Compose work; it owns identity, readiness and the Compose check sequence.

## Shared validation rules

- Run builds, tests and lints that the project's CI covers under skill `doctrine:ci-and-hardware` (CI-first checks; Parallel CI with parallel workers).
- Wait for the project's documented readiness condition before dependent checks. If healthchecks do not represent required readiness, use the documented application probe or relevant logs.
- Discover required commands and expected outcomes from READMEs/configuration and the assignment brief. Use [coding standards](../skills/coding/SKILL.md#validation-and-completion) to decide code-test coverage.
- Check the actual artifact/revision. Capture command/procedure, exit status, tested revision, and decisive evidence/log locator. Direct work may report concisely; delegated work uses the selected [result schema](../templates/subagent-result.md). Non-code review must identify the artifact checked.
- Keep two kinds of checks apart, and name in the report which kind ran. While working, run the fastest check of what changed that [CI-first checks](../skills/ci-and-hardware/SKILL.md#ci-first-checks) allow on this machine; compiling or running tests locally follows its exceptions. That check is advisory and is never reported as passed. Report "passed" only from the required checks on the exact commit; until they have run, the state is pending and the report says so.
- Distinguish passed, failed, and unrun checks. Inaccessible inputs, unavailable checks, stale evidence, or insufficient coverage are unverified, not passed. Do not weaken a check to obtain success; route scope changes through root.
- Validate the integrated result; isolated passing branches cannot establish their combination passes. Rerun affected checks after relevant changes; earlier approval does not approve later revisions.
- Start with the smallest check set covering the changed behavior and required gates; broaden only for failures, new changes, unresolved concerns, or a mandatory check. Once acceptance passes, do not repeat checks for reassurance; never omit required CI/review gates to save tokens.
- Report material limitations and unresolved failures. Functional acceptance needs observed behavior; domain methods and coverage requirements remain in the applicable workflows.
- Before extensive hardware tests, coordinate shared hardware across sessions under [shared hardware tests](#shared-hardware-tests).
- For a claim used in an acceptance decision, follow [evidence for acceptance](#evidence-for-acceptance).

### Evidence for acceptance

Use the criterion and artifact named in the existing plan or review brief. For each materially affected criterion, put the decisive observation and what it exercised in the criterion-to-check map for the independent critic. List stale or unrelated checks and open risks with the missing observation. A green docs job does not close a requirement for a rollback after a failed write. Mark that requirement unverified and identify the missing rollback observation. Use [the project's existing check path](../skills/coding/SKILL.md#validation-and-completion) for failure and repair evidence.

#### Hosted PR checks

For hosted PR validation, use the complete required check set and each job's name, status, exact commit SHA and evidence locator under the applicable publication rules. For a ready-PR fix held solely by named checks that start after publication, [review-changes](../workflows/review-changes.js) routes matching preliminary clearance from the recorded critic. The authorized publisher verifies the exact assignment, local fix and live PR, then pushes that commit once to obtain the deferred evidence. With passing exact-head results for the complete required set, resume the recorded critic for final review. Failed results go to triage. Missing, pending or stale results keep final acceptance open. Changed assignments, branches, commits or required checks require fresh clearance.

#### Claimed work-item observations

When current authority permits a validator for a claimed work item, capture the task ID, artifact path and digest, exact revision, validator identity and version, and current scope (claim owner, permitted target and selected paths). Record the invocation, observed outcome and independent output locator. Resolve the candidate path within the approved target and confirm the check selected the intended artifact. Reject a missing or substituted path even if a scoped checker returns success with no findings.

Before crediting the observation, reconcile its binding against the current claim and candidate. Corroborate its command and outcome with the original validator output. Reject a changed receipt whose fields or outcome disagree with that source. Changed bytes, revision, validator version, or scope and authority make the earlier observation stale. Keep prior, failed and repaired observations separately and rerun only if the current claim permits it.

For a claimed install-guide revision, a scoped documentation checker can witness that the candidate's setup link resolves. If the link changes to a missing anchor after a successful run, the new digest makes the old result stale. A fresh run records the link error. If ownership changes while the bytes stay the same, reconcile the new claim and obtain a fresh authorized observation before crediting any result. Root records acceptance under the applicable gate.

#### Review input

For an explicitly scoped working-tree review, identify the base or index and the staged and unstaged paths included. Bind evidence to the reviewed patches and identify excluded paths, including untracked files when relevant. Recheck the snapshot before using the result and mark it stale if either reviewed patch changes. A result on that snapshot cannot clear a PR critic gate. For a supplied merge request export, record the project, base and exact head, then reconcile the supplied file list with the exported patches. Missing pages or truncated patches leave coverage unverified. Ask for a complete export through the same authorized intake before claiming review of omitted files.

#### Outside-provider review

Before transfer, show the exact outbound material, destination and scope, and confirm that existing disclosure authority covers the submission. Reuse sufficient prior authorization within its approved scope and retain the assigned independent critic. If approval covers one sanitized diff and a submission adds a sibling file or uses a different destination, hold the expanded submission and continue through an eligible review path when available.

#### Coverage and affected behavior

- For an existing report, identify revision, paths, metric, instrumentation and exclusions. For comparable line coverage, LCOV provides covered lines (`LH`) and instrumented lines (`LF`) in file records. Cobertura provides `lines-covered` and `lines-valid` for its declared aggregate scope. To compare a subset, use the per-line records with normalized paths and deduplicate file and line identities. Normalize to covered lines over instrumented lines on the same scope, then apply the repository's threshold for that metric. Treat inconsistent counts or an empty denominator as unverified. A report showing 45 of 50 changed-module lines and another showing 90 of 100 repository-wide lines describe different populations. Record missing, unreadable and unrecognized reports distinctly as unverified. When a report lacks the granularity to match the requested scope, request the correct hosted report and keep the criterion open.
- For a changed public module, use a manifest, lockfile or reproducible dependency graph to name each affected consumer, its revision and the relevant hosted contract check. For example, a client pinned by its lockfile to a changed serializer needs evidence from the consumer check using the candidate serializer. An unchanged pin or an unresolved consumer revision leaves that edge open.
- Where synthetic fixtures already stand in for a service, tie the fixture's observable rollback, concurrent write and error outcomes to the contract the real service provides. For example, a simulated uniqueness error must leave one stored row after two conflicting writes if that is the documented contract. A fixture that returns success for every write cannot witness this case. Keep any production-relevant behavior the fixture cannot represent open and use eligible integration evidence.

#### Requirement and artifact maps

- In a maintained acceptance inventory, link each stable criterion ID to its executable check and evidence locator, or to the gap if none exists. For a spec amendment in the project's existing format, resolve each add, modify or remove against the named revision and stable requirement ID. An add needs an unused ID and acceptance text. A modify needs a current requirement and revised acceptance text. A remove needs a current requirement and an explicit removal marker. Flag empty or ambiguous changes before crediting checks against the amended requirement.
- For contributions across host surfaces, record one mapping from canonical source to each packaged host copy, the candidate revision, observed validation and unsupported surfaces. For example, a source link check cannot prove the packaged copy loads. Keep the host criterion open until the applicable consumer observes the candidate. A valid packet structure shows the fields are present. Verify its source and hosted observations independently.

## CI-first checks

Moved to skill `doctrine:ci-and-hardware`.

## Parallel CI

Moved to skill `doctrine:ci-and-hardware`.

## Shared hardware tests

Moved to skill `doctrine:ci-and-hardware`.
