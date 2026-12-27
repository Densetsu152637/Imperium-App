---
section: Added
---

- Scheduled runs on a local model wait while another program holds a machine-wide hardware lease
  on the GPU, and hold a lease of their own for GPU compute while they run
  (`scheduler.hardware_lock`).
