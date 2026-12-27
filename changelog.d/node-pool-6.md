---
section: Added
---

- Builds with the `pool` feature can place a subagent's local model calls on a paired worker (`spawn_agent`'s `machine`, an agent file's `machine`, or `pool.dispatch.auto`, off by default). Workers now stop taking work while their user is at the keyboard, another program uses the GPU, or on battery, on Windows and macOS too.
