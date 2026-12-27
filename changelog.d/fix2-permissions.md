---
section: Fixed
---

- In the `accept_edits`, `auto` and `full` permission modes, the desktop sends a new session's first message and resumes a workflow run again. Stopping a run needs no confirmation of who asks.
- A workflow run keeps the limits of what started it: the session's model and scheduled-run allow rules, and only you start one without a session in a mode that runs calls unasked.
- A turn under a temporary permission limit (a scheduled message, a pull-request wake) is not continued or repeated without it.
- A hook command run through a wrapper such as `timeout` or `nohup`, or more interpreters and Python flag forms, can no longer be approved to skip the question; `imperium hooks approve` says why.
