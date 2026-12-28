# Completion reserve replay vectors

The **finish_reserve** integration test is an offline reference for atomic admission. Synthetic ticks and
receipts provide all scheduling inputs. The model assumes the host can enforce dispatch controls, identify
the origin of each receipt and define the immutable approval subjects. Production guarantees require
separate validation of those host controls.

## Replay format

Each file is UTF-8 with LF line endings and starts with
**finish-reserve/3 finish-reserve vectors-3 SCENARIO**. The first three fields give the schema,
task and revision. Verify the SHA-256 of the entire file against **SHA256SUMS** before replaying it.
Each event ID is scoped by task and revision and begins with its scenario. Subject and physical attempt
IDs are scoped by task, revision and scenario. Each physical attempt permits at most one dispatch.
A receipt names the attempt, its leaf and its dispatch event. A transfer explicitly names the distinct
retry attempt and the stable subject it will use.

Blank lines have no meaning. Setup rows precede events.

- **node ID PARENT CAPS SLOTS DEADLINE** creates a ledger. Parents precede children. Use **-** for the
  root parent or an unset cap. Slots count active physical holds and reserve capacity for uncovered
  requirements. Deadlines are absolute ticks.
- **required ID NODE CHECKS PROMPT ANSWER** declares a requirement. The three additive forecasts cover
  downstream checks, prompt growth and answer space. Use **?** for an unknown forecast part.
- **subject ID NODE REQUIREMENT PERMISSION FORECAST_TARGET CEILING TAIL_TICKS** declares the frozen
  host authorization. Use **-** for an absent requirement and **- - -** when the subject has no forecast
  target. Permission is **open** or **approval**. An optional forecast producer declares the target,
  its downstream additive ceiling and the maximum ticks needed to finish the affected review after
  producer settlement. Use **?** for an unknown ceiling or tail bound.
- **event ID TICK ACTION ARGS | VERDICT EPOCH** applies an ordered event. Ticks never move backward. The
  verdict and epoch to the right of the pipe are the hand-worked expected results.

An additive vector lists tokens, cost, steps, model calls and tool calls in that order. Amounts and forecasts
accept **0** for the all-zero vector. A timing vector lists queue, approval, execution and settlement duration
bounds. Admission computes consecutive absolute phase cutoffs. When time advances past a cutoff, the model
expires proven-unsent queue or approval holds before processing the next action. It keeps sent holds and
their slots until receipt, including after a missed settlement cutoff.

A requirement is covered only while an eligible attempt holds its entire current forecast. Draining or
invalidated attempts still hold their original resources. Their requirement needs its full forecast and a
slot for a later replacement. An increased or unknown forecast invalidates an inadequate sent review, even
if the bound later shrinks. Optional admission requires a complete forecast on every enclosing ledger.

Grant and dispatch project a producer's own hold on its path and a replacement reserve on the target's
path. The replacement reserve uses the greater of each current forecast amount and its declared ceiling.
It consumes its own slot while an older review still holds one. A shared ancestor sees both projected
charges once. The target's deadline must cover the replacement tail after the later of the producer's
settlement cutoff and the cutoffs of prior reviews still holding that requirement. A prior review that
has already missed its settlement cutoff prevents optional production until it reconciles.
The reserve exists from grant through settlement or proven-unsent release, so a sibling cannot consume
it while the producer is queued or pending approval. A producer with an unknown envelope is refused.

| Action | Arguments |
| --- | --- |
| grant | Attempt, subject, amount, durations or **?**, control |
| queue | Attempt |
| approval | Attempt, **allow** or **deny** |
| extend | Attempt, replacement amount |
| send, cancel, missing | Attempt |
| receipt | Attempt, node, dispatch event, execution finish tick, actual amount, **success**, **failed** or **retry** |
| receipt-forecast | Receipt arguments, followed by target requirement, checks, prompt, answer |
| transfer | Attempt, node, dispatch event, execution finish tick, actual amount, next attempt, next subject, next hold |
| forecast | Requirement, checks, prompt, answer |
| ledger | Node |
| finish | No arguments |

The **grant** controls are **guarded**, **unguarded** and **unsupported**. Ending queueing starts the
frozen subject's approval if required. A denial persists for that subject through subsequent grants and
transfers. Explicit withdrawal discards either late answer and preserves other attempts on the subject.
A late allow cannot revive an expired hold. An alternative subject must have its own authorization in setup.

An **extend** event can grow an unsent hold without changing call counts or cutoffs. **send** rechecks
current forecasts. Dispatch of a forecast producer marks its target's prompt bound unknown. An independent
**forecast** event for that target returns **forecast-pending** until the producer settles. The producer's bound receipt can
install a new or explicitly unknown forecast in the settlement transaction. With no complete update,
the forecast stays incomplete and the ceiling stays reserved for uncovered completion. Waiting
siblings observe that state with the release. A reported requirement above the producer's declared
ceiling records a breach, including when a later forecast resolves its unknown bound.

Cancellation releases proven-unsent work and leaves dispatched work draining. **missing** keeps its hold
and slot until the receipt arrives. Duplicate receipts leave accounting and the epoch intact. A transfer
settles a retry receipt and tries to hold its successor on the same path in one event. If the successor
is denied, the actual charge settles and the requirement stays uncovered.

The **ledger** verdict lists spent, held and uncovered additive vectors, followed by active slot count,
uncovered slot count and unknown requirement count. Slashes delimit those fields. Settlement, release and
independent forecast changes advance the epoch. A clock event first publishes one release epoch if it
expires any unsent holds. Settlement publishes its own epoch after the actual charge, forecast update and
any replacement hold are committed. A late or oversized charge counts in full and records a breach.

## Schedules

- **headroom** checks the 100-token boundary, each additive resource and ancestor totals.
- **growth** installs the tool's new forecast before releasing it. **growth-unknown** keeps an
  unreported bound unknown and preserves its reserved ceiling.
- **producer-peer-first** charges the sibling before a producer competes for the remaining cap.
  **producer-first** reserves a fitting replacement before sibling dispatch and protects it even when
  the producer reports exactly the original forecast.
- **producer-target** checks a separate target ancestor's cap and deadline. **producer-slot** isolates
  that ancestor's replacement slot limit and lets the original review finish. **producer-recheck**
  rejects a queued producer after the target forecast grows.
- **producer-overrun** exceeds the declared ceiling in a later forecast. **producer-receipt-overrun**
  exceeds it by one token in the receipt, checks that a duplicate preserves the single charge, and
  refuses the next optional grant.
- **producer-deadline** places the prior review before the producer grant and between its grant and
  dispatch. **producer-drain-fit** settles the prior review at tick 20 and the replacement at its
  exact tick-28 deadline. **producer-drain-overdue** keeps the old hold after its promised cutoff
  and denies an optional producer while that hold still blocks replacement.
- **draining** and **reforecast** place an optional sibling's dispatch between an invalidation and its
  receipt, then settle both lanes and admit the replacement review.
- **approvals** retries a denied subject under a fresh attempt and through a transfer, then exercises
  permission for a separately authorized alternative. **withdrawal** discards a late denial and a
  late allow while concurrent and subsequent attempts at the same subject run normally.
- **receipts** reorders settlements, misbinds receipts and races cancellation across dispatch.
- **deadlines** exercises all phase cutoffs and a guarded 20,000-step run with no step cap. **expiry**
  frees a queue and a pending approval without either callback. The required review settles on time.
- **retry-before** and **retry-after** place the sibling on opposite sides of the atomic transfer under a
  1,200-token cap. The two settled sends cost 400 and 600 tokens. **retry-overrun** debits 1,250 and
  leaves the requirement incomplete. **retry-unprotected** omits the retry obligation, letting a sibling
  consume the gap and prevent retry.
