---
section: Added
---

- A session's running turn can now be cancelled (`session.control` with `cancel_turn`): the turn ends within five seconds instead of being held, every call it had asked for gets a result, the conversation is saved, and the session takes its next message without a resume. A cancelled turn is not continued after a restart.
