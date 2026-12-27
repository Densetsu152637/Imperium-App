# SET-16: Team and moving settings

Persona: user sharing settings with a team; mouse and keyboard.
Goal: join a team repository, decide its proposals, ignore a rule, publish own settings, and export and import settings.
Entry state: Settings -> "Phone, servers and API" page open, at its "Team" heading, on a connected desktop app, not in a team.
Preconditions: a `file://` team repository holding `team.toml`, a `settings.toml` with a deny and an allow rule, and an environment template with a folder slot.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Join | Type the repository address, "Join" | Name, address and commit; the rules with their state; waiting proposals grouped by kind, as plain text. The allow is not in force |
| 2 | Decide | "Accept" one proposal, "Decline" another | Each leaves the list; an accepted allow reads "In force." |
| 3 | Ignore a rule | "Ignore", then "Use again" | The rule reads "Ignored on this computer.", then as before |
| 4 | Use a template | After accepting it, fill each folder slot | "Make environment" is enabled only when every slot is filled |
| 5 | Publish | Type a message, "Preview", then "Publish" | "Publish" is disabled until the difference is shown; afterwards "Published." |
| 6 | Moved remote | Commit to the repository elsewhere, then publish | The reason and "Pull and retry", which pulls and previews again |
| 7 | Move settings | "Export", then paste the text on another profile and "Import" | Waiting changes are listed under Proposals; a reserved shortcut is skipped with a notice; an import with nothing to apply says so |
| 8 | Refusal | Repeat on a server connection | The reason is shown and no setting changes |
| 9 | Leave | "Leave" | The join row returns; no team rule remains |
