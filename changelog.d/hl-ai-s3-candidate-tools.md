---
section: Added
---

- With `ratio.enabled` and `ratio.authored` on, an agent that can run no command and start no
  agent can propose changes to a harness package (`harness_knobs`, `propose_overlay`,
  `propose_tool`, `propose_patch`, `candidate_status`). Proposals are checked by Ratio, kept per
  environment in the daemon's data folder and never run or applied by themselves.
