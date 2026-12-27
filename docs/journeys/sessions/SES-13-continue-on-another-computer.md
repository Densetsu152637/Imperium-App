# SES-13: Continue a session on another computer and bring it back

The desktop app is connected to the local Imperium Core (built with `handover`), a server is saved with
`imperium remote` (and, to open it there, under the same name in Settings, Servers), and the session is idle.

| Step | Intent | Action | Expected result |
| --- | --- | --- | --- |
| 1 | Choose where | "Continue on another computer…", type or pick the name, "Preview" | What would leave is listed. Nothing is sent yet. |
| 2 | Hand over | "Continue there" | The session shows "Runs on `<name>`" with "Open there", "Bring back" and "Continue here as a branch…". |
| 3 | Look at it | "Open there" | The window switches to that server through the saved remote connection. |
| 4 | Come back | "Bring back" | The session is here again. What did not return is listed, with "Copy still on `<name>`". |
| 5 | Remove the copy | "Erase the copy there…", then "Erase it" | The other copy is erased. "Cancel" keeps it. |

With `handover.files` on for both computers and a project that is a Git repository:

| Step | Intent | Action | Expected result |
| --- | --- | --- | --- |
| 6 | Take the files | At step 1 tick "Send the project's Git files too", "Preview" | How many files go along and which stay, each with why. |
| 7 | See what came back | After "Bring back", open the Review panel | "Files from the other computer" names the branch `imperium/returned/<session>-<n>` and lists what applying would change. Nothing in the folder has changed. |
| 8 | Apply | "Apply to the folder" | The changes are in the folder, uncommitted. A file changed both here and there is listed and nothing is written. |

## Error cases

- The other computer does not take hand-overs, or cannot be reached: the reason is shown and nothing changes.
- A lost connection leaves "Runs on `<name>`" with the same actions.
- A branch made while the other copy cannot be reached first warns that it may still be working.
- After a restored backup the question is shown; the user waits, or continues one or all as branches.
- A folder without Git, or a far side that takes no files: the preview says the files stay here.
- Changes to `.gitattributes`, `.gitmodules` or `.lfsconfig` are held until "Accept the Git settings files".
- Returned files that are refused: the conversation still returns and says why.
- A new hand-over while the last copy was not erased is refused. If that computer is gone for good, "That computer
  is gone: forget the copy there" allows the next hand-over.
- A daemon without hand-over shows no actions, and says so for a session that is away.

## Accessibility and variants

All actions are buttons; confirmations put the focus on Cancel.

## What changed

- 2026-12-27 Added with the desktop actions. The journey is unwalked.
- 2026-12-27 Project files can go along and come back. Steps 6 to 8 are unwalked.
- 2026-12-27 After "Bring back" the transcript shows the turns done there; a lost copy can be forgotten. Unwalked.
