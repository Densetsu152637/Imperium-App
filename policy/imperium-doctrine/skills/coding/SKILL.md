---
name: coding
description: "Use when writing or changing code: change-size rule, docs alignment, tests, language defaults, pattern guides."
---

# Coding standards

Role: shared. Lane: core. Load when: changing code or code-adjacent artifacts, or when focused test selection, a rerun, a test oracle or a coverage decision needs coding validation.

## Apply these rules

- Keep formatting with the assigned writer. Use [scoped formatting](../ci-and-hardware/SKILL.md#scoped-formatting) for a single-file formatting request, including the check-only mode and the choice between guarded replacement and returning a candidate.
- Follow project/framework conventions and existing helpers. Make the smallest cohesive change meeting requirements; no speculative abstractions or unrelated rewrites.
- Refactors must adapt the affected system wherever the new design requires it, including consumers, interfaces, integrations, tests, and documentation. Remove superseded pieces; do not add compatibility shims or parallel paths solely to preserve the old design. Keep this bounded to the affected system and follow explicit user instructions about preservation, compatibility, or scope.
- Validate untrusted input at boundaries; preserve failures, cancellation, and resource cleanup. Never report failure as success.
- Load [coding conventions](conventions.md) when writing new functions, components, modules or substantial new logic in a language, introducing a language/framework without established conventions, designing/reviewing API or state contracts, or changing error/cancellation/resource handling; only small edits inside an existing function need it. New code follows the language's default paradigm even inside a file written in another style; do not rewrite working code to the default unless the task touches it materially. Splitting a touched file over the size review trigger is not restyling; the [maintainability guide](maintainability.md#change-hygiene) requires it.
- Load the [pattern guides](patterns/README.md) when designing, implementing, or reviewing the structure of non-trivial code: [function and class structure](patterns/structure.md) plus the paradigm guide that fits the code, using only the relevant language sections. Code that starts child processes also loads [process ownership](patterns/rust-processes.md). Rust code that touches the file system also loads the [Rust file system guide](patterns/rust-filesystem.md). Load the paradigm guide whenever you write new functions, modules or substantial new logic; only small edits inside an existing function need none. Project conventions take precedence, but a surrounding file's style is not a project convention.
- Load the [language guide](languages/README.md) for each language when writing new functions, modules or substantial logic, or reviewing such code; small edits inside an existing function need none. Every non-trivial code review also checks for missed optimisations with [performance review findings](performance.md#review-findings) and the relevant [workload section](performance.md#workloads); load the whole [performance guide](performance.md) when changing a hot path or a performance-sensitive workload.
- Load the [maintainability guide](maintainability.md) (file, function and complexity limits, how to split, change hygiene, review) and the [design and readability guide](design.md) (decoupling, dispatch, readability, documentation) when creating files or modules, adding substantial code, or reviewing code. A change that touches a file over its size review trigger splits that file under the trigger in the same pull request; put a new responsibility in a new module.
- Load [UI design](ui-design.md) when designing, building or reviewing a user interface (app, website, component or theme); a UI change also updates its [user journeys](../user-journeys/SKILL.md).
- Load [writing](writing.md) when the deliverable is documentation, a specification or a report, and [onboarding](onboarding.md) for first work in an unfamiliar repository.

## Documentation alignment

- Documentation is part of the deliverable, not optional polish. Reflect every repository implementation/refactor in relevant project documents in the same task: identify affected docs during scoping, assign ownership with implementation, and update behavior, interfaces, configuration, architecture, and usage. An implementation/refactor without a doc update is incomplete unless the result states an explicit "no documentation impact" reason (for example, a purely internal change with no behavior, interface, configuration, architecture, or usage effect). Prose-only or trivial edits need no new docs.
- Default home is the project's `docs/` folder unless the project already has an established documentation location or convention, which wins. For a non-trivial implementation/refactor in a project with no docs, create a focused `docs/` page rather than skipping; README and inline comments complement but do not replace it.
- Write or update docs from the final code as a verification pass: any mismatch, gap, unhandled case, or unclear behavior surfaced while writing is an implementation defect to fix or report, not something to paper over in prose.
- Commit doc changes with the implementation they describe (same commit or same task series) so doc-bearing commits are routine.
- Compare affected documents with the final implementation during acceptance and report unresolved gaps. For research implementations with a maintained research paper, also load the scoped paper-update rules in skill `doctrine:research`; ordinary software work needs no paper artifacts.

## Validation and completion

- Add/update behavior-focused tests for material behavioral changes and regressions, covering relevant edge/failure paths. No tests that mirror implementation, and no runtime tests for prose-only or reversible low-impact edits without behavioral risk.
- A new test, check, drill or proof counts only once it has been seen failing against a deliberately broken version; report how it was broken.
- Prefer a failing reproduction before implementation when practical. For a new or changed check, record the observed failure and passing repair through the authorized verification path.
- Rely on PR CI for required project format/lint, type/build and focused checks: do not run them locally for routine validation ([CI-first checks](../ci-and-hardware/SKILL.md#ci-first-checks)). Cite the PR run as validation. Run locally only for the exceptions there: a CI failure its log cannot explain, a recorded hosted-CI outage, a private repository, a check that needs hardware the hosted runners lack, local PR checks that a project or the owner has switched on, or a merge evidence receipt.
- Measure before claiming performance gains.
- For an independent locale catalog audit, follow [user-facing text conventions](conventions.md#user-facing-text).

### Select the check

For stack-specific test selection, reruns, test oracles or coverage decisions, open the [language index](languages/README.md) even if source code is unchanged. Follow its guide and companion rules for the code under test. Identify the changed contract, its owner and the closest public boundary that can observe a regression. Read the package manifest, checked-in runner configuration and CI invocation to find the actual runner, package, test filter and required platform. Check test discovery in the result. A successful command that found zero tests, matched the wrong package or skipped the target leaves the contract unverified.

Use a compiler or type assertion for a static contract, a behavior test for state or output, an integration fixture for a service boundary, and a device or browser journey for behavior that depends on that environment. When the change crosses those boundaries, pair the checks. A type check, lint pass or covered line has no assertion about what the user sees.

### Witness the failure and the fix

Use [CI-first checks](../ci-and-hardware/SKILL.md#ci-first-checks) for both runs and the stack examples below. Routine checks run in PR CI. For a local run allowed by that policy, including an explicit user request, record the reason and follow the applicable scope, lease and evidence conditions.

1. Name the externally observable result and its nearby passing case. Use the existing defect or an isolated fixture with the relevant behavior broken. Keep production data and normal configuration outside the experiment.
2. Run the focused case and read the named assertion and actual result. Treat a missing dependency, fixture startup failure or exception unrelated to the contract as a setup problem. Repair the fixture and repeat until the expected assertion fails. If the case unexpectedly passes, confirm it ran and strengthen the input or assertion before accepting any fix.
3. Restore or fix only the behavior under test. Run the same case with the same fixture and filter, then the adjacent cases and the applicable CI checks. Record the failing assertion, passing rerun, command, revision and limits. Keep a reproducible failing control without committing the broken implementation.

In this Node example, the inventory contract keeps a reported stock count of zero and defaults an omitted count to one. The first named case fails because the fallback treats zero as omitted. Replace `reportedCount || 1` with `reportedCount ?? 1` and require both cases to pass.

```js
const assert = require('node:assert/strict')
const test = require('node:test')

const stockCount = (reportedCount) => reportedCount || 1

test('keeps a reported stock count of zero', () => {
  assert.equal(stockCount(0), 0)
})

test('defaults an omitted stock count', () => {
  assert.equal(stockCount(undefined), 1)
})
```

### Characterize behavior before a refactor

When existing tests leave a behavior the refactor must preserve unpinned, choose the exposed entry point and a fixture that distinguishes the plausible results. Run that fixture on the approved unchanged base through the authorized check path. Record the base revision, input, command and observed output. Turn the observation into a fixed assertion, then run the same fixture and assertion on the refactored revision. Expectations inferred from the refactor leave preserved behavior unverified. If work on the refactor has started, run the fixture separately on the unchanged base. If neither a base run nor authoritative prior evidence is available, name the missing observation. This is a risk-based check, with the reproduction order in [Witness the failure and the fix](#witness-the-failure-and-the-fix).

In this synthetic example a CSV normalizer reads one quoted field per line. On the approved base, each doubled quote decodes to one double quotation mark (`"`), blank physical rows disappear, and a quoted empty field survives. Record the observed array before extracting the row normalizer and replay it through the same CSV entry point.

```json
{
  "input": "\"Dock \"\"A\"\"\"\r\n\r\n\"\"\r\n\"West\"",
  "observed": ["Dock \"A\"", "", "West"]
}
```

A refactor that filters empty strings after decoding loses the quoted empty field. A test whose expected array also drops that field can pass on the refactor. Replay the pinned base assertion to expose the loss, then filter blank physical rows before decoding and rerun.

### Choose a focused fixture

Use these examples with the repository's existing toolchain. Commands and fixture names are representative. Check selectors and available targets against the repository, and report an unavailable runner or environment as unverified.

#### C++

For a configured GoogleTest target, put shared setup in a `TEST_F` fixture with a fresh temporary directory per case. Build the project's test target, then run a named case with `ctest --test-dir build -R MissingIndex --output-on-failure` if discovery exposes the case, or filter the test executable with `--gtest_filter=IndexTest.MissingIndex`. A missing index should return the documented error. If the process crashes before the assertion, inspect the failure output and run the configured ASan or UBSan job on the same case. For instrumented builds collect gcov data and report the lcov result for the tested targets where configured. If the failure appears only in the full suite, inspect fixture isolation and order dependence.

#### Flutter

Use `flutter test` with the focused file for pure Dart units and widget tests. For a widget change, pump it, act through a finder and assert the visible result. Use `matchesGoldenFile` for visual output where configured, with pinned fonts, dimensions and rendering settings. Inspect the image diff and justify intentional changes in review before regenerating the golden. A missing font or noisy pixel diff calls for reproducing the environment. Run the configured device case with `flutter test integration_test/checkout_test.dart -d <device>` or the project's device job when the behavior needs platform services. A widget pass establishes the rendered state in its fixture. Track the device result separately.

#### Go

Use cases named with `t.Run` and vary the input and expected result in a table, including a boundary case that fails on the old implementation. Use `httptest.NewRecorder` for handler status and body or a disposable `httptest.NewServer` for client behavior, and close the server. Store intentional golden outputs in `testdata` with changes reviewed as fixture diffs. Keep a fuzz failure in the retained corpus or as a fixed regression input. Rerun the seed with a named `go test -run` filter. Use the [Go tooling guide](languages/go.md#tooling) for race and benchmark commands. If the project collects coverage, interpret the owning package’s report and note whether the failure case was included.

#### Kotlin

Use the project's Gradle wrapper and test engine. A configured Kotest suite can run via `./gradlew :orders:test --tests '*OrderSpec'` with the equivalent wrapper on Windows. Name parameterized rows with `withData`, including the broken boundary. With `runTest`, inject a test dispatcher sharing its scheduler and use `advanceUntilIdle` on finite work. Assert completion or cancellation, then use MockK at the dependency boundary and `checkAll` with project generators for a property. Record a failing seed or minimized case. A timeout with real dispatchers is a fixture diagnosis before it supports a regression claim. When the owning module applies the Kover plugin, use its configured task such as `:orders:koverXmlReport` and report the modules it includes.

#### C#

Use `dotnet test` on the owning project. An xUnit `Theory` with inline or member data covers distinct boundary values, and a test-data builder gives each case a valid default with only the relevant field overridden. With `WebApplicationFactory<Program>`, replace external dependencies explicitly and use a fresh test database or unique schema when persistence is part of the contract. Dispose the client, host and test resource. Check the HTTP status and response, then capture the persisted state if promised by the API. A failure that only appears when tests run together warrants checking shared service state.

#### F#

Use the configured runner under `dotnet test`. Generate only valid domain inputs with an FsCheck arbitrary and use a shrinker that keeps their invariants. Report a minimized counterexample and preserve it as a named regression case where useful. Inject a function stub at the I/O boundary and let the pure transformation run normally. For an ASP.NET Core boundary use `WebApplicationFactory` with isolated dependencies and assert the HTTP result. An invalid generated input may expose a generator defect. Recheck the invariant before attributing the failure to application behavior.

#### Perl

Use `prove -l t/order.t` when the project uses prove and `Test2::V0` for existing Test2 assertions. Give the case a temporary directory and scope a `Test2::Mock` mock to an external adapter. Assert the returned value and the expected diagnostic on a failed read, then drop the mock before the next case. If a test passes only in a particular order, look for a leaked override or shared fixture. Use Devel::Cover only where configured and note which files the run measured.

#### Python

Run a named case from the pinned environment, for example `python -m pytest tests/test_orders.py::test_invalid_order`. Use `tmp_path` for a writable fixture and `pytest.mark.parametrize` with named valid and invalid cases. Patch with `monkeypatch` at the lookup boundary and use `pytest.raises` with the expected exception type and diagnostic when the API raises. If collection or an unrelated import fails, repair the environment and rerun the named case before crediting any failure. Report the measured package and configured coverage options when the project collects coverage.

#### Quarkus

Inspect the Maven or Gradle wrapper plus the project's `quarkus-junit5` and Camel test dependencies. In an existing `@QuarkusTest` suite, use `@QuarkusTestResource` with `restrictToAnnotatedClass = true` where supported, or use the repository’s configured class scope. Start and stop a disposable service or fixture server within that scope and supply its endpoint to the application. Assert status and decoded payload through the project's HTTP client tests. For a Camel route, use its test profile and a `MockEndpoint` at the downstream boundary, then assert the message and failure routing. If the resource fails to start or the mock sees zero messages, diagnose the endpoint and route selection first. Use the existing `@QuarkusIntegrationTest` phase for the packaged application when that boundary is in scope.

#### React

Follow the [React testing rules](languages/react.md#testing) and [configured tooling](languages/react.md#tooling). Read the package test script and runner config to determine whether the affected suite uses Vitest or Jest and which selector applies. Give each component case a fresh provider fixture, such as `MemoryRouter` with one starting route. For an existing MSW fixture, let the failed-request case override its handler and call `resetHandlers` in teardown. Investigate an unexpected request or leaked override before counting the assertion. If axe is configured for components, scan the states the test renders after the action, including an error state when it is in scope.

#### Rust

Read the workspace manifests to select the owning package and targets. Run a focused regression with `cargo test -p orders --test checkout missing_order` using the actual target and case names. Match the expected error variant and relevant fields. For async cases, use a fresh fixture per test and the configured runtime, such as `#[tokio::test(start_paused = true)]` with Tokio's test time support for timer logic. With configured proptest generators, retain the minimized failure. Diagnose a timeout or shared resource collision before counting it as a regression. If the project already uses cargo llvm-cov, select the same package and targets in its hosted coverage job. A local build follows [build output](../ci-and-hardware/SKILL.md#build-output). Local tests and coverage runs require their own existing authorization. Unit coverage leaves external I/O and unrun features unverified.

#### TypeScript public types

Use the repository's configured type-test runner or `tsc --noEmit` target with its test configuration. Import the public entry and assert the inferred type for a valid call. Put `@ts-expect-error` immediately above one otherwise valid call with the forbidden argument. Temporarily widen the public signature to accept it and require the compiler to report the unused directive. Restore the type and rerun. If the directive hides a separate error, fix the fixture first. Pair with runtime tests for observable behavior and boundary validation.

For a minimal fixture, import the production signature in the real type-test project. This standalone model shows the intended assertions.

```ts
declare function quantity<T extends number>(value: T): T

type Equal<A, B> = (<T>() => T extends A ? 1 : 2) extends
  (<T>() => T extends B ? 1 : 2) ? true : false
type Assert<T extends true> = T

const exact = quantity(2)
type Inferred = Assert<Equal<typeof exact, 2>>
// @ts-expect-error quantities must be numeric
quantity('2')
```

### Verify browser journeys

Use the [browser verification guide](../browser-verification/SKILL.md#journey-verification) for the journey and the [flake register](../ci-and-hardware/SKILL.md#flake-register) for retry and entry decisions. In a configured Playwright project, isolate per-test state and keep the first failing attempt’s artifacts under the CI policy, for example trace `retain-on-failure`, screenshot `only-on-failure` and video `retain-on-failure`. Publish a CI summary with the revision, test and project names, failed step, attempt outcomes, and access-appropriate links to the trace and retained artifacts. For suites already supporting quarantine, include the separately reported run if available.

### Report coverage and limits

Record runner, target, filters, fixture and check output beside the tested revision. Use the repository's required threshold and denominator, with per-package results when available. For a package-level claim, link to the existing hosted coverage job and record the package result for that revision. When there is no configured job or package result, leave package coverage unverified. Inspect whether changed branches and failure paths have assertions before relying on a percentage. Treat skipped environments, test discovery gaps and APIs backed by mocks as limitations of the run.

Use [measuring maintainability](maintainability.md#measuring) for structural review. When a configured structural analyzer is relevant to a scoped refactor, compare the affected locations before and after using the same scope, analyzer version and rules. Pair the comparison with behavior tests and report mismatched or unavailable measurements as unverified.

#### Repair a coverage gap

Open the hosted coverage report for the approved base. Locate the owning package, file, condition and unexecuted outcome. Find a caller-visible result for that outcome and choose an input at the decision boundary plus a nearby passing case. Add a named assertion at that boundary. Demonstrate its sensitivity on a deliberately wrong result through the authorized check path, then restore behavior and rerun the same assertion. An assertion-free test can execute the branch and still accept a wrong result.

Compare the hosted report from the tested head with the base report. Record both revision and run locators, the same runner and coverage configuration, owning package, include/exclude rules, test filters, the coverage metric, and its covered and total counts. For branch coverage, match the inventory of instrumented branches or a digest of their stable identifiers. Inspect the original branch in the new report. If the scope, configuration, metric, branch inventory or denominator differs or cannot be verified, report the counts separately and leave the direct comparison unverified. Use a comparable hosted run if the comparison is required.

This synthetic report pair puts an uncovered expired-coupon branch in `checkout/coupons.js`. At the expiration instant the checkout must return `expired`, while a coupon valid for another second still returns `applied`. Temporarily return `applied` after entering the expired branch. The invocation still executes the branch, but the new assertion fails. Restore the correct result and verify that the head report records the original branch hit and moves from 11 of 12 to 12 of 12 branches in the same scope. A narrowed report at 10 of 10 cannot establish that improvement.

```json
{
  "coupon": { "expiresAt": 1720000000 }, "now": 1720000000, "expected": "expired",
  "before": {
    "revision": "approved-base", "run": "checkout-41", "package": "checkout", "runner": "node24/v8", "config": "branches-v1",
    "metric": "branches", "include": "checkout/**/*.js", "exclude": ["checkout/**/*.test.js"],
    "scopeDigest": "sha256:aab3a945d3a31f64d7dbdd54d40b6a6cd74b0c1137f60a84546070cb38c7cbc7",
    "filters": "all checkout tests", "covered": 11, "total": 12, "expiredBranchHits": 0
  },
  "after": {
    "revision": "test-head", "run": "checkout-42", "package": "checkout", "runner": "node24/v8", "config": "branches-v1",
    "metric": "branches", "include": "checkout/**/*.js", "exclude": ["checkout/**/*.test.js"],
    "scopeDigest": "sha256:aab3a945d3a31f64d7dbdd54d40b6a6cd74b0c1137f60a84546070cb38c7cbc7",
    "filters": "all checkout tests", "covered": 12, "total": 12, "expiredBranchHits": 1
  }
}
```
