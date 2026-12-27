---
section: Fixed
---

- A session whose message is still being prepared is no longer moved or restarted under it. Such a message now counts as queued: it survives a restart and can be removed.
- A remote move of text between two names of one file is refused instead of losing the moved lines.
- A damaged repository trust key is replaced, and a damaged team file no longer switches the team's rules off silently.
- Bringing a handed-over session back a second time keeps the compacted conversation.
