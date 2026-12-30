# Publish check

`node publish-check.mjs --repo <path> --branch <name> --reviewed-head <sha> [--claimed-path <p> ...] [--pr-body <file>] [--attribution <regex>] [--remote <name>] [--base <branch>]` is a read-only check before a push and before `gh pr create` or `gh pr ready`.

It prints JSON with `clean`, `head`, `reviewedHeadMatches`, `aheadOfReviewed`, `pathsClaimedNotInCommit`, `pathsInCommitNotClaimed` (up to 50 paths each), `prBodyFields`, `pushRef` (`<remote> HEAD:refs/heads/<branch>`), `ready`, and `unchecked` when the caller left something out. Exit 0 means ready, exit 1 means a check failed, and exit 2 means a usage or Git error.

By default the check compares changed paths with `<remote>/<branch>`, then `<remote>/HEAD` or `<remote>/main`. Without a base ref it checks only the head commit.

## First push to a release or integration branch

Pass the planned pull request target as a literal branch suffix, for example `--remote origin --base release/0.19.0`. The remote defaults to `origin`. It must be configured with a standard Git address that matches across all effective fetch and push URLs, including rewrites. Its fetch mappings must place the target and topic in the expected tracking namespace. Use Git with `git show-ref --exists` support for this check.

Verify the intended remote and PR target. If the tracking refs may be stale, refresh them through your authorized Git workflow and rerun the check. A missing local topic ref only reflects the last known state. The checker uses the exact local tracking ref `refs/remotes/<remote>/<base>` and its unique merge base with the checked-out head. The report includes `comparisonRef` and `comparisonCommit`. If the topic already has a tracking ref on this remote, omit `--base` and rerun the update check. An explicit base that cannot be verified produces an error. The checkout needs complete commit history without shallow boundaries or grafts.

Keep the named remote and target aligned with the eventual push and PR. The check reads local Git state and requires separate authority to publish. Claim paths relative to the repository root and preserve literal filename characters. On Windows, either path separator is accepted. The check rejects Git paths that cannot be decoded as UTF-8. If a tracked file uses an external Git clean filter, the check stops before inspecting worktree status.

## PR body and result files

With `--pr-body <file>` the check looks for a body and validation details. To also check truthful attribution, pass the pattern that matches the tool you used. For a body containing “Generated with OpenAI Codex.”, use `--attribution 'Generated with OpenAI Codex[.]'` with the body file.

A project with its own report format can pass `checkResult(file, pointer, env)` to `main` or `runCheck`. The checker returns `{ match, problem }`. This requires `--result <file>`, accepts `--pointer <line>`, and adds `pointerMatchesFile` to the report. Both result options require a result checker.

The runner locates `git` by absolute path in the absolute entries of `PATH`.
