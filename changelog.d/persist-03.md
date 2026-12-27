---
section: Fixed
---

- Compaction summaries no longer fail because the conversation is larger than the summarising model: it is summarised in parts, and an empty reply is asked again once.
- Text inside messages and tool results can no longer pose as a role or close the summary request, a summary never carries approvals, keeps your restrictions, and is marked as written by a model.
- The notice that compacting would not help is shown again if the condition returns.
