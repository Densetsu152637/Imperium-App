# Language guide: Kotlin

Role: shared. Lane: core. Load when: writing or reviewing Kotlin code (JVM, Android or Multiplatform).

## Paradigm

- Object-oriented plus functional, value-oriented design with idiomatic framework conventions, per the [language defaults](../conventions.md#language-defaults).
- Model data with `data class`, closed variants with `sealed` interfaces and exhaustive `when`; prefer `val` and read-only collections; keep side effects at the edges.

## Conventions

- Follow the Kotlin coding conventions (and the Android Kotlin style guide on Android): `camelCase` functions and properties, `PascalCase` types, `UPPER_SNAKE_CASE` for `const val`.
- Format and lint with ktlint (or the IDE formatter with the official style); static analysis with detekt.
- Null safety: non-null types by default. Prefer `?.`, `?:`, `requireNotNull` with a message, or an early return. Allow `!!` only when a proven invariant guarantees that value is non-null at the assertion and the code explains the guarantee. A nullable platform input or mutable value that can change after a check lacks that proof.
- Errors: exceptions for exceptional cases; `Result` or sealed result types for expected failures; `runCatching` must not swallow `CancellationException`.
- Coroutines: structured concurrency (scopes owned by a lifecycle), no `GlobalScope`, `suspend` functions main-safe, inject dispatchers.
- Use `object` for singletons sparingly; prefer constructor injection.

At a platform boundary, use `requireNotNull` with context if a missing value violates the contract. A legacy lookup whose fixed, non-null table contains every validated key can justify the assertion when that guarantee is documented beside it. Treat a pre-suspension check as stale when the value can change before the assertion. After resumption, a fresh proof about the exact stable local value can justify the assertion.

## Safety

- Platform types from Java (`String!`) can be null; annotate or check at the boundary.
- `lateinit` throws if read before assignment; prefer constructor initialisation or `lazy`.
- Catching `Exception` in coroutines can swallow cancellation; rethrow `CancellationException`.
- `data class` `copy` is shallow; mutable collections inside are shared.

## Performance

- Prefer `Sequence` (`asSequence()`) over eager collection chains for long multi-step pipelines on large collections, because it avoids intermediate lists; prefer eager collections for short chains on small data.
- Prefer `inline` higher-order functions in hot paths, because lambdas otherwise allocate objects.
- Prefer `@JvmInline value class` over wrapper classes for typed IDs and units, because it avoids allocation.
- Prefer `IntArray` and other primitive arrays over `Array<Int>` or `List<Int>` for numeric data, because boxing allocates.
- Prefer `buildList`, `buildString` and preallocated `ArrayList(capacity)` over repeated `+` on collections and strings.
- Prefer `Dispatchers.Default` for CPU work and `Dispatchers.IO` for blocking I/O, and `async`/`awaitAll` for independent calls.
- Prefer `Flow` with `buffer`, `conflate` or `debounce` over unbounded emission to slow collectors.

## Workloads

- Android: keep work off the main thread, use `LazyColumn` with stable keys, mark Compose state classes stable or immutable, use Baseline Profiles for startup.
- Server (Ktor, Spring): coroutines end to end, connection pooling, avoid blocking calls on coroutine threads.
- Multiplatform: share pure logic in common code; keep platform I/O at the edges.

## Tooling

- `ktlint` (or `./gradlew ktlintCheck` with the Gradle plugin)
- `detekt` (or `./gradlew detekt`)
- Tests: JUnit 5 or kotlin.test with kotlinx-coroutines-test; Kotest where used
- Android: Android Lint (`./gradlew lint`)
- Profiling: Android Studio profilers, Macrobenchmark; async-profiler or JFR on the JVM
