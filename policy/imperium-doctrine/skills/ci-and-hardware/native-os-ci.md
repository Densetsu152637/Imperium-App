# CI merge gates and OS-native CI

Role: shared. Lane: core. Load when: deciding which CI checks must be green to merge or release, or where the slow jobs run, in a project with an integration branch or CI that builds, tests or packages an application once per operating system.

Slow jobs multiply CI cost, and one slow or unavailable runner (often macOS) can hold every PR. So only the standardised tests gate a merge into the integration branch, and every other job runs on the pull request into the release branch, normally the release train PR.

<a id="no-tests-after-merge"></a>**No tests after a merge.** Normal tests never run on a push to `main`, an integration branch or a prerelease branch. They run on pull requests and on pushes to temporary `train/**` branches. After a merge only release jobs run. A project's stricter branch protection or an explicit user instruction wins, and a project may set other merge gates in its own instructions, but never tests after a merge.

## Terms

- **Standardised tests:** the unit and integration test suites (for example a Rust or web unit-test run) plus lint and format checks, on one OS, normally a hosted Linux runner. Where a project names its required checks, those are the standardised tests.
- **Release PR jobs:** every other job: bundles and release builds, end-to-end browser runs, resource-limit jobs, and the legs on the other operating systems.
- **Release jobs:** tagging, packaging, publishing and the check of the exact release commit.
- **Integration branch:** the branch feature PRs merge into before a release (for example `experimental` or `develop`). A project without one treats its default branch as the integration branch for PRs and as the release branch for releases.
- **Release branch:** the branch releases are cut and tagged from (for example `main`).

## Required checks per merge kind

| Merge kind | Must be green on the exact head being merged |
| ---------- | -------------------------------------------- |
| PR into the integration branch | The standardised tests (one OS) |
| Node PR into a release train branch, security-boundary PRs included | The cheap checks only (lint, format, typecheck, docs checks). The train PR takes the row for its own target. Ordinary PRs do not wait under `local-proof` [merge evidence](../../guides/git-publication.md#merge-evidence) |
| PR that changes a security boundary, straight into the integration branch or `main`, or a release train PR carrying one | The standardised tests on both Windows and Linux, and a hand-merge (root merges it, never a merge train or host auto-merge) |
| Integration branch or release train into the release branch, and every release tag | The full matrix: every leg of every job, macOS included; for a tag, in a release job started by hand or by the tag |

- A security-boundary node PR into a release train runs only the cheap checks. It still gets an attack-first review by a strong critic and a hand-merge once that review has converged; its two-OS tests run on the train PR, which is hand-merged too, as the release trains rule in git publication sets out.
- Release PR jobs never block a merge into the integration branch, whether red, unavailable or not yet run; they block the merge into the release branch.
- Leg outcomes: a leg is **red** when its job ran and finished failing; it is **unavailable** when it was cancelled, timed out waiting for a runner, found no runner, or was skipped by configuration. Unavailable is not red. For release merges and tags a red leg blocks and an unavailable one needs a rerun.
- Merge trains and gate jobs: a train or aggregate gate that waits for every check run on its head would wait for any release PR jobs there too. Configure it to count only the required checks for integration merges; where its script cannot yet do that, the full wait stands.
- A job that a PR into the integration branch skipped is not waived: a defect it finds later is fixed before the merge into the release branch.
- Security boundaries include authentication and authorization, permission and approval checks, sandboxing, guards and deny rules, secret handling, update and signing paths, and input validation at trust boundaries. When in doubt, treat the change as one.
- Security fallback: when one OS's runners cannot run the tests for a recorded cause outside the revision (outage, queue timeout, quota), the PR may merge with the other OS green plus a local run of the unavailable OS's tests on the exact revision. Record the revision, the unavailable OS, the cause and each local result in the PR, and report the leg as unverified on hosted CI. The full-matrix gate before a release still needs that OS green.
- Mobile releases require [device evidence](../user-journeys/SKILL.md#observe-native-accessibility-and-release-coverage). Hold the release while required device evidence is missing or failing.
- Release gates (CI green on the exact SHA that is tagged) are in [release](../operations/release.md).

## Target package qualification

Use this procedure for a release candidate that ships a package, installer or mobile app. Select the applicable checks below from the project's supported targets and distribution method. Keep the project's required coverage and CI checks.

1. Make one row per artifact, target OS and version or runtime. Record the release commit, artifact name and digest, and hosted run URL and attempt. Include the actual hosted runner or device, OS or SDK version, architecture where relevant, and the result of each required check.
2. Run consumer checks on the candidate from the authorized hosted release workflow. Compare its digest with the producer's recorded digest before using the results. Where a physical device is required, record which candidate ran on it and attach the observed result to the same release commit.
3. Mark each row passed only when its required checks pass for that candidate. A failed required check fails qualification. A missing check or a result from another candidate is unverified. Report the failing or missing input and the checks to rerun. Either result leaves the release on hold. Root uses the matrix as evidence under the [release gates](../operations/release.md#release).

### HarmonyOS app

Record the configured HarmonyOS SDK and API level, ArkTS and ArkUI toolchain, target module and build variant. Use that toolchain to assemble the HAP in hosted CI and identify the output in the build record. On the approved target, exercise a state change that should update the ArkUI view, navigate away and back, and check the route parameters and the intended retained or reset state. For example, change a filter, open an item, and go back to the same filtered list. An assembly for the wrong SDK is unverified for the requested target. Unexpected navigation or lost state fails the check. Compare the build profile and target settings, then inspect the state owner and page lifecycle before rerunning.

### Mobile release and React Native updates

Apply the project's coverage requirements. Before any mobile release, require passing tests of the critical flows on physical iOS and physical Android devices. Record each device model, OS version, candidate digest and result. A missing result for either platform is unverified, including when all simulators pass.

For React Native, test the critical flows against the signed hosted release builds. For a JavaScript-only update, record the payload digest, intended channel, and runtime version for each installed native build. Check that the update declares those runtime versions and resolves only for compatible builds. In an approved staging channel, verify that a compatible build starts the candidate and can restore and start the previous compatible update or the embedded bundle using the project's recovery procedure. An incompatible build must stay on its current update. A runtime mismatch for an intended build or a failed restore fails qualification. Compare the build and update metadata and repeat the staged check after correction.

### Windows Python installer

Read installer scope, architecture, entry point and dependencies from the project. Ask about consequential ambiguity that remains, such as per-user versus machine-wide installation. In the authorized hosted job, measure installer size and installed size and list bundled dependencies with the largest contributors. Compare the footprint with the project's budget or prior equivalent release when available. For every installer, use a clean hosted Windows consumer and provision only its declared prerequisites in the approved job. Use a runner without Python on its PATH for a self-contained bundle. For an installer that requires system Python, provision the declared interpreter without unrelated site packages or development tools. Install the exact candidate and launch the installed entry point from outside the checkout with a representative input. A missing DLL or a launch that depends on the developer PATH fails qualification. An undeclared import fails the clean check when the installed program cannot resolve it. Compare the staged dependency list with the installer contents before rebuilding and repeating the clean check.

### Portable Python wheel

Identify the wheel tags and select clean hosted consumer legs matching the advertised Python, ABI and platform support. Build the candidate wheel in hosted CI, record its digest and install that file into a fresh virtual environment. Run the checks outside the source checkout with no editable install or source path override. Confirm the resolved module path is inside the environment's site-packages. For a CLI that ships defaults as JSON, read the JSON resource through the public API and run the installed CLI with an input that exercises those defaults. Check its exit status and output. A control wheel with the JSON omitted must fail this smoke check at the resource read. A failure earlier in startup leaves the control unverified. If the control passes, inspect module resolution and the test input. If the candidate fails, compare its wheel contents and entry points with the package configuration.

### iOS app icon

Select an asset from an approved source and record its origin, permitted use, license and attribution requirements. For an app with light and dark icon variants, inspect each required variant at its display sizes. Use the artwork's bounding box and mask preview to check clipping and contrast against the expected backgrounds. Verify that the project's AppIcon asset catalog points to the intended files and variants and that the built target resolves that catalog. Missing rights leave qualification unverified. Clipped artwork, insufficient contrast against project criteria or the wrong icon in the built target fails inspection. Resolve the rights or correct the source and catalog mapping before rechecking the rendered and built result.

### Vite library

Build in library mode and create the distribution tarball with the project's package tool in authorized hosted CI. Inspect the tarball's file list and package manifest. Confirm that each supported public entry in exports points to the intended ESM path and declaration path, and that the paths exist in the tarball. Compare the configured externals and published imports with the dependency or peer dependency declarations. Install the tarball in a clean consumer outside the workspace under the approved dependency and runner configuration. Import each supported public entry by its public package name, call a representative export and run the consumer's project-native typecheck. For a library that intentionally externalizes a peer, inspect the shipped code for the expected import and exercise an exported operation that shares the consumer's peer instance. Qualification fails if an expected external is bundled or resolves to a different instance, including when runtime import and typecheck succeed. A missing declaration or an unresolved external fails even if the development app runs. Inspect the pack file list, export conditions and dependency declarations before rebuilding and testing a fresh candidate.

### Worked qualification example

The records below illustrate decisions for separate release candidates. For each, the leaf begins at [CI-first checks](SKILL.md#ci-first-checks), opens this guide and records the run attempt, release SHA and each artifact digest before comparing the consumer observations. Root opens this guide from the Train PR step of the git-publication skill, reads the same packet and applies its verdicts under the release gates. A passing row covers only the checks it names.

| Target | Matching candidate evidence | Change one input and reassess |
| --- | --- | --- |
| HarmonyOS | The API 14 release HAP matches the hosted build digest. Reopening the list after viewing an item preserves the same filter. Pass the assembly and state checks. | A HAP assembled for the wrong API level leaves the target unverified. The right HAP with a filter reset fails the state check. |
| React Native | The signed iOS and Android build digests and staged update digest match both physical results. Project coverage passes, the compatible runtime applies and restores the update, and an incompatible build stays on its prior update. Pass the mobile checks. | An older Android digest leaves this release unverified even with a current simulator pass. Hold the release until a physical Android result matches. |
| Windows Python | A clean Windows runner provisions only declared Python 3.13. The installer footprint is within the project budget and the installed command opens a sample without a source path. Pass. | The installed command raises ModuleNotFoundError for an undeclared dependency on the same clean runner. Fail, even if the previous developer machine found the module. |
| Portable wheel | The exact wheel installs in a fresh environment. Outside the source tree, the installed module returns bundled defaults and the CLI prints them with exit 0. Pass. | The control wheel with only its JSON resource removed still resolves the installed module and CLI. The resource read raises FileNotFoundError and the CLI fails at that read. The control detects the omission. |
| iOS icon | The approved usage covers the shipped artwork. Required variants clear the mask at display size and the built catalog resolves those variants. Pass the icon check. | An image with the right bounds and catalog but missing usage rights is unverified. Hold this artifact. |
| Vite library | The tarball contains both declared entries. An outside consumer imports and typechecks and the library operation uses the same peer object as the consumer. Pass. | The same tarball layout with a bundled copy still imports and can typecheck, but object identity differs. Fail. A missing declaration or unresolved peer also fails. |


## Post-merge catch

<a id="post-merge-catch"></a>Only for projects that already have jobs after a merge. Never add one: propose moving them to the PR ([no tests after a merge](#no-tests-after-merge)). Until then, unless the project turns the catch off, root reads the result of every run for a merged change on the integration and release branches. Root reads the result of release jobs in every project.

On a failure caused by a merged change, in the same turn root:

1. Opens a fix-forward task for it (a CI fix round (`doctrine:review-gates`)), or reverts the change when the failure blocks other work or a fix cannot land soon.
2. Records the failure: the run, the culprit change, the cause and the fix or revert task.
3. Merges no further PR that touches the failing area until the integration branch is green there again.

A failure with no clear culprit (a flake, infrastructure, an unavailable runner) is recorded and rerun, not fixed forward. When a project has such jobs and root cannot read their results, the standardised-tests-only rule does not apply: gate merges on the full matrix until it can.
