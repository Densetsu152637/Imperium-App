---
section: Added
---

- `imperium run` takes `--flag task_scope=on|off|auto` and then reports the run's context figures
  (tokens, compactions, live context, recalls, re-fetches, culled calls and fallbacks), and
  culling is now recorded in the session's events. `scripts/eval/task-scope/` holds the paired
  off/on evaluation suite and script.
