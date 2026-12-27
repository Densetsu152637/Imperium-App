---
section: Fixed
---

- Editing a persistent agent while it works no longer risks two sessions writing its history: a new name or role applies from its next turn without stopping it, and a runtime change waits for the old turn to end before the agent starts again.
