# Language guide: WebAssembly

Role: shared. Lane: core. Load when: writing or reviewing WebAssembly modules, their source-language build settings, or the host bindings around them.

## Paradigm

- Data-oriented compute kernels behind a narrow interface: the source language's guide governs the code (for example [Rust](rust.md) or [C++](cpp.md)); this guide covers the module boundary, build and runtime.

## Conventions

- Keep the exported interface small and coarse-grained: functions that take buffers and lengths, not many fine-grained calls.
- Toolchains: wasm-bindgen and wasm-pack (Rust), Emscripten (C and C++), or the language's WASI target; the component model and WIT interfaces where the runtime supports them.
- Hand-written text format (`.wat`) only for tests and tiny modules.
- Errors: return status codes or results across the boundary; translate to host exceptions in the binding layer; avoid panics or traps for expected failure.

## Safety

- Linear memory has no internal protection: out-of-bounds writes inside the module corrupt its own data; the source language's safety rules still apply.
- Validate all data from the host; treat module imports as untrusted capabilities and grant WASI capabilities (directories, sockets) minimally.
- Views into linear memory from JavaScript become invalid when memory grows; recreate typed array views after calls that may allocate.

## Performance

- Prefer few, coarse calls that pass data through linear memory buffers over many per-element calls across the JavaScript and Wasm boundary, because each crossing has overhead and marshalling cost.
- Prefer passing numeric data and byte buffers over strings and objects, because strings must be encoded and copied.
- Prefer `WebAssembly.instantiateStreaming` over fetching then instantiating, because compilation overlaps download.
- Prefer SIMD (`simd128`) for data-parallel kernels where target runtimes support it.
- Prefer threads with `SharedArrayBuffer` only where cross-origin isolation (COOP and COEP headers) is available.
- Prefer size-optimised release builds (`wasm-opt -Oz` or `-O3`, link-time optimisation, Rust `opt-level = "z"` and `panic = "abort"` where acceptable), because download and compile time scale with size.

## Workloads

- Browser compute (image, audio, codecs): keep data in Wasm memory across calls; run in a Web Worker.
- Server and edge (WASI runtimes): reuse instantiated modules; precompile where the runtime supports it.

## Tooling

- `wasm-tools validate` and `wasm-opt` (Binaryen)
- The source language's linters and tests, plus `wasm-pack test` or runtime tests
- Size analysis: twiggy
