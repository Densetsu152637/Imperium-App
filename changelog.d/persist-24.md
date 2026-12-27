---
section: Added
---

- Persistent agents: usage is counted per agent (its turns, reviews and the sessions it starts), and a budget can have the scope `agent`. An agent that uses up a blocking budget of its own is paused, with the budget named as the reason.
- Unattended work on hosted models has a default daily limit of 2,000,000 tokens or US$2.00 per agent (`budgets.unattended_daily_tokens`, `budgets.unattended_daily_cost_usd`; 0 turns one off).
- Each agent has its own limits on started sessions (2 at once and 20 a day unless set). Raising them is the user's own action.

Note: a release older than this one rejects a configuration that holds a budget with `scope = "agent"`.
