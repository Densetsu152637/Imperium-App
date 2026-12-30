# Merge train

A merge queue for repositories that have none. `node merge-train.mjs --help` lists every option.

```
node merge-train.mjs --repo <owner/name> --base <branch> --checkout <path> --prs <n,n,...> --require "<gate check>" [options]
```

Name the check that decides whether a change may merge with `--require "<gate check>"` (repeatable); a run that would merge is refused without it. `--any-check` drops that: one successful check is then enough even when every other one was skipped. A head whose checks were all skipped never merges.

The listed pull requests are merged, in order, into a `train/` branch cut from the base. When the checks of that one head are green, each pull request is squash-merged with `--match-head-commit`; when they are red, the train is halved until the culprit is found. It prints a JSON summary: exit 0 nothing failed, 1 a culprit, a stop or an error after preflight, 2 usage or preflight error. CI must run for pushes to `train/**` branches.

A completed infrastructure result in either check runs or workflow runs stops the train and reports the affected runs. This takes priority over a failing gate, pending runs and required checks that have yet to report in the same poll. Infrastructure results include `cancelled`, `action_required`, `stale`, `timed_out` and `startup_failure`. When the poll has no completed infrastructure result, a completed check failure can trigger bisection while other runs are pending.

## What it refuses

- a run without `--require` or `--any-check` (a dry run needs neither), or a failed query for the workflow runs;
- a dirty checkout, one that is not a worktree, or a remote that does not match `--repo`;
- draft, closed or wrong-base pull requests, and forks or authors outside `--allow-author` unless `--allow-forks`;
- a head that moved while the train was built, or a merge conflict (that pull request is dropped);
- merging when the base moved, or when a merge commit does not sit on the tested base;
- deleting any branch it did not make itself.

`--dry-run` builds the train locally and pushes and merges nothing. `--retire` removes, after the run, the worktrees of merged heads with the [retire](../retire/README.md) rules; the `--checkout` itself is kept. A worktree is matched by its head, so a clean one freshly cut from a merged head is removed too. A pull request counts as merged only once its merge commit is reported: where `gh pr merge` only queues it, the run stops and nothing of it is retired.

`git` and `gh` are started by absolute path, found in the absolute entries of `PATH`: relative and empty entries are skipped, so none is taken from the current folder by name.
