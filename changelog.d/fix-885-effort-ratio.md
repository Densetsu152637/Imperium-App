---
section: Changed
---

- The effort of a code session now applies to hosted models and configured servers too, as a chat
  session's already did; until now only Imperium's own local models got it, and the others thought
  as their provider has it by default. **Higher levels cost more on hosted models**, and the default,
  medium, can also cost more than before on a model that did not think unless asked, such as Claude.
  An effort a Ratio program asks for still wins. Set it per session beside the model, or for new
  sessions with `models.effort`.
- The effort selector shows the level really sent in code sessions as well, such as *Medium effort
  (sent as high)* (#885).
- A server that refuses a request because of its reasoning effort is sent it once more without it,
  instead of failing the turn.
