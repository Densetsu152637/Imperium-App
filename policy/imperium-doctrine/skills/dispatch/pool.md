# Agent pool

Role: root. Lane: core. Load when: scheduling parallel work, before each spawn, or when a spawn is denied for usage.

Parallel workers and task admission. See [host adapters](../../guides/host-adapters.md#telemetry-and-usage) for telemetry and controls.

## Cap

- Doctrine imposes no ceiling on parallel workers. Dispatch as many workers as there are ready independent tasks that can run concurrently.
- Check dependencies, write ownership and worktree admission, available host capacity, explicit owner concurrency limits and resources that the task actually needs. Report which constraint is binding when work must queue. A lower limit delays new starts and resumes while current work finishes.
- Each pull request has one assigned implementer and one independent critic. Admit concurrent writers in a repository when their write scopes and shared resources are disjoint. Serialize overlapping work or assign it to the same writer. Honor any [explicit owner override](../../guides/owner-overrides.md). A [swarm train](../swarm/train.md#what-a-swarm-train-suspends) suspends the pair per forest until its pull request is open.
- Honor an explicit cap in chat or the owner's configured `Subagent peak: N` in [`local-paths/plan.md`](../../local-paths/README.md). These settings bound concurrently running assignments. Use the chat setting when both are present.
- Use telemetry to report usage and trigger [end-of-week cleanup](usage.md#end-of-week-cleanup). Unknown telemetry, usage forecasts and pace estimates leave dispatch width unchanged. Honor the host's usage gate.
- <a id="local-agents"></a>Local agent leases and environment: root acquires the `gpu` and `vram` leases (or `cpu` and `ram` for CPU inference) under [shared hardware tests](../ci-and-hardware/SKILL.md#shared-hardware-tests) before it starts a local agent, holds them for the whole run and releases them after the run ends, failure and cancellation included. It starts every local agent in the environment the user designates for local agents, never another.
- Local agent permissions: root vets each permission request from a local agent it started and answers it itself. It allows only what the brief's envelope covers (the paths and commands the brief assigns), denies everything else, and escalates to the user anything consequential: external effects, irreversible steps, secrets, or a change to a security boundary. Read-only briefs allow reads only. The mechanical fixer below can commit its scoped work. A pre-approved envelope passed at session start, where the harness supports one, only settles requests root would have allowed; it never widens the envelope, and the harness's safety floor and deny rules still apply.
- Local agent limits: an agent has no step cap; root watches it for repetition (the same calls and results) and steers or stops it, instead of restarting a capped agent with smaller pieces. Before starting one, check the free VRAM or memory against the model's need (the owner may be using the GPU); if short, queue the work and do not start. Treat a small local model's report as leads, and verify every locator, quoted line and claimed result before use.

## Local implementer lane

In the Aedile lane a local model implements and a hosted critic or validator accepts. It may implement only a [mechanical fix](#local-mechanical-fixer); features, refactors, design and Frontier-trigger work stay hosted. The lane trial (`scripts/aedile-trial.mjs` and its procedure; Claude Code package only) is the falsifier: without a 40% first-try pass rate on five merged-PR cases the lane stays so, and only the owner widens it, by changing this text. The trial is measurement, not lane work: its local model may implement the cases in history-free trees under the same leases, permission vetting and flagged-model exclusion; nothing from them is merged.

## Local mechanical fixer

Until the local implementer trial is measured, the editing lane is limited to mechanical fixes. A local leaf may apply a fully specified, accepted fix of about ten changed lines or fewer when it owns the fix and its paths are clear under [worktree admission](../worktrees/SKILL.md#parallel-work-and-worktrees):

- Give it the file and line, relevant excerpt, verbatim minimal fix, named check and an owned worktree. Apply the same ownership and explicit owner controls as for hosted writers.
- Require an approved model with an eligible safety status, a host-supported scoped permission envelope for that leaf and a profile that receives Doctrine instructions. A model flagged by AUTO-NOABLIT is ineligible as an implementer lane model, with no override here: one the model listing flags, or with `abliterated`, `abliteration`, `uncensored`, `heretic`, `refusal-removed`, `no-refusal` or `unfiltered` in its name, metadata or card. If eligibility or support is unknown, use the hosted implementer.
- Under Imperium, start the leaf with the Imperium MCP `start_session` in the environment the user designates for local agents, hold its [leases](#local-agents) for the whole run and vet its [permission requests](#local-agents).
- The fixer applies the exact change, runs the named check, commits locally and returns the result. Send scope changes and additional findings back to root. Frontier-trigger work stays hosted.
- Accept only with green tests and a hosted critic or validator reviewing the actual diff. Root handles integration and publication. A failed or unavailable local attempt falls back once to the hosted tier; never retry it locally.

## Staging and reuse

- Start every ready assignment that passes admission. Queue work only behind a concrete host, owner, dependency, ownership or resource constraint. When that constraint clears, start the next eligible work. Wait for completion notifications where available.
- On every hand-back, reconcile reservations and dispatch newly eligible work. Keep the ready queue in the checkpoint and record what blocks each deferred assignment.
- An assignment waiting solely for hosted CI holds no running worker slot once its worker is idle. Its pull request still reserves its write scope through the handoff.
- Prefer reusing a finished leaf for related follow-ups over a cold start; a forest's implementer is reused for its follow-ups within the [tool-call limit](../../workflows/AGENTS.leaf.md#tool-call-limit), along with its assigned critic (`doctrine:review-gates`, Fix routing; `doctrine:git-publication`, Feature PR lifecycle). An idle reusable leaf holds no slot; reuse takes one while it runs.
- When a spawn is denied for usage, root tells the user once that the usage gate is closed, keeps the assignment queued, lets running leaves finish, and never works around the denial. Root resumes staging when spawns succeed again.
