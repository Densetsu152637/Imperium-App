# Owner request queue

Role: shared. Lane: claude. Details for `request-queue.mjs` and the queue parts of `prompt-reminder.mjs`, `session-start.mjs` and `pre-compact.mjs` listed in [the hooks README](README.md).

Incident 2026-12-27: owner requests that arrived beside automated check-ins were read, not recorded, and sat for a day and a half. A written rule did not prevent it. The queue records without the model's help and does not let a turn end silently over an open request. The core is `scripts/ledger/queue/`; the Request queue section of the root workflow says how root works it.

## What each hook does

| Event | Script | Effect |
| ----- | ------ | ------ |
| UserPromptSubmit | `prompt-reminder.mjs` | Records owner text as a `new` item, wakes waiting items, adds one line with the new id and the open items |
| Stop | `request-queue.mjs` | Refuses to end the turn while an item is `new`, or `active` without a next step |
| SessionStart | `session-start.mjs --part ledger` | Lists this session's open items first; counts those of other sessions in the same folder |
| PreCompact | `pre-compact.mjs` | Tells the summary to keep the open items |

Only Stop starts a process that did not run before, once per turn. All of it is silent for subagents, and the git guard rule `leaf-queue` lets a subagent use `queue list` only.

## Who wrote a message

UserPromptSubmit fires for typed prompts, for messages absorbed in the middle of a turn, for agent and session messages and for scheduled prompts. Its input has no field for the sender. Two sources therefore work together:

1. **The hook text.** Known host shapes are removed: notification, agent, session, CI, reminder and command blocks, and the host's fixed lines. What is left is the owner's. A block that carries foreign text ends at the last closing tag of its kind, so its content cannot pose as the owner. Doubtful text is recorded.
2. **The transcript.** At the next prompt or stop the hook reads what the host appended since, where every message names its origin. An owner message the first source missed is added. A scheduled prompt that looked like the owner's is withdrawn if nobody has worked on it, and its digest is kept so that later runs are recognised at once, also with owner text before or after it.

Host commands such as `/compact` and `/model` make no item; a skill command with its arguments does.

## One item per request

A message that lists requests is split by the hook itself (`scripts/ledger/queue/split.mjs`), from the hook text and from the transcript alike:

- Each top-level point of a bulleted or numbered list is one item. Its text begins with the heading it stands under: a lead-in ending in a colon, however long (past 100 characters it is shortened and `queue list` shows it in full), or a short line without one, right above the list or, when it asks for nothing, apart from it by blank lines only. Nested points and continuation lines stay with it, and so does unindented text between two points that starts in lower case or reads as a statement.
- Without bullets, put "A few improvements:" on its own line, then use two or more short headings ending in colons. Each unindented line keeps its heading as a separate request. Indented details, unpacking failures and "Allow run ...?" prompts stay with the preceding request.
- Splitting drops none of the owner's words. A paragraph before, between or after lists is an item of its own, whether or not it asks for something. Only thanks and greetings, a line that only announces the list ("Please fix these:") and a markdown heading that asks for nothing are left out.
- The original message is kept, closed as split (`into q2-q8`). `queue list --all` shows its excerpt.
- In doubt nothing is split. The message stays one item with fewer than two points to split, with a command with arguments or with an unpaired code fence. A message also stays one item when a sentence before a list begins with an order not to do or to postpone ("don't", "not yet", "hold off", "leave these for later", "skip"); the patterns are English, and an agent still reads the whole message and splits or joins by hand where the hook was wrong.
- A list that is not a list of requests stays one item with its lead-in, and the other lists of the message still split. That is so when the paragraph before it forbids it or calls it finished ("do not", "never", "avoid", "leave ... alone", "already done", "no action"; a fault such as "these don't work" does not count), announces steps, reproducing, options, answers, examples, reasons or somebody else's words ("options:", "which one", "steps to"; a heading such as "options menu" does not count), or is a question; when points begin with "then" or "finally"; when they are mostly answers (yes, no, a letter, "option b", alone or before punctuation, or terse points of a numbered list without a heading or lead-in); and for numbered points of which fewer than half ask for something, unless the line above announces them or they are short names under a heading.
- Lists in pasted content, code blocks, indented output, quotes and messages of agents, plugins, tools or other sessions are never split.
- At most 30 items come from one message; the last one then names what is over the limit. Past 32 KB of text one item says that the rest was not split. Item texts are cut at 300 characters, shown by `...`. The full words of a cut point, of the points over the limit and of the text past 32 KB are kept with their item (credentials removed, 64 KB each) and shown by `queue list`. When the kept texts of a session would pass 256 KB, finished items give theirs up first, and an item that still cannot keep its text says so. A queue without room for all items keeps the message whole.

Inline replies arrive as one prompt, each part headed by a `<!-- reply N -->` line with the quoted passage above the owner's answer. Each reply with an answer is one item; an empty reply makes none. Text before the first marker is an item of its own unless it is only a greeting or thanks. Text after an answer belongs to that reply, since nothing marks where a reply ends. Markers inside a code block or pasted content, and quoted markers, do not split; if the code fences of a message do not all pair up, the reply markers win. A short praise below a quote ("great") approves something and stays open; only thanks closes by itself, and not below a question. A quoted earlier message stays quote, whatever it holds.

An item with a quote, with or without markers, reads `<answer> (re "<start of the quote>")`. The quote is shortened to 30 to 60 characters to keep the item near 160; the answer is kept up to 2048 characters.

## Status on request

A status word typed alone (`status`, `status?`, `status please`, `overview`, `progress`, `where are we`) or `/doctrine:status` adds a short overview to the turn: done since the owner's last message, running, stuck, waiting for the owner and not started, each line with one next step and its age. It is read from this queue, the work ledger, the plan claim stores and the writer registry on this computer (`scripts/ledger/overview.mjs`, also `node scripts/ledger.mjs status`), without network. Pull requests show as the ledger last recorded them. Long sections and other sessions' requests are counted, and a source that cannot be read is named. The full-list and next-page commands carry the start of "done since" (`--since`), so that the message asking for the full list does not move it. A word the overview answers is no queue item; with pasted text or beside an agent message it is not answered and is recorded. The same word inside a sentence starts nothing, and nothing is shown unasked. It works with the queue switched off, without the requests. Background work that neither the queue, the ledger nor the writer registry records, such as a read-only helper, is left to root to add.

## End of a turn

A turn is refused at most twice. Another owner message in the same turn starts the count again; a host message does not. After that the turn ends and the open items are shown to the owner as a system message. The hook reads the host's `stop_hook_active` flag and keeps its own count, so a host that sets the flag wrongly does not loop.

Two kinds of message close by themselves, so that conversation costs no command:

- Thanks and greetings, unless an item waits on the owner (then "great" may be the answer).
- A pure question: every sentence is a question that asks for no work, it was the only message of the turn and the only open item, the transcript shows lookup tools at most, and the reply is a sentence that reports no status ("No change."), promises nothing and asks nothing back.

Any doubt leaves the item open, which costs one `done`. The next line names what closed itself, and `take` reopens it.

### Print mode

`claude -p` and SDK calls return the last reply to a program, so a refused stop would change that output. There the messages are still recorded, but no turn is held and nothing is added to the context. The hook knows them by `CLAUDE_CODE_ENTRYPOINT=sdk-cli`, or by `CLAUDE_CODE_SESSION_ATTENDED=0` in a session whose transcript names no human sender: a print run started from the desktop app inherits the app's entry point.

## Missed and killed hooks

The position in the transcript is saved with the items. If a hook did not run, or was killed before it saved, the next one goes on from the saved position, adds what it finds and says once that it caught up. An API error ends a turn without a Stop event; its requests stay open and hold the next turn that does end, a check-in's included. If two hooks in a row are killed, the text that may have stopped them is passed over and the owner sees a warning. Patterns that see user text have length caps.

## Continued sessions

A fork or resume has a new session id and starts with a copy of the old records, under the old id or under the new one. The hook learns the old id from those records, or from the host's `derived-from` record. A copied message that the earlier session recorded is not recorded again: the host's message id tells, or for older queues the send time and the text. The open items of the earlier session move over with their state only when both ran as the same app session (`CLAUDE_CODE_HOST_SESSION_ID`, which the desktop app keeps across a restart and changes for a side fork) and Claude Code's register of running sessions (`sessions/<pid>.json` in its configuration folder) lists this session and no live process for that one. The copies are saved before the source marks them moved, and taken back when it cannot be written. A carried item never closes by itself. Otherwise (side fork, no app session id as in a terminal, or a queue written by an older version) they are only listed, at the start and first prompt, whatever their folder, and again at later prompts once that session has been quiet for `queueWaitHours`, and root uses `claim`.

## States and commands

`node scripts/ledger.mjs queue <command>`; the hooks print the full path.

| Command | Result |
| ------- | ------ |
| `take <id> "<next step>"` | `active`; also reopens a closed item |
| `wait <id> <agent, task or event>` or `wait <id> owner` | `waiting`; due when a host message names what it waits for, or when the owner writes |
| `done <id>[,<id>] "<evidence>"` | `done` |
| `drop <id> "<owner's words>"` | `dropped` |
| `split <id> "<request>" "<request>"` | One `new` item per request |
| `add "<request>"` | An owner request the intake missed |
| `list [--all] [--json]` | Open items; `--all` adds closed ones and other sessions, read-only |
| `claim <session>/<id> --ended "<how you know>"` | Moves an item here. The flag is required while the other session was seen in the last 24 hours, as for any change through `--session` to a session that is not this one |

An item that waits or stays untouched longer than `queueWaitHours` (default 2) is listed as overdue at the next prompt, a check-in included.

## Verified on a real host

Claude Code 2.1.353, 2026-12-27. Before print mode was exempt, a prompt that asked for the one-line answer "No change." was recorded, the stop was refused, the agent recorded `wait q1 owner` with the printed command and told the owner, and the next stop passed. A plain question closed by itself without a command. With the exemption, two print runs (started from the desktop app and with a clean environment) returned exactly the JSON they were asked for in one turn, and the message was recorded. Shapes of mid-turn, agent, scheduled and CI messages were taken from a transcript of versions 2.1.335 to 2.1.354. Codex was tested only with its documented input.

## Storage, privacy and failure

- One JSON file per session in `${CLAUDE_PLUGIN_DATA}/queue/`: excerpts of at most 160 characters (an answer to a quote up to 2048, plus its quote) with obvious credentials replaced, digests and states. Nothing leaves the machine. Closed items go after 7 days or above 60, files after 90 days without use.
- Writes are atomic renames under a lock of that session, waited for at most 0.8 seconds; a lock whose process has ended, or that is older than 5 seconds, is cleared.
- A damaged file is set aside as `<session>.json.damaged` and the queue restarts. If the folder cannot be used, the session goes on without the queue. Either way the owner sees one warning.
- Cost, measured as whole processes on a busy Windows PC (median of 25 runs, 2026-12-27): an empty Node process 63 ms, the prompt hook 89 ms (64 ms before the queue), the stop hook 80 ms, the same beside a 178 MB transcript. Only new transcript bytes are read, for at most about 80 ms per hook.

## Switches

- Plugin option `requestQueue` (env `CLAUDE_PLUGIN_OPTION_REQUESTQUEUE`), default on. `DOCTRINE_REQUEST_QUEUE=off` does the same on any host.
- Plugin option `queueWaitHours` (env `CLAUDE_PLUGIN_OPTION_QUEUEWAITHOURS`, or `DOCTRINE_QUEUE_WAIT_HOURS`).

## Known limits

- The queue knows that an item has a state, not that the state is true. Root can park or close a request wrongly; the evidence text is the only trace.
- Several requests in running text, and lists inside an inline reply, are one item until root splits it. The split reads English words to tell requests from answers and steps.
- The commands are ordinary shell commands. A permission mode that asks before each one asks for these too, and an unattended session there cannot record a state: it is held twice and then shown to the owner. An allow rule for `node <plugin root>/scripts/ledger.mjs queue` avoids that.
- An interrupted turn, an API error or a closed host ends without a Stop event, so nothing is forced until a later turn ends normally.
- Items of a continued session are named, not enforced, until root claims them.
- Before the first saved position, only the last five minutes of a transcript are searched for missed messages. A session that goes on from another searches from the last complete transcript read of the earlier ones (up to 32 MiB of transcript), except a side fork: another app session, or an original that still runs and is not the same app session. A process that still lingers after a restart without an app session id counts as such an original.
- The first run of a new scheduled prompt is named as an item until the turn ends.
- An event that is reported before root writes `wait` does not wake the item; the time limit does.
- An owner message batched with agent text is withdrawn if the host has not yet written it to the transcript at the stop, and recorded again by the next hook.
- Owner text the first source cannot separate from agent text needs the transcript, which names senders in the desktop app; other launch modes may leave the sender out.
- A shape the host adds later is taken for owner text (one command each) until it is listed in `text.mjs`. If the host changes its transcript, the second source goes quiet and the first remains.
