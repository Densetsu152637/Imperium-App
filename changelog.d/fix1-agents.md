---
section: Fixed
---

- Daily and per-agent limits now cover work nobody started: scheduled messages to persistent agents, sessions an agent starts in such a turn (also after a restart), harness evaluations and embedding calls, and memory consolidation.
- A scheduled run keeps its budget for every model call, stays "started" until its agent's turn ends, can be stopped, and is not continued after a daemon restart.
- A scheduled workflow no longer waits on itself for a local model, and agents left behind by a completed run are stopped.
- Stopping, pausing or cancelling now reaches subagents and tasks on pool workers, and work that ran on a pool worker is not retried on a hosted model unless a routing rule names it.
- An expired permission request or question of a persistent agent is now reported.
