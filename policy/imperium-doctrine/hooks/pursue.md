# Pursue mechanics

Role: shared. Lane: claude. Mechanics of pursued goals (the root-only `skills/pursue/` contracts) in Claude Code: the `scripts/pursue.mjs` CLI, its data paths and the `pursue-ci.mjs` hook, listed in [the hooks README](README.md).

## CLI

`node ${CLAUDE_PLUGIN_ROOT}/scripts/pursue.mjs <command>`. Exit 0 means done or success, 1 not done, refused or partly unknown, 2 a usage or input error (printed as `error: ...`).

| Command | Effect |
| --- | --- |
| `goal init --id <id> --text "<text>" [--file <path>]` | Writes a goal file with no checks (refuses to overwrite) |
| `goal check <id>` or `goal check --file <path>` `[--cwd <dir>]` | Runs checks in order, prints `true` or `false` per check with its reason and time, then `done` or `not done: <ids>`; records the run |
| `goal status <id>` or `--file <path>` | Prints the last recorded run and whether the goal file changed since |
| `goal close <id>` or `--file <path>` | Closes only when the last run said `done` and the file hash is unchanged; else prints `refused: <reason>` |
| `sig add --id <id> --repo <owner/name> --pr <n> [--label "<text>"]` with `--test <name> --file-line <path:line>` or `--log-pattern "<line>"` | Appends a live signature stamped `checked` now; the label defaults to `waits on #<n>` |
| `sig match [--file <log>]` | Prints the log (stdin without `--file`) as the hook would show it |
| `sig expire [--states <json>]` | Re-checks every live entry: a merged or closed PR expires it, an open one renews its `checked` time, an unreadable state marks it `unreadable` (exit 1). PR states come from `gh pr view <n> -R <repo> --json state` (the user's existing `gh` login, 30 s timeout), or from a file mapping `"<repo>#<pr>"` to a state |
| `question add --id <id> --text "<text>" [--blocks <node ids>]` | Queues a question (refuses a duplicate id) |
| `question checkin [--blocked <id,id>]` | One check-in: prints each queued question once, and a surfaced one again only when `--blocked` names it; an unknown blocked id exits 2 |
| `question list` | One line per question with its state and surfaced count |
| `answer <id> "<text>"` (or `--text <text>`) | Appends the owner's text verbatim, with today's date (UTC), to the ledger and marks the question answered |
| `ledger list [--brief <topic>]` | Prints private audit entries as JSON lines. `--brief` keeps active, non-superseded decisions for one topic |
| `ledger seed --file <absolute path>` | Imports a private historical batch as inactive audit entries and prints a count. Identical entries are skipped and an ID conflict rejects the batch |
| `sig list` | One line per signature, with whether it hides now or why it is shown |

Run `node scripts/pursue-ledger.mjs seed --data-dir <absolute path> --file <absolute path>`
in a portable package to import a private batch into the specified Pursue state directory.

Check commands run through the system shell in the supplied working directory or the current folder. The first 64 KiB of stdout are judged. On Windows, the inbox Windows PowerShell launcher prepares a private Job Object before starting the command. Windows must allow the job and the in-process Windows API bindings. Windows checks reject command lines that exceed the shell or Win32 limit, counting the shell executable, switches and quoting. On POSIX, cleanup signals the launch-created process group while its leader is still owned by Pursue. Processes that create separate groups are outside that scope.

## Data

Under `${CLAUDE_PLUGIN_DATA}/pursue/` (never committed):

- `goals/<id>/goal.md`: the goal file, unless `--file` names one in a repository. `goals/<id>/last-check.json` holds the last run (time, file, hash, verdict, per-check results); `goals/<id>/closed.json` marks a closed goal.
- `ledger.jsonl`: the append-only decision ledger (contract in `skills/pursue/ledger.md`); `questions.json`: the question queue, rewritten atomically.
- `signatures.jsonl`: the register, one entry per line, rewritten atomically by `sig add` and `sig expire`.
- `ci-output/<session_id>/<timestamp>-<tool_use_id>.txt`: unfiltered command output for each response the hook changed.

Ledger and queue updates share the `.ledger.lock` directory and replace each changed file atomically.

## Check-in snapshots

The portable `scripts/pursue-checkin.mjs` CLI provides foreground `collect` and snapshot-only
`report`. Run `node scripts/pursue-checkin.mjs --help` for the available inputs.
For an installed Claude pack, run `node ${CLAUDE_PLUGIN_ROOT}/scripts/pursue-checkin.mjs`.
Pass the exact session ID using `--session`. Pass `--data-dir` explicitly, or use the shared
resolver's `DOCTRINE_DATA_DIR` or `CLAUDE_PLUGIN_DATA` setting. The resolver defaults to the
Claude plugin data directory for Claude and `~/.doctrine` for other `DOCTRINE_HOST` values.

Pass `--claude-project` with the absolute Claude project metadata directory under
`~/.claude/projects`. Collection stats only
`<project>/<session>/subagents/agent-*.jsonl` and leaves transcript contents unread. Pass a
session-scoped `--claude-live-json` export to select only confirmed active IDs. Without a usable
live list the collector can report old transcript candidates, separately from known silent workers.

The explicit `collect --repo <owner/name>` invocation chooses GitHub.com and uses `gh` from
the installed executable search path. It runs fixed, read-only PR and workflow run list commands
away from the current project directory, using existing GitHub credentials without prompts.
Each call has a five-second timeout, a 256 KiB output cap per stream and a 51-row request limit.
A 51st row marks the section over limit. The three observations are independent. Offline mode
uses `--github-json`.

Snapshots live at `pursue/check-ins/<SHA-256 of UTF-8 session id>/state.json` inside the
data directory. The same directory holds an exclusive `collector.lock` during the foreground
refresh. If forced termination leaves it behind, confirm that the collector has exited before
removing that session's abandoned lock and any `staged.json` it contains. The previous
committed snapshot remains readable during collection and after an interrupted write.

The P0 live probe remains unverified. There is no observed event and payload for two live
goal check-ins. A Stop hook that returns `additionalContext` can cause more turns, so the
portable report is the check-in interface until the host route is verified. Automatic
registration and background polling are off. Configuration and hook trust are unchanged.

## CI classification hook

`pursue-ci.mjs` runs on PostToolUse for `Bash` and `PowerShell`, for root only: a subagent's input (non-empty `agent_id`) is skipped, and so is any command other than a CI job log fetch (`gh run view ... --log` or `--log-failed`, or `gh api .../logs`). It reads the register and applies the signature rules to stdout and stderr (`scripts/pursue/classify.mjs`). A live entry hides only when it was checked within the last 24 hours (`STALE_AFTER_HOURS`) and is not marked `unreadable`. When something matches, it returns `hookSpecificOutput.updatedToolOutput`: the original response with each matched failure replaced by its `classified:` line, a whole block only when the block holds nothing else (or a `re-check:` line above the text for an entry that may not hide). stdout then ends with `[pursue: <n> failure(s) classified (<ids>); unfiltered output: <path>]`. The result is then trimmed under the `trimChars` option, as `output-trim.mjs` would trim it.

- `output-trim.mjs` skips a response that this hook classifies, so the two never both rewrite one response. Both hooks read the same register; if it changes between their reads, the worst case is raw or trimmed raw output, never a hidden failure.
- No register, an empty one or no match: no output. A malformed or unreadable register, an invalid entry, an unexpected `tool_response` shape or any exception: no output, so the model sees the raw failure (fail open toward the model). A save error shows the raw output, trimmed. Under `DOCTRINE_HOOK_TRACE=1` the reason goes to the trace file.
- The hook only changes what the model sees. It never denies, blocks, asks or emits a permission decision.

## Tests

`node tests/pursue/index.js` runs the scripted replays; `node tests/pursue/index.js <case>...` runs the named ones (`question-once`, `question-blocked`, `answer-verbatim`, `question-invalid`, `goal-partial`, `goal-done`, `goal-timeout`, `goal-invalid`, `sig-classify`, `sig-classify-long`, `sig-expire`, `sig-shared-block`, `sig-scope`, `sig-stale`, `sig-error`, `sig-near-miss`, `checkin-silent`, `checkin-unknown-claude-liveness`, `checkin-reader-fail`, `checkin-stale`, `checkin-hwlock`, `checkin-gh-and-writer`). Fixtures are under `tests/pursue/replay/`.
