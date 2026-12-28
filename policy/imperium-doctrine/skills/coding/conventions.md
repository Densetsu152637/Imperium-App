# Coding conventions

Role: shared. Lane: core. Load when: selecting language, design or async defaults under the coding-standards loading rule.

Use the [coding standards loading rule](SKILL.md#apply-these-rules) to select relevant sections. Existing project/framework conventions take precedence; this reference supplies defaults where they are missing.

## Language defaults

FP = functional programming
OOP = object-oriented programming
DOD = data-oriented design

| Language                | Default paradigm and emphasis                                                                             |
| ----------------------- | --------------------------------------------------------------------------------------------------------- |
| Haskell                 | FP; pure transformations, algebraic data types, explicit effects                                          |
| C++                     | OOP/DOD with value semantics, RAII, composition, and generic algorithms and templates                     |
| C                       | DOD; Procedural/structured; explicit data ownership, lifetimes, and cleanup                               |
| C# / Java               | OOP; cohesive types, interfaces at boundaries, composition                                                |
| TypeScript / JavaScript | FP by default: pure functions, immutable data, injected dependencies, [language-specific failure contracts](languages/typescript-javascript.md#failure-contracts), and modules/components for structure, with classes only for framework or API requirements, typed boundary errors, or resource lifecycles |
| Python                  | Procedural/functional core; classes for domain state and behavior; idiomatic iteration                    |
| Rust                    | FP where possible on a DOD, ownership-first base; `Result`/`Option` combinators and `?`, iterator chains, immutable bindings, side effects at the edges; structs/enums/traits for data |
| Go                      | Procedural composition; small interfaces, explicit errors and concurrency ownership                       |
| Kotlin / Swift          | OOP + functional/value-oriented design; idiomatic framework conventions                                   |
| F# / OCaml / Scala      | FP-first; algebraic modeling and explicit effects; idiomatic interop                                      |
| SQL                     | Declarative, set-based queries; explicit joins, constraints, and transactions                             |
| Shell / PowerShell      | Procedural orchestration; small commands/functions, quoted paths, explicit failure handling               |

Prefer local, controlled mutation when it makes an algorithm clearer or more efficient; avoid hidden shared mutable state. New code follows its language's default even inside a file written in another style; do not restyle working code unless the task touches it materially. Splitting a touched file over the size review trigger is not restyling; the [maintainability guide](maintainability.md#change-hygiene) requires it. Concrete, checkable FP rules for TypeScript/JavaScript, Python and Rust are in the [functional pattern guide](patterns/functional.md#languages).

Each language's conventions, safety pitfalls, performance and CI tooling, including languages this table does not list, are in the [language guides](languages/README.md).

Function reuse, function and class structure, and paradigm patterns with per-language idioms are in the [pattern guides](patterns/README.md).

## Errors and asynchronous work

- Use the existing error strategy. Catch only to recover, add context, clean up, or present a safe error; do not swallow errors or expose tokens, raw sensitive responses, or stack traces in user-facing messages.
- Await or explicitly handle every asynchronous operation; a `void` prefix does not itself handle a rejected promise. Own cancellation, loading state, and cleanup.
- Prevent stale or cancelled requests from overwriting current state, including error and loading state; use cancellation plus a current-request/lifecycle guard where cancellation alone cannot guarantee this.
- Validate HTTP status, decoding, and application-level success per the endpoint contract. Reuse shared request helpers; do not introduce a second `Result` or `Either` library beside the project's own.
- <a id="result-first"></a>Callers must handle result values or documented exceptions according to the owning language and project contract, including [TypeScript async services and assertion helpers](languages/typescript-javascript.md#failure-contracts). Rust remains [Result-native](languages/rust.md).
- <a id="fail-closed"></a>Guards fail closed: a security guard (permission, authorization, sandbox or command check) denies when it throws, cannot parse its input, or passes a size, depth or time limit, and gives a visible reason (the denial message or a log the user can read). A guard that cannot fail closed on some path documents that path as fail-open.

### User-facing text

Where the project localizes, put user-facing strings in its message or resource files under keys, and use the localization library's plural, date and number formatting instead of concatenation.

For independent locale review, use the Verify localization and text handling guidance in [user journeys](../user-journeys/SKILL.md).

### Existing helper conventions

Inspect and use shared helpers and preserve connector rejections.

React effect cleanup, cancellation and event-handler failure rules live in the [React guide](languages/react.md#effects). Verify helper paths and APIs exist; do not assume every project contains a given helper or copy missing helpers blindly.
