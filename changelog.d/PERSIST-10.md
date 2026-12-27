---
section: Fixed
---

- A persistent agent that cannot start is tried again (after 30 s, doubling to 10 min), says "not running" with the reason on its row and in `imperium env agent list`, sends one notice per failed start, and has "Open chat" on its row.
