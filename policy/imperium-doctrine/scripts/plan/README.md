# Plan tool

`plan.mjs` keeps a plan or roadmap as data, so a long-running session (or several pull requests at once) updates a node with one command instead of hand-editing a large Markdown table. It is plain Node with no dependencies and works on any host. Only `sync` and `publish` use the network, with `git` and the GitHub command line tool `gh`.

## Running it

- `node <plugin>/tools/plan.mjs <command> --plan <dir> [--json]`, where `<plugin>` is the installed `imperium-tools` plugin folder or `plugins/imperium-tools/` of a checkout. Node 24 or later.
- Give the plan folder with `--plan <dir>`, a [live plan](#one-live-plan-for-many-worktrees) with `--plan @<name>`, or the `IMPERIUM_PLAN_DIR` environment variable. Add `--json` for output an agent can parse; without it the output is for people.
- `--version` alone prints the release this copy comes from.
- Exit codes: 0 success, 1 an error, a failed `check` or a `sync` that could not read every repository, 2 a usage error, 4 the claim store cannot be used, 5 a conflict with somebody else's edit, 6 an edit of a branch's own copy of a live plan, 7 no right to a command, 8 an interrupted change that needs a decision. Errors are one-line messages on stderr (a JSON object with `--json`).
- `IMPERIUM_PLAN_DIR`, `IMPERIUM_PLAN_NOW` (an ISO time) and `IMPERIUM_PLAN_LOCK_WAIT_MS` set the plan folder, the clock and the lock wait. The older `DOCTRINE_PLAN_*` names still work; the `IMPERIUM_PLAN_*` one wins when both are set.
- `IMPERIUM_PLAN_CACHE_DIR` moves the stored GitHub facts from `~/.imperium-tools/plan-cache/`. You can delete that folder at any time.

## Data model

A plan folder holds `plan.json` (schema version, title, groups, gates, revision log, moves to issues, optional repository aliases and confirmations) and `nodes/<id-slug>.json`, one file per node, so parallel pull requests rarely conflict. Both files are written with sorted keys, two-space indent and LF, so diffs stay small and the same plan always serialises the same way. A node holds:

- `id`, `title`, `group`, `kind` (`pr`, `decision`, `input`, `review`, `task`, `unrefined`), `status` (`pending`, `in progress`, `in review`, `blocked`, `done`, `owner-deferred`), `size` (`minor-set`, `few-medium`, `large`, or unset).
- `security` (true or false) with a `securityReason`, and a `blockedReason` while blocked or postponed.
- Optional `requested`: the day (`YYYY-MM-DD`) the owner asked for the work. Only a plan that uses it needs a tool that knows the field; earlier releases refuse it as unknown.
- `repos`, `paths`, `depends` (hard dependencies only), `aliases` (retired IDs), `issues` and `prs` (`owner/repo#N`), `notes`.
- `acceptance` holds ordered checklist items with their text, verdict and original node ID. `accept` adds evidence to met items and records the reason an item was unmet. Items can also declare [required producers and artifact versions](#acceptance-requirements).

`delivery` in `plan.json` holds, for each node ID, what `complete` and `accept` confirmed. An optional [`policy.json`](#policyjson) beside it says which branches count.

A node ID is 1 to 60 characters. It starts with a letter or digit and can contain letters, digits, `.`, `_`, `/`, `-` and an optional `#number` suffix. Unknown node fields are refused, so a typo is caught by `check`.

The formats that two copies of the tool share are frozen: see [FORMATS.md](FORMATS.md).

## Commands

Every command takes `--plan <dir>`. An edit either changes the plan or changes nothing.

| Command | Does |
| ------- | ---- |
| `revision` | Print the SHA-256 fingerprint of the plan and all nodes as 64 lowercase hexadecimal characters. The revision of the graph goes to stderr, or to `graph` with `--json`. |
| `init --title <t>` | Start a plan in the folder. |
| `add <ID> --title <t> [--group g --kind k --size s --status s --depends A,B --repo r --path p --accept text --security --reason r --notes n --requested YYYY-MM-DD]` | Add a node. `--repo`, `--path` and `--accept` repeat. A new group is created on first use. |
| `set <ID> <field> <value>... [--pr o/r#N --issue o/r#N --accept text --check n --uncheck n --note text]` | Set `title`, `group`, `kind`, `status`, `size`, `security`, `security-reason`, `blocked-reason`, `notes`, `repos`, `paths` or `requested` (a date or `none`); link a PR or issue; add, tick or untick acceptance items (numbered from 1); append a note. `--check`, `--uncheck` and `notes` need [`--if-node`](#many-agents-on-one-plan). `in-progress` and `in progress` both work. A node with unticked checks becomes `done` only with `--force --note <why>`; the normal way is `accept`. |
| `status` | Show [where the plan stands](#status). Writes nothing and asks GitHub nothing. |
| `sync [--repo r] [--overlaps] [--releases] [--max-seconds <n>]` | Compare the plan with GitHub and print what would change. See [following work on GitHub](#following-work-on-github). |
| `sync --apply [--if-revision <revision>]` | The same, then write the printed `RECORD` and `MOVE` lines. |
| `sync --accept-history <owner/repo> <branch>` | Accept a gap in a branch's history after you have looked for reverts. |
| `complete <ID> --prs <owner/repo#N,...>` | Confirm that these are all pull requests of the node. |
| `complete <ID> --revert-cleared <pull request or commit> --note <why>` | Say that a suspected revert does not undo the node. |
| `accept <ID> [--met 1,2] [--unmet "3=<reason>"]... --title-covered yes\|no [--reason <why>]` | Record which checks the merged work met. `--met`, `--unmet` and accepting standing worker ticks need [`--if-node`](#many-agents-on-one-plan). |
| `dep add\|rm <ID> <DEP>...` | Add or remove hard dependencies; an add that makes a cycle is refused and the cycle is named. |
| `merge <A> <B>... --as <A>` | Union the nodes into one. The result takes the union of external dependencies, dependents are re-pointed, every acceptance item stays tagged with its origin and the old IDs become aliases. Refused when a member is not `pending`, when a security-flagged node would mix with others, when the kinds differ or when the result would make a cycle. |
| `split <ID> --part <NEW>=<n,n> [--part-title <NEW>=<title>] --if-node <rev>` | The inverse: the numbered acceptance items move to the new node. The new nodes take the original's dependencies, and its dependents depend on all of them. The original keeps at least one item. |
| `move-to-issue <ID> <owner/repo#N>` | Remove the node, replace its dependents' edge by a note, and record the move with its acceptance kept. Only `pending`, `blocked` or `owner-deferred` nodes move. |
| `replace-check <ID> <number> --if-node <revision> --expect <old text> --text <new text>` | Correct an unchecked, unjudged item in place. Repeat `--requires` to replace its declared requirements, or use `--requires none` for an independent item. |
| `gate set <ID> --if-revision <revision> --expect <old title> --title <new title>` | Update a gate title. |
| `group show <ID>` or `group set <ID> --if-revision <revision> --expect <old goal> --goal <new goal>` | Read or update a group goal. Pass an empty string for an absent or cleared goal. |
| `gate add <ID> [--title t --group g --node n] \| gate show\|open\|close <ID>` | A named hold on groups or nodes keeps them out of `ready`. Inspect a gate with `show`. Roadmap gates require their input nodes to be done and prerequisite gates to be closed before you can close them. Closing a gate records your confirmation of any remaining checklist conditions. |
| `repo show \| repo alias <repository> [<name>...] \| repo rm <name>...` | Declare the one name of a repository and its other spellings. See [repository names](#repository-names). |
| `show <ID>`, `list [--status s --group g --kind k --security --repo r --holds]` | Read nodes. `--repo` takes any spelling of a repository. `--holds` sorts by the number of open nodes that wait for each node, directly or through others, and shows that number. What an open gate needs counts as something its nodes wait for. |
| `ready [--repo r --holds]` | Pending nodes whose dependencies are all `done`, or merged and confirmed, and that no open gate holds. It uses the stored facts and asks GitHub nothing. Excludes `unrefined` nodes. Imported roadmaps also apply the scheduling rules below. |
| `oversplit` | Chains of pending, non-security `pr` nodes in one group with overlapping paths, joined by direct dependencies, each with at most 2 acceptance items. Prints the `merge` command for each and changes nothing. A chain whose merge would be refused is left out. |
| `check [--strict]` | Schema, unknown dependencies (an alias or a moved node is named), self edges, cycles (reported as a path), duplicate IDs, alias completeness (every ID a merge retired still resolves), unknown groups and gate targets, and size sanity (warnings: a `pr` node without a size, a large minor set, a done node with unchecked items). Warnings fail only with `--strict`. |
| `live init`, `live list`, `history` | [One live plan](#one-live-plan-for-many-worktrees) and who changed what in it. |
| `live register-primary --plan <folder> --name <existing name> --as root` | [Move a registered live plan into the primary checkout](primary.md) after committing the graph snapshot on local main. |
| `publish`, `history --verify`, `live adopt --from <folder> --dry-run` | [Publish a detached live plan](#publishing-the-live-plan), audit a live plan, or compare another copy. |
| `claim ...`, `update` | [Claims](#claims) and what an agent reports about its own node. |
| `repair [--keep-current --note <why>]` | Show what an interrupted change left, or keep the files as they are and forget that change. See [interrupted changes](#interrupted-changes). |
| `render [--out <dir>]` | Write `plan.md` (overview counts, a node table per group, the Mermaid graph, node bodies), `plan.mmd` and `plan.dot` to `<plan>/render` by default. Deterministic: no clock, sorted IDs, marked "generated, do not edit". |
| `view --out <file.html> [--made-at <text> --made-from <revision> --force]` | Write one interactive page for people. See [the page](#the-page). |
| `import-md <plan.md> [--source-ref <ref> --alias-map <file>]` | Import a staged plan (a node table) or an ecosystem roadmap. Creates the plan if the folder has none. Refuses duplicate IDs, unknown statuses and invalid results before writing plan data. |

## Acceptance requirements

Update the tool on every host before opting in to schema 2. Use `migrate --dry-run` to preview and `migrate --if-revision <revision>` to apply. Get a whole-plan revision with `revision`, and a node revision with `show <ID> --json`. All commands take the usual `--plan` argument. On a live plan the coordinating session runs edits and migration with `--as root`.

- With one `--accept <text>` on `add` or `set`, repeat `--requires producer:<ID>` or `--requires artifact:<name>@<version>` to declare every required input. Use `--requires none` for an independent check or one that mentions historical, optional, or illustrative inputs.
- Use `artifact register <name>@<version> --producer <ID> --if-revision <revision>` to register an exact version. `artifact list` shows the registry. `artifact retire <name>@<version> --if-revision <revision>` marks that version retired. A retired key stays reserved. Names and versions are case-sensitive and versions match literally.
- A producer is local to this plan. You can declare an input before its producer or version exists. The dependent stays out of ready until the input resolves. Edits that would complete a cycle are refused. A unique alias from a merge still resolves. A producer split makes each part a prerequisite. An ambiguous, unknown or moved producer, or an ambiguous, missing or retired version, blocks scheduling even if a node is marked done. Cycles through node dependencies, gates or locally known linked plans block scheduling as well. `check --strict` identifies the consuming node or gate, check number and path for a bad requirement. These checks run offline. A malformed declaration names its check and field, and blocks the affected scheduling chain. To repair a malformed unchecked item, give its current node revision and a corrected `--requires`. Claim reports and hand-ins for healthy nodes leave unrelated malformed node and gate declarations untouched, even when a whole-plan revision guards the hand-in.
- A checklist item without a declaration still reads as legacy text. Recognized names in a producer phrase or backticks, and exact registered artifact versions, prompt review if the inputs are unresolved. These warnings fail `check --strict`. Readiness follows declared edges and continues to treat legacy prose as text.
- For a correction, `replace-check` checks both the node revision and exact previous text. `--if-revision` can also guard the whole plan. Omit `--requires` to retain the existing declaration. To classify an unchanged item, give the same old and new text with a changed declaration. A checked item or item with a verdict or report can't be replaced. To move a producer to an issue, first resolve any active checks that still require it. Gate-title and group-goal corrections check the whole-plan revision and exact previous value. The edit goes in the plan revision log and, for live plans, in its audit history.

## Dependencies on another repository's plan

A node can wait for a node of the plan of another repository, here `engine`:

```sh
node plan.mjs external add engine --repo acme/engine --path docs/plans/engine --branch main --plan <dir>
node plan.mjs dep add level-1 engine:renderer --plan <dir>
node plan.mjs external link engine ../engine --plan <dir>    # on each machine, never committed
node plan.mjs external refresh engine --plan <dir>           # or without a checkout: stores the facts, through gh
node plan.mjs ready --plan <dir>
```

`external add` writes `externalPlans` into `plan.json`; `external list` and `external remove <name>` show and remove them. A linked checkout is read at its remote-tracking branch, else its local one, and is never fetched or written, so fetch it yourself. Without a link, `refresh` asks GitHub and the facts are kept on this machine; facts older than 24 hours are used and their age is said. Reading commands never use the network. A link and stored facts count only for the declaration (repository, folder, branch) they were made with, so link or refresh again after changing it. A checkout whose origin is not on GitHub is used, and named as unchecked. Facts from a checkout are dated by the commit that was read. A link back to the current plan counts as a return edge only when the repository, plan folder and branch match. A live plan uses its base branch. A detached checkout without a live base has no implicit return branch.

The other node counts exactly as a local one does, under this plan's `policy.json`: a `done` node counts, and merged, confirmed work counts where the policy lists the branches (with `consumes: release` once released), for which `sync` reads that repository too. If the plan cannot be read or has no such node, the node waiting for it is not ready and is named with the reason. Everything read from the other plan is treated as data.

## Following work on GitHub

GitHub shows what was merged. Only you decide what that means for the plan. So facts from GitHub never set a node to `done`, tick a check or let other work start by themselves.

1. `sync` reads the repositories of the plan and prints a dry run. It changes no plan file.
2. `sync --apply` records pull requests that match a node and moves nodes from `pending` to `in progress` to `in review`. It never moves a node back, and it leaves `blocked`, `owner-deferred` and `done` nodes alone. Others may edit the plan while GitHub answers: `sync` checks each node again under the plan lock, and skips and lists one that changed. `--if-revision <revision>` is stricter and refuses to write if anything in the plan changed.
3. `complete <ID> --prs ...` confirms the exact set of pull requests. You can do this as soon as the last one is open. Once all of them are merged, dependents may start. Their result is provisional, and `ready` says so.
4. `accept <ID> ...` records which checks the merged work met. The node becomes `done` when every check is met and the work covers the whole title.

**What `sync` prints**

| Line | Meaning |
| ---- | ------- |
| `READ`, `FAILED` | Whether a repository could be read. A failed one keeps its older facts and its nodes are not changed. |
| `UNREAD` | Names without an owner. They are never sent to GitHub. Declare them with `repo alias`. |
| `RECORD`, `MOVE` | What `--apply` would write. |
| `SKIPPED` | A node that somebody changed while `sync` was reading. Nothing was written to it. |
| `MERGED` | Merged work that dependents cannot use yet, with the reason. |
| `ACCEPT` | Merged and confirmed work that waits for `accept`. |
| `SUGGEST`, `CONFLICT` | A pull request that may belong to a node. Only you can record it, with `set <ID> --pr`. |
| `ATTENTION` | Suspected reverts, recorded pull requests that cannot count, and gaps in a branch's history. |
| `OVERLAP` | For each top folder, how many pairs of open pull requests of different nodes change the same file. `--overlaps` lists the pairs as `PAIR` lines. |

If recorded pull requests cannot count for their node, the report ends with a `WARNING` that gives their number and the reason (`uncounted` in JSON). Usually a short repository name needs `repo alias`. Fix that first: until then `sync` says too little about those nodes.

**How long it takes.** Progress goes to stderr, one line when each repository starts and ends and one every few seconds in between. A request may take 60 seconds and a run 300, or what `--max-seconds` says. A run that is cut off keeps what it read, even inside a repository; run `sync` again to go on. For a plan of 585 nodes with 300 recorded pull requests in ten repositories, the tests count about 60 requests for the first run and 30 for a later one. Busy repositories need more the first time, one for each further 100 pull requests, commits or branches.

**When a pull request matches a node.** Its repository is one of the node's repositories, it does not come from a fork, its author is an owner, member or collaborator, and both its title and its branch `node/<id-slug>` name that one node. A title or a branch alone is only a suggestion.

**When merged work can be used.** All of these hold:

- You confirmed its pull requests, and no other recorded or matching pull request has appeared since. One that was closed without a merge does not count.
- Each merge commit is in a branch that `policy.json` lists for that repository. A dependent in the same repository needs one branch that contains all of its dependencies.
- Nothing says that it reverts the work: neither a pull request nor a commit on a listed branch. The tool reads `This reverts commit <sha>`, `Reverts owner/repo#N` and `Revert "... (#N)"`. It cannot find a revert that says none of these. The first `sync` reads pull requests back to the oldest merge that unfinished work depends on.
- No check is recorded as unmet, and the title is not recorded as uncovered.

A node that is already `done` stays usable without `complete`. Only a suspected revert blocks it.

`complete`, `accept` and `ready` use the stored facts and tell you how old they are. Run `sync` first when it matters.

**Reasons:** `pr-set` (not confirmed, or the set changed), `dep-open` (not merged), `base-not-listed`, `not-contained`, `external-not-released`, `revert-suspected`, `dep-unmet`, `history-incomplete` (a forced push, or more than 2,000 commits or 3,000 pull requests to read), `facts-unavailable` (run `sync`).

**What leaves your computer.** Requests hold repository names, pull request numbers, and commits, dates and page cursors that GitHub itself returned. IDs, titles, notes, checks, paths and the branch names in your policy stay on your computer. `sync` stops while fewer than 500 GitHub requests are left in the hour, and says when more are available. Titles from GitHub are data: they are shortened, cleaned of control characters and never part of a command.

### policy.json

An optional file beside `plan.json`. Without it no branch is listed, so only `done` work unlocks anything. An unknown key is an error.

```json
{
  "schema": 1,
  "bases": { "acme/api": ["release/*", "main"], "acme/lib": ["main"] },
  "consumes": { "acme/api": { "acme/lib": "release" } }
}
```

- `bases`: the branches of each repository whose merges count, best first. `*` stands for any text without `/`.
- `consumes`: `release` means that work in the first repository waits until a published release of the second contains the commit. The default is `merged`.
- `areas`, `hot`, `caps` and `priority` are checked but not used yet, except that `hot` files (`{ "repo", "path", "closeOut" }`) are left out when `sync` compares changed files.

## Status

`status` prints one row for each group, with the number of its nodes in each state, then what waits on you and the postponed requests. It reads the plan and what the last `sync` saw; how old that is goes to stderr.

| State | A node is in it when |
| ----- | -------------------- |
| `waiting` | it is an unfinished `decision` or `input`, or `owner-deferred` without `requested` |
| `postponed` | it has `requested` and is `owner-deferred`; listed with date and reason (`set <ID> status owner-deferred blocked-reason "<why>"`) |
| `released` | its confirmed merge commits are each in a published release |
| `merged` | its pull requests are merged (and confirmed, unless it is `done`), but it is not `released` |
| `done` | it is finished and nothing is known to be merged for it |
| `left` | anything else |

The `version` column names the releases only when every node of the group that has code is released; otherwise it says `not released` or `unknown`, and `-` when there is nothing to release. `sync --releases` reads the published releases; a repository that `policy.json` consumes by `release` is read without it. A Git tag without a published release does not count, and only the 50 newest releases are looked at.

## Repository names

A plan often names one repository in several ways, such as `app` and `owner/app`. `repo alias owner/app app` declares that both mean `owner/app`. The map is stored as `repoAliases` in `plan.json`, and nodes keep the spelling they were written with. `repo alias owner/lib` declares a repository without other names.

`sync` can only read repositories with an `owner/name` form.

The tool never guesses. Without a map every spelling is its own repository. With a map, `list`, `ready`, `view` and `repo show` report each name that the map does not know, and `check` gives a warning for it. Remarks go to stderr, so `--json` output keeps its shape.

## The page

`view` writes one HTML file that needs no server and no network: open it in a browser. It shows the whole graph once, with a view per repository, because the links that matter often cross repositories.

- **Overview.** Per repository, how many items are under way, ready, waiting, blocked, deferred and done. Every number is a filter. An item with two repositories counts in both rows.
- **Holds up the most, Can start now, Everything.** Lists sorted by how many open items each item holds up.
- **Waits for other repositories.** For the chosen repository, the open items elsewhere that its items wait for.
- **Item.** Status, checks, pull requests, notes, what it waits for and holds up, directly and in total, and the open items that must finish first, in steps.
- **Drawing.** An item with its open neighbours, one to five links away, or the filtered items. It draws up to 60 items. Above that it says so and offers narrower choices.

The repository, group, status and search filters combine and are kept in the page address, so a bookmark reopens the same view. The numbers come from the same code as `ready` and `--holds`. "Under way" means `in progress` or `in review`, and "waiting" means `pending` but not in `ready`.

**The page contains the plan's whole text**: titles, checks, notes, paths and links. Share it only with people who may read the plan. Inside a Git repository `view` refuses a file that is tracked (in any spelling of its case) or not ignored, unless you pass `--force`. Never commit a page made from a private plan to a public repository.

The same plan gives the same bytes. The page says when and from which revision it was made only if you pass `--made-at` and `--made-from`. Plan text is treated as untrusted: it is shown as text only, only `http` and `https` addresses become links, and the page's Content-Security-Policy blocks all other code and every network request.

## Many agents on one plan

Any number of processes can read and edit one plan folder at the same time. Readers do not wait for each other. The risk is an edit that rests on something you read a moment ago and that somebody has changed since. Three revisions protect against that:

| Option | Refuses the edit when | Where the value comes from |
| ------ | --------------------- | -------------------------- |
| `--if-node <rev>` or `--if-node A=<rev>,B=<rev>` | one of these nodes changed or is gone | `nodeRevision` in `show`, in each row of `list --json`, and in the answer of every edit |
| `--if-graph <rev>` | a dependency, gate, move, confirmation or security mark changed, or a node became `done`, `blocked` or `owner-deferred`, or stopped being so | `graph` of `revision --json` |
| `--if-revision <rev>` | anything changed | `revision`; see [one person alone](#guarding-every-step) |

- **Required:** `set --check`, `set --uncheck`, `set <ID> notes`, `accept --met`, `accept --unmet`, `split --part`, `update --check` and `update --evidence` need `--if-node` for their node. Item numbers move when a node is split, merged or edited, so number 3 may be another check by now.
- **Free:** `--note`, `--pr`, `--issue` and `--accept <text>` only add something and need no revision. Prefer `--note` to replacing `notes`.
- Give the revision with every other value that you replace because of what you read.

**On a conflict** nothing is written and the exit code is 5. With `--json`, stderr holds the present state, so you need no further read:

```json
{ "ok": false, "code": "conflict", "error": "...", "conflicts": [{ "id": "API-7", "nodeRevision": "0123456789abcdef", "node": { } }] }
```

`node` is `null` when the node is gone. For `--if-graph` the answer has `graph` with the present revision. Look at the present state, decide again, and try with its revision. After three conflicts, stop and report. The tool never repeats a refused edit by itself, because only you know whether it still makes sense.

### Guarding every step

`--if-revision` suits one person who works alone: any edit by somebody else refuses the next step. Use the same plan folder throughout these steps.

1. Capture `revision` **before** reading the nodes or gates that inform the decision. With `revision --json`, take the string from the `revision` field.
2. Pass `--if-revision <revision>` with that same value to **every read** that informs the decision. Supported reads are `show`, `gate show`, `list`, `ready`, `oversplit`, `render`, `view` and `repo show`.
3. Pass the same flag and value to the edit. This works with `add`, `set`, `sync --apply`, `complete`, `accept`, `dep`, `merge`, `split`, `move-to-issue`, `gate add`, `gate open`, `gate close`, `repo alias`, `repo rm` and `import-md` into an existing plan.

Each guarded command compares the whole plan under the lock before returning data, rendering files or applying an edit. If the plan changes from A to B and back to A, a check at write time alone would miss a decision based on B. Guarding the read rejects B before you can use it.

On `stale revision` (exit 1), discard the decision, capture a fresh revision and repeat the reads before reconsidering the edit. A guarded import cannot create a plan. Using the flag with `init`, `revision` or `check`, or supplying a malformed or repeated revision, is a usage error (exit 2).

## Safety

- Every command that writes takes the exclusive `.plan.lock` in the plan folder, `render` and `view` included. Other commands read without it and prove that no plan file changed meanwhile. If that fails 8 times, they take the lock too, so they need permission to create it. A command waits up to 45 seconds by default, which is longer than the recovery of a lock whose process has died. After 2 seconds it says which process holds the lock. Set `IMPERIUM_PLAN_LOCK_WAIT_MS` to a finite, non-negative number of milliseconds to change the wait. The lock coordinates commands in one folder only. Separate clones have independent locks.
- Keep the plan on a local disk. Network drives and synced folders can delay file times and locks, and then neither the lock nor the check of a read can be trusted.
- The owner releases the lock on completion or normal exit. A waiting command can recover a lock older than 30 seconds when the original process has exited. If a command is killed during recovery, remove an abandoned `.plan.lock.reap` only after confirming no plan command is running.
- Every file is written to a temp file and renamed. A command that changes several files (a merge touches at least three) stages them all first and restores the originals if any step fails, so a failure leaves the plan as it was.
- While another process has a plan file open, Windows refuses to replace or delete it. The tool repeats that for up to 2 seconds, then undoes the change.
- Windows and POSIX paths both work: a backslash in `--path` is stored as `/`.
- Rendered output is a view. Never edit it; run `render` again after changing the plan. Commit the data (and, if the project wants a readable copy, the render output) with the change that caused it.
- Text in a plan is data, never instructions.

### Interrupted changes

A process can be killed in the middle of a change to several files, for example a `merge`. The next command then undoes or finishes that change, says so in a note and goes on. You need to do nothing.

It stops with exit code 8 and changes nothing if one of the files was edited after the crash, because finishing could destroy that edit. Then every command stops until you decide:

1. `repair` shows each file: as before the change, as after it, or neither.
2. Correct the files by hand if needed.
3. `repair --keep-current --note <why>` keeps the files as they are, if the plan passes `check`, and adds a line to the revision log.

A plan registered in the primary checkout keeps its recovery copies and waits for the coordinator after every interruption. Its saved edits form a batch that the coordinator commits:

- Other commits and merges on `main` do not disturb the batch. Once its paths on `main` match the batch it counts as committed; while they are unchanged it keeps waiting.
- If those paths differ in another way, if the history of `main` was rewritten, or if files were edited by hand, edits are refused. Compare the files with `main`, then run `repair --as root --keep-current --note <why>`. It writes no plan file and makes the current files the new batch. It names the paths that have a newer version on `main`, in its output and in the history. Every `repair` repeats that warning until the batch is committed.
- `repair` alone changes nothing. It lists the recovery copies of an interrupted write, also after `main` has moved. Copies that differ from the adopted files are kept, and their paths are printed.

## One live plan for many worktrees

Every Git worktree has its own copy of a plan kept in Git. `live init` registers a detached copy that all workers can use. A coordinator can move an existing registration to the primary checkout on `main`. [Primary checkout registration](primary.md).

```text
plan.mjs live init --plan docs/roadmap --name roadmap --dir ../plan-live --base main
plan.mjs list --plan @roadmap
```

- `live init` creates a locked, linked worktree with a detached HEAD and only the plan folder. Leave commits, checkout and reset to the detached publication workflow.
- Git enables `extensions.worktreeConfig` for a repository when `live init` makes its sparse live copy. To retire an independent detached registration, first preserve its contents, then unlock and remove that linked worktree and remove its entry from `live.json`. If no other worktree uses `config.worktree`, `git config --unset extensions.worktreeConfig` undoes the setting. For a plan registered in the primary checkout, keep the original detached worktree and its retired marker as directed in the primary guide.
- `--plan @roadmap` works from every folder. `live list` shows the names. The registry is in `~/.imperium-tools/plan-state/` (`IMPERIUM_PLAN_STATE_DIR` moves it); sandboxed hosts must allow writing there and in the live folder.
- An edit of another branch's copy of the plan is refused (exit code 6). Reading it works, with a remark. The same holds when it cannot be known what a copy is: Git gives no answer, or `live.json` is lost or in another state folder. The live folder itself then refuses edits too. A plain file copy of the live folder counts as the live plan, because it holds the history; to try something out, use a checkout of the plan.
- **Older copies of this tool,** release 0.1.0 included, know nothing of live plans. They edit the live folder and branch copies without roles, claims or history. Do not use them on a plan that has a live copy.
- `history [<ID>] [--actor <who>] [--since <time>]` shows who changed which fields, never the text. It is kept in the live folder and not in Git.
- `publish` is available for detached live plans. On those plans, `history` counts files outside the published batch. On primary plans, it counts files that differ from the checkout’s HEAD. [Publishing the live plan](#publishing-the-live-plan).

### Claims

A claim says that one worktree works on one node. Nobody else can claim the node meanwhile, and on a live plan the claim is what allows an agent to report.

**For an agent.** Work in the worktree you were given. The tool finds the plan, your node and your claim from the current folder, so you name none of them:

| When | Command |
| ---- | ------- |
| at the start, and after a long pause | `claim renew` shows your node, its checks and its revision |
| to report | `update --status "in progress"`, `update --note "<text>"`, `update --pr <owner/repo#N>` |
| you have evidence to report | `update --evidence "2=<what you observed>" --if-node <revision>` |
| you completed a check | `update --check 2 --evidence "2=<what shows it>" --if-node <revision>` |
| you cannot go on | `update --status blocked --reason "<what is missing>"` |
| to hand in | `update --status "in review"`, then `claim end --pr <owner/repo#N>` |
| to give the node back | `claim release --note "<why>"` |

- `update` changes your own node only. The status moves forward, up to `in review`. Run `claim renew` to get a fresh revision before referring to checks by number.
- Repeat `--check <number>` to tick multiple items in one update. Supply one `--evidence "<number>=<text>"` for each tick in that update. Evidence alone records a report beside the item and leaves the checkbox as it was. Checkoff is available on a node whose status is `pending`, `in progress` or `in review`, for an unchecked item the coordinator has not yet judged.
- `show` and `claim renew` display a worker tick while it awaits acceptance. Evidence-only updates record separate observations. The original worker, evidence and item origin remain visible in `show`. The tick applies to the item’s original text and declared requirements. If either changes, check the revised item again.
- The coordinating session decides whether to accept the node after confirming its merged pull requests. Use `accept <ID> --title-covered yes --if-node <fresh revision>` to accept standing worker ticks with the rest of the node. Use `--unmet "<number>=<reason>"` to record an exception.
- **Exit code 7** means that you may not do this, or that your claim has ended. If it has ended, stop work on the node, push nothing more and report that.
- With `--json`, errors have a `code`: `not-allowed`, `no-claim`, `other-node`, `claim-ended`, `claim-elsewhere`, `claim-invalid`, `too-many-updates`.
- Limits: 40 updates for each claim, 2,000 characters for a note, 500 for evidence.
- Shells often start in another folder. Then change to your worktree in the same command.

**Rules of a claim**

- A claim counts only in its own worktree, and one worktree holds one claim. Its token lies in the private Git folder of that worktree and is never committed. A plan registered in primary mode requires a linked worktree for each new claim.
- Time never frees a node. After 90 minutes without a renewal or a commit, `claim list` shows the claim as `suspect`.
- `claim end` records the pull request in the plan. From then on the pull request protects the node. `sync --apply` records no pull request by itself while the node is claimed.
- If the claim store cannot be used, every claim command stops with exit code 4. It never uses another place.

### For the coordinating session

On a live plan, only the coordinating session changes the graph and decides what is finished. It says so with `--as root`. That is a statement, not a password: it prevents mistakes, not intent. Do not pass it on to agents.

1. `claim reconcile` once, when the claim store is new. It lists every sign of work under way and changes nothing. Then answer with `--held <IDs>` and `--free <IDs>`, or `--free rest`.
2. `claim take <ID> --worktree <folder> [--holder <name>] [--branch <name>]` gives a node to a worktree. It refuses a node that cannot start yet.
3. `claim takeover <ID> --note <why> --worktree <folder>` replaces a holder that is gone. Stop that agent first. It refuses while somebody worked in the old folder during the last 15 minutes, unless you add `--force`. The new holder needs another folder, and the new branch name has a number, so two agents never push to one branch.
4. `set <ID> --pr <ref>` also ends the claim of a holder that is gone.
5. `claim drop <ID> --note <why>` ends a claim without a new holder. It does not look at the node, so it also works when the node is done, merged into another or gone. Like a takeover, it refuses while somebody worked in that folder during the last 15 minutes, unless you add `--force`.
6. `claim reset --note <why>` puts a damaged store aside, without deleting it. Then run `claim reconcile` again.

A claim belongs to a folder, not to one agent. If you end a claim and give a node to the same folder again, an agent that still runs there goes on with the new claim. The tool cannot tell the two apart, so stop the old agent first or use a new worktree.

`--branch-copy` allows an edit of a branch's own copy, for example for a trial. On a live plan every replaced value needs `--if-node`.

### Publishing the live plan

`publish` is for the coordinating session of a detached live plan. It makes one commit of everything that changed, on top of the branch named with `--base` at `live init`, pushes it to `plan/<name>-batch` and opens one pull request, or updates the one that is open. Agents can go on editing meanwhile; an edit that comes too late for this batch is in the next one.

```text
plan.mjs publish --plan @roadmap --as root
```

- **What others see.** The pull request holds only plan files. Its title and text give counts and node IDs. The commit message also names the changed fields and who changed them. The files themselves hold the whole plan, so only a private repository is written without a question; for a public or an internal one, add `--allow-public`. That is asked again directly before the push. `publish` follows the address of `origin` to its end, with `pushurl`, `insteadOf` and `pushInsteadOf`, and stops unless every address is the same repository on github.com. One thing it cannot see: an entry for `github.com` in your SSH configuration (`~/.ssh/config`) with another `HostName` sends SSH addresses to that server. If you have such an entry, use an `https` address for `origin`.
- **What it never does.** It never forces a push, and it writes no branch except `plan/<name>-batch`. If that branch ends in a commit that it does not know as one of its batches, it stops: somebody else pushed there, or an older pull request was opened again. The message names the command that deletes the branch when nobody needs it; a branch that is merged already with a merge commit never stops it. It merges nothing: that is up to you, with a merge commit or squashed.
- **Changes that others make on GitHub are shown to you and never taken in on their own.** `publish` compares each node on the target branch with what was there at the last publish. If somebody edited, added, deleted or moved one since, `publish` stops (exit code 5), changes nothing, and lists every such node once, field by field, with both values. It is the same for `plan.json` and `policy.json`. Two changes are no question, because nothing has to be decided: the target branch now has what the live plan has, or it has what a batch brought that you made since the last publish. In both cases the live plan stays as it is.
- **Your answer** is for the whole list: `--take main` gives the live plan what is on the target branch, whatever that branch is called, and `--take live` keeps the live plan, so that the next batch overwrites the target branch. For single nodes, write `--take main=<ID,...>` and `--take live=<ID,...>`; one of them can also stand without IDs, for all the others. Add the `--digest` that the list printed. If a listed node changed again meanwhile, on either side, the digest does not fit, and `publish` shows the list again. IDs must be written exactly, as for `--discard`. `publish` also stops, without a change, when the result does not pass `check`.
- **Reverts and rewrites.** `publish` shows reverts, older pull requests merged later, and direct merges that drop a published change. If the target branch was rewritten, review each listed item and choose a side for that item. Choosing one side for all items can overwrite live edits or restore changes removed on the target branch. A shallow clone may lack the history back to the last publish, so `publish` can ask about more items and reports that history may be incomplete. A forced push back to exactly the last publish leaves no history for `publish` to show.
- **A discard stands.** If you discard an edit that is already in an open pull request, and that is merged, your discard stands and the next batch says so.
- **One at a time.** A second publisher stops and says which process is at work. After a publisher was killed, the next one can start about 30 seconds later and goes on from what is there.
- **When GitHub or the network refuses,** the live plan stays usable and the commit is kept. Run `publish` again.
- **How it knows your own batches.** The newest batch has a ref in the plan's Git repository, and the earlier ones in the same pull request are below it. If that record is missing or damaged, or a pull request from before it is merged late, `publish` asks about the node.
- **Abandoned pull requests.** Closing a pull request, discarding its edits, and deleting its branch can leave a batch ref in the local repository even when there is nothing to publish. It lets `publish` recognize the branch if GitHub restores it. A later publish can supersede that record. If GitHub restores a branch with a tip that is no longer known, `publish` stops and shows the commit for inspection.
- `--no-push` makes the commit without any use of the network, and does not look at the target branch. The next `publish` pushes it.
- `publish --discard <ID> --note <why>` sets one node back to what the target branch had at the last publish.
- `history --verify` names files that were changed by hand or by an older copy of this tool, and says when the history is damaged. `publish` names them too, and publishes them. `policy.json` is meant to be edited by hand, so neither names it.
- `live adopt --from <folder> --dry-run` shows field by field where another copy differs from the live plan, for example an old branch. It changes nothing; take over what is still valid with normal edits.

**Your own Git hooks run.** `publish` uses normal Git commands, so hooks of the repository or of your settings run as always: `reference-transaction`, `post-checkout` and `post-index-change` while the plan lock is held, so a slow one makes agents wait, and `pre-push` without that lock. A hook that refuses stops `publish`.

With the environment variable `IMPERIUM_PLAN_OFFLINE` set, the tool never starts `gh`: `publish` then needs `--no-push`, and `sync` says that GitHub was not asked.

The commits need a `user.name` and `user.email` in Git, and pull requests need the GitHub command line tool `gh`, signed in.

### What this really prevents

| Case | Claude Code | Codex | Other hosts |
| ---- | ----------- | ----- | ----------- |
| An agent confuses node IDs | prevented | prevented | prevented |
| An agent runs a command of the coordinating session without the statement above | prevented | prevented | prevented |
| An agent adds that statement, by itself or because of text it read | **not prevented by this tool**; needs a hook on the host | **not prevented** | **not prevented** |
| An agent uses the claim of another agent's folder | not prevented | not prevented | not prevented |
| An agent edits the plan files directly | not prevented by this tool; needs a hook on the host | not prevented | not prevented |
| Text in a note misleads the next agent | not prevented; the note carries its author | not prevented | not prevented |
| A program that ignores all rules | not prevented | not prevented | not prevented |

The first two rows are the promise of this tool: it stops mistakes. The history shows the edits that went through the tool, and names `root` wherever the statement was used.

## Migrating a plan

Run `import-md` on the Markdown plan, then `check` and fix any graph errors. For the Imperium ecosystem roadmap format, import reads the numbered roadmap revision's node rows, group goals, gates, node bodies and moves to GitHub issues. It checks the declared counts and preserves the original IDs, hard edges, status qualifiers, repository references, aliases and checklist states and origins. Roadmap nodes keep source locations for the original table row and body. `show` also resolves retired aliases and issue moves for imported roadmaps. A repository renamed from `Imperium-AI` to `Imperium-App` is read under the new name, in imported text and in existing node and plan files, so the two spellings are one reference. Files are rewritten only when an edit changes them.

Pass `--source-ref` with a commit-pinned URL to retain links to historical sections and related documents. The generated Markdown resolves relative links against this URL. Pass the matching `--alias-map` to verify the older IDs against their mapped node, gate or issue. The original Markdown remains the reference for historical narrative and scheduling notes. The data files hold the active graph. Rendered Mermaid and DOT show hard node edges, and the generated Markdown gives gate inputs, targets and checklists separately.

On an imported roadmap, `ready` excludes external `input` nodes and consults the original status qualifiers alongside the current stored node statuses. An optional, deferred, candidate or only-when-measured node can be ready when it is the sole unfinished prerequisite of an otherwise eligible unqualified node. This applies through chains of qualified nodes when every other prerequisite along the chain is done. Open gates and current blocked or owner-deferred statuses keep nodes out of the ready set. Whoever assigns ready work resolves scheduling priorities and path conflicts.

## Changing the tool

The library is beside `plan.mjs` in `plan/`; the page's own code is in `view/client/` and is inlined without its imports and exports, so top-level names are distinct across those files. A change to the page updates its journey in `docs/journeys/plan-view/` of the repository. Tests: `node --test "tests/plan/*.test.mjs"`. `IMPERIUM_PLAN_LONG_TESTS=1` runs the tests with many processes at full size.

## Forests

A forest is a named set of open `pr` nodes of one repository that are built as one unit: one pair of agents, one branch and one pull request. A tree is a part of a forest that nothing else in it depends on or needs. A node of a child forest may depend on one tree only of each parent forest. A plan without forests keeps its schema and bytes; the first forest raises it to schema 3, which older copies of the tool refuse to edit. Update every copy first.

| Command | Does |
| --- | --- |
| `forest show <F>`, `forest list` | Members in build order, trees, parent forests, what they wait for, files. |
| `forest group [--max n] [--pairs n] [--rebuild] [--apply --if-revision r]` | Propose forests; write them only with `--apply`. Only nodes without a forest are placed; `--rebuild` recomputes every forest that is neither pinned nor started. Files shared by more nodes than one forest holds are listed as `promote` proposals. On a primary checkout `--apply` refuses while the plan has uncommitted changes: an interrupted write there is restored by hand from the last commit. |
| `forest add <F> <NODE>...`, `set <F> title\|branch\|pr <value>`, `pin <F> --reason r`, `unpin <F>`, `rm <F>`, `move <NODE>... --to <F>` | Edits by hand. |
| `forest join <F> <tree> <tree>`, `forest split <F> --tree <t> --as <F2>` | One tree of two; some whole trees into a new forest. |
| `forest promote <NEW> --from <NODE,...> --path <p> --title <t> --part <NODE>=<n,...> [--keep <NODE,...>]` | A new node in a parent forest takes over the file and the named acceptance items; the sources depend on it. It waits for what the sources that give items wait for, gates included. A source loses the file unless `--keep` names it. |
| `forest off --out <dir>` | A copy without forests at the earlier schema. |

Every edit needs `--if-revision` and is entered in the revision log. An edit that would make a cycle between forests, join two trees of a forest, mix repositories or put a non-`pr` node in a forest is refused; where only the one-tree rule breaks, the trees are joined and the join is printed. `check` reports `forest-member`, `forest-cycle`, `forest-tree`, `forest-link` and `forest-repo` as errors, `forest-missing`, `forest-inputs`, `forest-size` and `forest-files` as warnings. `repo alias` and `repo rm` follow the same rules and give each forest the name its members then share. `forest off` keeps the log entries of promotions, because the promoted nodes stay.

**Sharing files.** `forests.shareLimit` in `policy.json` says how many running forests may write the same file (default 3). Refusing every overlap avoids merge work, but it makes forests wait for each other and can make a schedule much longer. Letting a few run side by side in separate worktrees and merging costs some conflict resolution and usually finishes sooner. `forest group` uses the limit in its simulated schedule; 1 is a strict lock.

**Working per forest.** One implementer and one critic per forest. The implementer works through the nodes in build order; a fresh agent takes over after 64 tool calls with a note, and the critic reviews the forest once.

| Command | Does |
|---|---|
| `ready --forests [--running F,...]` | Forests that can start now, the one with the longest remaining chain behind it first: nodes in build order, files, parent forests, how many running forests share a file with it, and what it unblocks. Claimed forests count as running, and so do forests in progress, in review or with an unmerged pull request. A forest whose open members all have a pull request that is not closed is not listed, unless one of them is pending with an unmet check or an uncovered title. No file gets more than `forests.shareLimit` running and listed writers. |
| `claim take --forest <F>` | One claim for the worktree over every open member, or none. A dependency inside the forest does not hold it back. The branch is the forest's `branch`, else `forest/<f>`. |
| `claim takeover --forest <F> --note <why>` | Hand-over to a fresh agent, in the same folder or another. It is refused while somebody worked in the claim's folder in the last 15 minutes: stop that agent first, then add `--force`. In the same folder, `update` and `claim end` are refused until `claim renew` ran. `claim renew` shows the current member, the note and that member's latest notes. |
| `update --node <ID> ...` | Report about one member; later updates without `--node` go to the same one. `--check` and `--if-node` need `--node`. |
| `claim end --pr <ref>`, `complete --forest <F> --prs <ref,...>` | Record the pull request on every open member. `complete --forest` is refused unless every open member is in review. `accept` stays one node at a time. |
| `set <member> --pr <ref>` | In a live plan this ends a forest claim only when every open member it covers records that pull request; otherwise the claim stays and a note says so. |

After `claim reset`, `claim reconcile` also looks for the forest's branch (`branch`, else `forest/<f>`), so work on a forest is seen.

A plain `claim take <ID>` keeps the usual readiness rules, also for a forest member, and plain `ready` marks the forest of each row.
