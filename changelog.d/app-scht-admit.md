---
section: Added
---

- Scheduled runs are bounded by `scheduler.max_running` (default 2) and held back by do not
  disturb (`scheduler.dnd`). A held run shows as deferred with the reason and who holds what it
  waits for, and is skipped after its `max_defer`; only your own run now passes. Two local models
  run scheduled work together only when both fit the video memory.
