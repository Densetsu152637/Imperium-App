# Language guide: Scala

Role: shared. Lane: core. Load when: writing or reviewing Scala code.

## Paradigm

- FP-first with algebraic modelling and explicit effects, plus idiomatic JVM interop, per the [language defaults](../conventions.md#language-defaults).
- Case classes and `enum` or sealed traits for data, exhaustive `match`, `Option` and `Either` for absence and failure, immutable collections; effects in the project's effect system (Cats Effect, ZIO) or `Future` at the edges.

## Conventions

- Follow the Scala style guide: `camelCase` members, `PascalCase` types and objects, `UpperCamelCase` constants or the project convention.
- Format with scalafmt (checked-in `.scalafmt.conf`); lint and refactor with scalafix; WartRemover where the project bans unsafe features.
- Compiler flags: warnings for unused values and imports, warnings as errors in CI.
- Avoid `null`, `return`, `var` and throwing in pure code; wrap Java APIs at the boundary.
- Errors: `Either` or the effect type's error channel; exceptions only for defects.

## Safety

- Implicit conversions hide behaviour; keep them minimal and explicit (`given`/`using` in Scala 3).
- `Future` starts eagerly and needs an `ExecutionContext`; never block inside it without `blocking`.
- Pattern matches on non-sealed types are not exhaustive.

## Performance

- Prefer `Vector` or `ArrayBuffer` over `List` for indexed access and appends, because `List` is O(n) for both.
- Prefer `iterator` or `view` for chained transformations on large collections that are partly consumed, to avoid intermediate collections.
- Prefer `@tailrec` recursion or folds over non-tail recursion on large inputs.
- Prefer `Array` of primitives in hot numeric code, because generic collections box.
- Prefer opaque types (Scala 3) or value classes over wrappers to avoid allocation.
- Prefer `StringBuilder` or `mkString` over repeated concatenation.
- Prefer bounded parallelism (`parTraverseN`, `ZIO.foreachPar` with limits) over unbounded fan-out.

## Workloads

- Spark: avoid UDFs where built-in functions exist, select columns early, avoid `collect` on large datasets, mind shuffles and partitioning.
- Services: non-blocking I/O with the effect system; dedicated pools for blocking calls.

## Tooling

- `sbt scalafmtCheckAll` and `sbt "scalafixAll --check"`
- Tests: MUnit, ScalaTest or ZIO Test
- Benchmarks: JMH via sbt-jmh; profiling with async-profiler or JFR
