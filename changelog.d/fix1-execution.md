---
section: Fixed
---

- Language servers: moving files or lines now pauses a server as writing them does, also while it is
  stopped; the TypeScript compiler and configured plugins are watched; approvals of programs compare
  the whole file; open tabs keep working after an idle stop, an eviction or an agent's command; a
  confined server can write its cache; hostile patterns and frames no longer stall the daemon.
- Workflow runs started from an agent's session keep the agent's profile and limits, completed runs
  take no more work, and a resumed run is never looser than its session.
- Harness approvals list every folder the agent reaches, and `dont_ask` no longer approves as full.
- A promotion or standing range applies only what passed, and never drops a promoted change unsaid.
- Commands are watched in every folder they can write to.
- `imperium update` starts the daemon detached, and a failed update or rollback keeps the earlier
  version.
- Pool: forgetting one task removes only that task, a cache in use is not evicted, command output is
  bounded and relayed workers never count as local.
- Desktop control shows the text it would write before you confirm it.
