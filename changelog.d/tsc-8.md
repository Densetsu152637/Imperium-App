---
section: Added
---

- With `harness.task_scope` on, a Ratio harness program can open, close and recall task scopes of its own (`context.scope_open`, `context.scope_close`, `context.recall`). Recalled text is untrusted data, another agent's or frame's scopes cannot be named, and a frame whose tools lack `recall_scope` is refused.
