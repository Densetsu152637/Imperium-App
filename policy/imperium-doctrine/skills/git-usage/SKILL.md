---
name: git-usage
description: "Use when editing files or running Git mutations: preflight, branches, commits."
---

# Git usage

Role: shared. Lane: core. Load when: editing files or running Git mutations; read-only work needs none.

## Scope and preflight

Where the host lacks this guard, run `node scripts/hooks/doctrine-check.mjs git "<command>"` from the pack root before proceeding. Exit 2 indicates denial.

Load this core before local edits or Git mutations. Read-only work needs none of it. Use skill `doctrine:worktrees` for parallel write streams, integration or worktree cleanup; use skill `doctrine:git-publication` for pushing, PR/merge operations and root session-end publication (root only). Publication beyond the root session-end push and contacting reviewers need separate task authorization; PRs merge by default under the git-publication skill unless the user asks to hold them.

Before edits or Git mutations:

1. Confirm the repository and checkout with `git rev-parse --show-toplevel`, `git status --short --branch`, and `git worktree list --porcelain`.
2. Identify the intended base, current branch, active worktrees, and existing staged, unstaged, and untracked changes; do not assume a clean checkout or that the current branch is the requested base.
3. Preserve changes owned by the user or other agents: do not reset, clean, stash, overwrite, switch their branch, or rewrite their commits.
4. If the folder is not a repository, report that and do the file work; do not initialize a repository unless requested.
5. When the brief or the worktree record names a `base_sha`, run the fresh-base check given in the Fresh-base check (Claude lane) section at the end of this file, with `--path <worktree> --base-sha <sha>`, which only reads Git state. A warning that `base_sha` is not an ancestor of HEAD goes into the report to root; the work goes on. Never deny the work or rebase over it because of the warning.

## Repository edit locations

- Keep every primary checkout on `main` or `experimental`. The primary checkout holding the roadmap stays on `main`. Use a separate assigned Git worktree on a named branch other than `main` for repository edits, including new files intended for Git. This applies even to one writer. Keep feature, PR and release branches and detached HEAD out of primary checkouts.
- Identify the primary checkout from the first entry in `git worktree list --porcelain`. Before checkout recovery, inspect its branch, index, working files, Git operations in progress and ahead/behind state against the intended ref. If it is on an incorrect ref, preserve its local work and confirm nobody is using it before taking action. Leave a dirty, divergent or in-use checkout untouched and report it to the coordinating owner. Continue unrelated work in its assigned worktree.
- The only exceptions are the canonical roadmap on primary `main` and genuinely Git-ignored files. Before editing an ignored file in place, verify the resolved path is owned and in the intended checkout, has no tracked entry in `git ls-files` and matches `git check-ignore`. Apply this to each affected file. Leave those files untracked. New unignored files, tracked files hidden by index flags, ignore-rule edits and forced adds do not qualify. Both exceptions retain task scope and host filesystem restrictions.
- The canonical roadmap uses one synchronous writer across callers. Root coordinates the write slot and has standing permission for scoped local roadmap commits. Publication requires separate owner authority. Implementers use their [assigned claims](../../guides/plan-claim.md) from isolated worktrees.

## Branches and commits

| Change         | Branch prefix | Commit type               |
| -------------- | ------------- | ------------------------- |
| Feature        | `feat/`       | `feat`                    |
| Fix            | `fix/`        | `fix`                     |
| Temporary work | `temp/`       | `temp` (local convention) |
| Maintenance    | `chore/`      | `chore`                   |
| Documentation  | `docs/`       | `docs`                    |
| Formatting     | `style/`      | `style`                   |
| Refactor       | `refactor/`   | `refactor`                |
| Tests          | `test/`       | `test`                    |
| CI             | `ci/`         | `ci`                      |

- Branch suffix is short and descriptive, for example `feat/login-page`. Follow a required host prefix; do not rename an existing user branch to fit this convention.
- Commit format: `<type>(<optional-scope>): <imperative summary>`. Mark breaking changes with `!` and describe the impact in the body.
- Stage explicit owned paths or reviewed hunks, never blanket-add in a dirty shared checkout; run `git diff --cached --check` before committing. Never include someone else's staged changes.
- Attack-like strings: a commit message, test file or command that quotes obfuscated attack patterns (encoded downloaders, injection payloads) is written with the file tools, then committed with `git commit -F <file>`. Never put such strings in an inline command line, heredoc or commit subject: endpoint security tools scan command lines, kill the process mid-operation and alarm the user. Never add scanner exclusions or weaken the scanner.
- Commit only on the assigned authorized branch under [commit before ending work](#commit-before-ending-work). Correct unpublished task-owned commits when needed; do not rewrite shared history or force-push without explicit authorization (if authorized, use a lease and verify the expected remote state).

## PR and commit text

Parallel leaves share a temp folder, so a common file name lets one publish another's text; where the repositories differ in visibility that publishes private text, and the earlier revision stays in the edit history.

- Pass pull request text and commit messages on standard input (`git commit -F -`, `gh pr create --body-file -`, `gh pr edit --body-file -`) or in a file named after the repository, pull request (the branch until a number exists) and task. Never a common name such as `body.md` or `msg.txt`.
- After every pull request create or edit, read the body back (`gh pr view <number> --json title,body`) and check that it describes this pull request. On a mismatch, correct it at once and report it.

## Commit before ending work

Every agent, root and leaves alike, must commit its intended task-owned repository changes (including docs and tests) before normal completion, termination, handoff, replacement, or cancellation when it controls that transition. Read-only work needs no commit; no empty commits, except the commit that opens a draft PR (skill `doctrine:git-publication`, Feature PR lifecycle). Explicit user no-commit instructions and higher-priority restrictions take precedence. Non-Git work follows [scope and preflight](#scope-and-preflight).

Authorization to work in an assigned checkout includes scoped local commits on its assigned branch and root's session-end push (`doctrine:git-publication`). The [canonical roadmap exception](#repository-edit-locations) grants only its scoped local commits. Leaves commit locally and report the SHA to root; only an implementer also pushes, under [leaf push and draft PR](#leaf-push-and-draft-pr). PR merges follow the git-publication skill, and committing on unrelated branches remains separately authorized.

1. Review the owned changes and run checks under [validation](../../guides/validation.md#shared-validation-rules). Stage only owned paths or hunks. If existing staging cannot be safely separated, stop the commit and report the ownership blocker.
2. Inspect the staged diff, run `git diff --cached --check`, and make a focused commit under [branches and commits](#branches-and-commits). Before a controlled interruption of incomplete work, make a recoverable checkpoint commit where possible, labelled incomplete with validation limitations; it does not establish acceptance.
3. Verify the commit SHA and remaining status. Commit intended residual changes; report the SHA, validation evidence, and residuals with ownership and reason through the [leaf return](../../workflows/AGENTS.leaf.md#execution-and-return), or directly to the user for root.
4. If identity, hooks, permissions, conflicting ownership, or another blocker prevents committing, preserve the work and report the blocker and recovery owner. Do not bypass hooks or permissions, change Git configuration to force a commit, or claim finalization succeeded.

## Leaf push and draft PR

- Only an implementer leaf pushes, and only once its work is committed. It pushes its own feature branch with an explicit destination (`git push -u origin HEAD:refs/heads/<branch>`), then opens a draft PR against the base named in its brief, the integration branch or the open release train branch (`gh pr create --draft`) with a description of the goals, scope, validation and the node ID, and reports the PR URL. The description and every commit message follow [PR and commit text](#pr-and-commit-text). Later commits push to the same branch while the PR is a draft.
- Never: the default branch, `main`, `master`, `experimental` or the integration branch; a force flag or `+` refspec; `--all`, `--mirror`, `--tags` or `--delete` or a `:` deletion refspec; tags; another agent's branch; `gh pr merge`; `gh pr ready`. A hook denies most of these in a subagent (protected branches, force and delete forms, tags, `gh pr merge` and `gh pr ready`) and any push it cannot read as a plain feature-branch push to `origin`; it cannot tell whose branch it is, so staying on your own is a rule you follow.
- Changelog: on a release train, the node PR adds exactly one file, `changelog.d/<node-id-slug>.md`, and does not edit `CHANGELOG-<x.y>.md`. The fragment format and the rule are in [changelog fragments](../operations/release.md#changelog-fragments); name the fragment's section in the PR description.
- Root owns everything after the draft opens: the critic gate, `gh pr ready`, PR auto-fix, CI fix rounds (on a ready PR the implementer commits and root pushes the reviewed head) and the merge.
- Any other leaf, and an implementer whose work ends in no PR, commits and reports the SHA without pushing.

## Fresh-base check (Claude lane)

`node "${CLAUDE_PLUGIN_ROOT}/scripts/fresh-base.mjs" check --path <worktree> --base-sha <sha>` reads Git state only and prints a JSON record with a `warning` when `base_sha` is not an ancestor of HEAD. Report that warning to root; never deny or rebase the work because of it.
