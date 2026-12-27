---
section: Added
---

- Agents of a workflow run on a local model wait for their model's lane and a GPU lease before they
  run, and a waiting one says who holds it. `workflow.max_concurrent_runs` (default 1) queues further
  runs.
