//! The `balanced` policy ([`MoeContextPolicy::Balanced`]) of a mixture-of-experts model: agents keep
//! the whole context window while the KV pool follows what their calls really take, and the rest
//! of the GPU goes to experts ([`crate::moe_fit::balanced_pool`]).
//!
//! The pool changes only by a restart, and only when
//!
//! - one call needs more than the whole pool: the other calls wait while the running ones finish
//!   ([`drain_turn`]), and the model comes back with a pool that holds it;
//! - nobody uses the model: it grows ahead of a conversation that has nearly filled it, or shrinks
//!   when that puts clearly more experts on the GPU ([`crate::elastic`]).
//!
//! Calls that fit one by one but not together queue for tokens and never restart it. A pool that
//! cannot grow, because the memory is not there or a larger one did not start, becomes the window
//! until it can, and the agents are told. A model nobody generates on gives way before that.

use super::*;
use crate::elastic::BalancedPool;
use crate::moe_fit::{MoeContextPolicy, PoolDemand, PoolLimits};
use imperium_config::CpuMoeLayers;
use tokio::time::Instant as Clocked;

/// How long a pool that could not grow is left before the memory is looked at again.
const GROW_LOOK_AGAIN: Duration = Duration::from_secs(60);
/// A server may round its context up to this many tokens, so a refusal this close to the pool is
/// one at the size of the pool.
const POOL_ROUNDING: u64 = 256;
/// GPUs with less memory are integrated ones, which no model is split over.
const LEAST_GPU_BYTES: u64 = 2 * 1024 * MIB;

/// A growth a call waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Growth {
    /// The call that needs it.
    owner: u64,
    /// Since when the running calls are waited for.
    since: Clocked,
}

/// Whether `hardware` has exactly one GPU models may be placed on.
pub(super) fn one_gpu(hardware: &Hardware) -> bool {
    let gpus = hardware.gpus.iter();
    gpus.filter(|gpu| gpu.vram_total_bytes >= LEAST_GPU_BYTES)
        .count()
        == 1
}

/// Tokens a call takes of the pool at most: its prompt, the reply it may generate and what it may
/// think. A retry without a cap is taken for one of four times the reply. 0 when the prompt is
/// not known.
fn call_need(request: &LocalRequest, max_output_tokens: u32, ceiling: u32) -> u32 {
    let reply = context::reply_tokens(max_output_tokens);
    let reply = if request.uncapped {
        reply.saturating_mul(4)
    } else {
        reply
    };
    request
        .prompt_tokens
        .or(request.expected_prompt)
        .map_or(0, |prompt| {
            prompt
                .saturating_add(reply)
                .saturating_add(request.extra_reply)
                .min(ceiling)
        })
}

/// A model whose pool is balanced, with what places it.
pub(super) struct Balance {
    model: LocalModel,
    backend: Arc<dyn RuntimeBackend>,
    launch: ModelLaunch,
    draft: Option<Draft>,
    correction: Correction,
    experts: planner::Experts,
    pub(super) limits: PoolLimits,
}

impl Balance {
    /// The expert layers on the GPU of `budget` beside a pool of `tokens`; `None` when a layer
    /// would have to leave it.
    fn experts_on_gpu(&self, tokens: u32, budget: Budget) -> Option<u32> {
        let launch = ModelLaunch {
            pool_tokens: tokens,
            ..self.launch.clone()
        };
        let footprint = drafted_footprint(
            &self.model,
            &launch,
            self.draft.as_ref(),
            false,
            self.correction,
        );
        self.backend
            .place(footprint, budget)
            .filter(|placed| placed.all_layers_on_gpu)
            .map(|placed| self.experts.on_gpu(placed.cpu_moe_layers))
    }

    /// The pool for `demand` on the memory measured at the start, which the window is sized on
    /// too, so neither moves with the live readings.
    fn pool(&self, demand: PoolDemand, start_budget: Budget) -> u32 {
        moe_fit::balanced_pool(demand, self.limits, |tokens| {
            self.experts_on_gpu(tokens, start_budget)
        })
    }
}

impl Loaded {
    /// Tokens one agent may use now: the context, or the whole pool while a balanced one cannot
    /// grow to it.
    pub(super) fn window(&self) -> u32 {
        if self.cannot_grow.is_some() {
            self.pool.context.min(self.pool.pool_tokens)
        } else {
            self.pool.context
        }
    }

    /// Whether its pool was found unable to grow so lately that the memory is not looked at again.
    fn just_blocked(&self) -> bool {
        self.cannot_grow
            .is_some_and(|at| at.elapsed() < GROW_LOOK_AGAIN)
    }
}

impl Supervisor {
    /// Whether the settings `launch` came from ask for a balanced pool and nothing the owner or a
    /// tuned profile set decides it already. Whether the model has anything to balance is
    /// [`Supervisor::balance_of`]'s to say.
    pub(super) fn asks_for_balance(&self, model: &LocalModel, launch: &ModelLaunch) -> bool {
        launch.moe_context_policy == MoeContextPolicy::Balanced
            && launch.context_auto
            && !launch.pool_fixed
            && launch.pool_start_auto
            && launch.cpu_moe_layers == CpuMoeLayers::Auto
            && self.one_gpu
            && !self.start_budget.unified
            && model.info.expert_layer_bytes.iter().any(|bytes| *bytes > 0)
            && self.cpu_slots(&model.id).is_none()
            && !self.tuning_decides(&model.id)
            && self
                .backend(model.format)
                .is_some_and(|backend| backend.id() == backend::LLAMA_CPP)
    }

    /// [`Supervisor::asks_for_balance`] by the settings `id` has now.
    pub(super) fn is_balance_asked(&self, id: &str, models: &Catalog) -> bool {
        let Some(model) = models.get(id) else {
            return false;
        };
        let configured = self
            .settings
            .launch_with(lock(&self.model_settings).get(id), None);
        self.asks_for_balance(model, &configured)
    }

    /// `model` started with `sized` (its context and largest pool set), when its pool is
    /// balanced: every layer fits the GPU beside the whole window, but not every expert.
    pub(super) fn balance_of(
        &self,
        model: &LocalModel,
        sized: &ModelLaunch,
        models: &Catalog,
    ) -> Option<Balance> {
        if !self.asks_for_balance(model, sized) {
            return None;
        }
        let backend = Arc::clone(self.backend(model.format)?);
        let correction = self.memory_factor_in(&model.id, false, models);
        let drafting = self.drafting_in(model, sized, context::MIN_FIT_TOKENS, models);
        let balance = Balance {
            model: model.clone(),
            backend,
            launch: sized.clone(),
            draft: drafting.draft().cloned(),
            correction,
            experts: Footprint::of(model, sized).experts,
            limits: PoolLimits {
                ceiling: sized.context,
                room: sized.pool_max,
            },
        };
        let whole = balance.experts_on_gpu(sized.context, self.start_budget)?;
        (whole < balance.experts.layers).then_some(balance)
    }

    pub(super) fn balance(&self, id: &str) -> Option<Balance> {
        // Asked first: sizing a launch is dearer, and most models have nothing to balance.
        let models = self.catalog();
        if !self.is_balance_asked(id, &models) {
            return None;
        }
        self.balance_of(models.get(id)?, &self.untuned_for(id, &models), &models)
    }

    /// The pool a balanced model is started with: the one its last sizing gave it, which stays
    /// until the next, so the model is not taken for stale because something it was worked out
    /// from has changed; or the one it starts with when nobody has asked for anything yet.
    pub(super) fn balanced_start(&self, balance: &Balance) -> u32 {
        let sized = lock(&self.grown).get(&balance.model.id).copied();
        sized.map_or_else(
            || balance.pool(PoolDemand::default(), self.start_budget),
            |pool| pool.min(balance.limits.room),
        )
    }

    /// What `request` needs of the pool of `id` when that is balanced, remembered for its
    /// `holder` when it is a call of an agent (`cause`); 0 for every other model.
    pub(super) fn note_need(
        &self,
        id: &str,
        holder: &str,
        request: &LocalRequest,
        cause: Reason,
    ) -> u32 {
        let Some(balance) = self.balance(id) else {
            return 0;
        };
        let cap = balance.launch.max_output_tokens;
        let need = call_need(request, cap, balance.limits.ceiling);
        let ended = lock(&self.state)
            .ended_sessions
            .contains(holder_session(holder));
        if cause == Reason::Call && need > 0 && !ended {
            // One name for all the calls of a caller that is not a session.
            let session = holder_session(holder);
            let agent = if NOT_SESSIONS.contains(&session) {
                session
            } else {
                holder
            };
            lock(&self.memory).balanced.needed(id, agent, need);
        }
        need
    }

    /// Sizes the pool of `id` for the calls known now, when it is balanced and not loaded. Called
    /// with loads held off, so every call that came while another load ran is counted, and one
    /// that comes while this load runs does not change it.
    pub(super) fn size_balanced(&self, id: &str) {
        let Some(balance) = self.balance(id) else {
            return;
        };
        let state = lock(&self.state);
        if state.loaded.contains_key(id) {
            return;
        }
        let (waiting, largest) = state.wanted(id);
        let demand = {
            let mut memory = lock(&self.memory);
            memory.balanced.crowded(id, waiting);
            PoolDemand {
                need: memory
                    .balanced
                    .need(id)
                    .max(largest)
                    .min(balance.limits.ceiling),
                crowd: memory.balanced.crowd(id),
                now: 0,
            }
        };
        drop(state);
        let pool = balance.pool(demand, self.start_budget);
        let cap = lock(&self.memory).balanced.cap(id);
        let sized = {
            let mut grown = lock(&self.grown);
            let sized = grown
                .get(id)
                .copied()
                .unwrap_or(0)
                .max(pool)
                .min(cap.unwrap_or(u32::MAX));
            grown.insert(id.to_string(), sized);
            sized
        };
        tracing::info!(model = %id, pool_tokens = sized, need = demand.need, crowd = demand.crowd, cap = ?cap, window = balance.limits.ceiling, "sized the balanced KV pool for the next load");
    }

    /// Notes on the server about to serve `id` whether its pool is balanced, the pool that works,
    /// and that a call it was loaded for does not fit the most it could be given.
    pub(super) fn note_balanced_load(
        &self,
        id: &str,
        loaded: &mut Loaded,
        request: &LocalRequest,
        seconds: f64,
    ) {
        loaded.balanced = loaded.pool.turns.is_on();
        if !loaded.balanced {
            return;
        }
        let pool = loaded.pool.pool_tokens;
        lock(&self.memory).balanced.runs_with(id, pool);
        let need = call_need(
            request,
            loaded.launch.max_output_tokens,
            loaded.pool.context,
        );
        loaded.cannot_grow = (need > pool).then(Clocked::now);
        tracing::info!(model = %id, pool_tokens = pool, window = loaded.window(), cpu_moe_layers = loaded.placement.cpu_moe_layers, need, seconds, "loaded with a balanced KV pool");
    }

    /// The memory `id` could be loaded again on: what is free now beside the other models loaded.
    fn left_beside(&self, state: &State, id: &str) -> Budget {
        let budget = self.budget();
        let others = state.loaded.iter().filter(|(other, _)| *other != id);
        others.fold(budget, |left, (_, other)| Budget {
            vram_bytes: left.vram_bytes.saturating_sub(other.placement.vram_bytes),
            ram_bytes: left.ram_bytes.saturating_sub(other.placement.ram_bytes),
            ..left
        })
    }

    /// The memory `id` can be loaded again on for a call that waits for it: beside the models that
    /// generate, with every other one and what is held beside the models out of the way, as the
    /// load itself has them give way ([`Supervisor::kept_pool`]). Without a call it is what the
    /// next one would find.
    fn left_for_a_call(&self, state: &State, id: &str) -> Budget {
        // Background calls alone do not move a model the user used lately.
        let mut waiting = state
            .calls
            .iter()
            .filter(|call| call.model == id)
            .peekable();
        let background =
            waiting.peek().is_some() && waiting.all(|call| call.priority == Priority::Background);
        let protect = background.then(|| lock(&self.background).hold);
        let users = lock(&self.presence.users);
        let (residents, _) = self.residents(state, &users, protect, None);
        drop(users);
        let others = residents.into_iter().filter(|r| r.id != id).collect();
        self.left_once_yielded(self.budget_once_yielded(), others)
    }

    /// The pool a load of `model` is not cut below when that is balanced: what the largest call
    /// waiting for it needs, or as much of it as fits the GPU once everything among `residents`
    /// that may give way has. So an idle model is swapped out before the window shrinks. 0 for
    /// every other model, and when no call waits.
    pub(super) fn kept_pool(
        &self,
        state: &State,
        model: &LocalModel,
        residents: &[Resident],
    ) -> u32 {
        let (_, need) = state.wanted(&model.id);
        if need == 0 {
            return 0;
        }
        let Some(balance) = self.balance(&model.id) else {
            return 0;
        };
        let left = self.left_once_yielded(self.budget_once_yielded(), residents.to_vec());
        let fits = |tokens| balance.experts_on_gpu(tokens, left).is_some();
        let least = context::MIN_WORKING_CONTEXT.min(need);
        let kept = context::largest_fitting(least, need.min(balance.limits.ceiling), fits);
        if fits(kept) { kept } else { 0 }
    }

    /// The pool the loaded balanced model `id` would restart with on `left` for a call of `need`
    /// tokens: one that holds it, fits there and is not known to fail. `None` when there is none.
    fn growth_target(&self, state: &State, id: &str, need: u32, left: Budget) -> Option<u32> {
        let balance = self.balance(id)?;
        let now = state.loaded.get(id)?.pool.pool_tokens;
        let (demand, cap) = {
            let memory = lock(&self.memory);
            let demand = PoolDemand {
                need: memory
                    .balanced
                    .need(id)
                    .max(state.wanted(id).1)
                    .max(need)
                    .min(balance.limits.ceiling),
                crowd: memory.balanced.crowd(id),
                now,
            };
            (demand, memory.balanced.cap(id))
        };
        let target = moe_fit::grown_pool(demand, balance.limits, |tokens| {
            balance.experts_on_gpu(tokens, self.start_budget)
        })?
        .min(cap.unwrap_or(u32::MAX));
        if target < need || target <= now {
            return None;
        }
        let fits = |tokens| balance.experts_on_gpu(tokens, left).is_some();
        let pool = context::largest_fitting(need.max(now.saturating_add(1)), target, fits);
        fits(pool).then_some(pool)
    }

    /// Settles whether the balanced model `id` drains now to restart with a larger pool: the
    /// oldest waiting call that needs more than the whole pool has the running calls waited for
    /// in growing attempts ([`drain_turn`]), and lets everyone through between them. Whether the
    /// waiting calls are woken once the lock is let go.
    pub(super) fn settle_growth(&self, state: &mut State, id: &str) -> bool {
        let (waiting, _) = state.wanted(id);
        let Some(entry) = state
            .loaded
            .get(id)
            .filter(|entry| entry.balanced && !entry.promoting && !entry.recovering)
        else {
            return false;
        };
        let reserved = entry.pool.reserved_tokens();
        lock(&self.memory)
            .balanced
            .crowded(id, reserved.saturating_add(waiting));
        // It is being resized while idle already.
        if entry.growing && entry.growth.is_none() {
            return false;
        }
        let pool = entry.pool.pool_tokens;
        let owner = state
            .calls
            .iter()
            .find(|call| call.model == id && call.need > pool)
            .map(|call| (call.seq, call.need));
        let Some((owner, need)) = owner.filter(|_| !entry.just_blocked()) else {
            return self.end_growth(state, id);
        };
        let growth = match entry.growth.filter(|growth| growth.owner == owner) {
            Some(growth) => growth,
            None => {
                let left = self.left_for_a_call(state, id);
                let Some(to) = self.growth_target(state, id, need, left) else {
                    self.block_growth(state, id, need);
                    return true;
                };
                tracing::info!(model = %id, from = pool, to, need, "a call needs more than the whole KV pool; the model restarts with a larger one once its running calls are done");
                Growth {
                    owner,
                    since: Clocked::now(),
                }
            }
        };
        let Some(entry) = state.loaded.get_mut(id) else {
            return false;
        };
        entry.growth = Some(growth);
        entry.cannot_grow = None;
        // Nothing runs: there is nobody to let through, whatever the attempt.
        let drains = drain_turn(growth.since.elapsed()) || !entry.busy();
        self.drain(state, id, drains)
    }

    /// Ends the growth of `id`, whose call is gone or cannot have it.
    fn end_growth(&self, state: &mut State, id: &str) -> bool {
        let Some(entry) = state.loaded.get_mut(id) else {
            return false;
        };
        if entry.growth.take().is_none() {
            return false;
        }
        self.drain(state, id, false)
    }

    /// Ends the growth the call `seq` asked for: it has its slot, failed or was cancelled. The
    /// model would else stay flagged to restart with nobody waiting for it. Another call that
    /// needs a larger pool starts its own when it looks again.
    pub(super) fn end_growth_of(&self, state: &mut State, seq: u64) {
        let grown_for = state
            .loaded
            .iter()
            .find(|(_, entry)| entry.growth.is_some_and(|growth| growth.owner == seq))
            .map(|(id, _)| id.clone());
        if let Some(id) = grown_for {
            self.end_growth(state, &id);
        }
    }

    /// Holds new calls back from `id`, and has the queued ones hand their places back, while it
    /// `drains`; lets them through again when not. Whether that changed.
    fn drain(&self, state: &mut State, id: &str, drains: bool) -> bool {
        let Some(entry) = state.loaded.get_mut(id) else {
            return false;
        };
        if entry.growing == drains {
            return false;
        }
        entry.growing = drains;
        entry.pool.turns.set_restarting(drains);
        // A restart its settings ask for is not forgotten with the growth.
        entry.stale = drains || entry.launch.restarts_for(&self.launch(id));
        if !drains {
            tracing::info!(model = %id, "the model takes new calls again before it restarts with a larger KV pool");
        }
        true
    }

    /// The pool of `id` cannot grow for a call of `need` tokens: it is the window until it can,
    /// and the calls go on with it.
    fn block_growth(&self, state: &mut State, id: &str, need: u32) {
        self.end_growth(state, id);
        let Some(entry) = state.loaded.get_mut(id) else {
            return;
        };
        let known = entry.cannot_grow.replace(Clocked::now()).is_some();
        if known {
            return;
        }
        let pool = entry.pool.pool_tokens;
        tracing::warn!(model = %id, pool_tokens = pool, need, "a call needs a larger KV pool, but none fits the memory free now or starts; the context window is the pool until one does");
        self.record(Move::failed(
            Action::ResizePool {
                model: id.to_string(),
                tokens: need,
            },
            Reason::Grow,
            format!(
                "there is no GPU memory now for a larger pool, or a larger one did not start: \
                 agents have the {pool} tokens of the pool for their context until there is"
            ),
        ));
    }

    /// Whether the call `seq` waits for a larger pool of `id`: it never runs on the one it does not
    /// fit.
    pub(super) fn waits_for_growth(state: &State, id: &str, seq: u64) -> bool {
        state.loaded.get(id).is_some_and(|entry| {
            entry.growth.is_some()
                && state
                    .calls
                    .iter()
                    .any(|call| call.seq == seq && call.need > entry.pool.pool_tokens)
        })
    }

    /// Restarts `id` for a call that waits for it ([`Step::Restart`]). A balanced model is given
    /// its larger pool here, sized for every call that waits by now; when that no longer fits, it
    /// is not restarted.
    pub(super) async fn restart_for_call(&self, id: &str, swapping: OwnedMutexGuard<()>) {
        let before = {
            let mut state = lock(&self.state);
            state.drained_growth(id).map(|(need, pool, loaded_at)| {
                let left = self.left_for_a_call(&state, id);
                if let Some(to) = self.growth_target(&state, id, need, left) {
                    lock(&self.grown).insert(id.to_string(), to);
                } else {
                    self.block_growth(&mut state, id, need);
                }
                (pool, loaded_at)
            })
        };
        self.restart_flagged(id, swapping).await;
        // It was not restarted after all: it keeps its pool, which is then not a change.
        if let Some((pool, loaded_at)) = before
            && lock(&self.state)
                .loaded
                .get(id)
                .is_some_and(|entry| entry.loaded_at == loaded_at)
        {
            lock(&self.grown).insert(id.to_string(), pool);
        }
        self.changed.notify_waiters();
    }

    /// Looks again at a pool that could not grow a while ago: once a larger one fits, the window
    /// is the whole context again.
    pub(super) fn look_at_growth_again(&self, id: &str) {
        let mut state = lock(&self.state);
        let Some(pool) = state
            .loaded
            .get(id)
            .filter(|entry| entry.cannot_grow.is_some() && !entry.just_blocked())
            .map(|entry| entry.pool.pool_tokens)
        else {
            return;
        };
        let left = self.left_for_a_call(&state, id);
        let grows = self
            .growth_target(&state, id, pool.saturating_add(1), left)
            .is_some();
        if let Some(entry) = state.loaded.get_mut(id) {
            entry.cannot_grow = (!grows).then(Clocked::now);
        }
    }

    /// [`LocalModels::context_refused`]: whether the server of `id` refused a call at the size of
    /// a pool that can grow for it.
    pub(super) fn refused_at_pool(&self, id: &str, limit: u64, prompt: Option<u64>) -> bool {
        let mut state = lock(&self.state);
        let Some(entry) = state.loaded.get(id).filter(|entry| entry.balanced) else {
            return false;
        };
        let pool = entry.pool.pool_tokens;
        // A server that holds clearly less than it was started with would do so again.
        if entry.cannot_grow.is_some()
            || pool >= entry.pool.context
            || limit.saturating_add(POOL_ROUNDING) < u64::from(pool)
        {
            return false;
        }
        let refused = prompt.unwrap_or(0).max(limit.saturating_add(1));
        let need = u32::try_from(refused)
            .unwrap_or(u32::MAX)
            .max(pool.saturating_add(1))
            .min(entry.pool.context);
        let left = self.left_for_a_call(&state, id);
        let grows = self.growth_target(&state, id, need, left).is_some();
        if !grows {
            self.block_growth(&mut state, id, need);
        }
        grows
    }

    /// A start of a balanced model with a pool larger than one that is known to work, or than the
    /// one it starts with, failed: it is started with that one from now on, for as long as
    /// failed sizes are remembered, also when the start paused it. Not when the runtime refused
    /// the model itself. Whether the call that waited for it may try again.
    pub(super) fn falls_back(&self, id: &str, failed_pool: u32, error: &LaunchError) -> bool {
        let model_refused = error
            .exit_cause
            .as_deref()
            .is_some_and(|cause| crate::preflight::need_in_failure(cause).is_some());
        if model_refused {
            return false;
        }
        let Some(balance) = self.balance(id) else {
            return false;
        };
        let start = balance.pool(PoolDemand::default(), self.start_budget);
        let Some(pool) = lock(&self.memory)
            .balanced
            .fall_back(id, failed_pool, start)
        else {
            return false;
        };
        lock(&self.grown).insert(id.to_string(), pool);
        tracing::warn!(model = %id, failed_pool, pool_tokens = pool, %error, "the model did not start with a larger KV pool; it starts with the smaller one");
        // One that ran out its time is not started again for the call that waited it out.
        !error.timed_out
    }

    /// Where the pool of the loaded balanced model `id` may go while it is idle, for the pool
    /// governor; `None` for every other model.
    pub(super) fn balanced_sample(&self, id: &str) -> Option<BalancedPool> {
        let state = lock(&self.state);
        let entry = state.loaded.get(id).filter(|entry| entry.balanced)?;
        let balance = self.balance(id)?;
        let now = entry.pool.pool_tokens;
        let (demand, moved_ago) = {
            let memory = lock(&self.memory);
            let demand = PoolDemand {
                need: memory.balanced.need(id).min(balance.limits.ceiling),
                crowd: memory.balanced.crowd(id),
                now,
            };
            (demand, memory.balanced.moved_ago(id))
        };
        // Growing ahead of a call that may never come swaps nothing out, and restarts nothing
        // for a pool that would not hold the conversation it is for.
        let left = self.left_beside(&state, id);
        let on_gpu = |tokens| balance.experts_on_gpu(tokens, self.start_budget);
        let grow_to = moe_fit::early_growth(demand, balance.limits, on_gpu).and_then(|_| {
            let need = demand.need.max(now.saturating_add(1));
            self.growth_target(&state, id, need, left)
        });
        let experts_now = balance.experts.on_gpu(entry.placement.cpu_moe_layers);
        let shrink_to = moe_fit::shrunk_pool(demand, balance.limits, on_gpu).filter(|&tokens| {
            balance
                .experts_on_gpu(tokens, left)
                .is_some_and(|then| moe_fit::worth_shrinking(experts_now, then))
        });
        Some(BalancedPool {
            grow_to,
            shrink_to,
            moved_ago,
        })
    }
}

impl State {
    /// What the calls waiting for `model` want of a balanced pool: together, and the most one of
    /// them needs.
    fn wanted(&self, model: &str) -> (u32, u32) {
        self.calls
            .iter()
            .filter(|call| call.model == model)
            .fold((0, 0), |(all, most), call| {
                (all.saturating_add(call.need), most.max(call.need))
            })
    }

    /// The balanced model `id`, when it has drained for a call that needs a larger pool: what
    /// the call needs, the pool it has and when it was loaded.
    fn drained_growth(&self, id: &str) -> Option<(u32, u32, Instant)> {
        let entry = self
            .loaded
            .get(id)
            .filter(|entry| entry.growing && !entry.busy())?;
        let owner = entry.growth?.owner;
        let need = self.calls.iter().find(|call| call.seq == owner)?.need;
        Some((need, entry.pool.pool_tokens, entry.loaded_at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_needs_its_prompt_its_reply_and_no_more_than_the_window() {
        let need = |request: LocalRequest| call_need(&request, 8_192, 400_000);
        let call = LocalRequest {
            prompt_tokens: Some(30_000),
            extra_reply: 1_000,
            ..LocalRequest::default()
        };
        assert_eq!(need(call), 39_192);
        let uncapped = LocalRequest {
            uncapped: true,
            ..call
        };
        assert_eq!(need(uncapped), 30_000 + 4 * 8_192 + 1_000);
        let measured = LocalRequest {
            expected_prompt: Some(200_000),
            ..LocalRequest::default()
        };
        assert_eq!(need(measured), 208_192);
        assert_eq!(need(LocalRequest::default()), 0, "nothing is known");
        let long = LocalRequest {
            prompt_tokens: Some(399_000),
            ..LocalRequest::default()
        };
        assert_eq!(need(long), 400_000);
    }
}
