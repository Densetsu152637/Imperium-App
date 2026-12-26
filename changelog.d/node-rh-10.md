---
section: Added
---

- With `[ratio.authored] enabled = true` in your own configuration (off by default), the root agent can
  write a small Ratio harness for itself with `write_harness` and run it with `run_harness`, for example to
  put one question to its model several times and take a vote. A run has no tools, files, network or secrets,
  uses only the session's own model, and stops at `ratio.authored.contained_budget`. Every version is in the
  session's history as a `harness_authored` event with its source.
