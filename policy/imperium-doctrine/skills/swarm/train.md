# Swarm trains

Role: root. Lane: core. Load when: a swarm builds forests of a plan or roadmap, or the owner says "zerg it", "zerg this" or "zerg the roadmap".

**Swarm or zerg.** The only difference: a swarm has a bounded tier, so it can afford more remote CI. A zerg is so fast that remote CI cannot keep up, so it runs fewer remote checks. Fewer means fewer remote runs, never fewer tests: the same suites run locally at every join, and nothing is finished or published without the full local run and the final remote run.

Every swarm that builds forests runs by the workflow [`swarm-roadmap`](../../workflows/swarm-roadmap.js): two or more forests as a train that pushes nothing, a single one as one `implement-node` run that opens its draft pull request. Where an older sentence about swarms differs, this file wins. Swarms that build no forests keep their own shape.

## Sizes

A forest is servable when it is ready, or all its open parents are servable. The workflow counts them.

| | single | swarm | zerg |
|---|---|---|---|
| When | 1 servable forest, or tier 1 | 2 or more | a zerg word and 24 or more servable |
| Builders at once | 1 | tier 2: 6, tier 3: 12 | no limit of its own: all the plan can serve |
| Remote CI | one pull request, as always | may run at each join (`remoteChecks`) | once, at the end |
| Result | one pull request of one forest | one train per repository | one train per repository |

- **The word decides.** A zerg starts only on the owner's zerg word, never by a tier or by size. It needs no further question.
- **Threshold 24.** A tier 3 swarm with 12 builders at about 65 minutes each fills a join about every half hour, as long as one remote run takes. Two rounds are 24 forests; from there on a remote run per join would queue. Below 24 a zerg word is never refused: it gets a swarm of the highest tier, and root says so in one line: "zerg: 9 forests, below 24, so a swarm of the highest tier".
- A swarm word at 24 or more builds 23 forests in dependency order. Root starts the ones in `next` as the [following train](launch.md#following-train), one after the other, until none is left.

## Plan review before the build

**Nothing is built before every forest and every node of the run was reviewed for defects.** This holds in every size: single, swarm and zerg.

- **What counts.** A node needs a verdict of a critic for its present content. A node changed after its review, or a caller that only says "passed", counts as not reviewed. Notes are no part of the content.
- **Only a finding that blocks holds a forest back**, its own and what depends on it. The rest starts. When none may start, no agent starts and the workflow says what is missing.
- **What blocks is a closed list.** A finding without its line and the concrete failure counts as a remark, by the script.
  - `cannot-build`: a builder would fail, or build the wrong thing, with this text.
  - `collision`: both forests create or replace one file, own the same type, interface, schema or behaviour, one needs what the other changes there, or their changes contradict each other. The finding names that `thing`, else it is a remark. Two forests that each add their own part to an existing file are a remark at most: the joins settle it.
  - `impossible`: an acceptance item cannot be met, or contradicts another.
  - `no-item`: something the node promises has no acceptance item at all.
  - `missing-dependency`: it depends on work that does not exist or is not in the graph.
  - `security-mark`: a needed security mark is missing.
- **Everything else is a remark**, at most three a node: an item that leaves a case unchecked or names no way to verify it, unrelated work. The builder covers the case or says why not; the rolling critic reads both. One without an answer is a low finding, never a stop. The run record lists all.

1. Which nodes: for a swarm the forests it will build, for a zerg all of them. `measure: true` lists what is missing in `review.held`.
2. `swarm-train.mjs plan-review close <plan> --state <state> --repos <name>=<checkout>,... --script <D>/workflows/plan-check.js --out <state>/review.js [--only <forests>]` divides them: one critic for up to 20 nodes, a forest never cut, and one critic for the edges between the parts. A small swarm gets one critic. Each looks for what blocks first; a file only missing from a list is a correction.
3. `Workflow({ scriptPath: "<state>/review.js" })`. The copy carries the batch. Give the output file of that run to `plan-review record <file> --state <state>`; its `records` are the proof, its `status` proves nothing. It prints the blocks by forest with the correction, then the number of remarks and their file.
4. The [launch](launch.md#steps) carries the verdicts into the run.

**A block found.** Start the run with the rest. Correct the blocks only, repeat steps 2 and 3, then `swarm-train.mjs admit <plan> --forests <ids> --state <state>`. A node read in full is judged for its changes and open blocks only. A block ends only when a critic answers its id as repaired or refuted, with a reason. `unchanged` nodes with a block are not sent again; `gone`: blocks of removed nodes. `abandoned` nodes had no recorded answer and are sent again. Correct `unreadable` paths. `--again <node>` sends one again: when the correction is in another node, a block was `not answered`, or you hold it to be wrong. Read `downgraded` after `record`: called blocks without proof, they hold nothing; correct a real one. Findings without a kind block until `--again older` has critics sort them. The forest joins the running train with its new content. A forest that was split, or needs one the run lacks, waits for the next train.

**A plan tool that keeps review records** (`reviews` in the plan, 0.6.0 or later) is the source instead: use its `review close` and `review record`, with the questions of step 2 in its `--request` file. It takes the blocks alone; `plan-review remarks <plan> <file>` keeps the remarks. `nodes` reads the records from the plan.

**Waived** needs the owner's own words and a reason, for one node as it is now: `plan-review waive <plan> <node> --words "<words>" --reason "<why>" --state <state>`. Only root records it, never on its own judgement and never as a default.

## Pipeline

- A forest starts as soon as its parents are **built**. It does not wait for their merge, tests, critics or repairs. A slow forest holds back only its own descendants.
- It branches from its parents' branches, or from the last train that compiles when that holds them. [Only the join builds](launch.md#who-builds-and-who-waits).
- A rolling critic reads each built forest: its own diff, its acceptance items, at most 40 tool calls, no builds. A finding counts only with a concrete failing scenario.
- One merger per repository joins built forests beside the builders, repairs compile errors and runs every suite. A red test becomes a finding by cause. A join counts as tested only when every named suite ran on that head. A suite may stay unproven only when this computer cannot run it: a check with `where: "remote"`, or a `platform` and no `where`. Without named checks a reader of the CI configuration has to confirm that it cannot. It is then `skipped`, never green, also when the merger does not mention it. A unit the merger does not name is looked up in Git before it is called failed.
- What a builder could not prove goes to the join by name. What the join does not show true is a finding.
- Findings are repaired in batches beside later waves: an unjoined forest on its own branch, joined ones by area on a repair branch. The repairer writes a failing test, or disputes with evidence. The next join takes the repairs. A repair the train does not hold has fixed nothing.
- A repair that changes an interface writes a notice. Builders of descendants read notices before each commit, and the join that takes such a descendant checks it again.
- **The one case that waits:** an open critical or high finding, or a red test, in a foundation. No further descendant starts until it is repaired. A foundation is marked `foundation`, or has 5 or more direct dependants.
- At the end come the last critics and repairs, the seam review, the security review and at most 3 repair rounds. It stops earlier when a round does not lower the open items, and pauses with its full account when an agent or child workflow ends with an error. A serious finding that two verifiers cannot settle goes to a repairer, and stays open until a test decides.

After the last built forest come at most the join under way, one join of the rest, the reviews and one repair batch with one more full local run. More only while something real is open.

## A file outside the path list

The builder runs `swarm-train.mjs ask <path>`, as its brief says, and goes on. The answer comes at once.

- **Granted** when no other forest of the plan lists or was granted the file. From then on it belongs to this forest for every builder, critic and join.
- **Not granted** when another forest owns it, running, finished or still to come, or when only root may change it: agent rules (`AGENTS.md`, `CLAUDE.md`, `.claude`, `.codex`), CI (`.github`, `Jenkinsfile`, `.circleci` and the like), host and build settings (`.mcp.json`, `.npmrc`, `.cargo/`), secrets, keys and certificates, the plan, files with hook lines, and `trains.<repo>.rootOnly`. The answer names the owner. The builder hands in what works without it.
- The open point is a finding. Once the train holds this forest, and the owner if it still comes, one repair in the owner's area makes the change, or the join for [one line](launch.md#open-entries). A file of root's stays open for root: change it on a `repair/` branch, run `swarm-train.mjs mark fixed <id> --state <state> --sha <commit on that branch>`, and resume.
- **Files that a tool writes**, such as `Cargo.lock` or `package-lock.json`, belong to no forest. Any builder commits what its tool changed there. The join takes the manifests of both sides and lets the tool write the file again. `trains.<repo>.generated` replaces the known lock files. A new package itself stays under the project's own rule.
- One existing or new file at a time, never a folder. After 5 grants a forest gets no more, and the run says that its path list is wrong.
- `askedPaths` in the result and the [record](#result-and-record) list every request. For a single forest `swarm-train.mjs asked --state <state>` prints them, and root does what was refused. Root corrects the path lists of the plan by them.

## Security

- Every node says `security: true` or `false`. The workflow refuses a plan with a gap and lists the ids, in every size. A single security forest gets an auditor as its critic. Any critic, seam or delta reviewer that sees a security boundary in another forest marks it too.
- Auditors read by area, at most 8 per repository, not one per forest. Every marked diff is read; an auditor that leaves files unread is followed by one for those files.
- Every commit that touches security files after the last audit gets an auditor again, merge resolutions, repairs and CI repairs included, in every size.
- A file of a security forest that is blocked, failed, held or still to come is changed only under an auditor: when a repair changes one, an audit reads that change before the run may finish, also after a resume. Git says which files it changed; the repairer's word, or a `fixed` mark without `--security no`, only adds an audit. Changes that no joined forest answers for get one more area, `loose-repairs`.
- Security forests may join the local train before their audit, because nothing leaves the machine. Nothing is pushed until the audit covers the head.

## Launch

Steps, call, limits, side runs, resuming, [open entries](launch.md#open-entries): [launch](launch.md).

## Result and record

- Every open forest ends in one state, with the reason and counts: `waiting`, `ready`, `building` (elsewhere), `built`, `merged` (into the train), `blocked` (a decision, or a defect of the plan), `deferred`, `failed`, `skipped` (because of its parent) or `abandoned` (two attempts). `done` is the plan's word for work in the base.
- Each has three marks. `critic`: none, running, open findings, clean. `tests`: none, red, green, skipped (with who and why; never counts as green). `security`: not needed, open, clean. A mark made on an older commit counts as none.
- The run is `finished`, `paused` or `unconverged`, and `handed over` for a run beside the lead. Never call a train finished when the result does not.
- `swarm-train.mjs report --state <state>` writes `report.md` and `report.json` in the state folder: start, end and findings per forest and critic, how many were real, files asked for outside the path lists, red tests by cause per join, and the number of remote runs.

## Publication

The workflow never pushes, publishes or merges to a protected branch. Root does, under `doctrine:git-publication`:

1. First prove every platform this computer can, for example Linux in a container. The rest is in `unproven`.
2. Push the train and open **one** pull request per repository that lists the forests and node IDs. In a repository with release trains it is the release branch, or goes into the open one.
3. A red run: collect all failing jobs, `doctrine:triage-ci`, one repair, a delta critic, an auditor for security files, one push. A repair makes a new head and so one more run. Rerun failed jobs alone only for flakes and dead runners. Record each run with `mark remote <repo>-<n> --state <state> --sha <sha>` and report the number.

**Remote CI at joins (swarm only).** Pass `remoteChecks: true`. While the run works, root repeats `next-join --state <state> --after <n> --wait 540`, pushes that commit to the train's draft pull request, cancels the superseded run, and records it: `mark remote <repo>-<n> --state <state> --sha <sha> --file <JSON { failures: [{ test, signature, cause }] }>`. When not every job ran to its end (cancelled or partly run), add `--partial yes`: its failures are repaired, and it ends no earlier failure. The next join takes each run once, and its failures are repaired. `needsRemoteRun` names repairs that only a later remote run can prove. Push no joined state that shows `securityPending`: it holds security code or a security repair without an audit, an open finding of an auditor, or a forest whose critic has not finished.

**"Then ship it"** covers push, merge and release only for the project the owner said it about, under the ordinary release gates. Without it the run ends with a finished, reviewed train.

## What a swarm train suspends

| Suspended inside the train | Replaced by, until |
|---|---|
| One pull request per forest; draft PR by the implementer | the train's one pull request |
| The critic gate per forest before its merge | the rolling critic, then the seam and security reviews of the train |
| Attack-first review and hand merge before a security forest joins a train | the audit that covers the head before any push; the merger merges until then |
| The same implementer and critic for a forest's repairs | batch repairs, until the train's pull request is open |
| Merge evidence and checks per forest | the join's test run on the train head |
| CI-first: no local suites | the join's runs, under a lease |
| At most 32 nodes per release train | the size of this train; the next ordinary train has the limit again |

**Never suspended:** the security review before anything leaves the machine, permissions, protected branches, publishing authority, the hardware lease, test strictness and private-data rules. Work outside the train keeps the ordinary rules at all times.

## Hosts without a workflow runner

Root does the same by hand with the same tables: build-only briefs as soon as the parents are built, a critic at each hand-back, repairs in batches, one merger at a time, the marker script, the seam and security reviews, and the account of every forest.
