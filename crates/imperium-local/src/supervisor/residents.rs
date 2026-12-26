//! Loaded-model listings, unloading, and the arbiter's view of the residents.

use super::*;

/// The least an idle model stays loaded while a live session uses it.
const SESSION_IDLE_UNLOAD: Duration = Duration::from_secs(900);

/// Callers named like a session agent (`<caller>/<call>`) that are not sessions, so never end.
pub(super) const NOT_SESSIONS: [&str; 2] = ["api", "bench"];

impl Supervisor {
    /// Remembers that `holder`, when it is an agent of a session, uses `model`.
    pub(super) fn note_agent_model(&self, holder: &str, model: &str) {
        let session = holder_session(holder);
        if session.len() < holder.len() && !NOT_SESSIONS.contains(&session) {
            let mut state = lock(&self.state);
            // A turn still running after its session ended does not count as a use of it.
            if !state.ended_sessions.contains(session) {
                state
                    .agent_models
                    .insert(holder.to_string(), model.to_string());
            }
        }
    }

    /// The session `session` is over (deleted or archived): a model no other session uses now
    /// unloads after `idle_unload_s`. Calls its agents still make count for nothing until
    /// [`resume_session`](Self::resume_session).
    pub fn end_session(&self, session: &str) {
        {
            let mut state = lock(&self.state);
            state.ended_sessions.insert(session.to_string());
            state
                .agent_models
                .retain(|holder, _| holder_session(holder) != session);
        }
        lock(&self.memory).balanced.end_session(session);
        self.changed.notify_waiters();
    }

    /// The session `session` is running again (resumed or unarchived): it counts again from
    /// its next call.
    pub fn resume_session(&self, session: &str) {
        lock(&self.state).ended_sessions.remove(session);
    }

    /// How long `model` stays loaded while idle.
    fn idle_limit(&self, state: &State, model: &str) -> Duration {
        let unused = Duration::from_secs(self.settings.idle_unload_s);
        let in_session = state.agent_models.values().any(|used| used == model);
        if in_session && !unused.is_zero() {
            unused.max(SESSION_IDLE_UNLOAD)
        } else {
            unused
        }
    }

    pub fn loaded(&self) -> Vec<LoadedStatus> {
        let state = lock(&self.state);
        let users = lock(&self.presence.users);
        let mut loaded: Vec<_> = state
            .loaded
            .iter()
            .filter(|(_, loaded)| !loaded.recovering)
            .map(|(id, loaded)| {
                let claimed = Presence::claims(&users, id, &loaded.batch, None) != Claim::None;
                let idle_for =
                    (!loaded.busy() && !claimed).then(|| lock(&loaded.pool.last_used).elapsed());
                LoadedStatus {
                    model_id: id.clone(),
                    runtime: loaded.runtime.clone(),
                    base_url: loaded.pool.base_url.clone(),
                    pid: loaded.server.pid(),
                    slots: loaded.pool.slots,
                    slots_in_use: loaded.in_use(),
                    queued: loaded.pool.waiting.load(Ordering::SeqCst),
                    gpu_layers: loaded.placement.gpu_layers,
                    all_layers_on_gpu: loaded.placement.all_layers_on_gpu,
                    cpu_moe_layers: loaded.placement.cpu_moe_layers,
                    vram_bytes: loaded.placement.vram_bytes,
                    ram_bytes: loaded.placement.ram_bytes,
                    idle_for,
                    unload_in: idle_for
                        .map(|idle| self.idle_limit(&state, id).saturating_sub(idle)),
                    claimed,
                    cpu_pinned: loaded.cpu_pinned,
                    context: loaded.window(),
                    pool_tokens: loaded.pool.pool_tokens,
                    pool_reserved_tokens: loaded.pool.reserved_tokens(),
                    pool_elastic: loaded.pool.tokens.is_some() && !loaded.launch.pool_fixed,
                    squeezed: loaded.squeezed,
                    stale: loaded.stale,
                    draft: loaded.draft.clone(),
                    draft_notice: loaded.draft_notice.clone(),
                    crashed: loaded.has_crashed(),
                }
            })
            .collect();
        loaded.sort_by(|a, b| a.model_id.cmp(&b.model_id));
        loaded
    }

    /// The pools of the loaded models that can grow and shrink, as measured now, for
    /// [`crate::elastic::PoolGovernor`]: the tokens each one's server holds in its KV cache are
    /// read from the server itself (on the loopback port, all servers at once), and a squeezed
    /// pool also gets the room it would have if it were loaded now beside the other loaded
    /// models, without unloading any of them.
    pub async fn pool_samples(&self) -> Vec<PoolSample> {
        let status: Vec<LoadedStatus> = self
            .loaded()
            .into_iter()
            .filter(|model| model.pool_elastic && !model.stale && !model.crashed)
            .collect();
        let servers: HashMap<String, Arc<dyn Server>> = {
            let state = lock(&self.state);
            state
                .loaded
                .iter()
                .map(|(id, loaded)| (id.clone(), Arc::clone(&loaded.server)))
                .collect()
        };
        let readings = futures_util::future::join_all(status.iter().map(|model| {
            let server = servers.get(&model.model_id).cloned();
            async move {
                match server {
                    Some(server) => server.kv_tokens().await,
                    None => None,
                }
            }
        }))
        .await;
        let mut samples = Vec::new();
        for (model, cached) in status.iter().zip(readings) {
            let room = if model.squeezed {
                self.model(&model.model_id)
                    .and_then(|local| self.room_beside_loaded(&local))
            } else {
                None
            };
            let floor = self.pool_floor(&model.model_id, model.pool_tokens);
            // Where the fill comes from: the server's own `/slots`, or (unreadable) only the
            // tokens the running calls reserved.
            let source = if cached.is_some() {
                "slots"
            } else {
                "reservations"
            };
            tracing::debug!(model = %model.model_id, source, cached_tokens = ?cached, reserved_tokens = model.pool_reserved_tokens, pool_tokens = model.pool_tokens, "measured a KV pool");
            let balanced = self.balanced_sample(&model.model_id);
            samples.extend(
                PoolSample::of(model, floor, cached, room)
                    .map(|sample| PoolSample { balanced, ..sample }),
            );
        }
        samples
    }

    /// The pool `id` starts with: what its settings ask, within what fits ([`context::size`]);
    /// a shrink never goes below it. `fallback` when the model is unknown.
    fn pool_floor(&self, id: &str, fallback: u32) -> u32 {
        let Some(model) = self.model(id) else {
            return fallback;
        };
        let lane = self.cpu_lane(id).map(CpuLane::row);
        let configured = self
            .settings
            .launch_with(lock(&self.model_settings).get(id), lane);
        let sized = self.sized(&model, &configured);
        // `sized` takes the pool the model's calls grew it to; its starting pool is the
        // ceiling for an `auto` start, else the configured one within the ceiling that fits.
        if configured.pool_start_auto {
            return sized.context.clamp(1, sized.pool_max.max(1));
        }
        configured.pool_tokens.clamp(1, sized.pool_max.max(1))
    }

    /// Unloads `id` now, saving its slots, if nothing is using it: no slot in use, no call
    /// queued for one, and no agent mid-turn on it (between its calls). Waits its turn behind
    /// a load or unload in flight.
    pub async fn unload(&self, id: &str) -> Result<(), UnloadError> {
        self.unload_for(id, Reason::Request).await
    }

    /// [`Supervisor::unload`], reporting the move with `reason`.
    pub(super) async fn unload_for(&self, id: &str, reason: Reason) -> Result<(), UnloadError> {
        let swapping = Arc::clone(&self.swapping).lock_owned().await;
        let victim = {
            let mut state = lock(&self.state);
            let users = lock(&self.presence.users);
            let entry = state
                .loaded
                .get(id)
                .ok_or_else(|| UnloadError::NotLoaded(id.to_string()))?;
            let in_use = entry.in_use();
            if in_use > 0 {
                return Err(UnloadError::InUse(id.to_string(), in_use));
            }
            if entry.busy() {
                return Err(UnloadError::Queued(id.to_string()));
            }
            if Presence::claims(&users, id, &entry.batch, None) != Claim::None {
                return Err(UnloadError::Claimed(id.to_string()));
            }
            // Planned while idle, but used again before the unload got its turn.
            if reason == Reason::Idle
                && lock(&entry.pool.last_used).elapsed() < self.idle_limit(&state, id)
            {
                return Err(UnloadError::Used(id.to_string()));
            }
            state
                .loaded
                .remove_entry(id)
                .into_iter()
                .collect::<Vec<_>>()
        };
        tracing::info!(model = %id, reason = reason.name(), "unloading model");
        self.shrink(id);
        if let Err(error) = self.swap_out_detached(victim, reason, None, swapping).await {
            tracing::warn!(%error, model = %id, "could not unload a model");
        }
        self.changed.notify_waiters();
        Ok(())
    }

    /// Retires a server that stopped serving, without waiting for calls or saving slots.
    pub(super) async fn unload_crashed(&self, id: &str) -> Result<(), String> {
        let swapping = Arc::clone(&self.swapping).lock_owned().await;
        let victim = {
            let mut state = lock(&self.state);
            let entry = state
                .loaded
                .get(id)
                .ok_or_else(|| format!("{id} is not loaded"))?;
            if !entry.has_crashed() {
                return Err(format!("the server of {id} is running"));
            }
            state.loaded.remove_entry(id).into_iter().collect()
        };
        self.swap_out_detached(victim, Reason::Crashed, None, swapping)
            .await?;
        Ok(())
    }

    /// A dead server may also be found while evicting, unloading or restarting it.
    pub(super) async fn finish_crash(&self, id: String, entry: Loaded, exit: String) {
        let started = Instant::now();
        let paused = {
            let mut state = lock(&self.state);
            state.record_crash(&id, &entry, &exit);
            state.recovery_problem(&id)
        };
        if paused.is_some() {
            entry.pool.close_admission();
        }
        self.shrink(&id);
        entry.server.stop().await;
        drop(entry);
        let seconds = started.elapsed().as_secs_f64();
        let detail = paused.unwrap_or(exit);
        tracing::warn!(model = %id, %detail, "a local model's server stopped serving");
        self.record(
            Move::done(Action::Unload { model: id.clone() }, Reason::Crashed)
                .took(seconds, 0)
                .detail(detail),
        );
        self.emit(SwapEvent {
            direction: SwapDirection::Out,
            model_id: id,
            seconds,
            bytes: 0,
            slots: 0,
            reason: Reason::Crashed.swap_label(),
        });
    }

    pub(super) fn model(&self, id: &str) -> Option<LocalModel> {
        lock(&self.models)
            .iter()
            .find(|model| model.id == id)
            .cloned()
    }

    /// The loaded models as the arbiter sees them, from `requester`'s point of view (`None`
    /// counts every claim as another session's). With `protect`, a model the user's own calls
    /// used within that long counts as in use, so it is not swapped out (and whether any model
    /// was protected is returned). The caller holds `users`, so claims stay as they were read
    /// until it has taken the victims out of the loaded set.
    pub(super) fn residents(
        &self,
        state: &State,
        users: &HashMap<String, User>,
        protect: Option<Duration>,
        requester: Option<&str>,
    ) -> (Vec<Resident>, bool) {
        let mut protected = false;
        let residents = state
            .loaded
            .iter()
            .map(|(id, loaded)| {
                let guarded = !loaded.busy()
                    && protect.is_some_and(|within| loaded.pool.used_interactively(within));
                Resident {
                    id: id.clone(),
                    vram_bytes: loaded.placement.vram_bytes,
                    ram_bytes: loaded.placement.ram_bytes,
                    cache_bytes: loaded.cache_bytes,
                    cpu_pinned: loaded.cpu_pinned,
                    generating: loaded.in_use() > 0,
                    protected: guarded,
                    use_: if loaded.busy() {
                        Use::Busy
                    } else if guarded {
                        protected = true;
                        Use::Busy
                    } else {
                        match Presence::claims(users, id, &loaded.batch, requester) {
                            Claim::Others => Use::Busy,
                            Claim::Own => Use::Claimed,
                            Claim::None => Use::Free,
                        }
                    },
                    resident_for: loaded.loaded_at.elapsed(),
                    idle_for: lock(&loaded.pool.last_used).elapsed(),
                }
            })
            .collect();
        (residents, protected)
    }

    /// What is left of `budget` once everything among `others` that may give way has: whatever is
    /// not generating (nor protected for the user), unless nothing may be swapped out at all.
    pub(super) fn left_once_yielded(&self, budget: Budget, mut others: Vec<Resident>) -> Budget {
        if self.settings.max_swaps_per_min == 0 {
            for other in &mut others {
                other.generating = true;
            }
        }
        arbiter::room_after_yield(budget, &others)
    }

    pub(super) fn policy(&self, state: &mut State) -> Policy {
        Policy {
            min_residency: Duration::from_secs(self.settings.min_residency_s),
            swaps: state.swaps(self.settings.max_swaps_per_min),
            gain: self.settings.swap_gain,
        }
    }

    /// Expected seconds to swap `model` in: its last load, or an estimate from its size.
    pub(super) fn swap_seconds(&self, state: &State, model: &LocalModel) -> u32 {
        let seconds = state
            .load_seconds
            .get(&model.id)
            .copied()
            .unwrap_or_else(|| model.size_bytes.div_ceil(ASSUMED_LOAD_BYTES_PER_S) as f64);
        seconds.ceil().clamp(1.0, f64::from(u32::MAX)) as u32
    }

    pub(super) fn ticket(&self, id: &str, priority: Priority) -> Ticket<'_> {
        let mut state = lock(&self.state);
        let seq = state.next_call;
        state.next_call += 1;
        state.calls.push(Call {
            seq,
            model: id.to_string(),
            priority,
            admitted: false,
            slot_wait: false,
            need: 0,
        });
        Ticket {
            supervisor: self,
            seq,
            since: Instant::now(),
        }
    }
}
