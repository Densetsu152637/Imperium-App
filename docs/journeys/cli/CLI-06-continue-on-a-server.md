# CLI-06: Continue a session on a server and bring it back

The user has a local daemon built with the `handover` feature, a saved remote `<name>` whose
server takes hand-overs, and an idle session `<id>`.

| Step | Intent | Action | Expected result |
| --- | --- | --- | --- |
| 1 | See what would leave | Run `imperium session continue-on <name> <id>` | The computer and how it is reached, the size, what is masked, the branch, commit and uncommitted changes here, the rules and model there, and that tools, secrets and project files do not go along. The last line says nothing was sent. |
| 2 | Hand it over | Add `--yes` | The preview again, then that the session now runs there. Sending to it here is refused, naming the other computer. |
| 3 | Bring it back | Run `imperium session bring-back <id>` | The session is here again with the messages from there and a notice naming the computer and any hosted provider used there, the files that stay there are listed, and a question asks whether to erase the other copy. |
| 4 | Keep or erase | Answer `n`, or `y` | `its copy there was kept`, or `erased`. |

With `handover.files` on both sides, add `--files` to steps 1 and 2: the preview counts the files
that go and lists those that stay. After step 3, `imperium session returned-files <id>` lists what
applying would change in the folder, and `--apply` writes it. `--accept-held` first takes changes to
`.gitattributes`, `.gitmodules` or `.lfsconfig`.

## Error cases

- A running turn, an open question, queued messages, a terminal, a background command or a watched
  pull request refuses step 2 and says what to end.
- `--model`, `--env` are refused as not supported yet.
- A session that changed since the preview is refused with a request to look again.
- A server that cannot be reached leaves the session where it was.
- A new hand-over while the last copy was not erased is refused. `imperium session forget-copy <id>` gives up a
  copy on a computer that is gone for good.
- Rewinding the conversation there to a point before the hand-over, or here to a turn that ran there, is refused with the reason.

## Accessibility and variants

Every step is plain text and works from the keyboard. Without a terminal, step 3 keeps the other
copy.

## What changed

- 2026-12-27 Hand-over to a server added the commands. The journey is unwalked.
- 2026-12-27 Added the project files and `returned-files`. Unwalked.
- 2026-12-27 Added `forget-copy`. Unwalked.
