---
section: Changed
---

- Machine pool: a subagent whose worker computer is lost stays interrupted and can be resumed on this computer once the worker's lease has passed. A computer doing pool work that slept past its lease starts no tool call, and being told to forget one task no longer ends the others.
