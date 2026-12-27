---
section: Added
---

- Harness packages can declare pure profile hooks (compaction, spawning, review, tool gating) that only narrow
  what the engine allows; a failing tool hook denies the call. The engine call sites are wired separately.
