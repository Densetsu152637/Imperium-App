---
section: Fixed
---

- A message the model's context window cannot take is no longer added to the conversation or retried over and over: the turn fails once, the message stays queued, and the queue waits until you change the model or the pins, compact, or resume the session. A turn that ran out of room part way goes on from its finished rounds.
