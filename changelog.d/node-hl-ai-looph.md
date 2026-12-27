---
section: Added
---

- Ratio programs can watch a local model's hidden reasoning for loops (`model.generate_watched`): a
  loop stops the request or has it answered with thinking off, and a resample changes the seed and
  temperature. The reasoning stays in memory. `agents.loop_detection` does not turn this off.
