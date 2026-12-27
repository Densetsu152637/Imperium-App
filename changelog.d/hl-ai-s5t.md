---
section: Added
---

- A harness candidate that only changes tune values read by model-only thoughts (`effects: model`, `tools: []`, plan mode, a fresh context) is evaluated in sessions with no tools, no delegation and no workspace write, without a sandbox. A suite with write tasks is refused for it. Every other candidate is evaluated as before.
