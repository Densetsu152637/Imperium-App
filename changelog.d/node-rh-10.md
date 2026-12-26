---
section: Added
---

- With `[ratio.authored] enabled = true` in your own configuration (off by default), the root agent can
  write a small Ratio harness for itself with `write_harness` and run it with `run_harness`, for example to
  put one question to its model several times and take a vote. A run has no tools, files, network or secrets,
  uses only the session's own model, and stops at `ratio.authored.contained_budget`. On a hosted model it
  runs only when `provider_tools = false` on the model's row or endpoint says that the provider runs no tools
  by itself. A harness that needs the agent's own tools asks you first, showing its whole source, and asks
  again when it changes or would have more. Versions and your answers are in the session's history as
  `harness_authored` and `harness_approved` events.
