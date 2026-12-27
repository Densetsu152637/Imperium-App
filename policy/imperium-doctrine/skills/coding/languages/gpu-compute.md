# Language guide: CUDA, HIP and OpenCL

Role: shared. Lane: core. Load when: writing or reviewing GPU compute kernels or their host code (CUDA, HIP or OpenCL).

## Paradigm

- Data-parallel kernels over contiguous data, with the host orchestrating transfers and launches; host code follows the [C++](cpp.md) or [C](c.md) guide.

## Conventions

- Check the status of every API call and kernel launch (`cudaGetLastError` after launches, error-checking macros or wrappers); RAII wrappers for device memory, streams and events in C++.
- Keep kernels small and focused; document launch configuration assumptions (block size, shared memory).
- Use vendor libraries first: cuBLAS, cuDNN, cuFFT, Thrust and CUB (CUDA); rocBLAS and hipCUB (HIP); CLBlast or vendor libraries (OpenCL; clBLAS is unmaintained).
- Format host and device code with clang-format.

## Safety

- Race conditions on shared or global memory need barriers (`__syncthreads()`) or atomics; barriers inside divergent branches deadlock or are undefined.
- Out-of-bounds indexing is unchecked; guard the tail when the grid exceeds the data size.
- Test with compute-sanitizer (memcheck, racecheck, initcheck, synccheck).

## Performance

- Prefer coalesced memory access (adjacent threads read adjacent addresses), because uncoalesced access multiplies memory transactions.
- Prefer keeping data on the device across kernels over copying back and forth, because PCIe transfers are slow relative to compute.
- Prefer pinned host memory and asynchronous copies on streams to overlap transfer with compute.
- Prefer shared memory tiling for reused data (for example matrix multiply), avoiding bank conflicts with padding.
- Prefer minimising warp divergence by grouping similar work.
- Prefer launch configurations that give enough occupancy to hide latency, checked with the profiler rather than maximised blindly.
- Prefer fused kernels over chains of tiny kernels, because each launch and global memory round trip costs time.
- Prefer lower precision (FP16, BF16, TF32, tensor cores) where accuracy allows.

## Workloads

- Machine learning: framework operators and compilers (cuDNN, Triton kernels, framework compilers) before custom CUDA.
- Simulation: struct-of-arrays layouts on the device; double-buffered state.

## Tooling

- CUDA: `nvcc` with `-lineinfo` for profiling builds; compute-sanitizer; Nsight Systems (timeline) and Nsight Compute (kernel analysis)
- HIP: `hipcc`, rocprof
- OpenCL: event profiling (`CL_QUEUE_PROFILING_ENABLE`) and vendor profilers
