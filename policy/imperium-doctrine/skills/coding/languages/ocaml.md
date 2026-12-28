# Language guide: OCaml

Role: shared. Lane: core. Load when: writing or reviewing OCaml or ReasonML code.

## Paradigm

- FP-first with algebraic modelling and explicit effects, per the [language defaults](../conventions.md#language-defaults): variants and records, exhaustive `match`, modules and functors for abstraction, mutation local and explicit.

## Conventions

- `snake_case` values and types, `Capitalised` modules and constructors; `.mli` interface files for every public module.
- Format with ocamlformat (checked-in `.ocamlformat`); build with dune and manage packages with opam.
- Treat warnings as errors in the dune dev profile (the default) and keep code warning-free.
- Errors: `result` and `option` for expected failure, exceptions for exceptional or local control flow; document exceptions a function raises.
- Choose one standard library (Stdlib, Base or Core) per project.

## Safety

- `Obj.magic` defeats the type system; avoid it.
- Polymorphic comparison (`compare`, `=`) on functional or cyclic values raises or loops; use type-specific comparisons.
- Non-tail-recursive `List` functions overflow the stack on long lists in older versions; use tail-recursive variants.

## Performance

- Prefer tail recursion with accumulators over non-tail recursion on large inputs.
- Prefer `Array`, `Bigarray` or `Buffer` over lists for indexed or large numeric data.
- Prefer `Buffer` over repeated `^` string concatenation.
- Prefer `Hashtbl` or `Map` with a specialised comparison over polymorphic hashing and comparison in hot paths.
- Prefer float arrays (unboxed) and records of floats over boxed float values in hot numeric code.
- Prefer flambda builds (`-O3`) for compute-heavy releases, measured.
- Prefer OCaml 5 domains (via Domainslib or Eio) for CPU parallelism, and Eio or Lwt for concurrent I/O.

## Workloads

- Compilers and analysers: persistent maps for environments, `Hashtbl` for interning, ppx deriving for boilerplate.
- Services: Eio, Lwt or Async with bounded concurrency.

## Tooling

- `dune build @fmt` (ocamlformat check)
- `dune build` and `dune runtest` (Alcotest, ppx_expect or ppx_inline_test)
- Benchmarks and profiling: core_bench, perf, memtrace
