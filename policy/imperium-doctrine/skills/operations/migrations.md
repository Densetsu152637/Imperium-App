# Migrations at scale

Role: shared. Lane: core. Load when: executing a codemod across many files or packages, or planning, rehearsing or executing a database schema, data backfill or ORM persistence migration.

Apply the [operations shared rules](SKILL.md#shared-rules). Design questions (compatibility classes, expand/migrate/contract, schema changes) belong to [architecture](../architecture/SKILL.md#contracts-and-persistence); write the plan with the [migration plan template](../../templates/migration-plan.md).

For a mechanical file change, run `workflow migrate`. If no runner is available or execution is not permitted, follow the steps below.

1. Make the change a script (codemod, structural search-and-replace or generator) committed with the change, so the same input reproduces the same output. Hand edits are for the residue the script cannot handle, listed by path.
2. Before the first batch, add characterization tests for behavior the change must preserve where existing tests do not cover it.
3. Split the work into disjoint batches (by package, directory or file list) that share no files; parallel batches each run in their own worktree under skill `doctrine:worktrees`.
4. Check parity per batch: tests green, build and type checks clean, and any golden output or API surface diff unchanged except where intended.
5. The migration is complete only when a search for the old form returns zero remaining references, or each remaining one is listed with its reason.
6. Keep a compatibility shim only for consumers outside the assigned change (published API, other repositories, persisted data) or when the user asks; give it a removal condition and owner. Inside the change, adapt consumers directly under [coding standards](../coding/SKILL.md#apply-these-rules).

## Persisted data transitions

Use this procedure for database and ORM migrations. Record the compatibility contract and rollback points in the migration plan linked above. Inventory every writer and reader, including jobs, replicas and old versions still eligible for rollback. Use the project's existing migration tooling and target-engine fixtures. Follow the operations shared rules for approvals and rollback points.

### Deployment and recovery order

Rehearse **Expand → Backfill → Cut over → Contract** as separate deployable steps. Record each candidate revision, the target engine and version, migration ID, expected compatibility and checks for promotion. Exercise both the oldest supported and candidate application versions while both forms exist.

1. **Expand.** Add the new form without removing or changing what old clients require. Test the actual DDL against representative data and set a lock and runtime budget before applying it. Deploy a write path that keeps both forms consistent for every active writer, including older writers through an existing compatibility path if needed. Hold backfill until writes that can bypass that path are retired or covered. Keep the old form authoritative.
2. **Backfill.** Scan bounded batches in stable key order. Apply each change only if the new value still needs initialization, and protect the update from concurrent changes to the source. Commit the batch and its checkpoint together when they share a transaction. If checkpointing is separate, advance it only after commit and make a replay safe. Store the last committed key with the migration ID and source range. Compare values by key and record missing, mismatched and duplicate rows. Interrupt the hosted fixture before commit and again after commit but before acknowledgement. Restart with the durable checkpoint and verify no keys were missed and no newer write was overwritten. If progress or the checkpoint cannot be reconciled, stop and inspect committed rows before resuming.
3. **Cut over.** Reconcile both forms at a consistent point and verify the new constraints and indexes are usable. Check the candidate read path, writes from both supported versions and replica catch-up. Move reads to the new form while both writes remain compatible. If a cutover check fails before the switch, hold. To reverse a completed switch, keep both write paths active and probe the old read path for records inserted or updated since cutover. When that check passes, switch readers back to the old form and verify those records through the old application. If any expected recent record is missing or differs, halt the rollback and use the recorded recovery plan.
4. **Contract.** Verify that no live or rollback consumer needs the old form. Require a restore drill for the supported recovery path and authority for destructive work. Remove the old path in a separate release. A rollback of the application alone cannot restore deleted data. After contract, follow the verified restore or forward-repair plan and recheck records written after the recovery point.

### Column rename rehearsal

Start with old values A and B at keys 1 and 2. Expand with an empty new column and backfill one key per transaction. Use the same migration ID and key range on resume.

| Observation | Decision | Evidence |
| --- | --- | --- |
| Key 2 interrupted before commit | Resume from committed key | Checkpoint 1. Key 2 is still empty. |
| Key 1 committed before the worker acknowledged it | Replay from stale checkpoint | A newer value A2 survives a retry of the stale value A. |
| Key 2 still empty | Hold cutover | Reconciliation reports key 2. |
| Both keys match and the new index is usable | Cut over | The new reader returns A2 and B. |
| After cutover, key 2 changes to B2 and key 3 is inserted with C | Roll back readers | The old reader returns A2, B2 and C. |
| The old read path omits the new key 3 | Hold rollback | Use the recorded recovery plan. |
| An old job still reads the old column | Hold contract | The old column remains usable. |
| The restore drill is missing | Hold contract | The old column remains usable. |
| No old consumer and the restore drill passed | Contract | The new reader still returns A2, B2 and C. |

### Recurring import recovery

1. Pin the source revision and stream, ordered offset range, record key and correction revision. Run prerequisites before dependents and record the last completed dependency. Treat an identical key and revision with identical content as a duplicate, quarantine conflicting content at the same revision, and replace the previous contribution for an accepted higher revision. Treat a lower revision as stale. Record rejected offsets and reasons under the job's existing error policy.
2. Stage a bounded batch under a stable publication ID for that stream, source revision and range. Preserve the previous consumer-visible export until the replacement is complete. Publish the export and checkpoint in one transaction where possible. Otherwise confirm durable publication by ID and read back the export before advancing the checkpoint. Serialize or fence concurrent attempts so an older batch cannot replace a newer published result.
3. After interruption, start from the last verified checkpoint for the pinned stream and revision. Match each durable receipt to its publication ID and exact source range. The first verified range must start at the next offset, and every subsequent range must follow immediately after the preceding verified range. For each range, read back the export identified by that receipt through the consumer entry point. Reconcile its keys, revisions, values and removals against the expected result from the pinned input and the preceding verified state. Account for filtered or rejected offsets under the job policy. Preserve verified receipts and their readback evidence for earlier ranges when several batches are involved. Advance only through the last contiguous, reconciled range. If coverage or readback is missing, publication lags the checkpoint, or rows differ, hold downstream work and recover from the last verified state. Reuse the publication ID when retrying an already published range. Keep duplicate and rejection counts, row-level differences and the recovery decision for the job owner.
4. Use the project's job runner against an approved disposable target. Interrupt before publication and again after publication but before checkpoint. Retry the same batch, deliver a late correction, and compare exported rows and totals with clean replay from the pinned source. Read the export through the [supported consumer pairs](../architecture/SKILL.md#mixed-version-export-contract). Record a synthetic rehearsal separately from observations through the deployed writer, store and reader. Keep unavailable combinations open.

#### Stock import rehearsal

Replay stream depot-scan at source revision feed-18 in offset order. The second delivery of K-04 revision 1 repeats the first. K-04 revision 2 is a late replacement for the same record.

| Offset | Item key | Revision | Units |
| --- | --- | --- | --- |
| 1 | K-04 | 1 | 8 |
| 2 | K-09 | 1 | 5 |
| 3 | K-04 | 1 | 8 |
| 4 | K-04 | 2 | 11 |

Publish through offset 1 before staging offset 2. An interruption while staging 2 leaves checkpoint 1 and only K-04 with 8 visible. Interrupt again after publishing 2 but before saving its checkpoint. Retry from 1 and verify the same publication, two rows and 13 units. The duplicate at 3 leaves 13 units. After 4, both clean and resumed runs should export K-04 with 11 and K-09 with 5, totaling 16. A checkpoint of 2 paired with a publication through 1 must block resume. A receipt covering only offset 4 cannot advance checkpoint 1 without verified publications covering offsets 2 and 3. If the receipt for offset 2 matches but readback returns K-04 with 7 and K-09 with 6, hold at 1 even though the total still equals 13.

### Engine evidence for DDL

- **PostgreSQL.** For a large index, confirm that `CREATE INDEX CONCURRENTLY` runs outside the migration framework's transaction block. Use the project's approved lock timeout and a blocking transaction in the target fixture to force a lock-budget breach. Record the timeout or cancellation and inspect the catalog. Hold promotion and keep the old access path if the budget was breached or the new index is invalid. Follow the approved cleanup procedure for any invalid index, remove the blocker, and require a valid retry within budget before promoting.
- **MySQL.** Check the server version and table definition against the exact change and require the supported online algorithm and lock level when the operation must avoid a copy or write outage. Verify the behavior under a concurrent transaction in the target fixture. Record metadata lock waits and replica lag separately, including at completion. If the requested operation is unsupported or either budget is exceeded, hold the change and revise the deployment plan. Do not silently fall back to a copying operation.

### Persistence adapter fixtures

Use the production adapter and migration revision against the supported engine in hosted project tests. Compare observations with the compatibility contract and record the commit or rollback boundary. A record-map rehearsal can exercise ordering and interruption, while on-engine tests establish transaction, locking and connection behavior.

- **JPA.** Keep the use case inside the service transaction and load required associations explicitly with a fetch join, entity graph or batching appropriate to the query. Clear the persistence context and capture query count for the actual list and association access at two parent counts with populated children. Force an exception configured to roll back after a flush and confirm from a fresh transaction that neither write survived. An unexpected query per parent or a surviving write blocks cutover.
- **Exposed.** Keep the existing DSL for set-based updates or DAO for entity lifecycle, and pass the service transaction through both reads and writes using the project's driver and transaction API. Keep entity access that requires the transaction inside it. Fail the second write after the first reaches the database. Verify in a fresh transaction that the first write rolled back, including when the two writes cross repository boundaries. A helper that opens an independent transaction and commits early fails this test.
- **MyBatis.** Use an explicit result map for a join whose column names or nested identity need disambiguation. In a successful read fixture, assert that two joined child rows materialize as one parent with two distinct children. Bind data values and review any dynamic identifier choices against a fixed mapping. In the rollback fixture, flush a valid write with `flushStatements()` in the owning transaction and confirm the flush succeeded. Queue a second write that violates a fixture constraint, require the second flush to fail, then roll back. Verify through a fresh session that the first write is absent.
- **Prisma.** Use the array form of `$transaction` for independent preconstructed operations and the interactive form for dependent operations that need an earlier result. Use the transaction client inside that callback and keep the callback short. Exercise the application's shared client and the deployment's supported connection lifecycle. Use a fresh marker for the rollback check. Observe the return of the failed transaction's own lease in pool telemetry, or occupy every slot except one in a bounded test pool before starting the transaction. Await an insert of the marker through the transaction client and confirm it succeeds before forcing the callback to fail. Verify from outside the failed transaction that the marker is absent. In the bounded-pool fixture, complete that read within the fixture deadline while the other slots remain occupied to show the last slot was reacquired. Release the fixture's leases after the check. For pagination, order by ascending sort value and ascending immutable unique ID. Carry both values in the cursor. Seed IDs 10 and 20 with the same early sort value and ID 30 with a later one. Use page size one, then compare the complete ordered IDs with 10, 20, 30.
