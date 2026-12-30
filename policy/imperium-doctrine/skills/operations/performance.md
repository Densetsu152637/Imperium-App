# Performance work

Role: shared. Lane: core. Load when: improving speed, memory or throughput, or claiming a performance gain.

Apply the [operations shared rules](SKILL.md#shared-rules). This guide owns the measurement procedure; [coding performance](../coding/performance.md) owns what to look for in code (general wins, per-workload patterns, review findings).

1. Fix the metric (latency percentile, throughput, peak memory, startup time) and a representative workload before changing code. When the numbers will choose between options, first save the [comparison plan](../data-analysis/SKILL.md#plan-a-comparison-before-measuring).
2. Measure a repeated baseline (at least five runs, or the tool's statistical runner) and report the spread as the noise level.
3. Profile before forming a hypothesis; name the hot path from the profile, not from intuition.
4. Change one thing per measurement and re-run the same workload under [shared hardware tests](../ci-and-hardware/SKILL.md#shared-hardware-tests), so other load does not skew the numbers.
5. Accept a change only when its delta exceeds the noise level and the tests are unchanged and green. Revert changes that do not.
6. Report the metric, workload, environment, baseline, result and noise for each accepted change.

## Compare recorded runs

Save a self-contained machine-readable record for each revision beside the experiment results. Capture the actual conditions for that run, including the date, input fixture revision or digest, entry point and flags, tool versions, runner and load limits. Define the metric, unit, direction, observation boundaries and coverage. Preserve raw samples and unsuccessful attempts with their reason. If the planned repeats did not finish, mark the group incomplete and replay it under the same protocol.

1. Define each group by its reset and warmup protocol. For a cold build, reset the specified build outputs and cache before every sample. State which other layers, such as the operating-system page cache, stay in their normal state. For a warm build, establish the same warm state before every sample. Keep warmup timings outside the samples.
2. Load each record independently. Verify required fields on both sides before comparing workload, metric, environment, cold or warm mode, reset, warmup and repeat protocol. Revisions and dates can differ. Mark missing or incompatible evidence incomparable, name the affected field and collect the matching group.
3. For each comparable group, report the median, min–max and sample count with the two revisions and units. For a simple repeated run, use the larger observed range as the noise level. In addition to the improvement and correctness checks above, require the candidate to meet any applicable project performance threshold, such as a page's bundle budget. When the project defines no threshold, label any suitable reference comparison advisory.

The example records give a baseline and a candidate captured a week apart for a full build of the same fixed static-site fixture. Their commands, revisions and observations are synthetic.

```json
{
  "evidence": "synthetic",
  "revision": "example-a",
  "date": "2030-02-01",
  "workload": { "input": "site-600-pages/v1", "command": "site-build fixture --offline --release", "coverage": "full build, local inputs only" },
  "metric": { "name": "elapsed time", "unit": "ms", "direction": "lower", "boundary": "launch to successful exit" },
  "environment": { "runner": "Linux x64, 2 dedicated vCPUs, 4 GiB RAM", "toolchain": "builder 2.4, runtime 22", "load": "no concurrent builds, normal OS page cache" },
  "groups": {
    "cold": { "reset": "clear output and build cache", "warmups": 0, "repeats": 5, "samples": [802, 810, 806, 808, 804], "failures": [] },
    "warm": { "reset": "clear output and build cache before warmup, retain warmed state for measurement", "warmups": 1, "repeats": 5, "samples": [118, 122, 120, 119, 121], "failures": [] }
  }
}
```

```json
{
  "evidence": "synthetic",
  "revision": "example-b",
  "date": "2030-02-08",
  "workload": { "input": "site-600-pages/v1", "command": "site-build fixture --offline --release", "coverage": "full build, local inputs only" },
  "metric": { "name": "elapsed time", "unit": "ms", "direction": "lower", "boundary": "launch to successful exit" },
  "environment": { "runner": "Linux x64, 2 dedicated vCPUs, 4 GiB RAM", "toolchain": "builder 2.4, runtime 22", "load": "no concurrent builds, normal OS page cache" },
  "groups": {
    "cold": { "reset": "clear output and build cache", "warmups": 0, "repeats": 5, "samples": [774, 778, 776, 772, 780], "failures": [] },
    "warm": { "reset": "clear output and build cache before warmup, retain warmed state for measurement", "warmups": 1, "repeats": 5, "samples": [117, 121, 119, 118, 120], "failures": [] }
  }
}
```

The cold median drops from 806 to 776 ms, a 30 ms delta against 8 ms of noise. It shows an improvement and misses a project maximum of 750 ms. With no project threshold, a comparable reference of 780 ms yields an advisory comparison of 4 ms below the reference. The warm median drops from 120 to 119 ms, within the 4 ms noise range.

Pairing candidate warm (119 ms) with baseline cold (806 ms) is incomparable. A changed runner, an unrecorded environment or an incomplete sample group also leaves the comparison open. Keep any failed attempt with its reason, then collect a complete group under matching conditions.

## Retained memory

Use the [profiling procedure](#profiling) with an allocation trace for transient cost and comparable heap snapshots for retention.

1. Start each trial in a fresh, equivalent runtime or browser profile. Reach the same idle state and take a snapshot before the first action. Define a fixed batch and a settle point, such as when the panel is closed, queued work is drained and the profiler's collection procedure has completed. Reuse the same settle and collection policy before every snapshot. Clear tool-held references and use the same instrumentation across trials.
2. Run at least two equal batches. At each settle point record completed actions, instance count and retained bytes for the suspected type, and the strong paths from live roots. Inspect the retaining references in source to find their owner and intended lifetime. An allocation trace gives the creation site. If snapshots cannot establish the path, record the growth and leave the owner unverified.
3. Repair the specific lifetime boundary, such as unregistering an owned subscription at close or cancelling a timer at disposal. Repeat the same action counts and settle points from a fresh state. Check that live behavior still works while the feature is open and that closed instances stop accumulating. Compare with an expected bounded warmup that increases once and then plateaus.

In a synthetic panel, each open registers a resize listener and allocates a render buffer. Each close detaches the view. Capture the initial idle point and the idle point after each batch of 20 open/close cycles. Replay after disposing the same listener at close. Keep the same one-entry layout cache and temporary buffers in both trials.

| Observation at settled action counts | 0 | 20 | 40 | 60 |
| --- | --- | --- | --- | --- |
| Open/close with listener left registered, retained panels | 0 | 20 | 40 | 60 |
| Open/close with listener removed, retained panels | 0 | 0 | 0 | 0 |
| Bounded layout cache, entries | 0 | 1 | 1 | 1 |
| Render buffers still reachable from roots | 0 | 0 | 0 | 0 |

The leaking path is window → resize registration → callback → detached panel. The subscription owner must remove its callback during close. Buffers allocate during each batch and disappear by the settle point in this fixture. The one-entry cache is a warmup control and plateaus across the same batches. In an actual app, verify the cache's configured bound separately from the plateau observed in a trace.

## Profiling

- Choose the profiler for the question: a sampling profiler (low overhead, finds the hot path in an unmodified run) first; an instrumenting profiler or tracing only to attribute time inside a function the sample already named, because it distorts timing.
- Profile a release-like build with symbols, on the representative workload from step 1, not a toy input.
- Read a flame graph (or the profiler's top-down view) for the widest frames, and read the allocation profile for memory and garbage-collection cost; check wall time against CPU time to tell waiting (I/O, locks) from computing.
- Re-profile after each accepted change: the hot path moves, and a gain that vanishes in the profile was noise.
- Compare before and after under the same workload, build flags and hardware state; report the profile evidence with the delta.
