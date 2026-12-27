---
section: Fixed
---

- A hosted or custom model's "context too long" refusal is recovered: the conversation is shrunk and the call sent once more, and the window it reports is remembered for the session.
- A model with no known window is offered a summary instead of growing until it is refused; nothing is dropped or blocked on that guess.
