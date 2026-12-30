# GPU clock profiles (GPU-CLK): plan

**Status:** backend slice implemented; the Settings page and training/media wiring are follow-ups.

## Problem

Overclocks that are stable in games can crash sustained CUDA work (RTX 5080: offsets caused
driver resets, stock clocks were stable). Imperium selects a user-chosen **compute profile**
while any GPU job runs and the user's **own profile** when the last one stops.

## Rules

- Opt-in: `[gpu] enabled = false` by default. Nothing is switched, read or spawned when off.
- Imperium never sets a clock. It only asks the backend to select a profile the user saved.
- Switching needs both profile numbers (1 to 5). A guess would leave the GPU on a profile
  Imperium cannot undo, so an enabled but incomplete `[gpu]` stays inactive and logs a warning.
- `gpu.*` is user-only: an agent cannot enable it or repoint `afterburner_path` (a program the
  daemon launches).

## Config (`[gpu]`, `imperium-config`)

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Master switch |
| `backend` | `"afterburner"` | Only backend so far |
| `afterburner_path` | `C:\Program Files (x86)\MSI Afterburner\MSIAfterburner.exe` | Executable |
| `compute_profile` | unset | Saved profile (1 to 5) used while the GPU computes, e.g. stock |
| `restore_profile` | unset | Saved profile (1 to 5) selected when the last job stops |
| `max_clock_mhz` | unset | Warn when `nvidia-smi` reports a higher max graphics clock at job start |

## Design (`imperium_local::gpu_profile`)

- `ProfileBackend::select(profile)`: the backend trait. `Afterburner` runs
  `MSIAfterburner.exe -ProfileN` directly (no shell, no window, 10 s timeout, killed on timeout).
- `ClockReader`: `NvidiaSmiClocks` reads `nvidia-smi --query-gpu=clocks.max.sm` (the boost ceiling
  the driver will use, offsets included) through the existing `gpu::run_tool`.
- `GpuProfiles`: reference count of GPU jobs. `acquire()` returns a `GpuJob` guard; 0 to 1
  selects the compute profile, 1 to 0 selects the restore profile. Clocks are read on every
  acquire while switching is on, and a reading above `max_clock_mhz` is warned about.
- `GpuAccountingLauncher` wraps the supervisor's `Launcher`: every non-`cpu_only` llama.cpp,
  vLLM or cursus-server process holds a `GpuJob` for its lifetime (the profile is selected before the model
  loads). Training and media jobs call `GpuProfiles::acquire` the same way when they land.

## Failure handling

- A failed select or clock read is logged and never fails a job.
- Starting the first job waits for the compute profile to be selected, so a model never loads on
  the old one. That wait is bounded by the 10 s select timeout: when Afterburner is not running
  (or hangs), the first start can take up to 10 s before the job continues on the old profile,
  and a clock read adds up to 10 s more. A failed compute switch is not retried until the job
  count has been back at zero, so this costs at most once per busy period.
- Stopping a job never waits: the count is decremented at once and the restore runs on the
  runtime's blocking pool (inline outside a runtime).
- A failed compute switch leaves `switched` false, so nothing is "restored".
- A failed restore keeps `switched` true; the next last-stop retries it.
- Backend calls are serialized by a separate lock and never run under the state lock. Each
  count change is followed by a reconcile that drives the backend to what the count says at that
  moment, so a job started while a restore is pending ends on the compute profile. The launcher
  runs the acquire with `spawn_blocking`.
- `compute_profile` and `restore_profile` outside 1 to 5 are a config error naming the range.

## Not in this slice

Settings UI (follow-up node), stopping a job on a driver reset or clock ceiling (needs the
training guard), other backends, and a protocol method (none added).
