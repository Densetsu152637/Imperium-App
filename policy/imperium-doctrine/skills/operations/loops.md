# Long-running loops

Role: shared. Lane: core. Load when: running repeated fix-and-check, retry or polling iterations.

Apply the [operations shared rules](SKILL.md#shared-rules).

- Before the first iteration, state an observable exit (for example "the suite exits 0") and the actual task, execution, ownership and safety limits. Checkpoint and report at the first limit. Capture a baseline when success depends on comparison and record a rollback point and recovery procedure before risking consequential state.
- Keep a per-iteration ledger with the action ID, iteration number, change made, check run, result and failure signature. Record new evidence and the discriminating check when a hypothesis changes.
- If the same failure recurs without a new hypothesis, stop the affected action at the [repeated failure trigger](../recovery/stalls.md#stuck-triggers) and ask how to proceed only if a decision is needed. Apply permission and safety stops immediately, and keep the existing [recovery retry limit](../recovery/stalls.md#stalls-and-recovery). Continue independent actions within their own authorizations and limits.
- List the side effects the loop may cause (files, branches, services) before starting; any other side effect stops the loop.
- Poll with a wait between checks, not a tight loop, and prefer a completion notification where the host offers one.
- At every stop (exit, limit, failure or cancellation), apply [process cleanup](../../AGENTS.md#process-cleanup).

## Task-local resumption

1. Assign a fresh run ID to each new launch. In the current brief, bind each action ID to an operation, an exact record key (namespace plus stable ID), the responsible operator and role, and the allowed scope and side effects. Record dependencies, the exit condition and the actual limits for the run. Resolve records by key inside the authorized scope. Use display labels only after lookup to describe the selected record.
2. At a stop or before handing off, preserve the run ID, action binding, brief revision, limits and iteration ledger together. Assign and save a pending-write ID before attempting a write. Keep that ID for the same write across interruption and authorized retries. Checkpoint the last completed effect and its evidence locator, the next pending action and its remaining evidence. Record ambiguous outcomes as pending verification. A planned or attempted effect cannot advance the completed checkpoint.
3. Compare the saved binding and limits to the current brief and authority before any resumed action. Confirm the named operator is available and authorized for the specific operation and key. A reader cannot take over a write. If the binding, scope or operator changes, or authority cannot be confirmed, [hold the dependent action](../recovery/stalls.md#resume-dependencies) until the authorized owner resolves it. Independent actions with current authority can continue.
4. With authorized read access, inspect the current record and reconcile it with the last verified effect before acting. Verify the exact record and expected result using a receipt or audit entry tied to the saved run and pending-write IDs. Close a verified write without replaying it. If the effect is absent, retry only when the existing authority, preconditions and limits still allow it. Hold an ambiguous or conflicting effect for resolution. Keep the ledger and retry count across interruptions.

This procedure runs within the current task. Recurring maintenance requires separate scheduling authorization with a named owner and stop control. Each authorized run still has its own exit, scope and limits.

### Worked example

A fixture set has three records. Both records labelled “Intake” have ID `R17`, one in `north` and one in `south`. The assigned writer can edit only `north/R17`. A separate reader can verify `north/R18`. The exit requires a readback of `north/R17` at revision 4 with status `reviewed`, plus a completed check of `north/R18`. Revision 3 is the starting precondition for the edit.

The edit was interrupted after its write was attempted. This is the saved checkpoint before recovery. The fixture session closes at 10:15 UTC, even if retry attempts remain.

```json
{
  "brief": "fixture-review@1",
  "run": "fixture-run-02",
  "action": "review-intake",
  "operation": "set-status",
  "key": ["north", "R17"],
  "operator": "case-writer",
  "role": "writer",
  "scope": [["north", "R17"]],
  "limits": { "resumeBefore": "2030-01-15T10:15:00Z", "identicalFailures": 3 },
  "lastCompleted": { "effect": "read-status", "revision": 3, "evidence": "fixture/north/R17@3" },
  "pending": { "write": "status-01", "status": "reviewed", "revision": 4, "evidence": "readback" },
  "ledger": [{ "iteration": 1, "operation": "set-status", "write": "status-01", "outcome": "unknown" }]
}
```

- If an authorized read finds revision 4 with the expected status and finds a receipt for run fixture-run-02 and pending write status-01, record the readback and close the edit. If revision 3 and its preconditions still hold, the named writer can apply the edit and verify the resulting revision. `south/R17` stays outside this action.
- If the writer is absent, preserve the pending edit and let the reader check `north/R18` independently. Changing the edit scope to `south/R17` requires an updated brief from the authorized owner.
- If a permitted edit attempt fails three times for the same reason without a new hypothesis, retain all three entries and pause the edit. Save and reload the ledger when interrupted. A receipt from another run leaves the write unresolved even when the action ID, status and revision match.
