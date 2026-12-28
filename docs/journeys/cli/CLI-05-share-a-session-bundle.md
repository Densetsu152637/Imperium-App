# CLI-05: Share a session as a redacted bundle

The user starts in a terminal of their own with a local daemon running and a session whose tools printed a stored secret, a long random string that is no secret, and a path in the project folder. One text file and one image are attached to its messages. `<id>` is the session's id from `imperium session list`.

| Step | Intent | Action | Expected result |
| --- | --- | --- | --- |
| 1 | See what would be shared | Run `imperium session bundle <id>` | The terminal lists how many secrets, folders and names would be replaced, then the findings that only look like secrets with an id each, then the ones always replaced with the text around them and `[...]` in place of the secret. The image is listed as left out. The last line says that nothing was written. |
| 2 | Keep a harmless finding | Run `imperium session bundle <id> --keep <finding id> --yes -o shared.imperium-session` | The preview is shown again, then `Wrote shared.imperium-session` with its size. |
| 3 | Read it before sending | Open the file as a ZIP archive | It has `manifest.json`, `journal.jsonl`, `conversation.json`, `turns.jsonl`, and the text file under `artefacts/`. The secret and the project path are nowhere in it; the kept string is. |
| 4 | Include the image | Run the command with `--include-binary <the name the preview shows> --yes -o with-image.imperium-session` | The preview says the image is included and is not redacted, and the archive has it, byte for byte. |
| 5 | Bundle a session of a remote daemon | Run `imperium --remote <name> session bundle <id> --yes -o remote.imperium-session` for a daemon added with `imperium remote add` | The file is copied here over the connection, and the daemon's own copy is deleted. |
| 6 | Leave it on the daemon's machine | Run `imperium session bundle <id> --yes` | The path under the daemon's data folder is printed, with a note that it is deleted in a day. `imperium session bundle-remove <file name>` deletes it now. |
| 7 | Share the checkpoints | Run `imperium session bundle <id> --include-checkpoints` in a session that changed files of a git repository | Each checkpoint is listed under `checkpoints/`, with its files, or with the reason it is left out. With `--yes` the archive holds `checkpoints.pack` and `checkpoints.json`. |
| 8 | Accept a checkpoint's binary files | Add `--checkpoint <number>` | The checkpoint is included; one whose binary file holds a stored secret stays left out. |
| 11 | Sign it | Run `imperium session bundle <id> --yes --sign -o signed.imperium-session` | The archive also has `manifest.sig`, and `manifest.json` names a `signer`. |
| 10 | Read who signed it | Run `imperium session import signed.imperium-session` | The message gives the signer's fingerprint and says that a signature identifies who produced this and does not make the content safe. In the desktop the imported session shows the same, with a field to name the signer. |
| 11 | Name the signer | Run `imperium signing pin <fingerprint> Ada`, then `imperium signing pins` | The fingerprint is listed with the name. An empty name removes it. |

## Error cases

- A signed bundle with any file or the manifest changed, or a file added, does not import.

- `--keep` with the id of a finding that is certain fails and says that only a heuristic one can be kept.
- `-o` with a file that exists fails before anything is made.
- An image that holds a stored secret refuses the bundle and names the image.
- A session that changes between the preview and the bundle is refused with a request to preview it again.
- The seventeenth bundle left on the daemon's machine is refused; the message lists the bundles and names `session.bundle_remove`.
- From an agent's own command every form is refused, and it says to use a terminal of your own.

## Accessibility and variants

Every step is plain text and works from the keyboard. Control characters in the session's text are shown as spaces. Check at 80 and 40 columns in Windows PowerShell and a POSIX shell.

## What changed

- 2026-12-27 Session bundles added the command. The journey is unwalked.
- 2026-12-27 Checkpoints can be included (steps 7 and 8). Unwalked.
- 2026-12-27 Added signing, the signer on import and signer names. The new steps are unwalked.
