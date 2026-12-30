# Workflow scripts

Role: root. Lane: claude. Load when: running, porting, adding or replaying a built-in workflow script.

`.claude-plugin/plugin.json` registers [workflow scripts](../workflows). The [swarm skill](../skills/swarm/SKILL.md) governs routing and size.

## Running

- Run `/doctrine:<name>` or call the Workflow tool by name. Pass JSON objects and arrays directly as `args`.
- Claude Code recognizes `ultracode` and `/effort ultracode`. See the [opt-in rules](#procedure-workflows).
- Use `doctrine:<profile>`. State push and draft PR rules in worker briefs and keep host guards. Root handles readiness and merges.
- Follow [task admission](../skills/dispatch/pool.md) and [machine load rules](../skills/swarm/SKILL.md#machine-load).
- Runs return a structured value and ID. Resume with the same script, args and `resumeFromRunId` (never a [train](../skills/swarm/train.md#result-and-record)).

| Script | Main args | Returns |
| ------ | --------- | ------- |
| `swarm-review` | `repos`, optional `partitions`, `budget`, `known`, `report`, `tier` | coverage, per-partition counts, confirmed findings, PR-sized fix nodes |
| `review-changes` | `repo`, `range`, optional `brief`, `dimensions`, `tier`, `gate`, improvement and small-diff options | Verdict, confirmed findings, improvement advice and coverage. Small-diff self-checks return `mergeGate: false`. For PRs, returns a recorded-critic handoff. |
| `implement-node` | Node or [chains](#chains-of-nodes) | Implementation, review and root handoff |
| `review-fix` | `findings` or `reportPaths`, `repos`, optional `writers`, `maxWriters`, `ownedElsewhere`, `branchPrefix`, `notes`, `noBuilds`, `ceiling`, `tier` | nodes (finding ids, commit, status), skipped with reasons, handed to root; `pushed: false` |
| `swarm-roadmap` | `plan` or `nodes`, `zerg`, `tier` ([launch](../skills/swarm/launch.md)) | status, forest states, counts, trains, open, next |
| `research` | `question`, optional `context`, `modalities`, `depth`, `report`, `tier`, `blindCritic`, `record` | cited answer, confidence, claims, gaps, coverage; with `blindCritic` (tiers 2 and 3), a second critic's disagreements are added to gaps, never voted on; with `record`, a paper-research record (goal, prompt, methods, dates, sources, limitations) built in code |
| `innovate` | `problem`, optional `context`, `lenses`, `ideas`, `tier` | lenses, tiered ideas, synthesis, next steps |
| `debug-failure` | `symptom`, optional `expected`, `repro`, `repo`, `oldRev`, `newRev`, `incident`, `hypotheses`, `ceiling`, `models`, `tier` | cause, confidence, causal chain, evidence, rejected hypotheses, repair proposal, regression (fails on old, passes on new), incident record draft, unresolved; `pushed: false` |
| `fix-round` | PR, branch, base, head, conflict or CI evidence, preflight and slot assignment. For PRs use root-supplied `classification` with the exact head. | Stale, failed or rerun outcome, or an explicit handoff for evidence collection, classification review or a fix by the recorded pair. |
| `capture-rule` | `rule`, `repo`, optional `memoryIndex`, `base`, `ceiling`, `replaces`, `branch`, `tier` | class, target paths, branch, commit, version slot, replaced locators, contradictions, memory line; `pushed: false` |
| `triage-ci` | `checks` (name, os, log or logPath or url), optional `repo`, `pr`, `register`, `tier` | classified checks, cause groups with proposed routes |
| `pr-backlog-sweep` | `repos` (name, slug, base, path), optional `prs`, `mode` (`backlog` or `deps`), `register`, `securityLabels`, `actRehearsals` (repo, n, head, passed), `ceiling`, `tier` | per-PR class, evidence, action (including `act-fallback`) and `after` chain; close candidates; owner decisions; unverified; `pushed: false` |
| `validate-queue` | `branches` (repo, ref, commands, os, label, head, worktree, rustCommands, nonRustCommands), optional `runId`, `leaseWaitMin`, `cores`, `onTimeout`, `cleanup`, `worktreeRoot`, `tier` | per-branch command exits and status (`pass`, `fail`, `unverified`), `relyOnCi`, `worktreesLeft`; `pushed: false` |
| `roadmap-sync` | `plan`, `worktree`, `snapshot`, optional `repo`, `repos`, `stale`, `addRows`, `rowFormat`, `ceiling`, `tier` | Read-only proposal. [Root applies and commits locally](plan-tool.md#canonical-roadmap). Markdown tables only: a live plan uses `plan.mjs sync` |
| `release-gates` | `packages` (name, repo, version, tag, branch, dependsOn, changelog, pins, dryRun, intended, install, smoke), optional `mode` (`pre` or `post`), `cores`, `leaseWaitMin`, `ceiling`, `tier` | one row per gate and package (`pass`, `fail`, `unverified`, each with evidence), per-package `ready`, critic advice for unverified rows, `published: false`, `pushed: false`; gate 5 and the tag push stay root |
| `inspect-media` | `artifacts` (path, kind, optional ranges and `visualOnly`), `acceptance`, optional `revision`, `deliverable`, `capabilities`, `batch`, `ceiling`, `tier` | per-item verdicts (`pass`, `fail`, `unable`) with locators, coverage, `transcriptOnly`, `verified`, `unverified`; `pushed: false` |
| `shepherd-local` | `session` or `start` (`env`, `profile`, `model`, `prompt`), optional `worktree`, `folders`, `maxTurns`, `ceiling`, `tier` | outcome, commit and `claimsVerified`, `escalated` (each with its reason; escalate-only, `answered` stays empty), `loopSuspected`; `pushed: false` |
| `digest-links` | `links`, optional `records` (`link`, `decision`, `reason`), `roadmap`, `ceiling`, `tier` | per link: `transcript`, `verdict` (`adopt`, `watch`, `reject` or `unverified-from-title`), `fit`, `reason`, `priorRejection` and `watchEntry` when they apply, `evidence` from a research child for a real technique; `unverified` with reasons (tier 1 digests the first link, and the rest are listed); `pushed: false` |
| `memory-prune` | `memoryDir` (absolute path, its `MEMORY.md` index lists the entries), optional `ceiling`, `tier` | per entry one disposition: `keep`, `update` (with `correction`), `delete`, each with `evidence`; `unchecked` with reasons (a failed batch, or entries beyond the tier's batches); `contradictions` (ids of entries in one batch); `verified`; `pushed: false`; `problem` on an early return. Writes nothing; root applies every change |
| `migrate` | `transform` in the active repository, optional `ceiling`, `tier`, `agentBudget` (1 for a single preselected tier 1 child unit) | `partitions` with writer reports and validation, `remaining` file sets, `integration`, `verified`, `problem`, `pushed: false`. Tier 1 combines validation with critique. The one-agent child returns unverified for parent validation |
| `upgrade-deps` | `bumps` (one version change or coupled group per string), optional `ceiling`, `tier` | `notes`, writer `reports`, `validation`, `remaining`, `verified`, `problem`, `pushed: false`. Calls `doctrine:migrate` once. Tier 1 checks only the first bump |
| `plan-check` | `mode` (`pickup`, `gate` or `consolidate`), optional `plan`, `table`, `acceptance`, `nodes`, `goals`, `repos`, `docs`, `repo`, `scope`, `close`, `previous`, `recordedConflict`, `ceiling`, `tier` | pickup: ready set, blocked, waiting, critical path, stale rows; gate: graph problems or findings/`records` after a critic; consolidate: draft, merged plans, aliases, conflicts; writes nothing |
| `land-chain` | `repo`, `chain` (pr or branch, worktree, optional `standalone: true` for a confirmed unpublished branch), optional `base`, `slots` (name, file, pattern, kind), `order`, `wave`, `securityBoundary`, `checks`, `noBuilds`, `maxRounds`, `fixRound`, `ceiling`, `tier` | merge order, slot allocations with the derived files they touch, per-PR resolved head and rounds, remaining, clean and blocked PRs, verify table; `pushed: false` |
| `walk-journeys` | `target`, `revision`, optional `repo`, `journeysDir`, `diff`, `journeys`, `variants`, `principles`, `accounts`, `externalEffects`, `noBuilds`, `update`, `ceiling`, `tier` | per journey: result and per-step verdicts with evidence; findings; journey text edits when `update` is set; unverified (external-effect steps are listed, not run); `pushed: false` |
| `salvage-leaf` | `worktree`, `task`, `preserveDir`, optional `resultFile`, `goals`, `acceptance`, `expectedHead`, `leafStopped`, `ceiling`, `models`, `tier` | `preserved` (first; the diff is written outside the worktree), cause and who classified it, `writerStopped`, `replacementBrief` (null unless preserved), `safeToTransfer`; `pushed: false` |
| `security-assess` | `mode` (`review` or `vet-tooling`), `repo` or `components` (name, path, kind, boundary), optional `scope`, `authorizedTargets`, `securityBoundary`, `ceiling`, `models`, `tier` | threat model, findings with two-lens status, a verdict and evidence locators per component, coverage, `notRun`; `pushed: false` |

### Single-node handoff

After implementation, a failed critic call or missing findings list returns `resume-pr-review` with branch, worktree, commit and any draft PR. Root resumes that head with the same critic.

`bind-reviewed-pair` needs an explicit empty findings list and passing checks from the brief, or the implementer's own passing checks if none were requested. A clean review with missing or failing checks returns `verify-acceptance`. Open findings go to `triage-pr-findings`.

### Visual-only video inspection

For `artifacts[].visualOnly`, follow the [video preflight](../skills/media-analysis/video.md#preflight-for-visual-only-inspection). Match one video, the returned revision, and any Select revision.

### Chains of nodes

Independent chains run in parallel.

```json
{"repoKey":"org/app","baseSha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","chains":[
  [{"id":"A","brief":"Add a check.","branch":"node/a","worktree":"/t/a"}]]}
```

A fix round's new implementer is a `handover` transition.

Root binds canonical targets and actual `owners`. Resubmit each `checkpoint` with its triage or verified `transition`. Three accepted reviews in one defect class stop its chain. Mark unstarted successors `start` on replay.

Under a writer cap, pass `repoKey` (`owner/repository`) to `implement-node` or `fix-round`.

For `review-changes`, supply the PR, exact base and head SHAs, three-dot range and any `currentHead`. Root verifies both revisions first.

One-shot reviews wait for recorded `owners` and verified `completion` (branch, worktree, revisions) from root. `handoffOnly` or `owners` enable root dispatch and composites forward them. Resume by run ID. See [PR lifecycle](../skills/git-publication/SKILL.md#feature-pr-lifecycle).

Triage uses PR, failed SHA and head branch. Triage every failing `release/` head. The recorded pair and distinct train-wide fixer handle the aggregate. Keep each `checkId` or exact name, OS and log locator from diagnosis to confirmation. Duplicate identities stay unresolved. Backlog keys are `owner/repo#PR`. For independent implementation and review outside a PR, set `standalone: true` in `fix-round`.

Resume a landing chain with `continuations` by unit (worktree, reviewed base and head, original slots). Verify both commits before publication.

Resume rule capture with `checkpoint` (target, version, checks), identifying its claim by `ownPr` (URL or `owner/repo#number`) or `headRepository` plus branch. Keep same-named fork and ambiguous claims.

## Procedure workflows

Routine procedures need no trigger unless the user opts out. Feature swarms need one. User `CLAUDE.md` can override this default.

- Procedure workflows are the scripts a prose owner runs as a routine step. The library includes `capture-rule`, `debug-failure`, `digest-links`, `fix-round`, `implement-node`, `inspect-media`, `land-chain`, `memory-prune`, `migrate`, `plan-check`, `pr-backlog-sweep`, `release-gates`, `review-changes`, `review-fix`, `roadmap-sync`, `salvage-leaf`, `security-assess`, `shepherd-local`, `triage-ci`, `upgrade-deps`, `validate-queue`, `walk-journeys`. Owners link their scripts first, retain policy and supply fallback steps when the runner is absent.
- Feature swarms (`swarm-review`, `swarm-roadmap`, `research`, `innovate`) tackle broad or open tasks when the owner uses a trigger or names the swarm. See the [swarm skill](../skills/swarm/SKILL.md).
- Root owns findings, owner decisions, push, readiness, merge, tag, publishing, memory edits and the model ceiling. The authorized initial implementer may publish its own feature draft.
- Tier: `tier` is 1 to 3 (default 2); tier 1 caps a run at 3 agents, children included ([intensity ladder](../skills/swarm/SKILL.md#intensity-ladder)).
- Models: each stage sets `model` and `effort` in `agent(..., { model, effort })` at the minimum capable tier: Economy for explorers, validators and extraction; Specialist for implementers, debuggers, critics, documenters and navigators; Frontier only for a security-boundary auditor, a hard architect stage, or after a recorded capability gap ([model and effort](../skills/dispatch/model-and-effort.md)). Model names come from `args.models`, with the host's names as defaults, never from a profile name. Every `agent()` call in a shipped script must pass `model`, and the docs checker (rule 16) fails a call without one, so no stage inherits root's model.
- Root sets `args.ceiling` to `light`, `balanced` or `heavy`. A stage above it uses the ceiling and logs that.
- Nesting: one level under Claude Code. A composite workflow calls at most one child through `workflow()`, and a composite is never itself a child. Under the Imperium runtime a workflow may nest up to 5 levels, as script nesting only: each level is still a script stage, never a manager agent that decides scope. `swarm-roadmap` calls `implement-node`, so no workflow calls it; root runs a needed composite afterwards.
- Registration files are append-only. Adding a workflow adds lines and never reorders or rewrites an existing one: `.claude-plugin/plugin.json` (`workflows`), `scripts/doc-map.json`, the table above, the [swarm library](../skills/swarm/SKILL.md#workflow-library) and the dry-run cases in `tests/check-docs/workflow-scripts.mjs`. Concurrent PRs then conflict only on the same line. The skills index names each workflow from its meta. Add procedure names to its procedure list and the list above.

## Offline fixture replay

Root pins a trusted case and revision. The implementer supplies reference and incomplete controls with fixed corpus, grader and configuration. See [shared validation](validation.md#shared-validation-rules).

Match the tier 1 golden plan read and verify that `plan-check` pickup uses the fixture table. Reject missing, incompatible, extra or out-of-scope events without live fallback.

Use supplied, sanitized traces only. Receipts state fixture coverage and bind revision, trace, artifact and gate-result digests. Leave unknown provenance unverified. Record acceptance and read-back separately. Retry or repair the authorized read-only verifier before reconsidering an accepted write.

## Adding a script

- Begin with `export const meta = { name, description, whenToUse, phases }` as a pure literal: no variables, calls, spreads or template interpolation. `name` equals the file stem; `phases` lists every title used by `phase()` calls and `phase:` agent options, and nothing else.
- Plain JavaScript with the script API only: `agent`, `parallel`, `pipeline`, `phase`, `log`, `workflow`, `args`, `budget`. No `import`, `require`, `Date.now()`, `Math.random()` or argless `new Date()` (they break resume).
- Every `agentType` is a `doctrine:<agent>` literal (or a ternary of two) with a file in `agents/`.
- Document args and the return shape in a header comment; return structured results with honest coverage; never merge, mark a PR ready or rerun CI; only a script that runs an implementer pushes, and only that implementer's own feature branch as a draft PR.
- Add the script to `plugin.json` `workflows` and a `reference` entry to `scripts/doc-map.json`. `node scripts/check-docs.mjs` enforces all of this (rule 16).
