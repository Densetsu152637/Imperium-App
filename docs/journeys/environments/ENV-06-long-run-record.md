# ENV-06: record of a long-running persistent session

A template for one run that shows what a session does when summaries work and when they fail. Copy
it, fill every field, and keep one record per run.

To make every summary call fail, start a **debug** build with `IMPERIUM_TEST_FAIL_SUMMARY` set to
any value. Both engines then fail each summary call and fit the conversation without one; a warning
is logged once. A release build ignores the variable.

| Field | Native loop | Ratio harness |
|---|---|---|
| Build revision | | |
| Model | | |
| Context window (tokens) | | |
| Summary switch (on or off) | | |
| First-request tokens | | |
| Time to first token | | |
| Tool rounds before the first compaction | | |
| Drop entry shown in the chat | | |
