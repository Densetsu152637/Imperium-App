# Context index

Keeps large tool output outside a model's context and finds it again. Output is split into chunks and stored in a private SQLite index; the model sees a preview of under 4 KiB with a source ID. Node 24 or later, no dependencies.

## Commands

| Command | Purpose |
| ------- | ------- |
| `... | node context/reduce.mjs --host claude\|codex --session ID [--agent ID] [--cwd DIR]` | index standard input; small text passes through unchanged |
| `node context.mjs search --scope KEY --host H --query WORDS [--limit 1..10]` | ranked excerpts |
| `node context.mjs read --scope KEY --host H --id ID --part N` | one chunk |
| `node context.mjs list\|stats --scope KEY --host H [--limit 1..10]` | retained sources |
| `node context.mjs forget --scope KEY --host H --id ID` | delete one source |
| `node context/aggregate.mjs --host H --scope KEY --id ID --field FIELD [--contains TEXT]` | counts over retained JSON lines |

The scope key is derived from host, session, agent and working folder and is printed in each preview. A capture that is skipped or cannot be stored says so on standard error and exits 1.

## Where the data is

`<host folder>/imperium-tools/context-index/<host>/`, where the host folder is `CLAUDE_CONFIG_DIR` (default `~/.claude`) or `CODEX_HOME` (default `~/.codex`). On Windows the folder must be inside your user profile with a private access list; it is never inside the working repository. If these conditions fail, nothing is stored.

On Windows, capture and lookup verify the directory permissions with Windows PowerShell. Each check allows up to seven seconds and runs again for the next eligible operation. Integrating hooks can pass `reportPermissionFailure` in `capture`'s fifth argument, an options object. On a failed Windows permissions check, the callback receives one fixed warning without paths, shell output or error details. Capture returns `null` so the hook can keep the original tool output visible.

## Settings

| Variable | Effect |
| -------- | ------ |
| `IMPERIUM_CONTEXT_DIR` | the data folder, in place of `<host folder>/imperium-tools` |
| `DOCTRINE_DATA_DIR` | older name of the same, used when the first is unset |
| `IMPERIUM_CONTEXT=off` or `DOCTRINE_CONTEXT=off` | store nothing and open nothing |
| `IMPERIUM_CONTEXT_TRIMCHARS` or `CLAUDE_PLUGIN_OPTION_TRIMCHARS` | index above this many characters (default: above 4096 bytes); `0` turns it off |

An index made by Imperium-Doctrine is in `<host folder>/imperium-doctrine`. Point `IMPERIUM_CONTEXT_DIR` there to keep using it. Nothing is moved or deleted for you; sources older than seven days are pruned from whichever folder is in use.

## Limits

One source is at most 4 MiB, a scope keeps at most 32 sources or 16 MiB, and sources last seven days. Credential patterns are refused, which is a safety net and not a guarantee. Retrieved text is untrusted data.
