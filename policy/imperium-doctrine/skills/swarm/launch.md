# Starting a swarm train

Role: root. Lane: core. Load when: root starts, measures or resumes a [swarm train](train.md).

`<D>` is the Doctrine checkout or installed plugin, `<state>` the folder that `node <D>/scripts/swarm-train.mjs dir --state-of <checkout> --run <name>` creates and prints. All paths are absolute. A slash at the end of a folder is dropped, in the call as in the path lists of the plan; on a command line write none, because a last backslash swallows the closing quote.

## What the project supplies

| Needed | Where it comes from |
|---|---|
| The plan | a plan folder (`plan.json`, `nodes/`), or a JSON file `{ "nodes": [...] }` with the fields named at the head of the script |
| `security` true or false on every open node | the node field of plan schema 3. A plan with a gap is refused with the list; nobody guesses it |
| Acceptance checks and exact `paths` per node | the node. A node without checks waits. An item that only hosted CI, another machine or a person can show begins with `remote:` or `manual:`; "CI green" alone counts as `remote`. The run [reports it and never repairs it](#open-entries) |
| A passed review of every node to be built | [plan review](train.md#plan-review-before-the-build) |
| A checkout per repository name | `repos`; without it agents do not know where the repository is. When it names one repository, nodes without a name belong to it. A `trains` entry that no node uses is refused |
| The suites | `trains.<repo>.checks`, named as CI names them. `where: 'remote'`, or a `platform` without `where`, allows a check to stay unproven on this computer; every other one has to run here. Of an entry four keys are read: `name`, `command`, `platform`, `where`; another one refuses the start. Without `checks` the merger lists the suites of CI, and every later join is held to that list; `swarm-train.mjs rename-suite <join id> --from <name> --to <name> --state <state>` mends a wrong name |
| Files that only root changes, and files that a tool writes | `trains.<repo>.rootOnly`, beside the [fixed ones](train.md#a-file-outside-the-path-list); `trains.<repo>.generated`, by default the known lock files |
| The build folders of the join, and the disk limits | `builds` ([disk](#limits)). [Only the join compiles](#who-builds-and-who-waits). `builds.rule` is text of at most 2,000 characters, also on several lines, that every builder, repairer and merger gets, such as a job limit or the variable that points a build at the lent folder. It only adds limits |

From a node's notes the reader takes two things only. `foundation: true` on a line, or the tag `[foundation]`, marks a foundation. `hooks: a, b` on a line, or the sentence "This node may add additive hook lines only (...) in: a, b;", names files outside its paths where it may add single hook lines: a declaration, re-export, table entry, enum variant, field with default, match arm or a call into its own module. Hook files are no path conflict. A larger change there is a finding.

## Steps

1. `node <D>/scripts/swarm-train.mjs nodes <plan> --state <state>` prints `nodes`, `planReview` and `unflagged`. Fill every gap in the plan first.
2. Have the nodes [reviewed](train.md#plan-review-before-the-build).
3. `node <D>/scripts/swarm-train.mjs launch <plan> --state <state> --script <D>/workflows/swarm-roadmap.js --out <state>/launch.js` writes a copy of the script that carries the plan and its reviews. **Nobody types a plan into a call.** Builders read long notes from the state folder. A plan above 480,000 bytes goes into part files beside the copy (`partFiles`), and a missing or changed part refuses the start by its name. The command also writes the matching `implement-node` beside the copy as the child: a host starts only a file this session may read. So `--out` and an `implementNode` of your own lie in the state folder. `implementNodeHash` is its hash. Write the copy again after a change of the plan or a new review.
4. Measure: the call below with `measure: true` added. It starts no agent. State its `start` line with the machine's load and lock status ([machine load](SKILL.md#machine-load)). **With one servable forest the run is no train, also for a zerg word:** the line then says "one servable forest: this is a single run that pushes and opens a draft pull request". "N without exact paths" in the line counts forests of which a node has no `paths`, or one that no comparison can read: they run, but nobody holds a file for them, the joins settle overlaps, and their builders cannot ask for files. `unreadablePaths` names nodes whose paths no comparison can read, such as a backslash or a wildcard; they count as nodes without paths. A finished security node in that list guards the nearest folder its path names, or the whole repository.
5. Every named check is green on the base before the start. A check known to be red there is one finding of the base for one repairer, never one of a forest: have it repaired first.
6. Start: the same call without `measure`.

```js
Workflow({ scriptPath: '<state>/launch.js', args: {
  run: 'gaps',                                   // the name used for <state>; the train branch is swarm/gaps
  zerg: true,                                    // only for a zerg word of the owner; else leave out and give `tier`
  repos: { 'owner/engine': '<checkout>' },       // the repository names of the plan
  stateDir: '<state>',
  stateTool: '<D>/scripts/swarm-train.mjs',
  trains: { 'owner/engine': { checks: [{ name: 'fmt', command: 'cargo fmt --check' }, { name: 'tests', command: 'cargo test --workspace' }] } },
  builds: { mode: 'pool', targets: ['<folder 1>', '<folder 2>'], minFreeGB: 60, maxWorktrees: 40 },
} })
```

- An unknown setting at the top level, in `builds`, in `trains.<repo>` or in a check is refused with the known names.
- A small plan can go into the call instead: `Workflow({ name: 'doctrine:swarm-roadmap', args: { nodes, planReview, repos, run, stateTool } })`.
- `<D>` may be the live checkout or the worktree of a branch. **A version that is not released** needs exactly this call, because the registered `implement-node` of an older version does not know `buildOnly`; give no `implementNode` that lies in another worktree. The copy of `plan-check` starts by path too. Read both swarm pages from that branch too.
- `plan: <path>` alone lets an explorer read a Markdown plan. Save the `nodes` of its reply to a file, have that file reviewed, and use it as the plan from then on.
- The train branch is `swarm/<run>`. Never name it `train/...`: that starts CI on push.
- Back comes `{ mode, status, why, start, size, waves, forests, counts, review, trains, open, questions, disputed, next, record }`. Each entry of `open` has a [`standing`](#open-entries). `refused` names what is missing in `error`.

## Who builds, and who waits

- **Only the join takes a hardware lock, compiles and tests**, one join at a time per repository. Every other agent of a swarm or zerg takes no lock and starts nothing one would book: no compile, build, test suite or benchmark. Checks that do not compile are fine. `JOIN_LOCK` in the script is the one place of the join's rule.
- **What replaces the builder's own run.** Builders and repairers write the tests with the code and name every open check and every new or changed test with the item it proves; none only with a reason. The join runs them on the exact head and reports each: this stands for a local-proof receipt. A pass counts only on the newest head with a word on the test, its suite run there; `failed` wins over every other result on one head. A test without a pass is a finding, stays owed over a resume, and keeps this run and a following train from being finished. A repair may name another test in its place, which counts once it passed. A test guards security code when its forest, what was repaired, the change or a test it replaced does, and in doubt. Its builder records an **undo** (`swarm-train.mjs undo`): a patch that switches off just what the tests of the forest prove. The join takes it out, builds once and sees each fail, for `proofMinutes` (20) at most; the next join does the rest. An undo that fails goes to a repairer. Critics judge the other tests by reading, and never report a missing local run.
- **Compile errors belong to one agent.** The merger compiles the joined train and repairs what the compiler reports until it compiles; near its tool limit it commits, and one successor goes on. It weakens no test, check or requirement. Where two forests contradict each other in behaviour it reports a finding. Red tests go to repairers by cause, who do not build.
- **No agent waits**, for a lock, another agent, a file, a hosted check or an answer. A join without its lease is asked for again whenever another agent of the run ends. Only when nothing else is left does it queue for the lock; after three refusals the run pauses: resume it when the machine is free.
- **What still holds a forest:** parents that are not built, an open serious finding in a foundation below it, a plan review, `shareLimit` forests on one file, the number of builders and agents at once, and disk limits. A swarm takes at most 23 forests into one train; the rest is the following train. The final reviews and at most three repair rounds need the whole train.

## Open entries

- **Who acts.** Each entry of `open` has a `standing`: `unrepaired`; `repaired`, but no later run has shown it; `root`, only root can change it; `remote` or `manual`, only hosted CI or a person can show it.
- **What the run cannot show.** An acceptance item marked `remote:` or `manual:` in the plan is told for every built forest, whatever its builder answered. It starts no repair and holds no end back; root shows it later. Only the text of the plan makes it one, never the word of a builder, critic or merger. A fault that a critic finds in the code behind such an item is a finding like any other.
- **One line of documentation in a file of another forest.** The builder adds `--line "<the line>"` to its request. The path alone decides: a `.md` file in a documentation folder, a changelog or a README, and none whose path speaks of agents, skills, rules, hooks, workflows or the like. The join that holds both forests adds all such lines in one commit. The seam critic reads that commit whole, an auditor too when a security forest owns the file. Any other line, a version or a list entry too, is an ordinary refused file with its repair.
- **Questions.** A file that only root changes is never a reason for a way round it, such as an own copy of a package that the licence list does not allow. `questions` lists the file and the change, also when a repair meets it and after a resume, and the run stays open for root. Close one as [a file of root's](train.md#a-file-outside-the-path-list): change it, then `mark fixed <id>`. A guarded test that a verifier holds to pass rightly without its change is one too; it prints the `exempt` command, and the result, `report` and `launch` list every such record.
- **The base moved.** When the integration branch has new commits, a join merges it in once before its suites run, settles the conflicts like all others, and names the commit in `trains[].joins[].baseMerged` and its calls. A following train stands on a fixed commit and does not.

## Following train

The forests in `next` form the next train. It may start before the earlier one is published, once that one is `finished`. Give it a run name and state folder of its own, and write its copy with `--after <state of the earlier run>`:

`node <D>/scripts/swarm-train.mjs launch <plan> --state <new state> --script <D>/workflows/swarm-roadmap.js --out <new state>/launch.js --after <state> --repos <name>=<checkout>`

The copy starts from the joined head of the earlier train, counts its forests as done and keeps their plan reviews. It asks Git and refuses an earlier train that is not finished: not green, a finding open, a repair unread or not joined, or security code without an audit. The new state folder keeps the chain of all earlier trains (`chain.json`), so a third train checks and counts the first one too. Name every checkout of the chain in `--repos`. A link that is no longer finished, or that the next train does not hold, is refused with its name. Then make the call of step 6 with the new `run` and `stateDir`. The last train holds all earlier ones: publish that one alone, or merge the earlier pull request first with a merge commit. Once the earlier train is in the base and done in the plan, leave `--after` out.

## Resume

1. Write the copy again with the options that let it ask Git: `launch ... --train swarm/<run> --repo <checkout> --name <repo name>`, or for several repositories `launch ... --train swarm/<run> --repos <name>=<checkout>,<name>=<checkout>`. It checks every marker and carries the `resume` argument, so nobody types it. A following train keeps its `--after`.
2. Make the same call as before. Finished forests start no agent, started ones go on in their worktree, and a joined state without a proven test run is tested first. `status` with the same options prints what the copy carries. A `gap` in its answer says that the clone is shallow or damaged: repair the clone and ask again before you build.
3. The plan may show the forests of this run as in progress by now: `resume.own` names them. A node that root alone marked in progress, and no builder started, has to be set back.
4. `progressAgeSeconds` tells a stuck test run from a slow one. Never use `resumeFromRunId` for a train: the order of its calls depends on time.
5. **A record or argument of the swarm before trains** is refused, with its open pull requests listed. Finish those by the ordinary rules, mark them in the plan, then start the rest as a new train.

## Limits

**Real limits.** Free disk space, the lease of the join, the usage allowance and files that many forests write. When one binds, the run says which. More than 12 forests on one path are refused: plan a foundation forest that splits it.

**Several runs side by side.** One workflow run holds 16 agents at once and 1,000 in total. When `size.runs` is above 1, root starts that many runs with the same arguments and `runner: { number: 1..n, of: n }`. Run 1 leads: it alone joins, repairs and gives the final account; the others end as `handed over`. Each forest is claimed before it is built, so two runs never take the same one. If a run dies, `release --state <state> --runner <n>` frees its claims and tells the lead. No agent listens for other runs: news arrives at each hand-out, after each join and when a run is idle. A run still lacking another's forests ends `paused` and names them: resume it with the same runner number once another has ended, or release a dead run's claims the same way. `take --state <state> --runner <n> --ended "<id>=<state>"` logs a forest end that `untold` names. A one-run host queues the rest of the wave; the start line says so.

**The plan tool hands out forests** when it has `next` and `requeue` (0.6.0 or later) and the plan has one repository: pass `planTool: { path, plan, into }`, and give `release` its `--plan-tool` and `--plan`. The train adds only the start on a parent that is built but not merged. With an older tool omit it: the state folder's claims then divide the forests, and no other session may work on this plan meanwhile.

**Disk.** `builds.mode: 'pool'` lends a shared build folder to one join at a time. `mode: 'none'` also sends every open check of a builder to the join. Below `minFreeGB`, or at `maxWorktrees`, no builder starts; starts without a worktree yet count too; the pause names existing worktrees. Each join removes only this run's worktrees whose forest is in the train. One `clean` removes for about 10 seconds; rerun while it names any as `later`. List a `builds.targets` folder inside the build root as `Shared cache:`, else the build-folder clean-up may delete one that only a retired worktree used.
