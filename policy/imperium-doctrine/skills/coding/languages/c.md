# Language guide: C

Role: shared. Lane: core. Load when: writing or reviewing C code.

## Paradigm

- Data-oriented, procedural and structured, with explicit data ownership, lifetimes and cleanup, per the [language defaults](../conventions.md#language-defaults).
- Apply the [data-oriented rules for C](../patterns/data-oriented.md#c): plain structs, arrays over linked structures, functions that transform batches.

## Conventions

- Target a named standard (C11 or C17, C23 where supported); `snake_case` names, `UPPER_CASE` macros, a module prefix for public symbols; `static` for file-local functions.
- Format with clang-format using the project style; lint with clang-tidy (`bugprone-*`, `cert-*`, `clang-analyzer-*`, `performance-*`, `readability-*` as agreed) and cppcheck.
- Compile with `-Wall -Wextra -Wpedantic` (or the MSVC `/W4`) and treat warnings as errors in CI.
- Errors: return status codes or error enums, with out-parameters for results; check every return value; use a single cleanup path (`goto cleanup`) for multi-resource functions.
- Headers: include guards or `#pragma once`, minimal includes, opaque structs for encapsulation; document ownership of every pointer parameter and return.
- Safety-critical code follows MISRA C or CERT C where the project requires it.

## Safety

- Bounds: never use `gets`; avoid `strcpy`, `strcat` and `sprintf` with untrusted sizes (use `snprintf` and explicit lengths); check array indices.
- Undefined behaviour: signed overflow, null dereference, use after free, uninitialised reads, strict-aliasing violations and unsequenced modifications.
- Integer pitfalls: implicit conversions between signed and unsigned, `size_t` underflow in loops, multiplication overflow in allocation sizes.
- Free exactly once, set pointers to `NULL` after free where reused, and pair every allocation with its owner's cleanup.
- Format strings: never pass untrusted input as the format argument.

## Performance

- Prefer contiguous arrays and struct of arrays over linked lists and pointer-heavy graphs, because cache misses dominate.
- Prefer allocating once (arenas, pools, caller-provided buffers) over `malloc` and `free` per item.
- Prefer `restrict` on non-aliasing pointer parameters in hot loops, because it lets the compiler vectorise.
- Prefer `static inline` functions over function-like macros, for type safety at equal speed.
- Prefer passing large structs by `const` pointer over by value.
- Prefer table lookups and branch-free arithmetic in hot inner loops with unpredictable branches, measured.
- Prefer reordering struct fields by size to reduce padding in large arrays.
- Prefer `memcpy` for type punning over pointer casts, because casts break strict aliasing and the compiler optimises `memcpy`.
- Prefer buffered stdio or large `read`/`write` calls over per-byte I/O.

## Workloads

- Embedded: static allocation, fixed-width types (`uint32_t`), `volatile` only for hardware registers, no recursion or unbounded loops in interrupt handlers.
- Systems and servers: event loops (`epoll`, `kqueue`, io_uring) over thread-per-connection; zero-copy (`sendfile`, `mmap`) for file serving.
- Numeric: compile with `-O2` or `-O3`, enable target ISA (`-march=` for known hardware), check vectorisation reports, use BLAS or FFTW rather than hand-written kernels.

## Tooling

- `clang-format --dry-run --Werror`
- `clang-tidy` and `cppcheck --enable=warning,performance,portability`
- Build with sanitizers in CI tests: `-fsanitize=address,undefined` (and `thread` for concurrent code); Valgrind where sanitizers are unavailable
- Fuzzing for parsers (libFuzzer, AFL++)
- Profiling: perf, Valgrind Callgrind, VTune or Instruments
