# Language guide: Java

Role: shared. Lane: core. Load when: writing or reviewing Java code.

## Paradigm

- Object-oriented with cohesive types, interfaces at boundaries and composition, per the [language defaults](../conventions.md#language-defaults).
- Apply the [functional rules for Java](../patterns/functional.md#java) for data: records, sealed interfaces, pattern-matching `switch`, unmodifiable collections.

## Conventions

- Naming: `PascalCase` classes, `camelCase` methods and fields, `UPPER_SNAKE_CASE` constants, lower-case reverse-domain packages.
- Format with google-java-format or the project's formatter (Spotless to enforce); lint with Checkstyle, PMD or Error Prone; SpotBugs for bug patterns; NullAway or JSpecify annotations for null safety.
- Target a current LTS (17 or 21+); prefer `var` only where the type is obvious from the right-hand side.
- Errors: unchecked exceptions for programming errors, checked or result types per the project for recoverable failures; never swallow exceptions; try-with-resources for every `AutoCloseable`.
- `Optional` only as a return type; never return `null` collections (return empty ones).
- Layout: Maven or Gradle standard layout; one top-level class per file; package-private by default.

## Safety

- `equals` and `hashCode` must be consistent; records do this for you.
- Shared mutable state needs synchronisation or concurrent collections; prefer immutable objects.
- Never deserialise untrusted data with Java serialisation; validate and limit JSON and XML parsing (disable external entities).
- Use `PreparedStatement` parameters for SQL.
- Integer overflow wraps silently; use `Math.addExact` and friends where it matters.

## Performance

- Prefer `StringBuilder` over string concatenation inside loops.
- Prefer primitive arrays or primitive-specialised collections over `List<Integer>` in hot numeric code, because boxing allocates and adds indirection.
- Prefer `ArrayList` and `ArrayDeque` over `LinkedList`, and initial capacities when sizes are known.
- Prefer `EnumMap` and `EnumSet` for enum keys.
- Prefer plain loops over streams in measured hot paths; prefer streams elsewhere for clarity, and avoid `parallel()` unless the work is large and CPU-bound.
- Prefer virtual threads (Java 21+) for high-concurrency blocking I/O over large platform thread pools.
- Prefer precompiled `Pattern` constants over `String.matches` and `split` with regexes in loops.
- Prefer immutable value objects and records; avoid excessive short-lived wrappers in hot loops.
- Prefer batch JDBC (`addBatch`/`executeBatch`) and fetch sizes over row-at-a-time round trips.
- Prefer measuring with JMH over ad hoc timing, because JIT warm-up distorts naive benchmarks.

## Workloads

- Web services (Spring and similar): connection pools sized to the database, avoid N+1 with fetch joins or batch fetching, cache with explicit eviction, stream large responses.
- Batch processing: chunked reads and writes, bounded executors, back-pressure.
- Low latency: avoid allocation in hot paths, choose the garbage collector deliberately (G1 default, ZGC for low pause), size the heap.
- Startup: class data sharing, or GraalVM native image where reflection constraints are acceptable.

## Tooling

- Formatter check (for example `mvn spotless:check` or `gradle spotlessCheck`)
- Checkstyle, PMD, SpotBugs or Error Prone in the build
- Tests: JUnit 5; mutation testing with PIT where valued
- Dependency audit: OWASP Dependency-Check or the build platform's scanner
- Profiling: Java Flight Recorder with JDK Mission Control, async-profiler; benchmarks with JMH
