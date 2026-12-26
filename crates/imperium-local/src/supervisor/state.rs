//! The supervisor's mutable state: calls, reservations, crashes, throughput and tickets.

use super::*;

/// What a call reserves from a model's token pool.
pub(super) struct Reservation {
    /// Tokens of the pool.
    pub(super) tokens: u32,
    /// What the agent must send as `max_tokens`.
    pub(super) max_tokens: Option<u32>,
}

/// What a call was granted: its slot, its tokens, and the `max_tokens` they allow.
pub(super) struct Granted {
    pub(super) slot: OwnedSemaphorePermit,
    pub(super) tokens: Option<OwnedSemaphorePermit>,
    pub(super) max_tokens: Option<u32>,
}

/// Counts a call as queued while it waits for tokens and then for a slot (once, not twice), also
/// when the wait is cancelled. A model with a call queued is not swapped out.
pub(super) struct Queued {
    pub(super) pool: Arc<SlotPool>,
    /// Tokens already taken, when the wait is for a slot.
    pub(super) tokens: Option<OwnedSemaphorePermit>,
    /// Tokens to wait for when none are taken yet.
    pub(super) want: u32,
    pub(super) max_tokens: Option<u32>,
}

impl Queued {
    /// Only the user's own calls wait in the queue; background calls wait for the queue to empty.
    pub(super) fn new(
        pool: Arc<SlotPool>,
        tokens: Option<OwnedSemaphorePermit>,
        reservation: &Reservation,
    ) -> Self {
        pool.waiting.fetch_add(1, Ordering::SeqCst);
        pool.waiting_interactive.fetch_add(1, Ordering::SeqCst);
        Queued {
            pool,
            tokens,
            want: reservation.tokens,
            max_tokens: reservation.max_tokens,
        }
    }
}

impl Drop for Queued {
    fn drop(&mut self) {
        self.pool.waiting.fetch_sub(1, Ordering::SeqCst);
        self.pool.waiting_interactive.fetch_sub(1, Ordering::SeqCst);
        self.pool.changed.notify_waiters();
    }
}

pub(super) struct Loaded {
    /// Held so the server keeps running; dropping the last reference stops it.
    pub(super) server: Arc<dyn Server>,
    /// The runtime serving it (`llamacpp`, `vllm`, ...).
    pub(super) runtime: String,
    pub(super) pool: Arc<SlotPool>,
    /// Memory it holds, its prompt cache included.
    pub(super) placement: Placement,
    /// The part of `placement.ram_bytes` that is the prompt cache.
    pub(super) cache_bytes: u64,
    /// Pinned to the CPU lane: it holds RAM only.
    pub(super) cpu_pinned: bool,
    /// Saved slots fit this server only when saved under the same key; `None` when its slots
    /// are not saved.
    pub(super) key: Option<u64>,
    pub(super) loaded_at: Instant,
    /// Agents that took a slot on it since it was loaded: the batch it is serving.
    pub(super) batch: HashSet<String>,
    /// What it was started with.
    pub(super) launch: ModelLaunch,
    /// Its settings changed since: it restarts once nothing is using it.
    pub(super) stale: bool,
    /// A call needs a larger KV pool: no call takes a slot on it, and it restarts with the
    /// larger pool once the calls running on it are done, even with agents mid-turn on it.
    pub(super) growing: bool,
    /// When `growing` was set (Tokio's clock, which tests can advance): a growth whose running
    /// calls have not drained within [`GROW_DRAIN_WAIT`] is called off.
    pub(super) growing_since: Option<tokio::time::Instant>,
    /// A growth was called off: no call flags another before this time.
    pub(super) no_growth_until: Option<tokio::time::Instant>,
    /// Started with a smaller pool than `launch` asks for, to keep every layer on the GPU beside
    /// the models loaded then.
    pub(super) squeezed: bool,
    /// It runs (partly) on the CPU while the GPU went idle: no call takes a slot on it, and it
    /// restarts once its calls are done, to be placed on the GPU (swap reason `promote`).
    pub(super) promoting: bool,
    /// A call found its server gone ([`Server::exited`]): no call takes a slot on it until the
    /// residency controller unloads it ([`Reason::Crashed`]).
    pub(super) crashed: bool,
    /// Ready but waiting for its qualified Test to durably clear the pause.
    pub(super) recovering: bool,
    /// Its pool is balanced: it grows for one call only ([`Supervisor::settle_growth`]).
    pub(super) balanced: bool,
    /// The growth of its balanced pool that a call waits for.
    pub(super) growth: Option<Growth>,
    /// When its balanced pool was last found unable to grow; the pool is the window until it can.
    pub(super) cannot_grow: Option<tokio::time::Instant>,
    /// The draft model it runs with, if any.
    pub(super) draft: Option<String>,
    /// Why a configured draft is not in use.
    pub(super) draft_notice: Option<String>,
}

impl Loaded {
    pub(super) fn in_use(&self) -> u32 {
        self.pool.in_use().max(u32::from(self.recovering))
    }

    /// Why this server stopped serving, if observed by a request or by the server monitor.
    pub(super) fn exit_reason(&self) -> Option<String> {
        self.pool
            .device_failure
            .as_ref()
            .and_then(DeviceFailure::reason)
            .map(str::to_owned)
            .or_else(|| self.server.exited())
    }

    /// Whether its server stopped serving.
    pub(super) fn has_crashed(&self) -> bool {
        !self.recovering && (self.crashed || self.exit_reason().is_some())
    }

    /// The pool a call of `request` needs this server restarted with, when it does not fit the
    /// current one and the pool may grow.
    ///
    /// One call that does not fit grows the pool towards the context ceiling; a call that fits
    /// but finds the pool filled by the others (past the high-water mark: it would have to
    /// wait) grows it towards what fits in memory, so the pool follows how many agents work at
    /// once. A pool squeezed beside other models does not grow until it is next loaded. A
    /// balanced one has its own rule ([`Supervisor::settle_growth`]).
    pub(super) fn growth(&self, request: &LocalRequest) -> Option<u32> {
        if self.balanced || self.pool.tokens.is_none() || self.launch.pool_fixed || self.squeezed {
            return None;
        }
        if self
            .no_growth_until
            .is_some_and(|until| tokio::time::Instant::now() < until)
        {
            return None;
        }
        let need = context::demand(
            request.prompt_tokens,
            self.pool.max_output_tokens.load(Ordering::SeqCst),
            request.extra_reply,
        )?;
        let pool = self.pool.pool_tokens;
        if need > pool {
            return context::grow_target(pool, need, self.pool.context);
        }
        let filled = self.pool.reserved_tokens().saturating_add(need);
        context::grow_target(pool, filled, self.launch.pool_max)
    }

    /// Flags it to restart with a new pool once its running calls are done: no new call takes a
    /// slot on it meanwhile, for at most [`GROW_DRAIN_WAIT`].
    pub(super) fn flag_growth(&mut self) {
        self.stale = true;
        self.growing = true;
        self.growing_since = Some(tokio::time::Instant::now());
    }

    /// Whether it waits to grow while calls still run on it past [`GROW_DRAIN_WAIT`]: those calls
    /// may take any time (a slow reply, a reply its caller holds open), so the growth is called
    /// off rather than holding every other call back until they end.
    pub(super) fn growth_stalled(&self) -> bool {
        self.growing
            && !self.promoting
            && self.busy()
            && self
                .growing_since
                .is_some_and(|since| since.elapsed() >= GROW_DRAIN_WAIT)
    }

    /// A slot is in use or a call is queued for one.
    pub(super) fn busy(&self) -> bool {
        self.in_use() > 0 || self.pool.waiting.load(Ordering::SeqCst) > 0
    }

    /// Applies the settings that only shape reservations, which need no restart.
    pub(super) fn retune(&mut self, now: &ModelLaunch) {
        self.launch.max_output_tokens = now.max_output_tokens;
        self.pool
            .max_output_tokens
            .store(now.max_output_tokens, Ordering::SeqCst);
    }

    pub(super) fn restore_handle(&self) -> Restore {
        Restore {
            server: Arc::clone(&self.server),
            key: self.key,
            intact: false,
        }
    }
}

/// A model whose layers move onto the GPU ([`Supervisor::rebalance_gpu`]).
#[derive(Debug, Clone, Copy)]
pub(super) struct Upgrade {
    pub(super) since: tokio::time::Instant,
    /// What the server runs with now, without its prompt cache: where a refused start goes back.
    pub(super) from: Placement,
    /// What the planner would give it now.
    pub(super) to: Placement,
    /// Identifies the server being replaced.
    pub(super) loaded_at: Instant,
}

/// GPU upgrades under way and their pacing.
#[derive(Debug, Default)]
pub(super) struct Rebalance {
    /// Models draining their calls before they restart with more layers on the GPU.
    pub(super) draining: HashMap<String, Upgrade>,
    /// When each model may next be upgraded.
    pub(super) not_before: HashMap<String, tokio::time::Instant>,
    /// Where a server that refuses its upgraded start goes back to, per model.
    pub(super) fallback: HashMap<String, Placement>,
    /// How many upgrades in a row ended with calls that did not drain, per model.
    pub(super) drain_failures: HashMap<String, u32>,
    /// The loaded models and free VRAM the last look saw, and when it was.
    pub(super) seen: Option<(Vec<String>, u64)>,
    pub(super) looked: Option<tokio::time::Instant>,
}

/// A model moved, or about to move, to more GPU layers ([`Supervisor::rebalance_gpu`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuUpgrade {
    pub model_id: String,
    pub from_layers: u32,
    pub to_layers: u32,
}

/// What restoring a holder's saved slot into a new lease needs.
pub(super) struct Restore {
    pub(super) server: Arc<dyn Server>,
    pub(super) key: Option<u64>,
    /// The leased slot still held the holder's own cells.
    pub(super) intact: bool,
}

/// A call for a model, in arrival order.
#[derive(Debug)]
pub(super) struct Call {
    pub(super) seq: u64,
    pub(super) model: String,
    pub(super) priority: Priority,
    /// It reached the model's slots (it holds one or is queued for one, or it is a background
    /// call waiting its turn for one).
    pub(super) admitted: bool,
    /// A background call waiting, in order, for a slot on its loaded model.
    pub(super) slot_wait: bool,
    /// The most tokens it takes of its model's balanced pool; 0 when the pool is not balanced,
    /// the call may not load the model, or its size is not known.
    pub(super) need: u32,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) loaded: HashMap<String, Loaded>,
    pub(super) calls: Vec<Call>,
    pub(super) next_call: u64,
    /// When models were swapped out to make room, within the last [`SWAP_WINDOW`] (Tokio's
    /// clock, which tests can advance).
    pub(super) swaps: VecDeque<tokio::time::Instant>,
    /// Seconds each model last took to load, to estimate a swap.
    pub(super) load_seconds: HashMap<String, f64>,
    /// How fast each model has generated, kept after it is unloaded.
    pub(super) throughput: HashMap<String, Throughput>,
    /// Slots being saved for a holder while it waits (`(model, holder)`): its next call on
    /// the model waits for the save, so it restores the newest context, never an older one.
    pub(super) saving: HashSet<(String, String)>,
    /// Models whose server crashed, and how often in a row, for the reload backoff.
    pub(super) crashes: HashMap<String, Crash>,
    pub(super) recovery_storage: RecoveryStorage,
    /// The last started generation, also while its caller drains a reply after retirement.
    pub(super) device_generations: HashMap<String, DeviceGeneration>,
    /// The model each session agent last asked for a slot on, until its session ends. It outlives
    /// a restart of the model.
    pub(super) agent_models: HashMap<String, String>,
    /// The sessions that have ended and not been resumed, whose calls are not remembered.
    pub(super) ended_sessions: HashSet<String>,
}

/// Tokens generated over the seconds spent generating them, over a model's recent calls.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Throughput {
    tokens: f64,
    seconds: f64,
    /// Calls over the same recent window as `tokens` and `seconds`.
    calls: f64,
}

/// What a call is assumed to take, in seconds, before any has been measured, for the queue
/// wait routing expects.
pub(super) const DEFAULT_CALL_SECONDS: f64 = 30.0;

impl Throughput {
    pub(super) fn add(&mut self, tokens: f64, seconds: f64) {
        self.tokens = self.tokens * THROUGHPUT_KEEP + tokens;
        self.seconds = self.seconds * THROUGHPUT_KEEP + seconds;
        self.calls = self.calls * THROUGHPUT_KEEP + 1.0;
    }

    /// Seconds a recent call spent generating, on average.
    pub(super) fn seconds_per_call(&self) -> Option<f64> {
        (self.calls > 0.0 && self.seconds > 0.0).then_some(self.seconds / self.calls)
    }

    pub(super) fn per_second(&self) -> Option<f64> {
        (self.seconds > 0.0 && self.tokens > 0.0).then_some(self.tokens / self.seconds)
    }
}

impl State {
    /// Whether a call for another model that has not reached its slots arrived before `seq`.
    /// The user's calls do not wait behind background ones.
    pub(super) fn behind_another_model(&self, seq: u64, model: &str, priority: Priority) -> bool {
        self.calls.iter().any(|call| {
            call.seq < seq
                && !call.admitted
                && call.model != model
                && (priority == Priority::Background || call.priority == Priority::Interactive)
        })
    }

    /// Whether a call of the user's own is waiting to load a model.
    pub(super) fn interactive_load_pending(&self) -> bool {
        self.calls
            .iter()
            .any(|call| call.priority == Priority::Interactive && !call.admitted)
    }

    pub(super) fn set_admitted(&mut self, seq: u64, admitted: bool) {
        if let Some(call) = self.calls.iter_mut().find(|call| call.seq == seq) {
            call.admitted = admitted;
            if !admitted {
                call.slot_wait = false;
            }
        }
    }

    pub(super) fn set_need(&mut self, seq: u64, need: u32) {
        if let Some(call) = self.calls.iter_mut().find(|call| call.seq == seq) {
            call.need = need;
        }
    }

    /// Marks a background call as waiting in line for a slot on its loaded model.
    pub(super) fn set_slot_wait(&mut self, seq: u64) {
        if let Some(call) = self.calls.iter_mut().find(|call| call.seq == seq) {
            call.admitted = true;
            call.slot_wait = true;
        }
    }

    /// Whether a background call for `model` that arrived before `seq` waits for a slot.
    pub(super) fn earlier_slot_waiter(&self, seq: u64, model: &str) -> bool {
        self.calls.iter().any(|call| {
            call.seq < seq
                && call.slot_wait
                && call.model == model
                && call.priority == Priority::Background
        })
    }

    /// Whether another swap fits within `max_per_min`.
    pub(super) fn swaps(&mut self, max_per_min: u32) -> Swaps {
        while self
            .swaps
            .front()
            .is_some_and(|at| at.elapsed() >= SWAP_WINDOW)
        {
            self.swaps.pop_front();
        }
        if max_per_min == 0 {
            Swaps::Off
        } else if self.swaps.len() < max_per_min as usize {
            Swaps::Allowed
        } else {
            Swaps::Spent
        }
    }
}

/// A call's place in line; it leaves the line when the call gets its slot, fails, or is
/// cancelled, which wakes the calls behind it.
pub(super) struct Ticket<'a> {
    pub(super) supervisor: &'a Supervisor,
    pub(super) seq: u64,
    pub(super) since: Instant,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.supervisor.state);
        state.calls.retain(|call| call.seq != self.seq);
        self.supervisor.end_growth_of(&mut state, self.seq);
        drop(state);
        self.supervisor.changed.notify_waiters();
    }
}
