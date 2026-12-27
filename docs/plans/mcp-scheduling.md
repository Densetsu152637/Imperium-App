# MCP-SCHED: hardware-aware admission for MCP-submitted work (design r1)

Task MCP-SCHED/design-r1, revised by plan-fix-r1. Read-only design against `feat/mcp-temporary-environments` (#518, stacked on #516; #518 holds protocol **0.110**). #517 (GPU-CLK) has no protocol change. This plan's wire changes are one minor bump, **0.111**, made in S3 after #518 merges (re-pin the number at S3 time if anything else lands first).

## 1. Requirement and current state

Owner: hammer the MCP server with requests and have them scheduled through Imperium's hardware-aware task scheduler.

Verified in source:

- `mcp_serve.rs::start_session` calls `session.create`, then `session.send` at once. Sessions created this way are ordinary **interactive** sessions: `SessionOptions.background` is false, so they rank equal to the user's, model calls use `Priority::Interactive`, and nothing paces them.
- The only pacing today is below the session. `imperium-api::Priority` and the local runtime queue calls per model slot and KV reservation, and `Background` calls wait while the load is `Saturated` and never evict a model an interactive session used within `interactive_hold_min`. `engine/agent/turn.rs::yield_to_user` pauses a `background` session at a step boundary while the load is not `Quiet`.
- `core/scheduler.rs` is a cron/`every`/`at` runner. It starts a new session per run and has `prefer_quiet`, `max_defer` and `RunNow`. It has no admission by capacity, no fairness, no turn-level queue, and its pieces are private to it, apart from `engine::{RunNow, wait_for_quiet}`.
- `load.rs` classifies Quiet/Busy/Saturated from the user's sessions, local-model slots and queue, swaps and CPU/RAM. It counts background sessions but not queued work.
- `session.create` is cheap (a record, plus worktrees when `worktree` is set). Only turns cost GPU, context and tool processes.
- Per-session `Inboxes` (`engine/queue.rs`, `message_queued`) already FIFO messages sent to a busy session. They are not a cross-session queue.
- Caller keys (#516) are per session, minted for the creating connection, and the digest persists in `.meta.json`. There is no stable caller identity across sessions or reconnects (connections reconnect and may arrive over TCP).

Failure today, with N sessions on one 16 GB GPU: N sessions each hold context and tool processes, and N turns post model calls at once. For a single resident model they serialise on 1-2 slots (they hold their position in the runtime queue but also hold everything else). For several models, calls alternate FIFO and **swap-thrash** the GPU. There is no queued state, no per-caller bound, and nothing keeps the user's own sessions ahead of them (the user's sessions are the same class).

## 2. Decision

Add a **turn admission gate** in the daemon, below the RPC and above the model-call queue. A session turn needs a **permit** to run. Permits come from per-model **lanes** whose size derives from model residency and hardware. The queue is fair across callers, work-conserving, ranked below interactive work, and bounded. The MCP server only creates tickets (by creating sessions and sending messages) and reports their state.

Why this layer: the session turn is the unit that holds the expensive things (context, tools, a worktree, model slots). It is the only point where the daemon knows the session, its model and its origin at once, and a daemon-side gate sees every MCP server and the user's load. The model-call queue stays as the lower layer, unchanged.

### 2.1 Ranking

Three ranks. `Interactive` (the user's sessions) is never gated. It is counted against capacity, and when a permit frees, interactive work is considered first. `Deferrable` is MCP work (and later schedule and project-agent sessions). Deferrable sessions use `Priority::Background` for model calls and `yield_to_user` at step boundaries, so a user turn that starts pauses them at the next step boundary (existing mechanism).

This needs a new `SessionOptions.deferrable` that is **orthogonal to `background`**. `background` also changes the prompt (a person is not reading, `is_attended` in `prompts.rs`); MCP callers do read replies and answer questions, so MCP sessions keep the interactive prompt. S2 adds `Session::class() -> Interactive | Deferrable | Background` and audits every consumer of the old flag (grep result, all must be decided in S2):

- `state/sessions.rs:12 working_sessions` (feeds `load.rs:162`) returns `(interactive, background, deferrable)`. `load.rs` treats `deferrable` as **its own class**: it never counts as a user turn, so N running MCP turns cannot make the load Busy and block the gate's own admission or pause its own turns (F1). It still counts toward CPU/RAM/queue pressure and gets the same CPU exemption as background work (`load.rs:49`). Test: N admitted MCP turns, no user turn, load stays Quiet.
- `rpc/sessions.rs:1143` (a person's message calls `release_run_now`) and the `resume_now` session action (`rpc/sessions.rs:915-919`, persisting `run_now` in meta at `state/sessions.rs:208`), plus `engine/status.rs:173` (`hold` is set for any `Paused` cause except UsageLimit, so a queued `Deferred` turn gets it) and `status.rs:252` (`resume_now` releases the permanent `RunNow` when `hold` is set): for a deferrable session all of these **promote the ticket and grant `YieldGrace`, and never touch `RunNow`**, and the gate is woken. For a running turn paused at a step boundary (`Paused{Load}`, `hold` set) there is no ticket to promote: `resume_now` grants `YieldGrace` to the permit it already holds. A connection holding only the caller key (no `peer::may_grant`) is refused. Test: `resume_now` on a queued MCP session promotes it, leaves `RunNow` unreleased, and a later user turn still pauses it; a caller-key connection is refused.
- `state.rs:1617` (session-list `background` flag): unchanged; the `deferrable` flag for the list is added in S3 with the other wire fields.
- `state/environments.rs:62` (busy check skips background) and `state/titles.rs:113` (no titles for background): deferrable sessions behave as interactive here (they have a reader).
- Engine: `is_attended` (prompt) stays true; `yield_to_user` and `Priority::Background` key off `deferrable || background`.

A person can promote a queued session: messaging it from a non-MCP client marks the ticket `promoted`, which makes it eligible at once (load check waived), still subject to lane capacity (the UI's "run now" in `admission.run_now`). MCP callers get no run-now, or the hammer would defeat the queue.

### 2.2 Lanes and concurrency (hardware derived)

A ticket's lane is the session's model resolved at enqueue time (a session may change model between turns).

- **Local lane** (local runtime model id): permits = `slots(model) + overlap`, where `slots` comes from the loaded status (`LoadedStatus.slots`) or the planned launch (`parallel`, default launch slots), and `overlap` (default 1, estimate) covers turns that are in tool execution and not holding a slot. The runtime's own slot and KV queue stays the bottom layer, so over-admitting by one is safe.
- **Resident set rule**: new trait method `LocalModels::placement(model) -> Option<Placement { vram_bytes, ram_bytes }>`, default `None`. The gate admits tickets from at most the set of local models that fit the VRAM budget together (`residency::refreshed_budget`) with the models already admitted or interactive-held. `None` means unknown, which is treated conservatively as "one local model at a time". That is also today's practical behaviour on the 5080, so the default needs no new measurements.
- **Swap avoidance**: among eligible tickets, prefer a lane whose model is resident or already admitted (batch the queue by model: "drain before swap"). A model that would evict a different model needs that model's lane idle (no permits held) and the interactive hold window (`interactive_hold_min`) to be over. A ticket waiting longer than `admission.swap_starvation_s` (default 600, estimate) takes priority over affinity, so a lone request for another model cannot wait forever.
- **Remote lane** (`<endpoint>:<model>` that is not local): permits = `admission.remote_per_endpoint` (default 4, estimate; rate limits and budgets still apply per call through `budgets::CallGate`).
- **Global cap**: `admission.max_running`, default derived as the sum of lane permits actually usable, clamped by a ceiling (default 8). The CPU-lane model (`CPU_LANE_SLOTS`) counts as its own lane.
- **Load**: no new deferrable ticket is admitted while the load is `Saturated`, or `Busy` (a user turn is running). Turns already admitted pause at step boundaries as today. Each ticket carries `max_defer` (default `admission.mcp_max_defer_s` = 900, decision D2). After it, the ticket's **admission-time** load check is waived and it is admitted when a lane has capacity, so a user chatting all day cannot starve MCP work forever. This is gate state on the ticket, **not** the session's `RunNow` (`engine/quiet.rs`; `RunNow::release` is a one-way flag and would make the session stop yielding for good, F2). A turn admitted by expiry or promotion gets a time-limited `YieldGrace { until }` on its permit (`admission.grace_s`, default 120, estimate): `yield_to_user` skips pausing while the grace lasts (Busy only: under `Saturated`, `Priority::Background` model calls still wait in the runtime, `supervisor.rs:2709`, so a grace turn may be slow but is bounded by the gate), so the turn makes progress, and then yields again at the next step boundary if the user is still working. A turn that pauses keeps its permit (it holds its context); admission of new deferrable tickets stays blocked while Busy. Test: a user turn starting after the grace still pauses the released turn.
- Subagents of an admitted turn run under the turn's permit. Their model calls still queue in the runtime. Accepted risk: fan-out above the lane slots only lengthens the runtime queue, it does not break the bound on sessions.

### 2.3 Ordering and fairness

State is one `Mutex<GateState>` plus `Notify` (cancel safe: dropping the `admit` future removes the ticket). The scheduling decision is a pure function `pick(&GateState, &Env) -> Option<TicketId>`, with `Env` carrying the load level, the lane capacities, the resident set and a clock, so it is unit-testable with fakes.

1. Resuming tickets first (a turn that released its permit while waiting for a permission answer or questions, see 2.5), oldest first.
2. Then **least-served origin first** among origins with an eligible ticket: the origin with the fewest permits held now, ties broken by the oldest head ticket. This is work conserving (one caller alone gets every permit) and fair under contention.
3. Within an origin, FIFO by the enqueue time of the message. A turn that starts from the same session's inbox keeps the **original message time** and a lane-affinity bonus, so a multi-message conversation is not sent to the back each turn.
4. Model affinity and swap rules (2.2) filter the candidates.

Origin = stable caller id. The MCP server generates a random id at process start and sends it on `session.create` (`admission.origin`) and on every `session.send` for that session. It is not a credential: forging another origin only moves your own work in the fair-share order. A caller that omits `admission` is interactive, as today. Schedules and project agents use `schedule:<id>` and `agent:<id>` when they adopt the gate (S6).

### 2.4 Backpressure

All counted per origin and in total, in memory.

| Limit | Default (estimate) | Counts |
|---|---|---|
| `admission.queue_max_per_origin` | 64 | queued + running turns |
| `admission.queue_max_total` | 256 | queued turns |
| `admission.max_open_sessions_per_origin` | 128 | sessions of the origin not archived (idle ones included, so `start_session` without a prompt is bounded too) |

Past a limit the daemon refuses `session.create` / `session.send` with JSON-RPC error `QUEUE_FULL` (new code in `imperium-protocol::errors`), `data: { scope: "origin"|"total"|"sessions", limit, queued, running, retry_after_s }`. `retry_after_s` is an estimate from the recent admission rate (`queued / max(rate, 1/60)`, clamped 1-300). The MCP tools map it to an error result with a structured `retry_after_s`, and the message says to wait or cancel. Nothing is partially created: the check runs before the session record and any temporary environment (a session refused after #518 made an environment sweeps it as the failed-create path already does).

### 2.5 Interactions

- **Permissions (#516)**: only an admitted turn can raise a permission request or questions. While a turn is blocked on one, it holds no permit: the engine releases it when the session enters `NeedsAttention` and re-enqueues as a *resuming* ticket after the answer, so a caller who is slow to answer does not stall a lane. `wait_for_turn` can therefore show `queued` again with `resuming: true`. Caller keys are untouched: the key is per session, `respond` is unchanged, and a queued session cannot have a pending request.
- **Temporary environments (#518)**: created at **enqueue** (inside `session.create`, as now), not at admission. The reply must carry `session_id`, `environment_id` and `folders` at once. The cost is bounded by `max_open_sessions_per_origin` and the record is cheap. `worktree: true` is the one expensive part (disk, git); it stays at create time and the cap bounds it (lazy worktree creation at admission is S6, decision D3). Cancelling or archiving a queued session that never ran frees its temporary environment through #518's last-session-archived sweep, so S3 must call the same archive path.
- **Budgets**: unchanged, checked per call. A `block` budget stops the turn after admission, and the permit frees.
- **Daemon restart**: **not persisted** (rationale below).

Persistence rationale: a running turn is already lost on a daemon restart (the session resumes idle from its journal), so the contract for MCP callers is already "reconnect and re-send". A persisted queue would need a second recovery path and replays of messages whose permission keys and environments may be gone. Instead: the session journal records the queued message (it does today as `message_queued`/turn request), the `Paused{cause: Deferred}` event (reason carries the position) marks it queued, and on resume a session whose last event is a queued turn with no `turn_started` reports to `wait_for_turn` as `outcome: "interrupted", reason: "daemon restarted while queued"`. The caller re-sends. This is parity with running turns and **needs verification in S2** (what resume does with an un-started turn today). If resume currently replays the turn, S2 aligns it with the interrupted contract. Revisit if callers ask for durable queues (alternative E).

### 2.6 Cancellation

`admission.cancel {session_id, ticket?}` removes queued tickets (the future's drop path), emits `TurnCancelled`-equivalent (existing `turn_failed{message:"cancelled before it started"}` is reused so no new event variant), and leaves the session idle. The MCP `stop_session` cancels queued tickets and stops a running turn; the new `cancel_turn` tool cancels only queued work of a session. MCP `notifications/cancelled` still only ends the wait (documented in docs/20). A dead caller (decision D4), detected daemon-side by connection liveness. The daemon already has a per-connection object with a `Drop` (`rpc.rs` `Connection`). A new `OriginLiveness` registry in `DaemonState` maps `origin -> {connection ids, detached_since}`. The connection records its origin on `admission.attach {origin}` (the MCP server calls it on every connect and reconnect, which `serve_reconnecting` in `mcp_serve.rs` already repeats) and on any create/send carrying `admission.origin`; `Connection::drop` removes it. When an origin has no connection, `detached_since` is stamped. The sweeper is a daemon task in `core/src/admission/liveness.rs` (every 60 s): an origin detached longer than `admission.orphan_ttl_s` (default 3600) has its tickets cancelled and its non-archived sessions archived, which frees their temporary environments via #518's sweep. A reattach clears the stamp. Persistence: S2 writes `deferrable` and `origin` into `.meta.json` at create (`state/create.rs` near :1177) and restores them next to `background`, `unattended` and `run_now` (`state/sessions.rs:118-128`); without this a resumed MCP session would come back interactive, ungated and not yielding. S2 test: after a restart, a session that was queued at restart (it resumes idle, "interrupted") and an idle MCP session are still deferrable and still count toward their origin's session cap. In S3, at daemon start after resume, the per-origin counts and `OriginLiveness` are seeded from the restored sessions: every origin found there counts as detached from start time, so the TTL covers a restart. S3 test: after a restart, those sessions are archived after the TTL with a fake clock. Caveat: a half-open TCP connection looks alive until the transport notices; the 1 h TTL tolerates that. Tests: drop the connection, advance a fake clock past the TTL, assert sweep; reattach before the TTL keeps the work.

## 3. Reuse versus new

Reuse: `Priority::Background` and the runtime's slot/KV queue; `LoadView` and `Load`; `engine::{RunNow, wait_for_quiet}`, `yield_to_user`, `PauseCause`/`Paused`/`Resumed` events, `max_defer` semantics and `DEFAULT_MAX_DEFER` naming; `DaemonState::working_sessions` (extended with the third class); local-runtime slots and VRAM through `LocalModels` (`slots_in_use`; `LoadedStatus` lives in `imperium-local::supervisor`, not the api crate); `residency::refreshed_budget` and the `interactive_hold_min` rule; the per-session `Inboxes`; `budgets::CallGate`; #516 caller keys; #518 temporary-environment sweep; the existing `LoadView::level()` (the gate adds no sampler; RAM/VRAM numbers for placement come from `LocalModels`/`residency`); `Connection` and its `Drop` (`rpc.rs`) for origin liveness.

New: `TurnGate` trait and `Permit` (imperium-api, so the engine can await like it does `LoadView`); the gate (imperium-core `admission/`); `LocalModels::placement`; `SessionOptions.deferrable` and `SessionConfig.gate`; `OriginLiveness`; `session.create`/`session.send` additive fields; `admission.status`/`cancel`/`run_now`; `QUEUE_FULL`; `[admission]` settings; MCP tool changes.

## 4. Interfaces

All changes below are **compatible** (additive: new optional fields, new methods, a new error code), one minor bump to **0.111** in S3 after #518 merges. No new enum variant: `PauseCause` is a wire enum without `serde(other)`, so adding `Admission` would break old clients; a queued turn reuses the existing `PauseCause::Deferred` ("work that has not started"), whose doc comment is widened in S3 (generated TS picks it up there). S2 therefore has no wire change.

Protocol (`imperium-protocol`, snapshots `snapshots/methods.txt`, generated TS in `packages/protocol/src/generated/`):

- `SessionCreateParams.admission: Option<AdmissionRequest { origin: String, max_defer_s: Option<u64> }>` (0.111). Present: the session is `deferrable`, counted under `origin`.
- `SessionSendResult.ticket: Option<TicketInfo { ticket, state: "queued"|"admitted", position, ahead, running, capacity, lane }>`.
- `Paused{cause: Deferred}` for a queued turn; `Paused.reason` states position at queue time, e.g. "queued: 3 ahead on model X". Live position is not journalled on each move (it would write O(N) events per admission); it comes from `admission.status`.
- Methods: `admission.attach {origin}` (liveness, 2.6); `admission.status {session_id?, origin?} -> AdmissionStatus { enabled, load, capacity, lanes[{lane, kind, permits, running, queued}], queued_total, running_total, origins[{origin, running, queued}], tickets[{ticket, session_id, state, position, enqueued_unix_ms, waiting_on}] }` where `waiting_on` is one of `capacity | load | model_swap | resuming | caller_quota`; `admission.cancel {session_id, ticket?}`; `admission.run_now {session_id}` (user surfaces only; refused for a connection that holds the session's caller key without the person check, i.e. `crate::peer::may_grant`).
- Error code `QUEUE_FULL` with the data above.
- Config: `[admission]` in `imperium-config` (enabled default true for deferrable sessions only, limits in 2.2/2.4).

MCP (`mcp_serve.rs`):

- `start_session`: sends `admission.origin`. Result gains `status` (`queued`|`running`|`idle`) and, when queued, `queue: {position, ahead, running, capacity, lane, waiting_on}`. It returns at once either way; `wait_timeout_s` still blocks as today.
- `send_message`: same `status`/`queue`.
- `wait_for_turn`: report gains `phase: queued|running|waiting_for_machine`, `queue{...}` while queued, `resuming`. A queued turn is non-final: the outcome stays `running` (the wait loop treats it as running; `analyze` maps a trailing `Paused{Deferred}` with an admission reason to `phase: queued`), and a timeout reports `status: "queued"` with the current position. `progressToken` notifications include one line per position change ("queued, 3 ahead, waiting on capacity"), rate limited by the existing `Progress` pacing.
- New tools: `queue_status` (own origin's tickets, lanes, capacity; read-only) and `cancel_turn {session_id}`.
- `QUEUE_FULL` becomes an error result with `retry_after_s`.
- Docs: docs/20-claude-harness.md and the tool descriptions say "hammering is supported: submit freely, poll or wait; refusals are explicit with a retry hint".

Compatibility: old MCP servers (no `admission`) keep interactive, ungated behaviour; old daemons ignore the unknown param (MCP server sees no `ticket` and reports `status` from the session status). Contract tests: protocol snapshot diff, TS generation diff, and a client-compat test that deserializes a 0.110 `session.create` reply.

## 5. Implementation nodes

Order matters. #516 and #518 both edit `core/src/state/sessions.rs`, and #518 also owns `mcp_serve.rs`, `rpc/sessions.rs`, `protocol/lib.rs` and `methods/export.rs`. Explicit edges: **S2 after #518 merges** (shared `state/sessions.rs`; S2 has no protocol change), **S3 and S4 after #518 merges** and S3 claims 0.111. S1 touches new files only and may start now.

| Node | Objective | Files | Depends on | Acceptance |
|---|---|---|---|---|
| S1 | Pure gate: types, `pick`, lanes, fairness, backpressure counters, cancel-safe `admit` future | new `crates/imperium-api/src/admission.rs` (trait `TurnGate`, `Permit`, `Placement`), new `crates/imperium-core/src/admission/{mod,policy,state}.rs`, `lib.rs` mod lines only | none (start now; no protocol, no `mcp_serve.rs`) | unit tests with fake load, clock and local view: least-served origin first; one caller gets all permits; FIFO within origin; swap avoidance and starvation guard; Busy/Saturated block admission; `max_defer` releases; cancel frees position; `QUEUE_FULL` at each limit; dropping `admit` leaves no ticket; resuming first |
| S2 | Engine integration and `deferrable` rank | `engine/src/{session,quiet}.rs`, `engine/src/agent/{turn,prompts}.rs`, `engine/src/lib.rs`, `core/src/state/{create,sessions,environments}.rs` (meta `deferrable`/`origin` write and restore), `core/src/{load,rpc/sessions}.rs` (`SessionOptions.deferrable`, `SessionConfig.gate`, `working_sessions` third class, `YieldGrace`), journal resume check | S1, **#518 merged** (no protocol change) | a deferrable session acquires a permit before step 1 and releases at turn end, error and cancel; releases while `NeedsAttention` and re-enqueues as resuming; model calls use `Priority::Background`; prompt stays interactive for MCP sessions; verifies and fixes resume of an un-started turn (2.5); N admitted deferrable turns leave load Quiet (F1); a turn admitted by `max_defer` expiry still pauses for a user turn after its grace (F2); queued turns pause as `Deferred`; no change for sessions without a gate |
| S3 | Daemon wiring, capacity, protocol 0.111, RPCs | `protocol/{lib,methods/export,methods/admission,errors,session}.rs`, `snapshots/methods.txt`, `packages/protocol/src/generated/**`, `core/src/rpc/{sessions,admission}.rs`, `core/src/admission/{capacity,liveness}.rs` (liveness: `OriginLiveness` in `rpc.rs` `Connection`, sweeper; reads `LoadView`, runtime status, `residency` budget), `imperium-api/src/local.rs` + `imperium-local` (`placement`), `imperium-config/src/settings.rs` (`[admission]`), `core/src/{state,main}.rs`, `docs/10-configuration.md`, docs/04 | S1, S2, **#518 merged** (0.110 held by #518; S3 claims 0.111) | RPC tests: create with `admission` returns queued/admitted `ticket`; `admission.status`/`cancel`/`run_now`; `QUEUE_FULL` with `retry_after_s`; refused create leaves no session or temporary environment; cancel of a never-run session lets #518 sweep its environment; capacity tests per lane against a fake runtime (1 local model with 2 slots admits 3; 2 models that do not fit admit one at a time; remote lane limit); protocol snapshot and TS generation current; orphan sweep per 2.6 with a fake clock, including `OriginLiveness` seeding and the post-restart TTL sweep; a pre-0.111 client round-trips |
| S4 | MCP surface | `crates/imperium-cli/src/mcp_serve.rs` (+ `mcp_serve/queue.rs`), `crates/imperium-cli/tests/mcp_serve.rs`, `docs/20-claude-harness.md` | S3, **#518 merged** | tool tests per 4: `start_session` returns `queued` at once with a queue block; `wait_for_turn` reports `phase: queued` then runs, and a timeout while queued is not an error; `queue_status`, `cancel_turn`, `stop_session` cancel queued work; `QUEUE_FULL` becomes an error result with `retry_after_s`; progress lines on position change |
| S5 | Load and fairness test, then (separately) a manual hardware run | new `crates/imperium-cli/tests/mcp_admission_load.rs` (fake local runtime with a slot counter), a manual checklist in docs/20 | S4 | see below |
| U1 | UI badge for queued/deferrable sessions in the session list (optional, judgement-level) | `apps/desktop/**` per docs/22-ui-design-principles.md | S3 | designed and reviewed against docs/22; not blocking |
| S6 | Follow-ups: schedules and project agents adopt the gate (`schedule:<id>`, `agent:<id>`); lazy worktree at admission; optional persisted queue | `core/src/{scheduler,project_agent,initiative}.rs`, `core/src/state/worktree_pane.rs` | S3 | separate plan; decisions D3/D5 |

**S5 acceptance (load test)**, runs in CI against the fake runtime, no real GPU:

- **Throughput and fairness run**: 4 origins submit 50 sessions each at once (200 sessions, 1 prompt each, so 50 in-flight turns per origin, under every cap: 64 per origin, 256 total, 128 sessions) against a fake local runtime with 1 model, 2 slots (capacity 3). Each origin sends a second prompt for a session only after its first turn finishes, so in-flight never exceeds 64. Asserts: every `start_session` returns within 1 s as `queued` or `running`; the fake runtime never sees more than `slots + overlap` concurrent turns (its counter); all turns finish; first admissions across origins are within +-1 permit of fair share; cancel 50 queued tickets: none runs, no permit leaks; a user session started mid-run gets its first model call within one permit release and deferrable turns pause at the next step boundary; N running deferrable turns keep load Quiet (F1); 2 models that cannot fit together: swaps <= model batches + starved tickets; `Saturated` blocks admission until `max_defer`, then admits, and a later user turn still pauses the turn after its grace (F2).
- **Cap runs (separate, small)**: the fake runtime is held at zero free permits so every turn stays queued and counts are exact; one origin fills 64 in-flight turns and the 65th gets `QUEUE_FULL{scope: origin}` with `retry_after_s > 0`; one origin opens 128 sessions and the 129th gets `scope: sessions`; 4 origins queue 64 each (256 total, none running) and a 5th origin's first turn is the 257th queued and gets `scope: total`.
- **Cleanup**: after each run no temporary environments, held permits, processes or worktrees remain, and daemon fds and memory are flat within a tolerance (repeat the run).
- **What this proves**: bounded concurrency, fairness, backpressure and no leaks of the gate logic against a fake runtime. It does not prove real GPU throughput, swap cost or load classification on hardware; that is the manual run below.
- Manual (RTX 5080, under the hardware lock, not CI): 50 mixed prompts through `imperium mcp-serve` against a loaded 7-14B model; record time to `queued` reply, p95 queue wait, GPU swaps (`load.swaps_last_min`), and the user's own session latency with and without the load. Mark the numbers as measured only after the run; the defaults in 2.2 and 2.4 are estimates until then.

## 6. Alternatives considered

- **A. Queue in the MCP server only (a semaphore in `mcp_serve`)**: rejected. It cannot see user load, residency or other MCP servers, so no global fairness; a queued request has no session id or status in the daemon (so no visible `queued` state to other clients); the queue dies with the process; and the daemon still has no ranking for the user's own work.
- **B. Turn each request into a one-shot `[[schedules]]` entry with `prefer_quiet`**: rejected. The scheduler starts a *new session* per run (no turn on an existing session, no steering, no permission interplay), is config and history-file based (history growth, no per-caller identity), waits for whole-machine quiet rather than capacity, and has no fairness or model affinity. Only its primitives (`RunNow`, `wait_for_quiet`, `max_defer`) are reused.
- **C. Mark MCP sessions `background` and rely on the model-call queue (no gate)**: rejected as the whole solution, kept as the lower layer (and as the first step in S2). It gives rank and yielding but not bounds: N sessions still hold contexts, tool processes and worktrees; calls for different models alternate and thrash; there is no queued state, cap or error to hammer against. This is also the baseline the load test compares with.
- **D. A single global concurrency number (like `initiative.max_concurrent`)**: rejected as the policy (hardware-blind: it is too wide for one GPU model and too narrow for cloud models), kept as the override `admission.max_running`.
- **E. Persisted queue (journal or database of tickets, replayed at start)**: rejected for now: parity with running turns says reconnect and re-send; replay complicates caller keys and temporary environments. Revisit if callers need durable batch submission.

## 7. Risks

- `placement` is new and unproven across runtimes; the default (`None` = one model at a time) is safe but under-uses a GPU with room for two small models. Measure in S5 manual run.
- `deferrable` vs `background` split touches the prompt and the session list; S2 must audit every `is_background()` use.
- Releasing the permit during `NeedsAttention` means an answered permission can queue again; callers see `queued` after answering (documented, tested).
- Default numbers (overlap 1, remote 4, caps 64/256/128, defer 900 s, starvation 600 s, orphan 3600 s) are estimates.

## 8. Open owner decisions

- D1: `deferrable` MCP sessions yield to the user's turns (pause at step boundary, as background does). Recommended yes, per the stated ranking. Say no if MCP work should only rank last at admission and never pause once running.
- D2: default `mcp_max_defer` (15 min recommended; schedules use 2 h; "never" starves MCP while the user works).
- D3: create worktrees at `session.create` (recommended now) or lazily at admission (S6).
- D4: orphan TTL: cancel and archive queued work of a vanished MCP process after 1 h (recommended), or keep until the user does it.
- D5: whether schedules and project agents join the same gate in S6 (recommended: yes, same fairness model).
- D6: sessions-per-origin cap of 128 and queue cap of 64 as defaults.

## 9. Wired so far

The daemon runs one gate, in `core/src/unattended.rs`, for unattended turns: schedule sessions
(origin `schedule:<id>`, local and remote lanes, held back by load for up to the gate's default)
and other unattended turns on local models (origin `session:<id>`, no load hold). It replaces
the earlier one-model-at-a-time queue. Interactive turns never enter it; their local calls count
against each loaded lane. MCP-submitted sessions, `admission.status` and the per-origin session
cap are not wired.
