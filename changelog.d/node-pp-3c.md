---
section: Added
---

- A hook can now answer `permissionDecision: "allow"` or `"ask"`. An allow skips the question only for a command you approved with `imperium hooks approve`, and never passes a deny or ask rule, the safety floor or plan mode. Editing the command or its script removes the approval.
