# Language guide: Rust

Role: shared. Lane: core. Load when: writing or reviewing Rust code.

## Paradigm

- FP where possible on a data-oriented, ownership-first base, per the [language defaults](../conventions.md#language-defaults).
- Apply the [functional rules for Rust](../patterns/functional.md#rust) and the [data-oriented rules for Rust](../patterns/data-oriented.md#rust): enums with exhaustive `match`, `Result` with `?`, iterator chains, immutable bindings, side effects at the edges.

## Conventions

- Naming per the Rust API Guidelines: `snake_case` functions, modules and variables; `PascalCase` types and traits; `SCREAMING_SNAKE_CASE` constants; conversion names `as_`, `to_`, `into_`.
- Format with rustfmt. You must run `cargo fmt` before every commit in a Rust change, including intermediate and checkpoint commits. Use the owning Cargo manifest and the project's workspace settings. Review the formatting diff and stage the formatted owned changes. Lint with Clippy, denying warnings in CI. Enable `clippy::pedantic` selectively for libraries.
- Errors: `Result<T, E>` with a typed error enum (thiserror) in libraries and a context-carrying error (anyhow or eyre) in binaries; no `unwrap` or `expect` outside tests or documented invariants; no panics for expected failure.
- Modules: small modules with `pub(crate)` by default; public API documented with `///` and examples that run as doctests.
- Typing: newtypes for domain values, `#[must_use]` on results that must not be ignored, `#[non_exhaustive]` on public enums that may grow.

## Safety

- Every `unsafe` block carries a `// SAFETY:` comment stating the invariant it relies on; keep `unsafe` minimal and wrapped in a safe API; test it under Miri.
- Integer overflow panics only in debug builds; use `checked_`, `saturating_` or `wrapping_` operations where overflow is possible.
- Avoid holding a `std::sync::Mutex` guard across `.await`; use an async mutex or restructure.
- `Rc` cycles and `RefCell` borrow panics are runtime failures; prefer ownership designs that avoid them.
- Avoid blocking calls inside async tasks; use `spawn_blocking` for blocking work.

## Types before tests

- Make a wrong state impossible in the type before testing for it: newtypes for ids, units and checked input, typestate for the order of calls, private constructors that validate, and exhaustive `match`. Where a small `unsafe` or arithmetic core carries the risk, add a targeted [Kani](https://model-checking.github.io/kani/) proof. A proof counts as a guarantee only when CI runs it, and only within its stated bounds (Kani proofs are bounded); a proof nobody runs replaces no test.
- Then drop the tests that only repeat what the type guarantees. Keep the tests of behaviour, of the validating constructors and of each boundary where untyped data enters.
- Never delete an existing test merely because a type looks strict: name the guarantee that replaces it. For example, a private constructor replaces a caller's test for an empty id, not the test that the constructor rejects one.

## Performance

These are borrow-checker signals: places where the code fights ownership instead of using it.

- Prefer borrowing (`&T`, `&mut T`) over `.clone()` to satisfy the borrow checker, because a clone allocates and copies; a `clone` in a hot loop or on large data is a finding.
- Prefer `&str` over `&String` and `String` parameters, `&[T]` over `&Vec<T>`, and `&Path` over `&PathBuf`, because the borrowed form accepts more callers and needs no allocation.
- Prefer taking `impl Into<String>` (or `String`) when the function stores the value, so callers can move instead of cloning, and `&str` (or `impl AsRef<str>` for flexible input) when it only reads.
- Prefer `Cow<'_, str>` (or `Cow<[T]>`) when a function usually returns its input unchanged and occasionally modifies it, because the common path then allocates nothing.
- Prefer explicit lifetimes on structs that hold borrowed data (parsers, views) over owning copies of input, when the input outlives the struct.
- Prefer plain ownership and `&mut` over `Rc<RefCell<T>>`, and single-threaded types over `Arc<Mutex<T>>`, when there is one owner or no sharing across threads, because reference counting and locking cost time and hide ownership.
- Prefer message passing (channels) or sharding over one `Arc<Mutex<T>>` shared by many threads; prefer `RwLock` or atomics only after measuring contention.
- Prefer iterators over indexed loops, because bounds checks are elided and chains fuse without intermediate collections; avoid needless `collect()` between steps.
- Prefer `Vec::with_capacity`, `String::with_capacity` and `reserve` when the size is known, and reuse buffers with `clear()`.
- Prefer `&[u8]` and byte-level parsing over `String` for binary or ASCII protocols; avoid `format!` in hot paths (use `write!` into a reused buffer).
- Prefer `HashMap` with a faster hasher (FxHash, ahash) for trusted keys in hot maps; keep SipHash for untrusted keys (HashDoS).
- Prefer stack and inline storage (`SmallVec`, arrays) for small, bounded collections, and `Box<[T]>` over `Vec<T>` for fixed-size owned data held in large collections, where the saved capacity field matters.
- Prefer generics (static dispatch) over `dyn Trait` in hot paths; keep `dyn` where it reduces code size or decouples modules.

## Workloads

- Release builds: `--release`, and for hot binaries `lto = "fat"` or `"thin"`, `codegen-units = 1`, and `panic = "abort"` where unwinding is not needed; profile-guided optimisation for long-running services.
- Data-parallel CPU work: rayon (`par_iter`) on coarse-grained chunks.
- Async servers: tokio with bounded channels and semaphores; `spawn_blocking` for CPU or blocking I/O; reuse clients (`reqwest::Client`) and connection pools.
- Parsing and I/O: `BufReader` and `BufWriter`, zero-copy deserialisation with borrowed `&str` fields in serde, memory-mapped files for large read-only inputs.
- Numeric: contiguous `Vec<f64>` or ndarray, struct of arrays for hot fields, explicit SIMD after profiling through `std::arch` intrinsics or crates such as wide or pulp on stable Rust (`std::simd` is nightly-only).

## Tooling

- `cargo fmt --check`
- `cargo clippy --all-targets --all-features -- -D warnings`
- `cargo test` (or `cargo nextest run`); `cargo +nightly miri test` for `unsafe` code
- `cargo audit` or `cargo deny check` for dependencies and licences
- Profiling and benchmarks: criterion or divan, `cargo flamegraph`, perf
