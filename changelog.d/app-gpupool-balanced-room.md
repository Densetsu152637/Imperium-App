---
section: Fixed
---

- A long conversation on a model with a balanced memory (`moe_context_policy = "balanced"`) keeps
  its context window when another loaded model is idle: the idle one makes room. Sessions run by a
  Ratio harness are told when the window really changes, a stopped message no longer leaves the
  model due for a restart, a prompt the local API underestimated is sent again with room for it,
  and testing a model paused after such a restart begins with the memory that worked (#889).
