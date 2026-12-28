---
section: Fixed
---

- Auto mode: the session's own scratch folder is one of its working folders for the classifier too, and for `permissions.accept_edits_commands`; until now only the screen before the classifier knew it, so a call that used it could be asked about as outside.
- Auto mode: reading the workflow pack that ships with Imperium, and running its plan tool to read a plan, is no longer called outside the working folders when a per-machine install put it where only administrators can write. Writing there, its other scripts and the subcommands that publish or change a plan still ask, and so does the pack of a per-user install.
