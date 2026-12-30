# Fresh base

`node fresh-base.mjs admit --repo <checkout> --branch <name> --path <worktree> [--base main] [--remote origin] [--no-fetch] [--dry-run]` runs `git -C "<repository>" fetch --quiet <remote> "+refs/heads/<base>:refs/remotes/<remote>/<base>"` (a forced refspec, so a single-branch clone still gets the remote-tracking ref), cuts the worktree from `<remote>/<base>`, never from the local base, and prints a record with `base_sha`, `base_ref`, `fetched` and `fallback_reason`.

A failed fetch (offline) falls back to the remote-tracking `<remote>/<base>` when it exists, and only then to the local base, and records why. `--dry-run` never fetches or writes refs.

`node fresh-base.mjs check --path <worktree> --base-sha <sha>` warns when `base_sha` is not an ancestor of HEAD; it never denies or rebases.

Exit 0 for a result or a warning, 2 for a usage or git error.

`git` and `gh` are started by absolute path, found in the absolute entries of `PATH`: relative and empty entries are skipped, so none is taken from the current folder by name.
