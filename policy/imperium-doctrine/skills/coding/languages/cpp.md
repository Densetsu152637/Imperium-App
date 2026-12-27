# Language guide: C++

Role: shared. Lane: core. Load when: writing or reviewing C++ code.

## Paradigm

- Object-oriented and data-oriented with value semantics, RAII, composition, and generic algorithms and templates, per the [language defaults](../conventions.md#language-defaults).
- Use the [object-oriented](../patterns/object-oriented.md) guide for types with identity or lifecycle and the [data-oriented rules for C++](../patterns/data-oriented.md#c-1) for hot loops.

## Conventions

- Follow the C++ Core Guidelines; target a named standard (C++17 minimum, C++20 or later where available); naming per the project (commonly `snake_case` or `PascalCase` types with `camelCase` functions).
- Format with clang-format; lint with clang-tidy (`bugprone-*`, `cppcoreguidelines-*`, `modernize-*`, `performance-*`, `readability-*` as agreed); compile with `-Wall -Wextra -Wpedantic` (`/W4` on MSVC) and warnings as errors.
- Ownership: values first, `std::unique_ptr` for exclusive ownership, `std::shared_ptr` only for genuine shared ownership; raw pointers and references are non-owning. Rule of zero; no naked `new`/`delete`.
- Errors: exceptions or `std::expected` (C++23) per the project; never mix silently; mark non-throwing functions `noexcept`, especially move operations.
- Interfaces: `const` correctness, `[[nodiscard]]` on results, `std::span` and `std::string_view` for non-owning views, `enum class` over plain enums.

## Safety

- Dangling: `string_view`, `span` and iterators must not outlive their source; references to elements are invalidated by container growth.
- Undefined behaviour: signed overflow, out-of-bounds access (use `.at()` or checked spans in non-hot code), use after move, data races, uninitialised members.
- Implicit conversions: mark single-argument constructors `explicit`; beware narrowing (use brace initialisation).
- Use `std::make_unique` and `std::make_shared`; avoid `shared_ptr` cycles (use `weak_ptr`).

## Performance

- Prefer `std::vector` and contiguous containers over `std::list` and `std::map` for most workloads, because locality beats asymptotic node structures at typical sizes; consider flat maps (`std::flat_map` in C++23 or a library) for read-heavy maps.
- Prefer `reserve()` when the final size is known.
- Prefer passing by `const&` (or `string_view`, `span`) over by value for large read-only arguments, and by value plus `std::move` for sink parameters that are stored.
- Prefer `emplace_back` for in-place construction and `std::move` when transferring ownership; never `std::move` a return of a local (it blocks copy elision).
- Prefer `noexcept` move constructors, because `std::vector` copies instead of moving elements on growth otherwise.
- Prefer `constexpr` and compile-time computation for constant tables.
- Prefer `std::unique_ptr` over `std::shared_ptr`, because shared ownership costs an atomic reference count on every copy.
- Prefer templates or `std::variant` over virtual dispatch in hot loops, and virtual interfaces where they reduce coupling off the hot path.
- Prefer standard algorithms (`std::sort`, `std::ranges::`) and parallel execution policies where measured, over hand-written loops.
- Prefer avoiding `std::endl` in output loops (`'\n'` does not flush).

## Workloads

- Games and engines: entity-component-system layouts, frame allocators, job systems, no per-frame heap allocation.
- Servers: asynchronous I/O (Asio or the platform's event API), thread pools sized to cores, avoid lock contention with per-thread data.
- Numeric: Eigen or BLAS for linear algebra; `-O2`/`-O3` with link-time optimisation; profile-guided optimisation for large binaries.
- Build times: precompiled headers, forward declarations, modules where the toolchain supports them, and ccache.

## Tooling

- `clang-format --dry-run --Werror`
- `clang-tidy` with a checked-in `.clang-tidy`
- Sanitizer test builds: `-fsanitize=address,undefined`, and `-fsanitize=thread` for concurrent code
- Unit tests: GoogleTest or Catch2; benchmarks with Google Benchmark
- Profiling: perf, VTune, Instruments, Tracy for games
