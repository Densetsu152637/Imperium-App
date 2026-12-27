# Pattern guides

Role: shared. Lane: core. Load when: designing, implementing or reviewing the structure of non-trivial code, or selecting framework test evidence.

Load under the [coding standards loading rule](../SKILL.md#apply-these-rules) when designing, implementing, or reviewing the structure of non-trivial code. Existing project/framework conventions win; the [language defaults](../conventions.md#language-defaults) give each language's default paradigm. Pair [function and class structure](structure.md) with the paradigm guide that fits the code; mixed code (for example an object-oriented shell around a data-oriented core) uses each guide for its part.

For fixture selection and focused reruns, open [framework test evidence](#framework-test-evidence).

| Guide | Use for | Languages linked |
| ----- | ------- | ---------------- |
| [Function and class structure](structure.md) | Function reuse; function, class, and module structure in every paradigm | All |
| [Object-oriented](object-oriented.md) | Entities with identity or lifecycle, substitution points, classic design patterns | Java, C#, Kotlin, TypeScript, Python, C++ |
| [Data-oriented](data-oriented.md) | Hot loops over many similar items, engines and simulation, batch processing | C, C++, Rust, C# (Unity DOTS), Java |
| [Functional](functional.md) | Business rules, data transformation, parsing and validation | Haskell, TypeScript, Rust, Python, Java |
| [Process ownership](rust-processes.md) | Child processes and pipelines: who waits, who terminates, arguments, stream draining, parent-chain identity | Rust |
| [Rust failure semantics and tests](./rust-errors-and-tests.md) | Error meanings, exit codes, batch partial success, test isolation and oracles | Rust |
| [Concurrency and I/O](rust-concurrency-io.md) | Bounded queues, cancellation, ordering, bounded buffering, byte fidelity | All |
| [Rust file system](rust-filesystem.md) | File identity, links and junctions, open-then-verify, temporary files and atomic replace | Rust |

Load only the language sections for the code at hand. Per-language conventions, safety, performance and tooling are in the [language guides](../languages/README.md); for a language without a guide, use its official style guide or the [Google style guides](https://google.github.io/styleguide/) when the project sets none. Add a guide only for a recurring pattern family, and a language section only where that language is commonly used with the pattern.

## Framework test evidence

Use this section when selecting a framework check, substituting a fixture dependency or rerunning a named CTest case. A tests-only request can start here. Select the section for the boundary the change crosses.

1. Identify the affected package, observable failure and configured test that can reach it. Find its fixture and hosted job.
2. Keep the tested boundary active. Substitute external dependencies to control timing or remote state. Start each case with a fresh fixture and assert an outcome that detects the failure.
3. Follow the project's [validation requirements](../../../guides/validation.md#shared-validation-rules) and [CI policy](../../ci-and-hardware/SKILL.md#ci-first-checks). Record revision, job or selector, fixture, expected outcome and result. If a harness, device or artifact is unavailable, record that evidence as unverified and identify the job or target needed.

The examples are illustrative and unrun. Use the project's configured selectors and coverage gates.

- For component and platform events, see [Angular](#angular), [ArkUI](#arkui), [Flutter](#flutter), [Kotlin](#kotlin-coroutines-and-flow), [Nuxt](#nuxt), [React Native](#react-native), [Vue](#vue) and [Godot](#godot).
- For HTTP, persistence and release boundaries, see [ASP.NET Core](#aspnet-core), [PHP with Inertia](#php-with-inertia), [Rails](#rails), [Django](#django), [Laravel](#laravel), [Quarkus](#quarkus-native-image) and [Spring Boot](#spring-boot).
- For isolated fixtures and focused selectors, see [C++](#c-and-ctest), [F#](#f-and-fscheck), [Go](#go), [Java](#java-and-junit), [Perl](#perl), [pytest](#pytest), [Rust](#rust), [Swift Testing](#swift-testing) and [Swift I/O](#swift-io).

### Angular

In TestBed, set a signal input with the fixture's component reference and `setInput`, then run change detection. Clear a required label through a rendered control or harness. Assert the error appears and save is disabled. Direct field assignment can bypass signal binding. If save stays enabled, inspect binding and stabilization. For route behavior, navigate through the configured router harness and assert the routed output.

### ArkUI

Use the ArkUI runner on a supported emulator or device. Open details, change a setting and navigate back. Query the control by test ID and assert the updated value after the page returns. A host-side state assertion cannot detect a page that reappears with the old label. Capture the page and control state on the target if rendering stays stale.

### C++ and CTest

In the configured test build, use CTest discovery (`ctest --test-dir <build-dir> -N`), then select the exact discovered case (`ctest --test-dir <build-dir> -R '^BufferRejectsOversize$' --output-on-failure`). Credit a pass only if exactly one test ran and its reported name matches the selected case. That case asserts the oversized input is rejected with state intact. Zero tests, multiple tests or a different reported name leave the target unverified. Check the build directory, registered name and configuration before rerunning.

Use the coverage preset when configured. For buffer bounds or lifetime changes, select the existing hosted AddressSanitizer job if available. For shared-state races, select the existing ThreadSanitizer job if available. Record the job that covers the risk or the missing evidence.

### ASP.NET Core

Use the project's `WebApplicationFactory<TEntryPoint>` fixture with isolated test services. Exercise the HTTP route with an unauthorized request, a permitted request with invalid input, and a permitted valid request. Assert the configured authorization response, validation response and successful status and serialized body. Keep authorization policy, middleware and serialization active when replacing the database or external client. A controller-only call can pass while the route accepts invalid JSON or omits a serialized property. Inspect status and body to isolate the failing boundary.

### Flutter

Use unit tests for calculations, widget tests for rendered state, goldens for visual changes in a stable environment and device tests for platform behavior. For async refresh, inject a clock or service fake and drive applicable loading, failure, retry and success transitions. Assert retry issues a new request and renders new data. A success screenshot misses retry. If retry stalls, check fake completion and advance the test scheduler.

### F# and FsCheck

Where FsCheck is configured, generate inputs and assert an invariant such as normalization preserving the total. Include empty and maximum-sized inputs. If a property fails, record the seed and shrunk case for reproduction. A generator that omits empty input leaves that case unverified. Use the hosted HTTP fixture if the changed behavior is middleware response.

### Go

Use named table-driven `t.Run` subtests and select the affected package and case, for example `go test ./internal/quota -run '^TestQuota$/^at_limit$' -v`. For an inclusive quota, set the table to accept just below and at the limit and reject just above it. Confirm that the named case ran and matched the expected outcome. If the selector exits successfully with no matching subtest, check the parent test and sanitized subtest names. Collect the configured coverage output when it answers whether the changed branch ran.

### Java and JUnit

Use parameterized JUnit cases just below, at and above the boundary with independent expectations. For a database constraint, create isolated rows in the managed dependency fixture and assert the committed result or rejection. A mock exception leaves the constraint unverified. Inspect database state and fixture setup if the second insert succeeds.

### Kotlin coroutines and Flow

Use `runTest` with an injected dispatcher sharing its scheduler. Feed the Flow from an in-memory data source and collect with the existing collector or Turbine. Advance the scheduler and assert loading, failure and a fresh result on retry where applicable. Reading only the final value can miss a dropped event. If collection stalls, check dispatcher ownership and when collection starts.

### Nuxt

Use the configured Nuxt mount, such as `mountSuspended`, and stub the external data auto-import with `mockNuxtImport`. For hydration, open the built route in the browser check and assert that clicking updates the display. A mounted component can render with hydration broken. Capture browser errors and the failed action on the built route.

### Perl

Select the test file with the configured `prove` harness and use `done_testing` after generated cases. Scope a module double to a test with the mocking tool or a localized call-site override. Assert the transport error and run another case with the original dependency restored. For early aborts or leaked doubles, inspect missing TAP assertions and restore the call at fixture exit.

### PHP with Inertia

Use PHPUnit or Pest service fixtures for the domain decision. In an Inertia app, request the HTTP route and use `assertInertia` to check `Orders/Show`, its order and scoped permissions. Assert the configured denial for a separate request. A success status can hide a bad component or prop. Inspect the response and auth fixture.

### pytest

Use the declared `unit` marker for an isolated rule and the `integration` marker for a transaction where configured. Record the selector, for example `pytest -m integration tests/test_inventory.py`, and selected cases. Assert commit and rollback state using the database fixture. If no target collects, fix the marker or path before crediting the result.

### React Native

Create a query client per render fixture, configure retries and clear it at exit. Replace the SDK or routing call with a project double. Feed distinct refresh responses and assert updated content and navigation intent. Shared cache state can mask a skipped refresh. Inspect the calls and rendered data. For critical native navigation or permission flows, use the configured journey on the target build to assert its actual result.

### Rails

Use model tests for persisted constraints, request tests for access, job tests for queues and system tests for browser behavior. Use fixtures for reference records and factories for distinct attributes. Drive a failed export in the job harness and assert failure and retry. An enqueue response can miss a dropped error. Inspect job arguments and the retry record.

### Rust

Use a table of named inputs with independent expected outcomes. Where the async harness supports it, drive timeouts with virtual time or a controlled completion channel and use a trait fake for external I/O. For retry exhaustion, assert the returned error and attempted operations. If cancellation changes, assert that no later attempt occurred after the task completed cancellation. A test that sleeps and checks elapsed time can pass while the task is still running. Await the task result and inspect recorded calls to diagnose missed cleanup.

### Swift Testing

Use `@Test(arguments:)` and create a fixture per invocation. Pass named cart counts below, at and above the limit and assert each outcome with `#expect`. If one invocation affects another, rerun the case in isolation and move mutable state into each test's setup.

### Vue

In Vue Test Utils, await `trigger` and settle the promise before checking the DOM. Mount lifecycle composables in a component host with fresh Pinia state per mount. Configure action stubs to keep exercised actions active. For search, change the term, resolve the response and assert results and unmount cleanup. Direct calls can miss lifecycle hooks. Inspect request and rendered value if results stay stale.

### Django

Use factories for case-specific records and users. Select a model test for a constraint, view or API client for responses, or integration fixture for a transaction. For a scoped endpoint, assert denial for another owner and success for the permitted owner. If both fail, inspect authentication and routing before crediting denial.

### Godot

Use the project's configured headless Godot harness on its hosted runner. For a change to an energy spending rule, test the rule without instantiating a scene. For example, start with two energy, spend three and assert rejection with two energy remaining. If the rule permits the spend, inspect the boundary comparison with the same input.

For scene wiring, lifecycle or signals, instantiate the affected scene, attach it to the test tree, await readiness and drive the input that should emit the signal. Assert the payload and receiver state. When changing teardown, remove the scene and verify that a later event no longer reaches its receiver. A direct handler call can miss a disconnected signal or incomplete teardown. If the observer received nothing, check readiness and connect the listener before the event.

### Laravel

Use factories and the isolated test database, such as configured `RefreshDatabase`. Assert the create response and row for a permitted identity, and denial and unchanged row count for another. Inspect the persisted state if a denied request created a row. Fake outbound mail or dispatch only when its effects are outside the change. To observe handling, use the job fixture.

### Quarkus native image

If the release ships a native image, select the existing hosted check that runs the produced artifact for that revision. Start it with the test profile and verify the configured readiness probe and a behavior that depends on the effective configuration. For a profile-dependent route, wait for readiness and assert the response with the setting applied. A successful JVM test leaves the native binary unverified. If readiness fails or the artifact is missing, record the artifact, profile, probe and relevant startup output or the missing hosted job. Use the configured coverage report where the stage requires it.

### Spring Boot

Use isolated JUnit for pure rules, `@WebMvcTest` for HTTP binding and responses, and `@DataJpaTest` for persistence. Use the configured managed database fixture when engine semantics matter. For a unique constraint, test rejection at flush or commit and confirm no duplicate row persisted. If rejection is missing, check the engine and transaction boundary.

Map required modules and tasks to named cases in per-test XML from the release revision and job. If `orders:test` passes and `orders:integrationTest` skips its required Testcontainers case, credit the unit pass and leave the required boundary unverified. Report optional skips separately. A green aggregate or cached XML from an earlier run cannot fill the gap. Check task execution and report provenance. Rerun the equivalent check on the same revision through the configured hosted job with task-output reuse disabled, and credit the integration case when the fresh report shows it passed.

### Swift I/O

Inject a focused protocol through the initializer for storage or network I/O. Use a fresh in-memory substitute that records requests and returns data or the documented error. For a failed save, assert the surfaced error and retained unsaved data. For a failed fetch, return the transport error and assert retained cached data if the contract requires it. Use successful cases to show the operation reaches the substitute. A substitute that always succeeds leaves error handling unverified. Inspect its recorded requests when the call is missing.
