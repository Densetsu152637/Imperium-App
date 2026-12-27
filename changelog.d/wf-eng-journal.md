---
section: Added
---

- A workflow run keeps a journal in the data folder and can be resumed: `workflows.run` with
  `resume`, or automatically after a daemon restart (`workflow.resume_on_start`, on; at most 3
  times). A resume is refused when the package, the tape version or the tape changed, and never
  has more permission than the run started with.
