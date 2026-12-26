---
section: Fixed
---

- A large local model on a card it does not fit whole now keeps its layers on the GPU and loads
  once: weights that always stay in RAM no longer count as GPU memory, the shared context pool no
  longer takes layers from the GPU, memory read while a model is being swapped out is ignored, and
  a waiting reply no longer restarts the model for a few more layers or for a smaller context (#876).
