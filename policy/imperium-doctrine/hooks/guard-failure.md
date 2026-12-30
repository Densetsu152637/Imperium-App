# Guard process failure

Role: shared. Lane: claude. What happens when a hook process itself fails: it cannot start, crashes or times out.

A deny decision needs a process that runs. Without one, Claude Code by default reports a hook error and carries the call out. That is right for an advisory hook and wrong for a guard, so two `PreToolUse` entries in `hooks.json` set `"onFailure": "block"` ([Claude Code hooks](https://code.claude.com/docs/en/hooks#block-the-action-when-a-hook-fails)):

| Entry | Calls refused when it fails |
| ----- | --------------------------- |
| `git-guard.mjs` | `Bash`, `PowerShell`, `Monitor` |
| `pursue-policy.mjs` | `Agent`, `Task`, `Workflow`, `SendMessage`, Imperium session start and send |

- **Failure** means a missing script or `node`, an exit code other than 0 or 2, output that is not valid hook JSON, or the entry's `timeout`. The refusal reads `failed; blocking because onFailure is "block"`, or `timed out`. It carries no `DOCTRINE-DENY:` prefix, because no Doctrine code ran.
- **Versions.** The field works from Claude Code 2.1.295 on. Older versions still fail open: the command runs unchecked. Run `claude --version` to see which applies.
- **Every other hook** stays without the field and fails open. `Read`, `Edit` and `Write` therefore keep working while the pack is broken. Do not add the field to an advisory hook: one broken file would then stop the session. `tests/hooks/robustness.test.mjs` pins the two entries.
- **Inside a running hook** the field has no effect: exit 0 without output means no objection. The git guard therefore denies [input it cannot read](#hook-event-input), and so does the enabled worker policy. The [model reason](model-reason.md) check and the writer cap still let a dispatch through with a warning or silently.
- **Gap: an empty script.** Node runs an empty file without an error, so a guard entry of zero bytes looks like an allow and the command runs unchecked. That can happen while an update writes the file or after a power loss. The hook protocol has no sign that a guard ran, so nothing reports it. After an interrupted update, [repair the pack](#repairing-a-broken-pack).

## Hook event input

Stdin is capped at 8 MiB. The total read deadline is 10 seconds, or 1 second for hooks that require input. The git guard also stops reading 12 seconds after its process started, below the host limit of 15 seconds. When input pauses for 3 seconds, it checks for a complete JSON object. If incomplete, it keeps reading within the deadline. At the end of input it handles the event at once.

The git guard discards an event that is too large, late, interrupted, empty or not a JSON object, and denies the command as `guard-error`. The reason names the input failure. Nothing ran: retry the command, or shorten one that is too large. This also covers a guard that stood still past its deadline while the event was waiting. On other hosts an empty or malformed event gets the general portable denial. Advisory hooks let such input pass without output.

## While the pack is updated

A command issued while files of the pack are being replaced can be refused once. Nothing ran, so issue the same command again; a retry works as soon as the files are back. The same holds for a refusal while the computer is stalled or shutting down.

## Repairing a broken pack

When the refusal repeats, the agent cannot repair the pack by command. It reports the hook error and stops retrying. The owner repairs the pack in their own terminal, outside the agent, where no hook runs:

1. Check that `node --version` works.
2. Run `claude plugin update doctrine@imperium-doctrine`. When the plugin is loaded from a local checkout, run `git status` there and restore or finish the update of that checkout.
3. If that does not help, run `claude plugin uninstall --keep-data doctrine@imperium-doctrine` (without `--keep-data` the request queue, inbox and ledgers are deleted), then `claude plugin install doctrine@imperium-doctrine`.
4. Restart the session. To work without the guards until then, run `claude plugin disable doctrine@imperium-doctrine`, and `enable` afterwards.

## Other hosts

| Host | Effect of the field |
| ---- | ------------------- |
| Codex | Not in its generated `hooks/hooks.json`. Its equivalent is the launcher's `guard-startup` denial and the [portable wrapper](git-guard-limits.md#portable-wrapper-lifecycle), which deny a missing, crashing or slow guard themselves. Without registration, `node` or time to answer before the host ends the hook it still fails open |
| Antigravity | Not in its template. The portable wrapper gives the same denials once the entry loads; a launch failure can still allow a command |
| Imperium | Its Claude plugin loader ignores the unknown field. There is no equivalent: a plugin hook that fails is logged and does not block, so Imperium's own permission rules decide |
| Generic | Installs no hooks |
