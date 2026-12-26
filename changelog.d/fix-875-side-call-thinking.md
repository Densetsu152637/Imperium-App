---
section: Fixed
---

- Compaction and auto mode work again on local models whose chat template refuses contradictory
  thinking settings, such as Qwen4: a call that switches thinking off no longer sends a reasoning
  effort with it, which the server answered with HTTP 500 (#875).
- An evaluation with `--thinking off` against a server on this machine follows the same rule, also
  for an effort given in `--chat-template-kwargs`, and its result says in `effort_sent` which effort
  the model was sent.
