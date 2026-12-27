---
section: Fixed
---

- A restart no longer loses work that was waiting: queued and just-sent messages, scheduled runs that
  had not begun, workflow runs waiting for their turn and reports still owed are taken up again.
- Moving a session or the working folders, branching after journal rotation and keeping what a fork
  of an imported session saves to memory work again.
- Erasing a session also removes its workflow run record and its key and lock files. A team's budget
  limits are no longer saved as your own, and an exported bundle is never larger than one that can be
  imported.
- Damaged or unwritable state no longer replaces good data (conversation, schedule history, trust key,
  remote files), and exports search for every secret Imperium itself keeps.
