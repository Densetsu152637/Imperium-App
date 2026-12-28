# Language guide: shader languages (GLSL, HLSL, WGSL, Metal Shading Language)

Role: shared. Lane: core. Load when: writing or reviewing GPU shaders.

## Paradigm

- Data-parallel pure functions: each invocation transforms its inputs to outputs with no shared mutable state except explicit buffers, images and workgroup memory.

## Conventions

- Follow the engine or project's naming; group uniforms into uniform or constant buffers by update frequency (per frame, per material, per draw).
- Explicit layouts: `std140` or `std430` in GLSL, `cbuffer` packing rules in HLSL, WGSL alignment and size rules; document padding.
- Validate and compile offline in CI: glslang (`glslangValidator`) for GLSL, DXC for HLSL, Naga or Tint for WGSL, and SPIRV-Tools for SPIR-V.
- Share code through includes or modules rather than duplicating functions across shaders.

## Safety

- Out-of-bounds buffer and texture accesses are undefined or clamped depending on the API; check indices from untrusted data.
- Division by zero, `NaN` and denormals propagate silently; guard normalisation of zero-length vectors.
- Uniform control flow is required for derivatives, texture sampling with implicit level of detail and barriers; non-uniform control flow there is undefined.

## Performance

- Prefer moving work to the coarsest frequency (per draw on the CPU, per vertex, then per pixel), because pixel shaders run far more often.
- Prefer uniform branching over divergent branching within a warp or wavefront, because divergent paths execute serially.
- Prefer lower precision (`mediump`, `half`, `f16`) where accuracy allows, especially on mobile GPUs.
- Prefer compressed textures with mipmaps over uncompressed or unmipmapped textures, because bandwidth and cache misses dominate.
- Prefer fewer dependent texture reads and fewer texture fetches per pixel.
- Prefer compute workgroup sizes that are multiples of the hardware wave size (often 32 or 64), with workgroup shared memory for reused data and minimal barriers.
- Prefer reducing overdraw (front-to-back opaque drawing, early depth testing) over optimising shader arithmetic.
- Prefer measuring with GPU profilers over counting instructions.

## Workloads

- Games: shader variants and permutations kept bounded; precompiled shader caches to avoid runtime compilation stutter.
- GPU compute in graphics APIs: coalesced buffer access, as in the [GPU compute guide](gpu-compute.md).

## Tooling

- Offline compilation and validation (glslang, DXC, Naga or Tint, `spirv-val`); `spirv-opt` for SPIR-V optimisation
- Frame capture and profiling: RenderDoc, PIX, Nsight Graphics, Xcode GPU tools, vendor GPU profilers
