# Decision ledger and question queue

Role: root. Lane: core. Load when: the owner answers a question during a pursued goal, a brief or recovery needs the owner's recorded decisions, or an open question should be raised at a check-in.

The ledger (`doctrine-ledger/1`) records the owner's decisions append-only. The question queue keeps an open question from repeating every turn.

## Ledger entry

`{ id, date, kind, topic, rule, quote, quoteVerbatim, source, supersedes }`, one JSON object per line.
Entries can include typed policy or reference an override key, as appropriate.

- An owner answer has `kind: owner` and `quoteVerbatim: true`; its `quote` is the owner's exact text, whitespace included, and root never edits it. `pursue answer <id> "<text>"` writes it with today's date.
- A correction is a new entry whose `supersedes` names the old id; the old entry stays. `kind: root` marks a root decision.
- `pursue ledger list --brief <topic>` prints actionable entries for a brief or recovery checkpoint, excluding inactive and superseded rows.
- An owner decision that a Doctrine override key already encodes is not restated here: the entry points at the key, and the value is read from the overrides file when used.

## Opt-in historical import

Use a private local UTF-8 JSON file of at most 128 KiB.

| Host | Command |
| --- | --- |
| Codex, Claude Code, Antigravity and generic packages | `node scripts/pursue-ledger.mjs seed --data-dir <absolute path> --file <absolute path>` |
| Claude Code or a source checkout with existing Pursue state | `node scripts/pursue.mjs ledger seed --file <absolute path>` |

Use native absolute local paths. Pass the same state directory you use with Pursue check-in
as `--data-dir`. The portable command requires this argument explicitly and writes to
`pursue/ledger.jsonl` inside that directory. The Claude command uses its existing state resolution.

The accepted envelope is
`{ "schema": "doctrine-ledger-seed/1", "mode": "historical", "entries": [...] }`.
Supply each historical ID from `D-OWN-001` through `D-OWN-016` exactly once, in any order.
Each row is an owner entry with a UTC calendar date, a boolean `quoteVerbatim`,
`supersedes: null`, and `active: false`. Override records use an `override` string naming
the existing key. Policy records use their typed `policy` fields. Prose-only records omit both.
The security-boundary row has `scope: "security-boundary"` and the one-element
`overrides: ["D-OWN-007"]` array.

The CLI validates the entire batch and checks all IDs before appending. An identical existing
entry is skipped. A conflicting row rejects the batch. A repeat of the same import adds zero
entries without rewriting the ledger. Import output contains counts or bounded diagnostics.
Keep the source file and raw `pursue ledger list` output private. Repository replays use synthetic
records.

Historical rows are audit records. They are omitted from brief context, have no supersession or
pool-policy effect, and leave the local override file untouched.

## Private lane handoff

Prepare a private JSON handoff from the supplied sanitized snapshots for the two assigned
sessions and root's task-to-lane mapping. Select only the tasks and events needed for the handoff,
preserving in-scope unresolved references. Record the selection and whether the result is
complete or partial. Omit free text, transcript content, secrets and host paths. Keep the file
outside live Pursue state, repositories and published artifacts.

Use the stable session and task IDs together as the task key, and the session and event IDs
together as the event key. Join each task to its named lane and each event to its referenced
task. Do not join by display name or infer a lane from an event. Treat missing or conflicting
mapping as unknown. Keep an event whose named task is absent, with its original reference and
an orphan result. A lane or a task ID missing from the evidence stays unknown.

Set a single UTC handoff time and record the freshness window used. For each task, event and
lease observation, calculate its age in seconds from its own source observation time. Keep
any valid source timestamp, including a future one. Use a null age and unknown freshness for
absent, invalid or future times. An old event stays stale, including when its task has a fresh
observation. Keep freshness and reference status in separate fields.

Use the ordinary snapshot's lease section only for session-scoped status and resources at
collection. To populate a task's lease observation, require separate authorized evidence
with the matching session and task IDs and its own valid observation time. Carry a supplied
valid expiry as `expires_at` and compare it with the handoff time. Record freshness and
expiry independently because a fresh observation may show an expired lease. Missing or conflicting
task links, unavailable observation times and omitted expiry must leave the corresponding
details unknown. A session collection time or an absent reservation does not fill those fields.

For example, select both tasks from sessions `west` and `east` and the two related event
records for a check-in at 10:05 UTC. Root supplies only the `west/A` lane mapping. The
synthetic result below uses a 120-second window. A separately supplied `west/A` lease
observation includes an expiry. The `east` snapshot has no task-linked lease evidence.
Event `e18` names a task missing from the supplied evidence.

```json
{
  "as_of": "2030-01-15T10:05:00Z",
  "max_age_seconds": 120,
  "scope": { "sessions": ["west", "east"], "complete": false },
  "tasks": [
    { "session": "west", "task": "A", "lane": "build", "lane_status": "known", "observed_at": "2030-01-15T10:04:50Z", "age_seconds": 10, "freshness": "current", "lease": { "observed_at": "2030-01-15T10:04:55Z", "age_seconds": 5, "freshness": "current", "expires_at": "2030-01-15T10:04:58Z", "expiry": "expired" } },
    { "session": "east", "task": "B", "lane": null, "lane_status": "unknown", "observed_at": "2030-01-15T10:04:40Z", "age_seconds": 20, "freshness": "current", "lease": { "observed_at": null, "age_seconds": null, "freshness": "unknown", "expires_at": null, "expiry": "unknown" } }
  ],
  "events": [
    { "session": "east", "event": "e17", "task": "B", "lane": null, "reference": "matched", "observed_at": "2030-01-15T10:01:00Z", "age_seconds": 240, "freshness": "stale" },
    { "session": "east", "event": "e18", "task": "C", "lane": null, "reference": "orphan", "observed_at": null, "age_seconds": null, "freshness": "unknown" }
  ]
}
```

Read the saved file with a separate JSON parser. Check row counts, unique keys, joins, the
declared selection and ages against the inputs. If a row is missing, duplicated or made fresh
by the export time, correct the handoff and read it back again. Partial coverage remains
explicit. The file is advisory evidence for root's [check-in](check-in.md#reconcile-parallel-assignments).

## Question queue

Question: `{ id, askedAt, text, blocks, state, surfacedCount }`.

1. `pursue question add --id <id> --text "<text>" [--blocks <node ids>]` queues it (`queued`).
2. The next `pursue question checkin` surfaces it once (`surfaced`, count 1). Later check-ins print nothing for it.
3. A check-in given `--blocked <id>` (work is blocked on that question) surfaces it once more (`blocking`, count 2). A further blocked event for it prints nothing; a blocked event for an unknown id is an error.
4. `pursue answer` appends the ledger entry and marks it `answered`. An answered question is never surfaced again.
   If the append succeeds and the queue update fails, rerun the answer with the same text to
   finish marking the question while preserving the original entry and date.

Raise a question to the owner only when a check-in prints it. Do not ask it again in other turns.

## Safety

The queue and ledger only record and report. Nothing here approves, merges or answers a permission prompt for the user, and a malformed queue or ledger is an error, never an assumed answer.

Ledger and queue mutations share the `pursue/.ledger.lock` directory. If a terminated process
leaves it behind, wait for any running writer and verify no mutation is in progress before
removing the empty lock directory and retrying.
