# Check-in snapshots

Role: root. Lane: core. Load when collecting or reading evidence for a pursued goal, or writing or answering a scheduled check-in prompt.

Run `node scripts/pursue-checkin.mjs collect --session <id> --data-dir <absolute path>` in the
foreground. Then run `node scripts/pursue-checkin.mjs report --session <id> --data-dir <absolute path>`.
Both commands need the same session and state directory. Use `--help` for the full CLI syntax.
A report opens the saved snapshot and shows the age of each source. Its header marks snapshots
older than 120 seconds as stale. Set a different display threshold with `report --max-age-sec`.

| Optional collector input | Observations |
| --- | --- |
| `--goal <id>` and optional `--goal-file <absolute path>` | The persisted goal check results and whether the goal file changed since they ran |
| `--repo <owner/name>` or `--github-json <absolute path>` | Open pull requests, their check status, and observed counts of queued and in-progress runs |
| `--claude-live-json <absolute path>` with `--claude-project <absolute path>` | Caller-confirmed active subagent IDs and their transcript times |
| `--imperium-json <absolute path>` | Session list metadata scoped by the caller |
| `--hardware-root <absolute path>` | Leases and live queue records for the exact session |
| `--pool-json <absolute path>` with `--goal <id>` | [Advisory worker pool offers](pool-keeper.md) from root facts, the pinned plan and owner decisions |
| `--backlog-json <absolute path>` with a GitHub queue source | [CI backlog proposals](ci-backlog.md) from verified run facts and active owner policy |

The collector also reads the session's report inbox for latest leaf verdict counts. Hardware Lock
uses its default home location when no root is supplied. Transcript metadata can be added when the
host publishes session-scoped transcripts. The file inputs are optional, and a missing, failed,
oversized or unsupported source appears as `unknown` with a fixed reason. Other sections still
render. A collection that commits a snapshot succeeds even when individual observations are
unknown. A report exits 1 when its snapshot cannot be loaded. Usage errors exit 2.

The silent-worker section uses a 20-minute threshold. `collect --silent-after-min` changes it.
Claude counts a worker only when a recent live list names it and its transcript was already old
when the list was observed. Without usable liveness evidence, old transcripts appear as candidates
in a separate section. Their modification times alone provide no running or completion state. An
Imperium session must be working and have a supplied last-turn time to count. An unavailable
liveness source makes the count partial or unknown. Leaf handbacks describe returned work.

## Scheduled check-in prompts

A scheduled check-in is one incoming message for the [request queue](../../workflows/AGENTS.root.md#request-queue), beside whatever arrived with it. Its output limit covers its own status line and nothing else. When writing such a prompt, open it with the queue step and scope the limit:

> Record every request received since the last turn in the work ledger and work the queue. For this check-in's status only: one line if nothing changed.

"Nothing changed" is true only when the queue holds no item that root can act on.

## Offline inputs

Supply absolute paths to local JSON files. Use export files prepared for the session. The reported
observation time is the export's `observed_at` (UTC ISO timestamp or Unix milliseconds), falling
back to file modification time. Preserve the original export time when copying an older sample.

- GitHub needs `repo` in `owner/name` form. Each optional key holds the corresponding list output.
  `pulls` holds rows with `number`, `isDraft`, `mergeable` and `statusCheckRollup`.
  `queued` and `in_progress` hold rows with `databaseId` and `status`. The backlog section also accepts
  `createdAt`, `workflowDatabaseId`, `number` and `headSha` for queued rows. Supply complete arrays up
  to 50 records per query or mark a partial queue export with `queued_complete: false`.
  A queued list of 51 records is treated as a lower bound. Omitted lists are unknown.
  Per-job failure signature classification
  is unknown because pull request status alone cannot establish a match.
- A Claude live list needs the exact `session_id`, `observed_at` and `live_agent_ids`, an array
  of up to 50 unique agent IDs. Supply the time when the IDs were confirmed active. The list is
  usable for two minutes after that observation. An empty list confirms zero observed live
  subagents. A missing, invalid or stale list leaves Claude liveness unknown.
- Imperium accepts `sessions`, an array of session list rows with `session_id`, `status`, and
  optionally `archived`. If the export also supplies `last_turn_at` (UTC ISO timestamp or Unix
  milliseconds) and `pending_permission_count` (a nonnegative integer), those values are shown.
  An ordinary session list leaves these two observations unknown. Use counts only for permissions.

## Artifact feedback at check-in

Before closing an explicitly opened artifact review, compare the current revision observed in the
authorized local artifact with the revision on each supplied review batch. Record the artifact
reference, batch ID, revision and observed delivery state in the check-in handoff. Inspect only
the batches for this review. For example, a batch for r17 with two undelivered comments is pending
while r17 is current. A batch for r17 when r18 is current is stale and needs a fresh decision.
If the current revision or delivery evidence is unavailable, record it as unknown and leave the
batch unresolved. Keep the feedback text in its existing review record.

For a user-requested retry of an existing transfer, compare the receipt with the original
immutable snapshot ID, artifact and revision, and transfer reference. A matching, confirmed receipt
resolves the pending batch once. Seeing the same receipt again means already reconciled. A new snapshot
or a different revision requires a fresh decision. If the receipt is missing, unreadable or disagrees
with the original transfer, leave delivery pending. Receipt comparison authorizes no resend.

## Checking a consequential loop exit

Use the [loop rules](../operations/loops.md) to bound each run. Check for the actual completion observation
using a [goal check](goal-file.md#verdict) where the loop already uses a pursued goal. Before relying on
the check, try a representative positive case and a negative case where the command exits successfully
but omits that observation. For example, a review command can exit zero without reporting a verified
revision. Keep the exit open if the checker accepts that case, or if evidence for the current run is
unknown. Checkpoint the affected loop on a governing task, execution, ownership or safety limit or a
[repeated failure trigger](../recovery/stalls.md#stuck-triggers). Keep independent authorized work moving.

Give the independent critic the revision and evidence locators, including the negative result,
through the existing [review brief](../review-gates/SKILL.md#critic-brief). The critic can verify the
revision, handoff state and rejected completion claim without opening the payload. The handoff and
observations grant no permission to send feedback or schedule another run.

## Reconcile parallel assignments

Use the current root assignment record and the two relevant check-in snapshots. Start with the
repository, worktree, task ID, assigned write paths and observation time for each task. Compare
task observations against the same check-in time, using the applicable freshness window.
An ordinary check-in's hardware section gives session-scoped status and resources at the
collection time. It carries no task key, per-lease observation time or expiry. An omitted
row gives no evidence of expiry. Lease evidence does not confer write ownership. To annotate a
particular task, require a separate lease record with an explicit session and task ID and its own
observation time. Carry an explicit expiry when supplied and keep unknown details unknown. Use the
[lane handoff rules](ledger.md#private-lane-handoff) to retain those distinctions in JSON.

To check for a direct source dependency, inspect the changed consumer at the recorded revision and
resolve its active import with the project's module rules. Compare the resolved module with the
other task's changed paths at its recorded revision. Record the consumer task, provider task,
source revision and file/line, and the resolved target. Keep the source observation separate from
ownership. A comment containing an import yields no edge. If either source is unavailable or the
module cannot be resolved, record an unknown edge. A stale status report alone leaves the current
edge unverified.

For example, at fixture revisions `r20` and `r21`, task `B` edits `docs/render.mjs` and task `A`
edits `lib/format.mjs`. Line 1 of the consumer is this illustrative source:

```js
import { format } from '../lib/format.mjs';
```

The write sets are disjoint and the source records a dependency from `B` to `A` at
`r20:docs/render.mjs:1`, targeting `r21:lib/format.mjs`. Record any stale task observation
or unavailable lease with the finding. If the edge affects integration, root can sequence the
dependent validation while the owners continue their authorized disjoint work.

### Recheck a proposed write

Immediately before the write, identify its repository, worktree and exact intended target.
Resolve relative paths, dot segments, filesystem case rules and any link or junction aliases
against the assigned worktree. For a new file, verify the existing parent and resolve the final
name under it. Compare the canonical target with current assignments, including directory
reservations. For a rename, check both endpoints separately. For a directory-wide operation,
also check the affected subtree for reservations inside it, including on both sides of a
directory rename. Hold the operation if its affected subtree cannot be resolved. If identity
cannot be established or a target leaves the assigned worktree, pause that write and give root
the unresolved path.

Hold an overlap and give root the proposed path, canonical target, task IDs and current assignment
revision. A stale assignment cannot clear a current conflict. If there is no current conflict
but the authoritative scope is missing, stale or contradictory, refresh it before allowing the
affected write. With current scope and an already authorized disjoint path, proceed independently.
These are manual or dry-run decisions under existing authority.

For example, root's current assignment adds `shared.txt` to task `A` while an older snapshot
still lists it under `B`. Hold `B`'s proposed edit to `notes/../shared.txt` after resolving it
to `shared.txt`. Its separately authorized edit to `notes/summary.txt` remains eligible. Give
root the overlap for reassignment or sequencing. If A instead owns `notes/shared.txt`, hold B's
rename from `notes` to `archive` even if B has both directory paths. The separately authorized
edit to `notes/summary.txt` remains eligible. For a private machine-readable record, follow
the [lane handoff procedure](ledger.md#private-lane-handoff).

## Ownership

Only the foreground collector updates a snapshot. It serializes writers for the same session and
publishes by atomic rename. The report can read the last committed version during collection. The
snapshot contains bounded metadata such as IDs, counts, and times. Collection leaves goal checks
and the question queue untouched. The optional worker pool section gives advisory offers based on
fresh evidence. Root rechecks the evidence and retains responsibility for every assignment.

## Host mechanics (Claude lane)

See [check-in command and transcript input](../../hooks/pursue.md#check-in-snapshots) for host
path resolution, and for the current state of automatic check-ins.
