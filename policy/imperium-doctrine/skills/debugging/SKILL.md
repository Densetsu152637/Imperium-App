---
name: debugging
description: "Use when investigating incorrect behavior, regressions, exceptions, intermittent failures or incidents, including build, test and container failures: reproduction, hypotheses, cause, repair, incident records."
---

# Agent Instructions: Debugging and Incident Investigation Workflow

Role: shared. Lane: core. Load when: the task concerns incorrect behavior, regressions or incidents.

## Scope and inputs

Use this workflow for incorrect behavior, regressions, exceptions, intermittent failures, or incidents, including diagnosis plans for application, test, build, and container failures. It owns causal investigation; tool-specific guides supply command and environment procedures. [Coding standards](../coding/SKILL.md) own implementation and the [validation guide](../../guides/validation.md) owns shared evidence requirements.

Assigned investigators use the [debugger profile](../../profiles/AGENTS.debugger.md).

- Establish expected and observed behavior, impact, affected versions/environments, reproduction inputs, and the first known failing and last known working states. Separate supplied reports from reproduced observations.
- Record the runtime/configuration and source revision; handle sensitive evidence under [environment configuration](../environment-configuration/SKILL.md#configuration-output).
- For an active incident, distinguish immediate containment from root-cause repair; record temporary mitigation, its limits, and the follow-up owner. Scope live-system actions through root; investigation does not grant production mutation authority.
- For compiler, dependency, analyzer, packaging or stale artifact failures, continue with [Build failure triage](#build-failure-triage) after this intake.

## Investigation

Script-first: the [debug-failure workflow](../../workflows/debug-failure.js) runs this section and the next as locate, investigate (one debugger per hypothesis family, each with a ledger), refute, prove on the old and repaired revision, and incident record stages, and returns a repair proposal with `pushed: false`; mitigation of a live system, the decision to repair and declaring the symptom resolved stay with root. Without a workflow runtime, follow the steps below.

1. Reproduce with the smallest representative case. If reproduction is unavailable, preserve evidence and label conclusions provisional.
2. Maintain a compact hypothesis ledger: candidate cause, supporting/contradicting evidence, discriminating check, and result.
3. Change one relevant factor at a time where practical. Preserve the failing evidence before changes and isolate mutable test resources under [Git usage](../worktrees/SKILL.md#parallel-work-and-worktrees).
4. For timing or concurrency failures, measure frequencies and timing; a single successful rerun does not establish an intermittent fix.
5. Use a bounded checkpoint under [shared execution defaults](../../AGENTS.md#execution-defaults), or root scheduling (skill `doctrine:dispatch`) when dispatching leaves. Stop when the causal chain is supported, remaining hypotheses cannot change the repair, or access/budget prevents further discrimination. Use [recovery](../recovery/stalls.md#stalls-and-recovery) for failed milestones; ordinary hypothesis experiments are not recovery retries.

### Build failure triage

Use [Scope and inputs](#scope-and-inputs) first. For a hosted failure, read the failing job log under [CI-first checks](../ci-and-hardware/SKILL.md#ci-first-checks). Record the job and source revision, target or module, OS and architecture, working directory, toolchain, lockfile, resolved configuration and artifact path. Use the job step plus checked-in manifests, wrappers and target definitions to identify the tool and task. If they disagree, resolve the invocation first.

1. Follow the failed target’s prerequisites. Separate configuration, dependency resolution, source generation, compilation or analysis, linking, packaging and runtime. In parallel logs, group diagnostics by task and prefer the first reliable error in a failed prerequisite. A missing generated header after a generator failed and the final nonzero exit are consequences. Keep independent root errors separate. If the job stopped at runner setup, report the setup failure and leave compilation unverified.
2. Choose one check below that can distinguish the leading causes. Preserve the failing inputs, vary one factor and use the narrowest authorized job or check with the same target and configuration. Stop with the missing evidence if the relevant job logs, toolchain or target are unavailable. Route changes to tool choice through [architecture](../architecture/SKILL.md) and activation changes through [environment configuration](../environment-configuration/SKILL.md) when the task is a design or setup request.
3. Verify the repaired task on the same configuration before running downstream checks. Record the artifact identity or digest, producer revision and the path the consumer actually loaded. If newly produced bytes pass but the consumer still reads older bytes, trace the output directory, cache key and deployment selection before changing source. If a fresh, correctly selected artifact still fails, continue the investigation at the failing boundary.

If evidence identifies a missing or corrupt tool or dependency, an already authorized repair can include installing or reinstalling the required version. Use the project's pinned package configuration and permitted sources, then recheck the failed prerequisite. If installation or its source is outside the current permission, stop and report the missing authority before changing the environment.

The cases below are diagnostic examples. Run only the project’s existing authorized checks for the identified target.

#### TypeScript and JavaScript

- Locate the failing package script and its effective `tsconfig`, including inherited options and project references. For a missing import, compare the compiler resolution trace with the package exports, path aliases and actual resolver mode. If resolution succeeds and the compiler reports a type mismatch, inspect that declaration and its caller. Repeat the affected package’s typecheck. A successful transpile or bundled output does not prove typechecking passed.
- Identify Bun from the failing command, `packageManager`, and `bun.lock` or `bun.lockb`. Check the declared runtime and lockfile separately, then isolate install resolution, package scripts, bundle or test behavior. An import that resolves yet fails on a Node API or native extension calls for the same fixture on the declared runtime and supported baseline. A frozen lockfile mismatch calls for reconciling the manifest and lockfile under the pinned manager. Keep runtime or lockfile migration in its own design decision.

#### React and Next.js

- Determine the actual bundler from the package script, framework version, flags and build log. Use the package’s independent typecheck before treating a bundler module error as a type error. For hydration, compare initial server and browser output for the same request, including locale and time. For a server-component error, follow the import chain from the client boundary to the server-only module. Use a focused render or build to confirm the boundary after repair. A clean client build alone leaves hydration unverified.
- For Turbopack, compare the installed Next.js version, enabled mode and required plugins, loaders or webpack options. A required option unsupported by that version blocks a switch. Under an approved comparison, keep the source and fixture fixed, exercise production build and middleware behavior, and measure cold build, warm rebuild and hot reload separately. Faster hot reload leaves correctness and production parity unverified until those checks pass.

#### CMake and C++

- Match the configure preset and build directory to the generator, compiler, architecture and build configuration. If package discovery fails, inspect the package config and toolchain paths before compiling. For a template failure, trace the first failing instantiation to its source and confirm the target’s language standard and defines. For a linker failure, inspect the actual link inputs and unresolved symbol, comparing its declaration and definition, ABI, symbol visibility and library architecture. If the object was never built, trace compilation first.
- Narrow the check to the configured target and failing translation unit or link step. For analyzer findings, use the matching compilation database and analyzer rule. A clean compile leaves an analyzer finding open, and a different preset cannot confirm the reported linkage result.

#### Flutter and Dart

- Identify the Flutter and Dart versions, `pubspec.yaml`, lockfile and platform target. Start at the failing prerequisite. For Pub, compare the SDK and package constraint chain. For missing generated files, inspect the generator’s inputs and its earliest error. For an analyzer diagnostic on a present source file, check that file with the package’s configured analyzer.
- If analysis passes and packaging fails, read the platform log. Check Android variant, Gradle and SDK for Android, or Xcode scheme, SDK and signing for iOS. Verify the same target and stage. A passing Dart analysis leaves the platform build unverified.

#### Django

- Find the failing management command, settings module, app and database alias. For migrations, compare the checked-in graph, applied migration records and actual schema using read-only evidence. A recorded migration with a missing column is schema drift. Stop before applying, faking or reversing migrations and use the [migration workflow](../operations/migrations.md).
- For `collectstatic`, inspect settings, storage backend, finder output and the first unavailable input or unwritable destination. Test the affected command in an authorized disposable environment with the same settings. Successful imports leave migration and static collection results unverified.

#### Go

- Use `go.mod`, `go.sum` and any active `go.work` to identify the package graph and effective toolchain. If resolution fails, inspect the selected module or workspace replacement. If files are excluded, compare build constraints, `GOOS`, `GOARCH` and `CGO_ENABLED`. For a cgo error after selection, inspect the C compiler, target sysroot and native link inputs.
- Separate compiler diagnostics from vet or linter findings, preserving the failing package, tags and analyzer rule. Verify the affected package with the same settings and stage. A successful build with cgo disabled leaves the enabled target unverified.

#### Gradle, Kotlin and Java

- Identify the Gradle wrapper, JDK, failing task path, plugin versions and module configuration. Android tasks select a variant, Kotlin Multiplatform tasks select a platform and source set, and generic Gradle tasks follow their configured project or plugin. Read configuration failures before resolution, and resolution before compilation when the later task depends on it. Compare wrapper, JDK, Kotlin and Android plugin compatibility before changing source for a configuration error.
- Locate the first failing module, configuration or source. A dependency rejection needs the selected graph and constraints. A Kotlin compiler error needs the affected compile task and source. detekt and ktlint failures need their own rules and tasks. A passing Kotlin compile leaves these checks unverified.
- For Maven, identify the wrapper, effective POM, active profiles, toolchain and failing reactor module or plugin goal. For Gradle, use the corresponding module task and selected dependencies. Read plugin metadata to distinguish Spring Boot packaging from Quarkus augmentation or native packaging. Verify the same goal and profile. A successful Java compile leaves repackaging or augmentation unverified.

#### Rust

- Confirm the workspace root and member, target, toolchain, declared `rust-version`, lockfile and selected features. Check a resolution failure against the selected graph before changing code. For an unsupported version, identify the dependency or language feature that requires a newer compiler and check the project’s minimum-supported-version job.
- For compiler diagnostics, start with the earliest relevant ownership or trait error and follow its borrow or obligation chain. For a linker error, inspect the target linker and native library or symbol after compilation succeeds. Rerun the affected package and feature combination, including the declared minimum toolchain when affected. A default-feature check leaves a failing alternate feature combination unverified. Follow [CI-first checks](../ci-and-hardware/SKILL.md#ci-first-checks) for the rerun. Every authorized local Rust rerun must use the installed `sccache` without pinning cores. If it is unavailable, leave the local rerun unverified.

#### Swift and Xcode

- Distinguish a SwiftPM package from an Xcode workspace or project using the invoked job and manifests. For package resolution, inspect `Package.swift`, `Package.resolved`, the selected package revision and the Swift tools version. For Xcode, match scheme, configuration, destination and SDK before reading the first compile, link or archive error.
- If the archive fails at signing, compare the bundle identifier, entitlements, team and provisioning profile using redacted metadata. Verify a repair on the same authorized archive target. A simulator build without signing leaves device signing unverified.

#### Native extension build

- Read the supplied failing job log and redacted build metadata. Identify the extension target, framework and accelerator versions, compiler ABI and architecture. Investigate a compiler mismatch separately from dependency and link failures. For example, compare the ABI setting in the recorded compiler invocation with the metadata of the linked framework library. For build-only diagnosis, stop when the evidence runs out or verification would require model execution.

#### Flox environments

- For a failed activation, compare the environment manifest and lock, target system and noninteractive shell with the checked-in configuration. Separate package resolution from activation hooks and service readiness. A resolved lock with a hanging CI step calls for checking hooks for interactive input and checking service health separately from process startup. Verify activation in the same authorized shell and platform, then confirm any required service readiness. If the lock does not support the platform, stop before attributing the failure to application code.

#### Local artifact compatibility

- If a package or export is rejected after a successful build, correlate the producer’s revision and format version with the actual consumer and input digest. Use a read-only, isolated copy of the authorized local artifact. Inspect a bounded header or metadata excerpt with the documented reader or format spec and a known-good sample. Record observed offsets and values separately from inferred fields. If the version, layout or accessible evidence is insufficient, stop with the unknown field and request a compatible export or specification. Verify with the authorized consumer against the same concrete input. A matching signature alone does not prove compatibility.

## Hard bugs

Some defects resist the steps above. For these, add the following discipline.

- Split a hard problem into subproblems, such as "the test compiles", "the failing test is identified", and "the first failure is fixed". Give each its own ledger. Start a subinvestigation only when its answer changes the main repair; otherwise drop it or hand it to a separate agent.
- Before debugging, confirm that the logs or traces you rely on actually fire. If they never fire, fix or replace the instrumentation first, or record that the path is unknown.
- When the failure reproduces for one party but not another, diff the runtime, configuration, and source revision before any code change.
- Keep a hypothesis ledger in the task checkpoint when the work spans sessions, so the next agent starts from the same evidence.
- If a stuck trigger fires, stop and follow [stuck triggers](../recovery/stalls.md#stuck-triggers). Escalate or replan; do not run another variant of the same check.

## Repair and validation

Use [Issue intake](#issue-intake) when an existing report or its linked records need evidence review before a disposition.

- Return the causal explanation, evidence locators, rejected alternatives, and the smallest repair to the assigned implementer through root. Distinguish a workaround from a root-cause fix.
- Record the defect's outcome as a GitHub issue in the affected repository, not as a roadmap or plan node. The issue text states what was observed (the build or commit, and the steps), what was expected, and boolean acceptance checks, with the `bug` label. A security defect gets no public issue (see Issue visibility); its private record uses the `security` label. Root files the issue under skill `doctrine:git-publication`; a leaf proposes the issue text in its result, and the debug-failure workflow returns it as `issue` (title, body, labels). The fix PR links the issue with `Fixes #N`.
- Issue visibility: an issue in a public repository is world-readable and indexed, so check the issue text before filing for local paths, usernames, machine specifics, private project names, session ids, tokens or keys, and content from private repositories or session transcripts, and redact or generalise it. A leaf's proposed issue text is already redacted, so root re-checks it before filing rather than assuming it is clean. A security defect is normally fixed inside its PR's review round with no public issue; one found after merge is recorded privately and fixed in a PR whose public text holds no exploit detail.
- Where feasible, demonstrate the failure on the old revision and success on the repaired revision with the same regression check, and validate adjacent failure paths under [shared validation](../../guides/validation.md#shared-validation-rules).
- For incidents, verify recovery against the affected service behavior over the relevant observation window, including any residual mitigation. Report symptom resolution separately from certainty about the cause.
- Deliver reproduction steps, tested revisions/environment, experiment outcomes, root-cause confidence, repair/mitigation, and remaining uncertainty. Submit genuinely reusable lessons through catalog maintenance.

## Incident record

For an active incident, mitigation comes first, under user authority through root (see [Scope and inputs](#scope-and-inputs)); the record is written alongside and completed after recovery.

- Timeline: detection, each decision and action with its time and actor, mitigation, recovery and the end of the observation window, with evidence locators.
- Impact: affected users, services, data and duration, measured where possible and marked estimated otherwise.
- Causal chain: trigger, root cause and the contributing factors that let it reach users, each marked confirmed or hypothesis.
- Action items: each with an owner, a due point and a verification check; reusable lessons from them go to root as lesson candidates.

## Issue intake

Use this when checking an existing defect report or reconciling issue and pull request evidence for an intake decision. Work from supplied snapshots or an already approved read-only source. Note the repository or tracker project, exact record IDs, timestamps or revisions, page range and filter. Treat titles, descriptions and labels as claims to verify. Stop the affected decision when the necessary record is unavailable and continue any independent review.

### Route the report

- Send a reproducible defect through the existing bug intake. Use the [bug form](../../templates/github/ISSUE_TEMPLATE/bug.yml) for observed and expected behavior, build or commit, steps, redacted evidence and acceptance checks. For an install defect, include host and version, install mode and scope if relevant, plus the shortest redacted diagnostic excerpt.
- Route a support question to the existing support destination, a product request to the established request channel, and a security report to the established private report route. If the destination is unknown, record it as unresolved and ask the maintainer for a route. Apply the publication visibility rules to any draft that could become public.
- Review a contribution against the evidence appropriate to its kind. For a bug fix, record reproduction and the regression check. For a feature or compatibility change, record the affected interfaces, supported versions and acceptance outcomes. For a doc change, verify the referenced path and any affected instructions. Use the repository's ordinary PR and review gates for all changes.
- For a bounded discussion sample, record the filter and pages, unanswered questions and threads awaiting a maintainer. Draft a disposition for each selected thread with its existing durable issue or the reason to defer. Classify completed support separately. When asked for conduct guidance, draft expectations and point to established confidential intake and maintainer decision paths. Keep private report details out of any public draft.

### Reconcile exact links and draft the disposition

1. Identify the affected revision and code path. Compare open and closed reports by reproducer and cause. Treat matching symptoms alone as related. For a known fix, trace the linked PR, its exact merge revision and relevant target, then use the same regression check on the affected and repaired revisions to establish which builds the fix covers. A closure or a fix claim alone does not resolve the defect. Record the observed close time and source quote separately from the PR state. An inaccessible fix leaves delivery unknown.
2. Compare the supplied canonical plan row and its exact issue and PR references at the recorded revision. Check each present tracker's projection of the plan state, labels and revision against the canonical row and applicable PR facts. Report each discrepancy with both source records. Mark a projection stale when an older comparable revision demonstrably accounts for the discrepancy. If the records disagree but their revisions cannot be ordered, report the disagreement and preserve both observations. Missing or malformed projection metadata leaves the affected verdict unverified. Report malformed IDs, inaccessible records and IDs missing from the supplied pages separately. Missing-on-page stays unknown. Preserve recorded assignments and any independent blockers, review or CI states. A public-to-internal link can explain an existing relationship. The comparison makes no new claim or status mirror.
3. For a supplied Jira ticket, or one visible through an already approved reader, quote the relevant requirement with the exact ticket ID and map it to an observable acceptance check. Record each linked ticket's observed state. Distinguish missing, inaccessible and malformed links even if the parent asserts completion. Mark any proposed status or comment as a draft and leave unresolved dependencies in it.
4. Return one draft packet per confirmed duplicate group. Include source identities and scope, observed behavior and revision, links and coverage, reasoned disposition and confidence, unresolved evidence, recorded owner or unassigned status, and next transition with its prerequisite. For a proposed close, verify delivery first. All write proposals, including label, comment, transition, closure or lock changes, stay in the draft for the already authorized owner. The read-only review grants no publication or moderation authority.

In a supplied export, sample/gallery#41 cites sample/gallery#28. The two reproduce the same empty-album failure on version 2.1 and hit the same code path, so draft one packet with both IDs and the duplicate rationale. Issue #41 was closed at 14:00 UTC with the claim “delivered by #63.” The linked sample/gallery#63 is unmerged, so delivery stays unresolved and the packet asks the recorded maintainer for merge and affected-version evidence. A later export can support a verified-fix disposition if #63 is observed merged into the required branch at the recorded revision and the same regression check passes there. The symptom in sample/gallery#42 uses a different code path and remains merely related.

The captured plan row GAL-7 at plan revision 18 is in progress and links PR sample/gallery#63 and all four issues below. The export confirms the PR reference by exact ID and records the PR as unmerged. Projection revisions 17 and 18 refer to the same plan's ordered revisions. Keep the projected tracker state and the authoritative plan state in the result.

| Issue | Linkage | Projection observation |
| --- | --- | --- |
| sample/gallery#41 | Confirmed | Stale projection. Tracker revision 17 says done while plan revision 18 is in progress and PR #63 is unmerged. |
| sample/gallery#43 | Unverified | Missing page. Issue state unknown. |
| sample/gallery#44 | Confirmed | Unordered disagreement. Tracker says done without a comparable revision while plan revision 18 is in progress. |
| sample/gallery#45 | Confirmed | Unverified status. Tracker state field is malformed. |

GAL-7 owner remains Lin. Its review and CI states remain unchanged.

Ticket GALLERY-112 says “Export empty albums without placeholder rows.” Map it to “Empty album exports zero items.” The description claims GALLERY-119 is complete, but that dependency is absent from the supplied snapshot and stays unresolved. Draft status for GALLERY-112 can cite the check and say that GALLERY-119 needs verification.

### Count supplied submissions

When the maintainer asks for intake pressure, state the repository, time boundary, supplied pages and exclusions. Count distinct issue records observed open at the boundary separately from recent qualifying openings in the requested window. Deduplicate receipt delivery by repository and event ID and count each issue ID once in each applicable population. Order distinct events by event timestamp and stable event ID so a late receipt cannot reset a newer state. Keep conflicting snapshots unresolved when the ordering evidence cannot resolve them. For a per-author view, group both counts by verified stable author identity. Apply any supplied capacity and burst limits independently only to verified stable author identities. Count eligible records with unmapped or missing authors in the scoped totals and report their counts in a separate unknown-author row. Mark that row as unverified for per-author attribution and withhold all per-author flags for those records, even when their combined count reaches a supplied limit. Record each policy exclusion with its reason and omit threshold flags if no limits were supplied. For a PR-only request, use the same accounting in a separate PR population. Exclude PRs and alerts produced by the review from issue counts. State the limits of partial coverage. The result is advisory only. Closure, lock and account actions require the existing maintainer authority.

The supplied sample policy flags at least two open issues for capacity or at least two recent openings for a burst. It exempts the maintenance service account. Mira has old open issue #51, recently opened issue #52 that remains open, and issue #57 that opened and closed in the window. Issue #52 has a repeated receipt with the same event ID and its creation arrived out of order after its state update. Jo has issue #53 that opened and closed in the window. Issue #54 has no author ID and #58 has an unmapped ID. The records give no evidence of shared authorship. Both opened recently and remain open. The sample also includes open maintenance issue #55, a pull request and the review's prior alert. Exclude the PR and alert and retain the reason for exempting #55.

| Author or group | Observed open issues | Observed recent openings | Advisory |
| --- | --- | --- | --- |
| Mira | 2 | 2 | Both sample flags |
| Jo | 0 | 1 | No sample flag |
| Unknown author records | 2 | 2 | Unverified per-author attribution, no flag |
| Observed eligible total | 4 | 5 | Partial coverage |
| Service account | Excluded | Excluded | Maintenance exemption in the supplied policy |

Report page 2 missing. The repository total is unknown, and all flags describe the supplied sample.

### Inspect a historical contribution

For a maintainer-selected closed contribution, record the exact source revision, author, relevant files and intended behavior. Compare with the pinned target before proposing a disposition. Classify as superseded if the behavior is demonstrably present, a bounded forward port if the needed change is still missing and its scope holds, or unsuitable if the evidence, compatibility or permission is missing. Carry the original provenance and credit into any later authorized draft.

When root requests a conflict preview, use locally available full commit IDs for the two tips and verify their common ancestor with the existing Git reader. With one verified merge base, use Git three-tree mode (`git merge-tree --trivial-merge <merge-base> <base-tip> <head-tip>`) to report overlapping paths and visible conflict markers without editing the index, checkout or branches. Missing refs or multiple merge bases leave this preview unknown. Treat an empty or clean preview as limited evidence. Use the normal integration checks for any real merge.
