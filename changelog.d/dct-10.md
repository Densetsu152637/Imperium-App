---
section: Added
---

- `agents.max_concurrent` now limits how many of a session's subagents run at once (0, the default, is no cap). Those over the cap wait for a place; a queued one can be cancelled before it calls a model.
