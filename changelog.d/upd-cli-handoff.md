---
section: Added
---

- Updating no longer drops what was running: before the daemon stops it records its sessions, names the background commands, terminals and outside MCP clients that will not come back, and the new daemon restores the sessions and tells them what was lost.
