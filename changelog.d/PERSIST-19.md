---
section: Fixed
---

- A daemon restart no longer loses the report of a session an agent started, resets the daily count of started sessions, or sends a report to the wrong agent. Agent work that restarts interrupted too often now waits for you: `imperium env agent continue` or `discard`.
