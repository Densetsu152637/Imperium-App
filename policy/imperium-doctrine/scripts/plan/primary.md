# Primary checkout registration

A coordinator can move a registered live plan into the repository’s primary checkout on `main`. Workers keep their linked worktrees and use their existing claim commands. The alias, plan key and claim store remain the same.

1. Pause graph writes, claim commands and publishing. Save the registry and keep the original detached live worktree. Verify the source graph and its history before copying. Review existing claims. Resolve active claims in standalone, missing or unreadable worktrees with the ordinary claim commands before moving the plan. Registration lists the blocked node IDs and leaves existing claims in place.
2. Prepare the same repository-relative folder in the primary checkout. Preserve the exact bytes of `plan.json`, `policy.json` if present, every node JSON and `.plan.history.jsonl`. Include the exact node file set, including removals. Finish any pending graph transaction before copying.
3. Commit the graph files on local `main` as the starting snapshot. Keep `.plan.history.jsonl` out of the commit and the index. The graph’s scoped index must match HEAD. Git’s regular CRLF checkout conversion is supported. Preserve unrelated staged files and pause other Git changes during registration.
4. Use the current Plan tool with the existing state directory and run `plan live register-primary --plan <primary plan folder> --name <existing name> --as root`. Under both graph locks, the command checks the two copies, active claim worktrees, and the committed primary snapshot before switching the alias. It leaves the graph, claim records, index, HEAD and remote refs alone. Running the command again on the registered primary verifies its identity.
5. Verify `check --strict` and `history --verify` on the alias before resuming writes. The audit uses the retained detached HEAD as its baseline. Keep that commit reachable, along with the original worktree and marker.

Use the upgraded tool for both coordination and worker commands. Primary registration requires the matching local marker, registered key and checked-out `main`. Branch copies stay read-only, including requests with `--branch-copy`. If the registry goes missing, the primary marker and the retired marker protect copies in the same repository. Restore the registry from its preserved state before resuming writes.

## Registry recovery

Before the detached marker is retired, the saved detached registry can restore the original registration if no primary marker was installed.

Once the retired marker exists, keep both copies paused until registration completes. The old entry still lets the registration command find its source. The marker prevents ordinary commands from writing there. Rerun registration with the same state directory and exact staged bytes to finish a cutover interrupted before the registry switched.

After a successful switch, restore the saved primary registry if the state is lost. Preserve the current primary graph and history even when they have advanced beyond the source. If the current primary entry must be recovered from the format-2 marker, inspect the location, key, branch and audit baseline before restoring it. The retired marker stays with the original worktree. [Stored formats](FORMATS.md#live-plans).

The primary mode refuses all detached publication commands, including `publish --no-push` and `publish --discard`. Verify and coordinate any repository publication separately. Keep private roadmap history and claim data local.
