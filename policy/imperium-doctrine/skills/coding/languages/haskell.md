# Language guide: Haskell

Role: shared. Lane: core. Load when: writing or reviewing Haskell code.

## Paradigm

- FP with pure transformations, algebraic data types and explicit effects, per the [language defaults](../conventions.md#language-defaults) and the [functional rules for Haskell](../patterns/functional.md#haskell).

## Conventions

- `camelCase` functions, `PascalCase` types and constructors; explicit export lists; qualified imports for containers (`import qualified Data.Map.Strict as Map`).
- Format with Ormolu or Fourmolu; lint with HLint.
- Compile with `-Wall` (plus `-Wcompat`, `-Wincomplete-record-updates`, `-Wincomplete-uni-patterns` where not already in `-Wall`) and `-Werror` in CI.
- Errors: `Maybe`, `Either` or `ExceptT` for expected failure; exceptions only in `IO` for exceptional cases; avoid partial functions (`head`, `fromJust`, `!!`).
- Build with Cabal or Stack; pin dependencies with a freeze file or a Stackage snapshot.

## Safety

- Partial functions and incomplete patterns crash at runtime; enable warnings and use total alternatives.
- Lazy I/O (`readFile` from `Prelude`) can leak handles; use strict or streaming I/O.
- `unsafePerformIO` breaks referential transparency; avoid it.

## Performance

- Prefer `Text` and `ByteString` over `String`, because `String` is a linked list of characters.
- Prefer strict folds (`foldl'`) and strict accumulators over lazy `foldl`, because laziness builds thunks and leaks space.
- Prefer `Data.Map.Strict` and `Data.IntMap` over lazy maps for accumulated values.
- Prefer strict fields (`!`, or `StrictData`) in data types holding small values.
- Prefer `vector` (unboxed or storable) over lists for numeric arrays and indexed access.
- Prefer `-O2` for production builds and `{-# INLINE #}` or `{-# SPECIALIZE #}` only where profiling shows benefit.
- Prefer streaming libraries (conduit, streaming, streamly) over loading whole inputs.

## Workloads

- Services: the threaded runtime (`-threaded`, `+RTS -N`), `async` for concurrency, STM for shared state.
- Data processing: streaming plus strict `Text`; avoid space leaks by checking heap profiles.

## Tooling

- `ormolu --mode check` or `fourmolu --mode check`
- `hlint .`
- Tests: hspec, tasty, QuickCheck or Hedgehog
- Benchmarks and profiling: criterion or tasty-bench; GHC profiling (`+RTS -p`, `-hT` heap profiles)
