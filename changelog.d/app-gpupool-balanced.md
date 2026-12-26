---
section: Changed
---

- A large mixture-of-experts model that does not fit whole on the GPU now balances its memory by
  itself (`moe_context_policy = "balanced"`, the default): agents keep the full context window,
  Imperium reserves GPU memory for what they really use, and the rest goes to the model's experts
  for faster replies. The model restarts when one call needs more memory than it holds, or while
  nobody uses it, and never under a running reply. When the memory is not there, the smaller
  window is said. Set `moe_context_policy = "context"` to reserve the whole window at once as
  before (#889).
