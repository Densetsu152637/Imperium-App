---
section: Added
---

- `imperium session bundle <id>` makes a redacted copy of a session to share, as one `.imperium-session` file. It first shows what would be replaced (secrets, this computer's folders, names, saved memories) and writes nothing without `--yes`; `-o <file>` copies it to a file, also from a remote daemon. Binary files are left out unless you name them. A bundle left on the daemon's machine is deleted after a day. Bundles cannot be imported yet.
