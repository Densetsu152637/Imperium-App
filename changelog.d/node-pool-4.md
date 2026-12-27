---
section: Added
---

- Builds with the `pool` feature can run a session's model on a paired computer with the model spec `pool/<worker>/<model>`; tools still run on your computer. A lost worker falls back to a local model, and `imperium pool status` shows the models a worker offers and its free GPU memory.
