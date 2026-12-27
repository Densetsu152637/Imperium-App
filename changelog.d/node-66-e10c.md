---
section: Security
---

- Language servers no longer run a project's build code unless you turn it on, and are paused when an agent or command changes the files that decide what they run.
- Language servers that can run project code are suspended while an agent's command runs (stopped where they cannot be).
- While a background command runs, the project's build files are checked each second, so a change pauses its language servers.
