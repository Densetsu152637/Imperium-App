---
section: Fixed
---

- Tightened who may widen rights: workflow runs in wider environments, sessions that run without
  asking, agent names and roles, environment runtimes and saved deny rules are now the user's own.
- Team rules stay on running sessions after a rule list is saved.
- A hook's "ask" is answered by the user; hook approvals no longer cover commands that run code
  outside the covered files.
- Plan review holds `dont_ask` sessions, resumed runs and started sessions are never wider than
  their source, and handed-back agent records cannot change rights.
- Approval records, agent start counts and pool-placed local work are protected as intended.
- The desktop app can read and change remote access, paired phones, signer names and browser
  sites again. Blocked calls shown only in part can no longer be approved.
