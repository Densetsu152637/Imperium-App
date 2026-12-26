---
section: Fixed
---

- Compaction and auto mode work again on local models whose chat template refuses contradictory
  thinking settings, such as Qwen4: a call that switches thinking off no longer sends a reasoning
  effort with it, which the server answered with HTTP 500 (#875).
