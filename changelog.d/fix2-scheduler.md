---
section: Fixed
---

- A scheduled task for a stopped or paused agent stays in its queue and runs when the agent is resumed. Pause all also takes back messages of configured schedules, and of project agents.
- Run now releases a held stored task instead of doing nothing or starting a second run.
- A stopped workflow run takes up its interrupted agents again when resumed, without counting them as new agents.
- Changing a workflow argument to `false` or an empty value ends the schedule's approval.
- Editing a scheduled workflow task keeps its workflow, and the form of an agent task shows what applies to it.
- Messages waiting for a persistent agent survive a change of its permission mode, effort or runtime.
- `imperium workflow run` shows requests asked before it listened, and drops those answered or expired elsewhere.
- After a configured run whose turn failed, its session takes new messages. Turns you start in a finished scheduled session survive a daemon restart.
- A configured workflow schedule's time limit counts from when its run starts, not while it waits in the queue.
