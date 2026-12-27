---
section: Fixed
---

- A scheduled message to an idle agent is seen as delivered, so its schedule runs again instead of staying busy.
- A stopped or interrupted workflow run can be resumed with the subagents it was working with, and time spent queued no longer counts against it.
- Memory consolidation holds each Imperium Cloud call once, and harness evaluations are priced and held to the daily limits.
- Model calls are booked even when the usage file is slow to write.
- After a restart, turns you added to a finished scheduled run's session are kept and continue.
- A stop or cancel reaches a task for a pool worker while its project is still being sent, and a message you send no longer discards the worker's work.
