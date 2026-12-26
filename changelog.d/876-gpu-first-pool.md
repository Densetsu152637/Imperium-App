---
section: Fixed
---

- A large local model on a card it does not fit whole now keeps its layers on the GPU and loads
  once: per-layer embedding tables that always stay in RAM no longer count as GPU memory, the
  shared context pool no longer takes layers from the GPU, memory read while a model is being
  swapped out is ignored, and a waiting reply no longer restarts the model for a few more
  layers (#876).
- A local model whose server runs out of GPU memory as it starts is now started with a smaller
  plan, which is remembered, instead of the same one again (#876).
- By default a mixture-of-experts model still gets the longest context that fits with every layer
  on the GPU, with its experts in RAM where needed. Set `moe_context_policy = "speed"` for a model
  to put more of its experts on the GPU beside a shorter context (#876).
