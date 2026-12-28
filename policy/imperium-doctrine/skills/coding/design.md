# Design and readability guide

Role: shared. Lane: core. Load when: creating files or modules, adding substantial code, or reviewing code for coupling, dispatch, readability and documentation.

Load under the [coding standards loading rule](SKILL.md#apply-these-rules), with the [maintainability guide](maintainability.md), which holds the size limits, change hygiene and the [review classification](maintainability.md#review) for these rules. [Function and class structure](patterns/structure.md) holds the design rules both build on.

## Large dispatch fix

A `match` or `switch` that crosses a [large dispatch](maintainability.md#large-dispatch) threshold is fixed this way.

Preferred fix: inject the handler itself, not a registry the consumer looks up.

1. Each case becomes its own handler implementing one interface, trait or protocol.
2. A factory resolves the key to a handler once, at the composition root or wiring time where the kind is known (configuration load, session or connection setup, construction). A registry or map is acceptable only inside that factory; an unknown key fails there, at wiring time.
3. The consumer receives the resolved handler by injection (constructor, parameter or field) and calls it, with no map lookup or match in the consumer or the hot path.

A per-call lookup is a review finding unless the key truly varies per call, such as the message type in a router; even then the router looks up once at the edge and hands the resolved handler onward.

Language notes (idioms and pitfalls are in each [language guide](languages/README.md)):

- **Rust** ([guide](languages/rust.md)): inject `Box<dyn Trait>` or a generic `T: Trait`; prefer generics for static dispatch on hot paths.
- **TypeScript and JavaScript** ([guide](languages/typescript-javascript.md); React also loads the [React guide](languages/react.md)): pass the handler object or function; in React, provide it through a prop or context.
- **Python** ([guide](languages/python.md)): inject the `Protocol` instance.
- **Go** ([guide](languages/go.md)): inject the interface value.

When the set of cases is closed and compile-time checking matters, prefer an exhaustive enum over a stringly-keyed registry.

### Hosted-loader exception

In a host whose loader refuses `$` (the plugin API object) unless it is passed a named function declaration, as hooks modules of some hosts do, handlers cannot be injected or resolved by a factory. Command and action dispatch there stays a `switch` of one-line delegations to named function declarations: each arm is a single call, with no logic, and the arms hold no inline functions. This form is allowed at any arm count; the review does not flag it as a [large dispatch](maintainability.md#large-dispatch). Any logic in an arm moves into the named function; a dispatch outside such a host still follows the fix above.

## Decoupling and interfaces

- At I/O and substitution boundaries (storage, network, clock, external services, or a second real implementation) depend on a narrow interface, trait or protocol that names only the operations the caller uses, not on a concrete type; elsewhere, concrete types are fine ([interfaces at real boundaries](patterns/structure.md#class-and-module-structure)).
- Pass dependencies in (constructor, function argument or context) instead of reading globals, singletons or environment variables deep in the code; read configuration once at startup and pass it down.
- No cyclic dependencies between modules or packages. Go and Rust crates reject them at build time; within a crate or package, check with `madge --circular` or ESLint `import/no-cycle` (TypeScript and JavaScript), `import-linter` or `pydeps` (Python), or the project's equivalent. Break a cycle by moving the shared piece into a lower module or by inverting the dependency through an interface.
- Keep a small, documented public surface and private internals; a caller that reaches into another module's internals is a coupling defect.
- Keep the domain independent of frameworks and transport: HTTP handlers, CLI parsing, ORM models and message formats convert to and from domain types at the edge.
- Do not leak implementation types across layers: a storage row, an HTTP client response or a third-party library type stops at the adapter that owns it; return domain types or the module's own error type instead.
- One responsibility per module; a module whose description needs "and" is two modules.

## Readability

- Names reveal intention and units (`timeout_ms`, `retry_limit`, `is_expired`); no abbreviations a newcomer would have to decode, and no single letters outside short loops and conventional math.
- No magic numbers or strings: give limits, timeouts, status codes and repeated literals a named constant beside their use or in the owning module.
- Comments explain why (constraints, trade-offs, links to issues or specifications), not what the next line does; delete comments that restate the code.
- Every public function, method, type and interface, trait or protocol carries a doc comment in the language's standard form (rustdoc `///`, JSDoc or TSDoc, docstrings, Go doc comments; see the [language guide](languages/README.md)). It states purpose, inputs and outputs, errors, panics or throws, and non-obvious side effects; an interface's comment states the contract implementers keep. A private helper gets one only when its name and signature leave the intent unclear.
- In a function over 100 lines (only an exempt kind) and in a state machine, give each major block, state or transition group a short comment on what it does and why, where the doc comment cannot carry it; block level, not line-by-line narration.
- Each boundary returns one consistent error type or result shape; translate lower-level errors there instead of letting each caller see a different library's errors ([errors](conventions.md#errors-and-asynchronous-work)).
- Delete dead code, commented-out code and unused parameters, imports and feature flags in the code you change; version control keeps the history.
- Replace boolean flag parameters with an enum, two named functions or an options type; keep parameter counts within the limits by grouping related values into a struct or options object.
- Prefer composition to inheritance; inheritance deeper than two levels below a framework base class needs a stated reason.
- Make data immutable by default and mutate only locally ([immutability](patterns/functional.md#immutability-and-copy-on-update)).

## Duplication

- Extract shared code at the third occurrence when the copies share one reason to change (rule of three); two copies may stay. Coincidentally similar code that changes for different reasons stays separate ([function reuse](patterns/structure.md#function-reuse)).
- No premature abstraction: no interface with one implementation and no test double, no generic parameter with one instantiation, no plugin point without a second plugin.

## Testability

- A pure core needs no mocks: test it with inputs and expected outputs.
- Put a seam (an interface, a function parameter or an injected client) at each I/O boundary so tests can substitute a fake; do not mock what you own inside the core.
- Code that needs a global reset, a sleep or a live service to test is a design smell; fix the seam rather than the test.

## Server application boundaries

Use this section when implementing or reviewing a changed request, startup, persistence or worker boundary. Confirm the manifest, application entry and configured test target. A service-free helper edit such as a pure display-label change uses its language guide. Apply [CI-first checks](../ci-and-hardware/SKILL.md#ci-first-checks). The critic verifies the same revision and observed effects. A missing harness or lifecycle observation stays unverified.

In an existing handler, even a small edit to commit placement changes transaction ownership and counts as substantial logic for the coding guide. Trace a failed update through the registered route and verify by a fresh read that the record is unchanged after failure. Use the existing application fixture. The cases below give expected outcomes for synthetic input.

### HTTP contracts and connectors

Apply the [interface contract review](../architecture/SKILL.md#contracts-and-persistence). Use the provider's versioned schema for existing generated types or fixtures. Replay an old consumer with a saved payload and follow the cursor with stable filters and ordering. An expired cursor returns a stable error. Document cursor lifetime, write retry eligibility and throttling status, with `Retry-After` if contracted.

Trace approved configuration, registration and discovery for an existing connector. Use the configured test transport with a synthetic response and check consumer decoding. If you remove registration, the fixture fails at discovery before transport. Document actual keys and owner.

### ASP.NET Core

Bind typed options with `ValidateOnStart` when invalid configuration must stop startup. Valid options let the test host serve the expected response. An invalid required option means the host fails before serving and identifies the option safely. Scope validation rejects a scoped dependency captured by a singleton. Exercise any changed EF Core projection.

### FastAPI

Use the app factory and enter `TestClient` as a context manager. Use a session dependency override only for contract isolation and restore it at teardown. Submit `{"label":"sample"}` to the registered route and check the response excludes diagnostic fields. With default validation, malformed JSON returns 422 and the handler count stays zero. Check the OpenAPI route schema if contracted.

For cleanup evidence, keep the production session dependency registered and inject an observable factory beneath it. Trigger the mapped error through the route and verify one close by the production dependency. When asserting rollback of a changed write, observe the same written key in the fixture database within the transaction before the error, then use a fresh read outside it to check no partial write. Exercise the actual lifespan with an observable first resource and failure at the next acquisition. Verify registration of each cleanup before the next acquisition. When the second acquisition fails, startup surfaces the failure and the first resource is closed exactly once. Inspect async dependencies for blocking I/O.

### Django and Celery

Drive the registered Django or DRF view through the native client with multiple rows. Use `select_related` for single relations and `prefetch_related` for collections. Count queries during serialization at two collection sizes. Equivalent payloads with per-row query growth reveal an N+1 regression. An unauthenticated request returns the contracted refusal and writes no row.

Where Celery is configured, observe commit and rollback with `transaction.on_commit` and a transaction-aware fixture. Commit queues one message, rollback queues zero and redelivery leaves one effect for the same operation key. In the rollback case, observe callback registration for that key before rolling back, then check that no message for it is queued. Check persisted effects, retry limits and terminal failure. Require idempotence before late acknowledgement. Check scheduler ownership and changed chains. Eager tests leave worker acknowledgement unverified.

Select the affected hosted Django check by surface. Review migration drift for models, deployment checks with test settings, the asset build for static files and contract tests for API changes.

### Ktor

Load real routing and scoped plugins in `testApplication`. Valid JSON returns the typed success body. Invalid JSON returns 400 with the declared error and the service spy stays empty. Exercise a valid sibling route to check plugin scope.

### Laravel

Use the application test client with normal middleware. Pass `FormRequest` `validated()` fields to the service. Observe persisted writable attributes, casts and scopes where changed. If validation prohibits a server-owned field, the fixture returns 422 and the database row is unchanged. If it strips the field, check it never reaches the service. Verify scoped bindings are fresh across requests or jobs.

In hosted CI, dependency setup precedes autoload and schema setup precedes dependent tests. Other independent checks can run in parallel. Exercise affected migrations and cache generation with test settings. For changed scheduling, check registration and observe job completion or bounded failure in the existing worker fixture. Missing worker evidence remains pending.

### NestJS

Use `TestingModule` with production bootstrap and replace only the affected provider dependency. The guard rejects absent credentials with 401. With authorized context and invalid DTO data, the pipe emits 400 and the provider spy stays empty. Valid input reaches the provider once. A known conflict maps to 409 and an unexpected exception produces a safe 500 body. Map typed synchronous authentication outcomes at HTTP. Narrow caught async service failures to typed exceptions for callers. Deliberate synchronous assertion helpers may throw for invalid input.

### Spring Boot and Quarkus

In the wired Spring `MockMvc` fixture, invalid DTO data yields a public validation error with zero service calls. For a changed multi-write operation, the Spring service owns the transaction. Fail after the first write, such as inserting an item before creating its history row. Observe the exact item key in the fixture database within the transaction before injecting failure. Use a fresh read outside the operation and any test transaction to check that neither write remains.

For Panache use the project's `@QuarkusTest` with CDI wiring and a unique key absent before the request. In the business transaction, flush the first insert and confirm with a database read in the same transaction that the exact inserted row by key exists. Use the enlisted connection or a scalar query that bypasses the ORM cache. Then inject failure. Check the typed conflict response, followed by a fresh read in a separate transaction where the same key is absent. A staged-only insert or a write for a different key fails the pre-failure observation.

For a changed Camel route, verify failures stay out of the success destination. Use hosted Java build evidence.

### Rails

Submit a valid form through the Rails request fixture and check the stored attributes. For Hotwire, assert the negotiated turbo-stream response or frame behavior in the configured test. An invalid create returns 422 and the record count is unchanged. For an invalid update, assert 422, reload the row, and check all changed attributes are unchanged from their saved original values. A control changing an attribute from sample to revised while the count stays fixed must fail this check.

For a requested YJIT decision, compare cold boot, peak memory and throughput on the same supported runtime and workload. Leave the decision pending without measurements. For changed queue, cache or realtime behavior, use the application's existing integration fixture.

### tinystruct

If both entries exist, use the direct dispatcher and HTTP adapter fixtures. Resolve the registered route and exercise the same action with the same injected dependency and synthetic input. Compare normalized results and the HTTP contract. A missing registration yields a dispatch or route failure with no service call. Use the supported entry when only one exists.

### Protocol digest interoperability

For an existing Ethereum Keccak-256 contract, use its established library and project-pinned protocol vector. Assert matching encoded bytes using the vector input encoding. Substitution with SHA3-256 produces a mismatch on a distinguishing vector. Missing variant, encoding or vector leaves interoperability unverified.
