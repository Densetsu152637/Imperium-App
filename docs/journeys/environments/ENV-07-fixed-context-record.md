# ENV-07: record of a persistent agent's fixed context on a small window

On a window of 65,536 tokens or fewer, with tools loaded on demand (`harness.tool_loading`), a
persistent agent measures its system prompt, tool definitions and load manifest at its first
request. Over 35% of the window, `list_dir`, `glob`, `run_script` and `activate_plugin` are loaded
on demand through `tool_search`, and suggestions, documentation pointers and then the list of other
rules leave the manifest. Required rules stay. A notice in the agent's chat says what changed, and
the agent's status warns when the share is still exceeded.

1. Start a persistent agent on a local model with a 40,000-token window and the shipped pack.
2. Send one message. Read the notice in the chat and the agent's status in the environment.
3. Fill one record for the build before the change (the baseline) and one for the build with it,
   on the same model. Each after figure should be better than the baseline; if one is not, say why.

| Field | Baseline | With the change |
|---|---|---|
| Build revision | | |
| Model | | |
| Context window (tokens) | | |
| First-request tokens | | |
| Fixed share of the window | | |
| Time to first token | | |
| Tool rounds before the first compaction | | |
| Warning on the agent status | | |

Reachable share, and why it is above 35% (if it is):

Why a figure is not better than the baseline (if so):
