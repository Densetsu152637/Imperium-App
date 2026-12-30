# Retire

Removes merged worktrees and their build output, and nothing whose work is not safe elsewhere.

```
node retire.mjs --path <worktree> [--path ...] [--merged-head <sha> ...]
node retire.mjs --sweep --checkout <any checkout of the repository>
```

A sweep removes only worktrees shown as merged: a merged pull request's head, or commits that reached the integration ref through a merge. A clean worktree that is only pushed, or that looks freshly cut (its head is on the integration ref's own line, so a fast-forward or rebase merge without `gh` looks the same), is listed with the reason and kept; `--include-unmerged` removes those too. `--path` removes a named worktree whose work is safe elsewhere. Run either with `--dry-run` first.

Options: `--include-unmerged` (sweep only), `--integration <ref>` (default `<remote>/HEAD`, else `<remote>/main`), `--remote <name>`, `--no-fetch`, `--no-gh`, `--dry-run`. It prints a JSON record per worktree and the bytes freed. Exit 0: every named worktree retired, or the sweep ran; 1: a named worktree was retained; 2: usage or git error. Run it from outside the worktrees it removes.

A worktree is retained when it is the primary checkout or holds the current folder, is locked or detached from proof, has uncommitted or untracked work, or when nothing proves its head is safe (merged into the integration ref, pushed to a freshly fetched remote, a merged pull request, or a `--merged-head` you give). Removal never uses `--force`. The local branch is force-deleted only when its commits are shown to be on a remote or merged (a fetched remote-tracking ref, a merged pull request `gh` reports, or a head the merge train saw merged). `--merged-head` alone removes the worktree and keeps the branch. Removal does not follow a junction or symbolic link inside a worktree, so the files it points to stay (a test checks this on every system it runs on). Git on Windows can then leave the folder with those links behind: the record has `leftBehind` with the path and the links. Remove the links themselves before deleting that folder, because some delete commands follow them.

`git` and `gh` are started by absolute path, found in the absolute entries of `PATH`: relative and empty entries are skipped, so none is taken from the current folder by name.
