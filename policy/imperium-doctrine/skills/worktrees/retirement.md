# Eager worktree retirement

Role: shared. Lane: core. Load when: a PR merges, a result is accepted, a merge-on-green watcher is written, a session starts or reaches a milestone in a repository with worktrees, or a disk holding worktrees runs low.

Merged worktrees and their build outputs are cleaned eagerly: at the moment the work is safe elsewhere, not at session close and not in a later sweep. This file adds to [safe cleanup](SKILL.md#safe-cleanup), whose numbered steps still govern each removal.

## Retire in the same step

- When a PR merges, or a result is accepted with no PR, the step that records the merge or acceptance also retires the stream's worktree. Do not defer it to close or to the sweep.
- A worktree is eligible only when all of these hold:
  - it is not the primary checkout, not locked and not host-pinned;
  - no process or shell has its working directory inside it;
  - `git status --porcelain --untracked-files=all --ignored` lists nothing but build output (below);
  - its head is safe without it: an ancestor of the integration branch, the head of a merged PR (a squash merge), or contained in a freshly fetched remote-tracking ref.
- Retire it in this order:
  1. Remove its redirected build directory with the script in step 7 of the safe cleanup steps. A folder it keeps does not hold up the retirement.
  2. Run `git worktree remove` without force. Its in-tree build output goes with it.
  3. Delete the branch: `git branch -d`, or `-D` only when the head is proved merged or pushed, with the head SHA recorded.
- Run every removal from outside the worktree, normally from the main checkout. A shell or process whose current directory is inside it makes the removal fail (on Windows with "Permission denied", see FAIL-007 in the [CI failure catalog](../../learning/failure-catalog-ci.md#fail-007-worktree-removal-fails-while-a-shell-is-inside-it)). Leave the worktree before removing it, and never retry with force.
- Record each removal in the worktree record and the report: path, branch, head SHA, the proof, the build output removed and the space freed.
- "Without asking" waives only Doctrine's own approval, never the host's. If the host's permission system or classifier blocks or prompts on a removal, a deletion sweep or a recursive delete, stop, report the worktrees and their evidence, and get the user's explicit approval. Never work around the block.

## Watchers

A merge-on-green watcher (a script that waits for green CI and a converged review, then merges) performs the retire step itself, right after its merge succeeds. A watcher that only prints the removal command is incomplete. If the step is refused, the watcher reports the worktree as retained with the reason and leaves it alone.

## Backstop sweep

- The sweep catches anything the eager step missed: a crashed session, a merge done elsewhere, or a worktree whose remote branch is gone.
- Run it at session start and at milestones in each repository with worktrees: list them, fetch with prune, and judge each by the eligibility rules above.
- A sweep retires only worktrees shown as merged: a merged PR head, or commits that reached the integration branch through a merge. Retire every eligible one of these without asking; it holds only build output, so nothing is lost.
- A clean worktree that is only pushed, or that looks freshly cut (a fast-forward or rebase merge without `gh` looks the same), is listed with the script's reason and kept, because it may still be in use. Do not add `--include-unmerged` by default: use it only when the user approves removing the listed worktrees. Naming one with `--path` stays the way to retire a worktree this task accepted without a PR.
- "Without asking" waives only Doctrine's own approval, never the host's. If the host's permission system or classifier blocks or prompts on a removal, a deletion sweep or a recursive delete, stop, report the worktrees and their evidence, and get the user's explicit approval. Never work around the block.
- Then run `node scripts/build-folders.mjs --checkout <main checkout> --delete`: it takes the recorded build folders of worktrees that are already gone, after the merge train for example, and lists the rest.
- Report every other worktree with its reason (dirty, untracked or ignored non-build files, unpushed commits, locked, current directory inside). Never delete it.
- A worktree with uncommitted or unpushed work is never removed by any rule here, whoever created it. It goes to the user, listed once with its evidence, under the stale sweep in safe cleanup.

## Build output

- Build output means disposable, git-ignored directories:
  - Rust `target/` and `node_modules/`;
  - `.next/`, `dist/`, `build/` and `out/`;
  - coverage and test artefacts (`coverage/`, `test-results/`, `playwright-report/`, `.nyc_output/`);
  - tool caches (`__pycache__/`, `.pytest_cache/`, `.mypy_cache/`, `.ruff_cache/`, `.turbo/`, `.parcel-cache/`, `.vite/`).
- Any other ignored file, such as `.env`, keeps the worktree from being retired.
- In a retired or stale worktree, build output is deleted with the worktree.
- In a live worktree, prune build output only when the disk holding it has less than 15% free (or the threshold the local storage file sets). Pick directories in this order:
  1. those not written for 7 days;
  2. then, while a worktree's build output exceeds 20 GB, its largest directories.
- Never prune output a running build or process is using.
- Never touch the user's main checkout outputs unless the user asks. Report their size instead.
- Record what was pruned and the space freed per disk.

## Mechanics (Claude lane)

The retire step, the backstop sweep and the merge train's `--retire` option are scripted: see [retire](../../scripts/README.md#retire). The conditions for deleting a build folder outside its worktree: [build-folders](../../scripts/build-folders/README.md).
