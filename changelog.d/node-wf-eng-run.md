---
section: Added
---

- Workflow runs: `workflows.list`, `run`, `get` and `stop`, with `workflow.event/1`
  notifications. A run inherits its starter's authority, only narrows it, and is held by the
  daemon to caps on agents, tokens and wall time. Hosted `strong` models need the user's option
  (WF-ENG/RUN-1, WF-ENG/RUN-2).
- A `run_workflow` tool for a chat session's root, offered only in a turn whose message a user
  client flagged; no client sends that flag yet (WF-ENG/RUN-3).
