# Worker pool proposals

Role: root. Lane: core. Load when using a pursued goal's check-in to find work for free worker slots.

In the foreground, collect with the active session, goal and an explicit root-authored facts file.

```text
node scripts/pursue-checkin.mjs collect --session root-session --goal release-goal --data-dir <absolute-state-dir> --pool-json <absolute-facts-file>
node scripts/pursue-checkin.mjs report --session root-session --data-dir <absolute-state-dir>
```

Examples in this page are illustrative and have not been run. The collector reads the goal file and its
saved check results. A goal that has changed since its checks ran, has completed, or lacks a valid file
does not yield offers. The pool collector reads local files and does not execute goal checks. A report
reads the saved snapshot alone. The pool section withholds offers when its facts are older than two
minutes, its clock is ahead, or the report marks the snapshot stale.

## Root facts file

Set the following fields from current evidence in one observation. The example has one pending node
with completed dependencies, one current worker attached to an open pull request, and one free slot
when the ledger permits releasing a worker that waits solely on CI.

```json
{
  "schema": "doctrine-pursue-pool/1",
  "complete": true,
  "session": "root-session",
  "goal": { "id": "release-goal", "active": true },
  "observedAt": 1797854400000,
  "plan": {
    "directory": "/absolute/path/to/authorized-plan",
    "authorized": true,
    "revision": "<64 lower-case hexadecimal characters from plan revision>",
    "repos": [{ "name": "app", "repo": "example/app" }],
    "candidates": [
      {
        "node": "APP-2",
        "class": "feature",
        "writes": [{ "repo": "example/app", "path": "src/next" }],
        "profile": "implementer",
        "model": "approved-model",
        "pr": null
      }
    ]
  },
  "pool": {
    "host": "host-id",
    "cap": 1,
    "writerCap": null,
    "claudeUsagePct": null,
    "eligible": [
      {
        "node": "APP-2",
        "slot": "slot-1",
        "profile": "implementer",
        "model": "approved-model",
        "available": true,
        "provider": "other",
        "local": null
      }
    ]
  },
  "coveredRepos": ["example/app"],
  "workers": [
    {
      "id": "worker-1",
      "parent": "another-root",
      "stage": "waiting",
      "node": "APP-1",
      "pr": "example/app#17",
      "prRole": "author",
      "wait": "ci-only",
      "poolSlot": true,
      "writes": [{ "repo": "example/app", "path": "src/current" }]
    }
  ],
  "pulls": [
    {
      "id": "example/app#17", "state": "open", "train": false, "ci": "pending", "catchUp": "clear",
      "writes": [{ "repo": "example/app", "path": "src/current" }]
    }
  ]
}
```

- Record the epoch millisecond of the oldest observation in this envelope. Set **complete** only after
  verifying the active goal's authorized plan, candidate bounds, work reservations, live workers,
  slot caps, model eligibility, open pull requests and catch-up state. For partial evidence leave
  **complete** false. The check-in's other source rows do not stand in for this attestation.
- Get the **revision** with `plan revision --plan <directory>`. List only authorized candidate IDs,
  in priority order. Cleared dispatches come first, followed by proposals if slots remain.
  The keeper preserves candidate order within each group. Use `feature` or `maintenance` for
  the verified classification. Use the plan's
  repository aliases in **repos**. Use `pr: null` when there is no current pull request for the
  candidate. Include the state of all pull request references on each candidate node even if closed.
  The collector recomputes readiness using the plan store and graph under a short plan lock.
- Each write reservation uses a lower-case `owner/repository` and an exact lower-case, slash-delimited
  repository-relative path. File and directory prefixes overlap. Resolve aliases, linked paths and
  platform-specific spellings before recording reservations. Use `.` for the entire repository when
  its write scope is broad, no path is set in the plan, or the plan uses a pattern. Unknown plan
  aliases, mismatched repositories and insufficient scope require a proposal. The keeper checks
  declared plan paths and uses the actual root reservation for conflict checks.
- **coveredRepos** lists the repositories where root reconciled all open pull requests and scoped
  writes. Include the goal's full catch-up scope, all candidate and worker repositories, and each
  repository referenced by a listed pull request. The fact set includes all open pull requests in
  scope and any closed references needed by the plan. `ci` is `pending` or `other`. Set
  `train: true` for a release-train pull request. Set `catchUp`
  to `needed` when a pull request requires action before new features, and to `clear` when root
  verified it has no such outstanding work. Each open pull request supplies its write reservations
  in that repository. Closed or merged rows use `other`, `clear` and an empty write list.
- Include each current **worker** once by stable ID, including workers under other parents that can
  hold a slot or a reservation, plus recorded idle workers with verified open PR roles. A worker's
  stage is `pending`, `active`, `resuming`, `waiting` or `idle`.
  Use `node: null` when there is no node join. For a PR join use role `author`, `critic` or
  `train-implementer`. The last role requires a train PR. PR roles have one distinct worker each.
  Use `pr: null` and `prRole: null` when there is no PR join. Working authors and train implementers supply
  reservations for the joined repository. Confirmed non-writers, including critics, use
  `writes: []`. Use `poolSlot: false` for workers outside the supplied host cap that still need their
  write reservations counted. Set `wait: "ci-only"` only when the joined open pull request has
  pending CI and root verified CI is the only outstanding step. Otherwise use `wait: null`.
  Use `stage: "idle"` only for an author, critic or train fixer that root has verified stopped and
  reusable, with an authoritative role binding to an open PR. Record `poolSlot: false`,
  `wait: null` and `writes: []`. The open PR continues to reserve its write paths. Silence,
  missing observations and CI waits do not establish an idle binding.
- Supply **cap** and **writerCap** from applicable host or explicit owner task limits. Use zero
  when the corresponding limit prevents new work and `null` when that limit does not apply.
  Follow [task admission](../dispatch/pool.md). For each eligible tuple, set
  `available: true` only after verifying the exact host, profile, model, capability, permissions
  and remaining capacity for the exact node assignment. Use the same `slot` ID for assignments
  competing for the same capacity. Each available slot can yield one dispatch suggestion.
  Use short IDs for the profile, model and slot.
  A provider subject to `usage.claudeImplementerMaxPct` uses `provider: "claude"` and the current
  percentage in `claudeUsagePct`. Use `other` for other providers. For local assignments provide
  `local: {"environment":"environment-id","locks":["gpu","vram"]}` with confirmed environment and
  leases. Use `local: null` for a hosted assignment.
- The facts file is capped at 128 KiB. Supply a bounded plan
  directory. The plan loader accepts at most 2,048 directory entries, 128 KiB per plan file, and
  16 MiB total. The plan directory and JSON files must be regular local directory entries.

## Decision inputs

The keeper reads the [ledger and question queue](ledger.md) under the same state directory as the
goal. Both must exist for offers. An initialized empty queue is
`{"schema":"doctrine-ledger/1","questions":[]}`. The keeper reads but does not advance that queue.
A queued, surfaced or blocking question that names the node or a plan alias blocks its dispatch.

The supported owner policy keys are listed here. Store typed values in the ledger's `policy`
object. A rule uses no scope, `all`, `feature`, `maintenance` or `security-boundary` for
applicability. Corrections supersede their earlier entry. A scoped `overrides` list can override
earlier applicable claims for the same policy key. Historical entries marked `active: false`
have no policy or supersession effect. Conflicting applicable claims or unsupported
pool rules require an owner decision. Free-form answers and quotes never become pool policy.
A ledger containing only historical rows leaves pool offers unavailable.

| Key | Value |
| --- | --- |
| `pool.keepAtCap` | Boolean. An explicit true is required for dispatch suggestions. |
| `pool.ciWaitHoldsSlot` | Boolean. An explicit false releases a verified sole-CI worker's slot. Its write paths stay reserved while it may resume. |
| `pool.prsBeforeFeatures` | Boolean. An explicit true makes features wait for catch-up work. Feature suggestions require an explicit value. |
| `pool.featuresAfter` | ID of the required review node, such as `REVIEW-2`. Every new implementer suggestion requires an applicable rule and a completed review, including maintenance work. |
| `usage.claudeImplementerMaxPct` | Percentage from 0 to 100. Covered assignments require an applicable rule and a known reading below it. |
| `local.environment` | Required environment ID. Every local assignment requires an applicable rule and a matching environment. |
| `local.requireLocks` | List of required lock IDs. Every local assignment requires an applicable rule and evidence of each listed lock. |

For example, these are typed policy fields on an owner entry, using the example's plan gate.

```json
{
  "id": "OWNER-POOL",
  "kind": "owner",
  "policy": {
    "pool.keepAtCap": true,
    "pool.ciWaitHoldsSlot": false,
    "pool.prsBeforeFeatures": true,
    "pool.featuresAfter": "REVIEW-2"
  },
  "supersedes": null
}
```

A per-repository writer cap applies when the owner sets `implementers_per_repo` in the owner overrides. Work is offered across distinct eligible reservations. For catch-up on a component
pull request, the report identifies its joined author. For train-wide catch-up, it identifies the
separate fixer joined to the train pull request. If there is no observed implementer, or several
open pull requests with no selected one, root checks existing ownership before appointing anyone.
Follow-ups preserve current reservations and do not allocate a new slot. Existing-worker reuse
remains visible while the review rule blocks new workers. Before resuming an idle worker, root
verifies that it still holds the recorded role and rechecks current admission, including capacity,
eligibility, write reservations and permissions.

## Acting on a report

A `dispatch` line suggests an assignment for root to verify. A `propose` line gives the reason root
needs an owner decision or more evidence. Before any action, root rechecks the session, goal,
freshness, host eligibility, PR joins, live workers and write conflicts. Recheck the exact plan
directory with `plan ready --plan <directory> --if-revision <reported-revision>`. If the revision
changed or the node is absent from the ready set, collect fresh evidence before proceeding.
Apply the normal [dispatch rules](../dispatch/SKILL.md). The keeper never starts, resumes or
modifies a worker, answers a question, approves a tool permission, or edits the plan.
