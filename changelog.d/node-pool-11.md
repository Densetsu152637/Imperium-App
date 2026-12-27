---
section: Added
---

- Machine pool: secrets granted to one task reach its sandbox or container commands as environment variables, are removed (plain, base64 and URL-encoded) from the task's events and commits, are held in memory only until the task or its lease ends, and are audited by name.
