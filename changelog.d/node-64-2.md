---
section: Changed
---

- With an escalation profile bound, a subagent task that is started again with the same brief keeps its count of rejections and its one takeover, and so does a session that is resumed after a restart, rewound or branched. Before, a restart or a fresh start of the same task allowed another takeover.
- The verdict of a critic that reviews a task for escalation is recorded in the session's journal, whatever the agent that asked for it reports.
