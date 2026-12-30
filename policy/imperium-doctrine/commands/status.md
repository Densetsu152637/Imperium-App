---
description: Short overview of what is done, running, stuck and waiting for you, from the local records
disable-model-invocation: true
---

The owner asked for the status. If the prompt hook added a status overview to this turn, reply with that. Otherwise run `node "${CLAUDE_PLUGIN_ROOT}/scripts/ledger.mjs" status --session ${CLAUDE_SESSION_ID}` and reply with its output. If the owner asks for the full list, run the full-list command exactly as the overview or its instruction names it: it starts the list where the overview did. Do not show that command line in the reply. If the output names a next page, run that command too, until the last page, and reply with all pages.

Keep every line of the overview, but say internal ids or codes in plain words. Add nothing else from memory. Run nothing else to build this answer; then carry on with any work already under way. Only background work of yours that the overview does not list: add one line each in the same form.
