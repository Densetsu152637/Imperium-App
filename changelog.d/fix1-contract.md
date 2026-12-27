---
section: Fixed
---

- The desktop and phone apps declare the current protocol version, so agent notices (waiting for
  you, blocked, over budget and others) reach them again.
- In the desktop app, remote status, revoking a browser site, marking agent notices read and
  pinning a bundle signer work again, and the saved browser sites are listed.
- An imported or accepted budget or permission rule applies at once, without a restart.
- Saving budgets no longer writes the team's budgets into your own settings.
- A `harness.*` setting from a higher layer, such as the environment, is no longer overridden by a
  `profile.*` setting in a file.
- `imperium phone pair --scopes` is refused by an older daemon instead of granting its default set.
- An agent's browser typing stops when a Tab or Enter moves on to a password or payment field.
- Older clients and daemons: session history and redaction previews load across versions.
