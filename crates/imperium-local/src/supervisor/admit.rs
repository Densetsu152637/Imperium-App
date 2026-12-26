//! Admission: taking a slot, promotion past queued calls, and stepping a call forward.

use super::*;
use std::sync::OnceLock;
use tokio::sync::TryAcquireError;

/// Which admission path can load, and which can authorize recovery.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AcquireMode {
    LoadedOnly,
    Automatic(Reason),
    UserTest,
}

impl AcquireMode {
    pub(super) fn reason(self) -> Reason {
        match self {
            Self::LoadedOnly => Reason::Call,
            Self::Automatic(reason) => reason,
            Self::UserTest => Reason::Request,
        }
    }
}

impl Supervisor {
    /// Takes a slot on `id` for `holder`'s call. Only `UserTest` can restart a paused model.
    /// `LoadedOnly` takes a slot as loaded, or fails with [`AcquireError::NotLoaded`].
    pub(super) async fn acquire_slot(
        &self,
        id: &str,
        holder: &str,
        request: LocalRequest,
        mode: AcquireMode,
    ) -> Result<LocalLease, AcquireError> {
        let cause = mode.reason();
        let may_load = mode != AcquireMode::LoadedOnly;
        let model = self.loadable_model(id)?;
        self.note_agent_model(holder, id);
        let priority = request.priority;
        let ticket = self.ticket(id, priority);
        // A balanced pool is sized by it, also when another call loads the model first.
        let need = self.note_need(id, holder, &request, cause);
        if may_load && need > 0 {
            lock(&self.state).set_need(ticket.seq, need);
        }
        let max_wait = Duration::from_secs(self.launch(id).max_wait_s);
        let mut deadline = tokio::time::Instant::now() + max_wait;
        // Time spent waiting for a slot or for room, which the lease reports; loading the
        // model, swapping others out, and restoring a saved slot are not counted.
        let mut waited = Duration::ZERO;
        let adm = Admission {
            id,
            holder,
            model: &model,
            request: &request,
            ticket: &ticket,
            mode,
            waiting: Waiting {
                waits: &self.waits,
                holder,
            },
            max_wait,
            queued_since: OnceLock::new(),
            keeps_conversation: need > 0,
            setting: if self.cpu_lane(id).is_some() {
                "max_wait_s of its model-table row or settings, or runtime.llamacpp.max_wait_s"
            } else {
                "max_wait_s of its settings, or runtime.llamacpp.max_wait_s"
            },
        };
        let waiting = &adm.waiting;
        loop {
            if matches!(mode, AcquireMode::Automatic(_))
                && let Some(problem) = self.recovery_problem(id)
            {
                return Err(problem.into());
            }
            // Listen before looking, so a change between the two is not missed.
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            // A background call does nothing while the machine is saturated.
            let step = if priority == Priority::Background && self.saturated() {
                Step::Yield
            } else {
                self.step(id, holder, &request, &ticket, may_load)?
            };
            if matches!(step, Step::Leased(..) | Step::Queued(_)) {
                self.yield_waiters(id, holder);
            }
            match step {
                Step::Leased(lease, restore) => {
                    let lease = lease.with_wait(waited);
                    return Ok(self.restore(id, holder, lease, restore, cause).await);
                }
                Step::Queued(queued) => {
                    match self
                        .wait_queued(&adm, queued, deadline, &mut waited)
                        .await?
                    {
                        Some((lease, restore)) => {
                            let lease = lease.with_wait(waited);
                            return Ok(self.restore(id, holder, lease, restore, cause).await);
                        }
                        // Unloaded meanwhile: wait for it again, keeping the place in line.
                        None => continue,
                    }
                }
                // `step` answers these only to a call that may load.
                Step::Load | Step::Restart if !may_load => {
                    return Err(AcquireError::NotLoaded(id.to_string()));
                }
                Step::Load => match self.load_step(&adm, &mut deadline, waited).await? {
                    LoadFlow::Done(result) => return result,
                    LoadFlow::Retry => continue,
                    LoadFlow::Wait => {}
                },
                Step::Wait => waiting.set(self.why_waiting(id)),
                Step::Saving => waiting.set(LocalWait::SavingContext),
                Step::Restart => {
                    self.restart_step(&adm, deadline).await?;
                    continue;
                }
                // Giving way to the user is not a failure to get room: the wait starts over.
                Step::Yield => {
                    waiting.set(LocalWait::Slot);
                    deadline = tokio::time::Instant::now() + max_wait;
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(adm.too_long().into());
            }
            let asleep = Instant::now();
            let _ = tokio::time::timeout(RECHECK.min(deadline - now), changed.as_mut()).await;
            waited += asleep.elapsed();
        }
    }

    /// The model `id` names, unless it is missing or cannot load.
    fn loadable_model(&self, id: &str) -> Result<LocalModel, AcquireError> {
        let model = self
            .model(id)
            .ok_or_else(|| format!("no local model {id:?} in models.folders"))?;
        if let Some(problem) = &model.info.load_problem {
            return Err(format!("local model {id} cannot load: {problem}").into());
        }
        Ok(model)
    }

    fn closed_pool_error(&self, model: &str) -> String {
        self.recovery_problem(model)
            .unwrap_or_else(|| "the model was unloaded".into())
    }

    /// Waits on the queue of a loaded model for the tokens and the slot `queued` lacks, then
    /// leases them if the model is still the one queued for (`None` when it was unloaded).
    async fn wait_queued(
        &self,
        adm: &Admission<'_>,
        mut queued: Queued,
        deadline: tokio::time::Instant,
        waited: &mut Duration,
    ) -> Result<Option<(LocalLease, Restore)>, AcquireError> {
        let pool = Arc::clone(&queued.pool);
        let queued_at = Instant::now();
        // Tokens first, then the slot, so a call never holds a slot while it waits for tokens.
        adm.waiting
            .set(if queued.tokens.is_none() && pool.tokens.is_some() {
                LocalWait::KvRoom
            } else {
                LocalWait::Slot
            });
        let tokens = match (queued.tokens.take(), &pool.tokens) {
            (Some(tokens), _) => Some(tokens),
            (None, Some(semaphore)) => {
                let wait = (&*pool, semaphore, queued.want);
                let Some(tokens) = self.take_tokens(adm, wait, deadline).await? else {
                    *waited += queued_at.elapsed();
                    return Ok(None);
                };
                Some(tokens)
            }
            (None, None) => None,
        };
        adm.waiting.set(LocalWait::Slot);
        let slot = tokio::time::timeout_at(deadline, Arc::clone(&pool.permits).acquire_owned());
        let slot = tokio::select! {
            slot = slot => slot
                .map_err(|_| adm.too_long())?
                .map_err(|_| self.closed_pool_error(adm.id))?,
            // The model drains to restart: the tokens go back, and the call waits for it outside.
            () = pool.turns.handed_back() => {
                *waited += queued_at.elapsed();
                return Ok(None);
            }
        };
        let granted = Granted {
            slot,
            tokens,
            max_tokens: queued.max_tokens,
        };
        drop(queued);
        *waited += queued_at.elapsed();
        Ok(self.lease_if_current(
            adm.id,
            &pool,
            granted,
            adm.holder,
            adm.request.priority,
            adm.ticket.seq,
        )?)
    }

    /// Takes `want` tokens of `semaphore` once they are all free, looking again whenever a call
    /// lets go of its tokens (and every [`RECHECK`]) until `deadline`.
    ///
    /// It never joins the semaphore's own queue: Tokio hands a queued `acquire_many` every free
    /// permit as it comes and holds them until the rest arrive, so a call that does not fit
    /// would sit on tokens a smaller call could run with, and if that smaller call is the one
    /// whose answer ends the calls it waits for (a subagent its root waits on), nothing would
    /// move again. A call that does not fit takes nothing; the trade-off is that a large call
    /// may wait while smaller ones keep fitting beside the running calls, bounded by its
    /// `max_wait_s`. A balanced pool gives a call that has waited long its turn ([`Turns`]), and
    /// has every waiting call leave (`None`) while the model drains to restart.
    async fn take_tokens(
        &self,
        adm: &Admission<'_>,
        (pool, semaphore, want): (&SlotPool, &Arc<Semaphore>, u32),
        deadline: tokio::time::Instant,
    ) -> Result<Option<OwnedSemaphorePermit>, AcquireError> {
        let seq = adm.ticket.seq;
        let since = *adm.queued_since.get_or_init(tokio::time::Instant::now);
        let _place = pool.turns.wait(seq, since);
        loop {
            // Listen before looking, so a release between the two is not missed.
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if pool.turns.restarting() {
                return Ok(None);
            }
            if pool.turns.may_take(seq) {
                match Arc::clone(semaphore).try_acquire_many_owned(want) {
                    Ok(tokens) => return Ok(Some(tokens)),
                    Err(TryAcquireError::Closed) => {
                        return Err(self.closed_pool_error(adm.id).into());
                    }
                    Err(TryAcquireError::NoPermits) => {}
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(adm.too_long().into());
            }
            let _ = tokio::time::timeout(RECHECK.min(deadline - now), changed.as_mut()).await;
        }
    }

    /// A call whose model waits to restart (a new pool size or placement): takes the swap and
    /// restarts it.
    async fn restart_step(
        &self,
        adm: &Admission<'_>,
        deadline: tokio::time::Instant,
    ) -> Result<(), AcquireError> {
        adm.waiting.set(self.why_waiting(adm.id));
        let swapping = Arc::clone(&self.swapping).lock_owned();
        let swapping = tokio::time::timeout_at(deadline, swapping)
            .await
            .map_err(|_| adm.too_long())?;
        self.restart_for_call(adm.id, swapping).await;
        Ok(())
    }

    /// A call that may load its model: waits behind a load or unload in flight, plans, and
    /// swaps the model in. `deadline` starts over when the plan gives way to the user.
    async fn load_step(
        &self,
        adm: &Admission<'_>,
        deadline: &mut tokio::time::Instant,
        waited: Duration,
    ) -> Result<LoadFlow, AcquireError> {
        let priority = adm.request.priority;
        let cause = adm.mode.reason();
        self.drop_spent_reserve(adm.id);
        self.note_demand(adm.id, adm.request, cause);
        // Behind a load or unload in flight, perhaps of another model.
        let restart = self.restart_wait(adm.id);
        adm.waiting.set(restart.unwrap_or(LocalWait::OtherModel));
        let swapping = Arc::clone(&self.swapping).lock_owned();
        let swapping = tokio::time::timeout_at(*deadline, swapping)
            .await
            .map_err(|_| adm.too_long())?;
        self.size_balanced(adm.id);
        match self.plan(adm.model, adm.holder, priority, adm.ticket, adm.mode)? {
            Plan::Retry => Ok(LoadFlow::Retry),
            Plan::Load(load) => {
                adm.waiting.set(if load.victims.is_empty() {
                    restart.unwrap_or(LocalWait::Loading)
                } else {
                    LocalWait::SavingContext
                });
                let loaded = self
                    .swap_in(
                        adm.model,
                        adm.holder,
                        adm.request,
                        *load,
                        swapping,
                        adm.mode,
                    )
                    .await;
                Ok(match loaded {
                    Ok(lease) => LoadFlow::Done(Ok(lease.with_wait(waited))),
                    // A balanced pool that did not start goes back to one that did.
                    Err(failed) if failed.smaller_pool => LoadFlow::Retry,
                    Err(failed) => LoadFlow::Done(Err(AcquireError::Failed(failed.message))),
                })
            }
            Plan::Wait { yielded } => {
                drop(swapping);
                adm.waiting.set(LocalWait::MakingRoom);
                if yielded {
                    *deadline = tokio::time::Instant::now() + adm.max_wait;
                }
                Ok(LoadFlow::Wait)
            }
            Plan::Backoff => {
                drop(swapping);
                adm.waiting.set(LocalWait::Loading);
                Ok(LoadFlow::Wait)
            }
        }
    }

    /// Whether the loaded model `id` runs (partly) on the CPU although nothing generates on any
    /// model and it would get more of its layers on the GPU once everything not generating gave
    /// way ([`Supervisor::worth_moving`]). A CPU-lane model is only moved when no
    /// other session is working either. The runtime check of the GPU rule: it corrects the
    /// placement by re-planning, never by failing.
    fn promotes(&self, state: &State, id: &str, holder: &str, priority: Priority) -> bool {
        let Some(entry) = state.loaded.get(id) else {
            return false;
        };
        let lane = self.cpu_lane(id).is_some();
        if entry.in_use() > 0
            || entry.growing
            || entry.promoting
            || lock(&self.memory).just_loaded(id)
            || (entry.placement.all_layers_on_gpu && !entry.cpu_pinned)
            || state.loaded.values().any(|other| other.in_use() > 0)
        {
            return false;
        }
        let Some(model) = self.model(id) else {
            return false;
        };
        let Some(backend) = self.backend(model.format).map(Arc::clone) else {
            return false;
        };
        let users = lock(&self.presence.users);
        let session = holder_session(holder);
        if lane && !critic_may_have_gpu(&users, session) {
            return false;
        }
        let protect = (priority == Priority::Background).then(|| lock(&self.background).hold);
        let (residents, _) = self.residents(state, &users, protect, Some(session));
        let mut others: Vec<Resident> = residents.into_iter().filter(|r| r.id != id).collect();
        if self.settings.max_swaps_per_min == 0 {
            // Nothing may be swapped out for it: only the room left as it is counts.
            for other in &mut others {
                other.generating = true;
            }
        }
        let room = arbiter::room_after_yield(self.budget(), &others);
        let now = entry.placement;
        let Some(best) = self.placer_on(&model, backend, false)(room) else {
            return false;
        };
        if entry.cpu_pinned {
            return best.gpu_layers > now.gpu_layers;
        }
        let launch = self.launch(id);
        let drafting = self.drafting(&model, &launch, launch.pool_tokens);
        let pool = self.placed_pool(&model, &launch, drafting.draft(), &best);
        self.worth_moving(&model, (&now, entry.pool.pool_tokens), (&best, pool))
    }

    /// Takes a slot and tokens on `id` if it is loaded and takes this call, queues for them, or
    /// says whether the call may load the model or must wait its turn. Without `may_load`, a
    /// model that is not loaded as it is (missing, crashed, or waiting to restart) is
    /// [`AcquireError::NotLoaded`], and the call never makes it grow or move.
    fn step(
        &self,
        id: &str,
        holder: &str,
        request: &LocalRequest,
        ticket: &Ticket<'_>,
        may_load: bool,
    ) -> Result<Step, AcquireError> {
        let priority = request.priority;
        let not_loaded = || Err(AcquireError::NotLoaded(id.to_string()));
        let mut state = lock(&self.state);
        if state.loaded.get(id).is_some_and(|entry| entry.recovering) {
            return if may_load {
                Err(AcquireError::Failed(
                    "A test is already verifying this model's recovery.".into(),
                ))
            } else {
                not_loaded()
            };
        }
        let behind = state.behind_another_model(ticket.seq, id, priority);
        if !state.loaded.contains_key(id) {
            if !may_load {
                return not_loaded();
            }
            state.set_admitted(ticket.seq, false);
            return Ok(if behind { Step::Wait } else { Step::Load });
        }
        // Its own slot is being saved (it yielded its cells while it waited): restoring before
        // the save is done would read an older save, or none.
        if state.saving.contains(&(id.to_string(), holder.to_string())) {
            return Ok(Step::Saving);
        }
        if let Some(first) = flag_crashed(&mut state, id, ticket.seq) {
            // The residency controller unloads it ([`Reason::Crashed`]); the call then loads
            // it again. Told once, so waiting calls do not wake each other.
            drop(state);
            if first {
                tracing::warn!(model = %id, "a local model's server stopped serving");
                self.changed.notify_waiters();
            }
            return if may_load {
                Ok(Step::Wait)
            } else {
                not_loaded()
            };
        }
        if !may_load
            && state
                .loaded
                .get(id)
                .is_some_and(|entry| entry.growing || entry.promoting)
        {
            return not_loaded();
        }
        // A growth whose running calls did not drain in time is called off first, so this call
        // and those waiting with it go on with the pool as it is. A balanced pool tries again.
        let called_off =
            self.settle_growth(&mut state, id) || self.call_off_stalled_growth(&mut state, id);
        // A call that needs the remembered pool keeps it remembered, also one that fits the pool
        // the model runs with; noted first, so the model is not moved to a pool it does not fit.
        if may_load
            && let Some(entry) = state.loaded.get(id)
            && let Some(need) = context::demand(
                request.prompt_tokens,
                entry.pool.max_output_tokens.load(Ordering::SeqCst),
                request.extra_reply,
            )
        {
            lock(&self.memory).called(id, need);
        }
        // At a request boundary, a model running on the CPU while nothing generates is moved
        // to the GPU: no agent runs on the CPU alone while the GPU is idle.
        let promote = may_load && self.promotes(&state, id, holder, priority);
        if let Some((step, notify)) =
            self.restart_step_for(&mut state, id, request, ticket.seq, may_load, promote)
        {
            if notify || called_off {
                drop(state);
                self.changed.notify_waiters();
            }
            return Ok(step);
        }
        if Self::waits_for_growth(&state, id, ticket.seq) {
            state.set_admitted(ticket.seq, true);
            drop(state);
            if called_off {
                self.changed.notify_waiters();
            }
            return Ok(Step::Wait);
        }
        let step = self.take_or_queue(&mut state, id, holder, request, ticket.seq, behind);
        if called_off {
            drop(state);
            self.changed.notify_waiters();
        }
        step
    }

    /// Calls off the growth of `id` when its running calls have not drained within
    /// [`GROW_DRAIN_WAIT`] ([`Loaded::growth_stalled`]): the model keeps its pool, takes calls
    /// again (a call that fits beside the running ones starts at once; one that does not waits
    /// for their tokens like any call, its reply capped at the pool), and flags no other growth
    /// for [`GROW_RETRY_AFTER`]. Whether it did.
    fn call_off_stalled_growth(&self, state: &mut State, id: &str) -> bool {
        let Some(entry) = state
            .loaded
            .get_mut(id)
            .filter(|entry| entry.growth_stalled())
        else {
            return false;
        };
        let pool = entry.pool.pool_tokens;
        tracing::warn!(model = %id, pool_tokens = pool, waited_s = GROW_DRAIN_WAIT.as_secs(), "the calls running on a local model did not finish in time for its KV pool to grow; it keeps its pool and takes calls again");
        entry.growing = false;
        entry.growing_since = None;
        entry.no_growth_until = Some(tokio::time::Instant::now() + GROW_RETRY_AFTER);
        // The next start is the pool it runs with, so it is not taken for stale; the resize
        // called off (a call's growth or a `ResizePool`) is reported, never dropped silently.
        let wanted = lock(&self.grown).insert(id.to_string(), pool);
        self.record(Move::failed(
            Action::ResizePool {
                model: id.to_string(),
                tokens: wanted.unwrap_or(pool),
            },
            Reason::Grow,
            format!(
                "called off: the calls running on it did not finish within {} s, so it keeps                  its pool of {pool} tokens",
                GROW_DRAIN_WAIT.as_secs()
            ),
        ));
        let now = self.launch(id);
        if let Some(entry) = state.loaded.get_mut(id) {
            entry.stale = entry.launch.restarts_for(&now);
        }
        true
    }

    /// Whether the loaded model `id` must restart before it takes `request` (it is growing or
    /// moving, `promote` moves it to the GPU, or the call needs a larger pool): the step the
    /// call takes and whether the waiters are woken once the lock is let go. The model is
    /// flagged here; `None` when it takes the call as it is.
    fn restart_step_for(
        &self,
        state: &mut State,
        id: &str,
        request: &LocalRequest,
        seq: u64,
        may_load: bool,
        promote: bool,
    ) -> Option<(Step, bool)> {
        let Some(entry) = state.loaded.get_mut(id) else {
            return Some((Step::Wait, false));
        };
        // Growing or moving: nothing new starts on it, so the calls running drain, and the
        // first call waiting for it restarts it.
        if entry.growing || entry.promoting {
            return Some((
                if entry.busy() {
                    Step::Wait
                } else {
                    Step::Restart
                },
                false,
            ));
        }
        if promote {
            tracing::warn!(model = %id, gpu_layers = entry.placement.gpu_layers, "a call would run on the CPU while the GPU is idle; the model is placed on the GPU again");
            entry.stale = true;
            entry.promoting = true;
        } else if may_load && let Some(target) = entry.growth(request) {
            // A pool shrunk while the model stayed loaded grows straight back to the size it
            // recently needed, not by one restart per doubling.
            let remembered = {
                let mut memory = lock(&self.memory);
                memory.needed(id, target);
                memory.remembered(id)
            };
            self.grow_to(id, target.max(remembered.unwrap_or(0)));
            // The pool it would restart with: a restart to the size it runs with frees nothing,
            // so it is not flagged, and no call flags another growth for a while.
            let next = self.launch(id).pool_tokens;
            if next <= entry.pool.pool_tokens {
                tracing::warn!(model = %id, pool_tokens = entry.pool.pool_tokens, wanted = target, "a call needs a larger KV pool, but the model would restart with the pool it has; it keeps its pool");
                entry.no_growth_until = Some(tokio::time::Instant::now() + GROW_RETRY_AFTER);
                return None;
            }
            tracing::info!(model = %id, from = entry.pool.pool_tokens, to = next, "a call needs a larger KV pool; the model restarts with it once its running calls are done");
            entry.flag_growth();
        } else {
            return None;
        }
        let busy = entry.busy();
        state.set_admitted(seq, false);
        Some((if busy { Step::Wait } else { Step::Restart }, true))
    }

    /// Takes a slot and tokens on the loaded model `id` for `holder`, or queues the call for
    /// them, or sends it to wait.
    fn take_or_queue(
        &self,
        state: &mut State,
        id: &str,
        holder: &str,
        request: &LocalRequest,
        seq: u64,
        behind: bool,
    ) -> Result<Step, AcquireError> {
        let priority = request.priority;
        let Some(entry) = state.loaded.get_mut(id) else {
            return Ok(Step::Wait);
        };
        // An agent already in the model's batch carries on; a newcomer joins only while no
        // earlier call for another model is waiting for the room, and not while the model
        // waits to restart with new settings.
        if (behind || entry.stale) && !entry.batch.contains(holder) {
            return Ok(Step::Wait);
        }
        let pool = Arc::clone(&entry.pool);
        // A background call takes a slot only when none of the user's calls is queued for one
        // and no earlier background call is waiting; otherwise it waits outside the queue.
        if priority == Priority::Background
            && (pool.waiting_interactive.load(Ordering::SeqCst) > 0
                || state.earlier_slot_waiter(seq, id))
        {
            state.set_slot_wait(seq);
            return Ok(Step::Yield);
        }
        let Some(entry) = state.loaded.get_mut(id) else {
            return Ok(Step::Wait);
        };
        entry.batch.insert(holder.to_string());
        let restore = entry.restore_handle();
        // The permits are taken (or the call queued) under the lock, so the model cannot be
        // swapped out between finding it and using it. Tokens come first, then the slot.
        let reservation = pool.reservation(request);
        let tokens = pool.tokens.as_ref().map(|tokens| {
            if !pool.turns.may_take(seq) {
                // An older call has waited long: its turn comes first.
                return Err(TryAcquireError::NoPermits);
            }
            Arc::clone(tokens).try_acquire_many_owned(reservation.tokens)
        });
        let step = match tokens {
            Some(Err(_)) if priority == Priority::Interactive => {
                Step::Queued(Queued::new(pool, None, &reservation))
            }
            Some(Err(_)) => {
                state.set_slot_wait(seq);
                return Ok(Step::Yield);
            }
            tokens => {
                let tokens = tokens.and_then(Result::ok);
                match Arc::clone(&pool.permits).try_acquire_owned() {
                    Ok(slot) => {
                        let granted = Granted {
                            slot,
                            tokens,
                            max_tokens: reservation.max_tokens,
                        };
                        let (lease, intact) = pool.lease(granted, holder, priority)?;
                        Step::Leased(lease, Restore { intact, ..restore })
                    }
                    Err(_) if priority == Priority::Interactive => {
                        Step::Queued(Queued::new(pool, tokens, &reservation))
                    }
                    Err(_) => {
                        state.set_slot_wait(seq);
                        return Ok(Step::Yield);
                    }
                }
            }
        };
        state.set_admitted(seq, true);
        Ok(step)
    }

    /// A lease from permits granted after queueing, if the model is still the one queued for.
    fn lease_if_current(
        &self,
        id: &str,
        pool: &Arc<SlotPool>,
        granted: Granted,
        holder: &str,
        priority: Priority,
        seq: u64,
    ) -> Result<Option<(LocalLease, Restore)>, String> {
        let mut state = lock(&self.state);
        let current = state
            .loaded
            .get(id)
            .filter(|entry| Arc::ptr_eq(&entry.pool, pool) && !entry.has_crashed())
            .map(Loaded::restore_handle);
        let Some(restore) = current else {
            state.set_admitted(seq, false);
            return Ok(None);
        };
        let (lease, intact) = pool.lease(granted, holder, priority)?;
        Ok(Some((lease, Restore { intact, ..restore })))
    }
}

/// One call waiting for a slot on a model: who it is and what it waits for.
struct Admission<'a> {
    id: &'a str,
    holder: &'a str,
    model: &'a LocalModel,
    request: &'a LocalRequest,
    ticket: &'a Ticket<'a>,
    mode: AcquireMode,
    waiting: Waiting<'a>,
    max_wait: Duration,
    /// Since when it waits for tokens, also when it left the queue meanwhile.
    queued_since: OnceLock<tokio::time::Instant>,
    /// The error says the conversation is kept: its model's pool is balanced, where one call may
    /// wait for all the others.
    keeps_conversation: bool,
    /// The setting that sets `max_wait`, named in the error when the wait runs out.
    setting: &'static str,
}

impl Admission<'_> {
    /// The error for a call that waited past `max_wait`.
    fn too_long(&self) -> String {
        let kept = if self.keeps_conversation {
            ". The conversation is kept: send the message again once the replies running on the \
             model are done"
        } else {
            ""
        };
        format!(
            "waited {} s for a slot on local model {} or for room to load it ({}){kept}",
            self.max_wait.as_secs(),
            self.id,
            self.setting
        )
    }
}

/// What a call that may load does next.
enum LoadFlow {
    /// The call is over: it loaded the model and has its lease, or the load failed.
    Done(Result<LocalLease, AcquireError>),
    /// Look at the model again at once.
    Retry,
    /// Wait for a change, then look again.
    Wait,
}

/// Flags the loaded model `id` as crashed when its server has exited and the call `seq` is no
/// longer admitted on it; `Some(true)` the first time it is told, `None` when it has not.
fn flag_crashed(state: &mut State, id: &str, seq: u64) -> Option<bool> {
    let entry = state
        .loaded
        .get_mut(id)
        .filter(|entry| entry.has_crashed())?;
    let first = !entry.crashed;
    entry.crashed = true;
    state.set_admitted(seq, false);
    Some(first)
}
