---
section: Changed
---

- Switching back to a local model no longer asks the hosted model for the summary unless you ask
  (`/model <id> --summarize-with-previous`); a long conversation is summarised in parts that fit
  the local model. The switch is refused while a subagent still works on a hosted model, and a
  paused one continues on the local model.
