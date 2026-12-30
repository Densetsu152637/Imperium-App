# Scripts

Plain Node (24 or later), no dependencies. Hook scripts are described in [hooks](../hooks/README.md); the git guard lets a subagent push only its own feature branch and open a draft PR (rules `leaf-push` and `leaf-pr`).

A new script changes the host packages, so its affected parts include the release inventory: `node .github/release-inventory.mjs <v0.16.0 packages> <candidate packages>`, both built with `node scripts/hosts/host-build.mjs --build --out <dir>` (the reference commit is in `.github/workflows/docs.yml`), then `node --test tests/xhost/release-inventory.test.mjs`.

## check-docs

`node scripts/check-docs.mjs` checks links, anchors, role lines, skill frontmatter, size budgets, eval coverage of skills and private data in the failure catalog; CI runs it on pull requests and on pushes to `train/**`. Its tests: `node --test tests/check-docs`. Rule 17 holds the swarm trigger lexicon (`orchestrations/triggers.json`) to the Opt-in and Intensity ladder sections of `skills/swarm/SKILL.md`: the comparison and the tier arithmetic live in `scripts/swarm-lexicon.mjs`, and `tests/check-docs/swarm-lexicon.mjs` covers the schema, each rung and the failure paths. They include a row-keyed snapshot of the always-loaded files' routes (`tests/startup-routes.json`: each index row's trigger and Load targets, each prose bullet's links), so dropping, retargeting or rewording a trigger fails; after a deliberate change, regenerate it with `UPDATE_ROUTES=1 node --test tests/check-docs/routes.mjs` and record reworded triggers in `tests/startup-routes-mapping.md`.

### Lanes (rules 14 and 15)

Doctrine text is split into lanes: `core` (host-neutral), `claude` (the Claude Code adapter and its mechanics) and `imperium` (the Imperium adapter). The tag goes on the Role line, after the role word: `Role: leaf. Lane: core. Load when: ...`. It is optional for now. Tooling reads the role word first, so a tagged line gates exactly as an untagged one. A file without a tag takes the lane of its path (`CONFIG.lanes.pathDefaults`: the content directories are core, `CLAUDE.md`, `commands/`, `hooks/`, `scripts/` and `.claude-plugin/` are claude); files on no listed path are not lane-checked. A section whose heading ends in `(Claude lane)` or `(Imperium lane)` is host-lane text to the next heading of the same or higher level. These are rules 11 and 12 of the lanes design; the checker already used those numbers.

- Rule 14, lane purity: core text must not name a host token (`CONFIG.lanes.hostTokens`: `subagent_type`, `SendMessage`, `mcp__` and the like), link a host-lane file or link a host-lane section, except inside a host-lane section; `CLAUDE.md` and `IMPERIUM.md` are the only host files core may link. Every violation is an error and there is no allowance list. Core Markdown links are relative to the file that holds them: a link through the pack-root placeholder `${CLAUDE_PLUGIN_ROOT}` fails as `link:pack-root`, except in `agents/`, whose bodies reach the model with no base folder of their own. The placeholder stays valid in commands a shell runs.
- Rule 15, floor markers: each `<!-- floor: <owner path>#<anchor> <sha8> -->` line of `IMPERIUM.md` must hold the first 8 hex digits of the SHA-256 of the normalised owner section. Inactive until `CONFIG.lanes.floorMarkersActive` is set, with the Lane B entry.

Tests: `tests/check-docs/lanes.mjs` and, for the role word under a tag, `tests/hooks/skill-guard.test.mjs`.

## workflow-trace

`node scripts/workflow-trace.mjs` checks the built-in workflows against their [orchestrations](../orchestrations/README.md): it runs each library script in Node with host shims (`agent`, `parallel`, `pipeline`, `phase`, `log`, `workflow`, `args`, `budget`) against its fixture for every tier its contract lists, then compares the recorded trace with `trace.golden.json` and checks the contract's invariants. Exit 1 on any problem. `node scripts/workflow-trace.mjs --write <name>` regenerates one golden. The modules are under `scripts/orchestrations/` (`schema.mjs` for the schema subset, `contracts.mjs` for the checks, `trace.mjs` for the shims). Tests: `node --test tests/orchestrations`. CI runs both in the Docs workflow.

## merge-train

`node scripts/merge-train.mjs --repo <owner/name> --base <branch> --checkout <clean worktree> --prs 12,15,18 --require "CI gate" [--dry-run] [--retire]` merges ready PRs through a throwaway train branch, for repositories without GitHub's merge queue. A merging run needs `--require` (or `--any-check`). Options, stop rules and exit codes: [merge-train](merge-train/README.md). Policy: [git publication](../skills/git-publication/SKILL.md#merge-train); CI requirements: [CI speed](../skills/github-actions/ci-speed.md). A pinned copy ([tools-sync](#tools-sync)).

Doctrine's own CI (`.github/workflows/docs.yml`) is ready for the train: it runs on pull requests, pushes to `train/**` but not to `main` (no path filter, hosted runners only); a new push or a retarget cancels a pull request's superseded run; a title or body edit, or a reopen, queues behind it. A pull request into `release/**` starts no hosted CI; any other pull request runs every job on all three systems, so the cheap Ubuntu-only scope left in `.github/ci-scope.mjs` is not reached. The final `gate` job fails unless every job due succeeded. It has no affected-only split, cache or local-runner routing; self-hosted runners would be a prerequisite for the routing in `skills/github-actions/ci-speed.md`.

## usage-report

`node scripts/usage-report.mjs <session.jsonl> [--before <ISO>] [--subagents <dir>] [--json] [--agents]` reports token use for one Claude Code root session and the `subagents/agent-*.jsonl` transcripts beside it, with rollups per profile, model, task ID and gate (`<node>/gate-<plan|impl>-r<N>`, `<node>/fix-r<N>`). It runs locally and only prints. Weighted units use each priced model's list prices; `--help` lists the options. A pinned copy ([tools-sync](#tools-sync)).

## inbox

`node scripts/inbox.mjs (--session <id> | --dir <path>) [--open] [--since] [--peek] [--json]` is root's rollup of the session's report inbox (`${CLAUDE_PLUGIN_DATA}/inbox/<session_id>/`): one line per leaf task (newest round) with status, pass counts and next owner, indented `open:` lines for false or null verdicts, blocked tasks and invalid files, and `*` on files changed since the last look (`--since` shows only those; `--peek` keeps the mark). The SessionStart hook prints the exact command with the session id. `--findings <task-id> [--pointer <line>]` lists one task's findings from its newest round (the result block's findings array, else its false or null verdicts as `V<n>`; a file with no block lists its `F<n>`, `D<n>` or `R<n>` headings) and checks the leaf's pointer line against that file; it exits 1 on a mismatch. `--details` also prints the block's optional `details` file (opened only with that flag). It accepts nothing. Details: [hooks/report-inbox.md](../hooks/report-inbox.md). Its tests: `node --test tests/hooks` (`inbox-script.test.mjs`, `inbox-findings.test.mjs`).

## ledger

`node scripts/ledger.mjs add|set|note|close|board|next|prune` is the persistent work ledger: tasks (id, repo, kind, title, state, locators, next action and owner, blockers) shared by every session on the machine, in `${CLAUDE_PLUGIN_DATA}/ledger/`. `events.jsonl` is an append-only log (create, update, note, close; appends take a lock directory, so concurrent sessions are safe) and `board.json` the folded cache. `add <id> repo=r title=t [kind= state= owner= next= branch= worktree= pr= agents=a;b reports= blockers=x;y]`, `set <id> [--claim] key=value...`, `note <id> text`, `close <id> merged|done|dropped [text]`. `board [--repo r] [--state s] [--mine] [--all] [--json]` prints at most 40 rows and counts the rest, `--json` prints all; `next [--mine]` ranks root-owned, unblocked items: owner requests (`kind=request`), items another open item names as a blocker, then by state (ci, in-review, queued, running). The board and the session-start summary also list owner requests first, and closing one needs its evidence as text; `prune` moves items closed more than 14 days ago to `archive.jsonl`. An item stays with the session that added it until `set <id> --claim` moves it. Clearing `blockers=` makes a `blocked` or agent-owned item root's again. The session id comes from `--session`, `CLAUDE_SESSION_ID` or `CLAUDE_CODE_SESSION_ID`. Errors are messages with exit 1 (usage: 2); values that look like secrets are refused. `queue ...` works the owner's recorded requests ([request queue](../hooks/request-queue.md)). Library: `scripts/ledger/`. Its tests: `node --test tests/ledger`. The SessionStart `ledger` part injects a summary of at most 1,500 characters.

## pursue

`node scripts/pursue.mjs goal init|check|status|close ...` and `sig add|match|expire|list ...` manage pursued goals (a goal file whose checks must all pass) and the CI failure-signature register; library modules are under `scripts/pursue/` (`goal.mjs`, `run.mjs`, `signatures.mjs`, `classify.mjs`, `ci-filter.mjs`, one CLI module per command group). The `pursue-ci.mjs` hook applies the register to command output. Details: [hooks/pursue.md](../hooks/pursue.md). Its tests: `node tests/pursue/index.js [<case>...]`.

## retire

`node scripts/retire.mjs --path <worktree> [--path ...] [--merged-head <sha> ...]` retires worktrees now; `node scripts/retire.mjs --sweep --checkout <any checkout>` is the backstop sweep. `--merged-head` alone removes the worktree and keeps its branch; the branch is force-deleted only when its commits are shown on a remote or merged. Rules and options: [retire](retire/README.md). A redirected build directory goes with [build-folders](#build-folders). A pinned copy ([tools-sync](#tools-sync)).

## build-folders

`node scripts/build-folders.mjs --checkout <any checkout> [--worktree <path being retired>] [--delete]` lists the build folders agents made outside their worktrees; `--delete`, which the retirement step gives and, without asking, the [session-start sweep](../skills/worktrees/retirement.md), removes those that meet every condition in [build-folders](build-folders/README.md).

## tools-sync

[Check or update the Imperium-Tools pin](tools-sync/README.md).

## publish-check

Read-only check root runs before a push and before `gh pr create` or `gh pr ready`. Run Doctrine's entry, `node scripts/publish-check-doctrine.mjs --repo <path> --branch <name> --reviewed-head <sha> --result <file> [--claimed-path <p> ...] [--pointer "<RESULT line>"] [--pr-body <file>]`: the pinned [publish-check](publish-check/README.md) with Doctrine's result-file check (`pointerMatchesFile`: the file validates and the pointer's task, status, counts and file match it) and the Claude Code attribution rule for the PR body. The pinned script alone refuses `--result`. Tests: `node --test tests/publish-check`.

## fresh-base

Root's worktree admission step and the leaf preflight check: see [fresh-base](fresh-base/README.md).

## swarm-train

`swarm-train.mjs mark <kind> <id> --state <dir> --sha <sha>` records one event of a [swarm train](../skills/swarm/train.md#result-and-record) run; `status --state <dir> --repo <path> --train <branch>` checks each marker against Git and prints the `resume` value of `swarm-roadmap`; `contained` says which units a head holds and `release` gives back the claims of a dead run. `nodes <plan>` prints its `nodes` and `planReview` arguments, `plan-review` divides a plan among critics and keeps their verdicts, `admit` lets corrected forests join a running train, `launch` writes a script copy that carries a large plan and, on request, its resume or the train it follows, `rename-suite` mends a suite name in a join, `cannot-run` records a suite that this computer cannot run, `remote-news` gives each remote run to one join, `take` hands forests to several runs side by side, `target` lends shared build folders, `ask` gives a builder one file outside its forest's paths or names the owner, `asked` lists the requests, `clean` removes finished worktrees the run made, `next-join` gives root the joined states and `report` writes the run record. The head of the file lists every option. Tests: `node --test tests/swarm-train`.

## local-proof

`local-proof.mjs run --out <file> --base <train> --affected <part: why> ... -- <program> [<arg> ...] [-- ...]` records that commands passed on the exact commit of a clean tree. Rust receipts require [approved plans and whole-job coverage](../skills/ci-and-hardware/local-rust-cache.md). Pass --non-rust only for opaque jobs known to be noncompiling. `verify <file> --head <sha>` accepts only a complete receipt with every command at exit 0 and matching commit and tree; `setting` prints the `merge_evidence` value for the current repository. Commands start without a shell, and shells, operators and `true` are refused because they can hide an exit code. It is evidence against mistakes, not against a dishonest author: it does not notice a program that hides its own failures or runs skipped or zero tests, edits restored before the run ends, or changes in `assume-unchanged` and ignored files. The receipt holds the working folder relative to the repository and no output, environment or personal paths; used by [merge evidence](../skills/git-publication/SKILL.md#merge-evidence).

## week-survey

Read-only end-of-week survey of branches, worktrees and storage: see [week-survey](week-survey/README.md).

## push-watch

The owner's setup command and report for a Git hook that logs what strict push rules would have decided and refuses nothing: see [push-watch](push-watch/README.md).

## agent-models

`node scripts/agent-models.mjs --check` checks that each `agents/*.md` `model:` line matches its canonical `tier:` (economy or specialist, never frontier) through the Claude tier map in [host adapters](../hosts/claude-code.md#model-and-effort); `--write` regenerates the `model:` lines. CI runs the check through `node --test tests/check-docs`.
