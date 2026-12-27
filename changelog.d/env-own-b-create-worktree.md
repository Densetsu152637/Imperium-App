---
section: Added
---

- The MCP server can create a git worktree of a repository an environment already holds, with
  `create_worktree`. The daemon chooses the folder from your worktree settings, adds it to the
  environment, and removes it with the environment under the same safeguards.
