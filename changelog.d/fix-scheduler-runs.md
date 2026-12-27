---
section: Fixed
---

- Scheduled work stays under its limits: a restart cuts off a scheduled turn, a task's message to an agent is followed to its end and taken back on pause, delete, change or disable, a run's cost counts the calls of harness programs, and a task that asks for a worktree is skipped while worktrees are off.
- The review of a scheduled task shows its workflow arguments, hosted-model choice and target agent; only you can let a scheduled workflow use hosted models; scheduled work can be added from an agent's page.
- Workflow runs: `basic` and `standard` agents start, a resumed run collects its agents and survives a half-written journal line, a finished run takes no further message, and `workflow stop` exits successfully.
