---
section: Changed
---

- Aedile now gives a failing `Check:` one fix round, then tries at most 3 candidates one after another, each on a fresh fork of the conversation. The candidates share the workspace and build on each other's files. A check that passes after a failure proposes one lesson, shown as a notice and not saved.
