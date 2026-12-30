//! Idle and stale unloads, GPU upgrades and settings restarts.

use super::*;

impl Supervisor {
    /// Unloads models nobody is using and nobody has used for `idle_for`, saving their slots. A
    /// model an agent is mid-turn on (even between its calls) stays. Used by the daemon's tick
    /// and by tests.
    pub async fn unload_idle_now(&self, idle_for: Duration) {
        // A swap in progress has the models' memory in hand; look again next time.
        let Ok(swapping) = Arc::clone(&self.swapping).try_lock_owned() else {
            return;
        };
        let victims: Vec<_> = {
            let mut state = lock(&self.state);
            let users = lock(&self.presence.users);
            let idle: Vec<String> = state
                .loaded
                .iter()
                .filter(|(id, entry)| {
                    !entry.busy()
                        && lock(&entry.pool.last_used).elapsed() >= idle_for
                        && Presence::claims(&users, id, &entry.batch, None) == Claim::None
                })
                .map(|(id, _)| id.clone())
                .collect();
            idle.iter()
                .filter_map(|id| state.loaded.remove_entry(id))
                .collect()
        };
        // Its sessions are done with it: it starts with a small pool again.
        for (id, _) in &victims {
            self.shrink(id);
        }
        if let Err(error) = self
            .swap_out_detached(victims, Reason::Idle, None, swapping)
            .await
        {
            tracing::warn!(%error, "could not unload idle models");
        }
    }

    /// Unloads the loaded models whose settings changed and that nobody is using: no call lease,
    /// no queued call, no agent of any session mid-turn on them. A model whose pool must grow
    /// goes as soon as no call runs on it, between its agents' calls: they are mid-turn by
    /// definition, one of them waiting for it. Waits its turn behind a load or unload in flight.
    /// Used by the daemon's tick and by tests.
    pub async fn unload_stale_now(&self) {
        let swapping = Arc::clone(&self.swapping).lock_owned().await;
        self.restart_where(swapping, |_| true).await;
    }

    /// Plans the GPU offload of every running llama.cpp model again and moves layers onto the
    /// GPU where memory has freed up since it started (`runtime.llamacpp.gpu_rebalance`).
    ///
    /// A model whose placement now would hold all its layers on the GPU, or at least a quarter
    /// more of them than it runs with, is upgraded: new calls wait while its running calls
    /// drain (at most [`REBALANCE_DRAIN`], else it is tried again later), then its slots are
    /// saved, it restarts with the new layer count, and the slots are restored. A start that
    /// fails goes back to the old layer count. One upgrade per model per [`REBALANCE_COOLDOWN`];
    /// layers never move off the GPU here (eviction and the pool governor own that), and
    /// nothing is planned while a load or unload is in flight. The residency controller calls
    /// this on every look; it plans anew every [`REBALANCE_EVERY`] and whenever the loaded
    /// models or the free VRAM changed, and returns the upgrades it started.
    pub async fn rebalance_gpu(&self) -> Vec<GpuUpgrade> {
        if !self.settings.gpu_rebalance {
            return Vec::new();
        }
        self.settle_upgrades();
        let started = self.start_upgrades();
        self.finish_upgrades().await;
        started
    }

    /// Whether restarting `model` from `now` to `best` (each a placement and its pool) is worth
    /// it: clearly more of its layers on the GPU, with a pool that is no smaller. A smaller one
    /// is taken where staying would leave the model on the CPU: from no layer on the GPU at all,
    /// or to all of them when it holds a working context or the largest recent call. Never one
    /// the largest recent call does not fit, which its agent could not go on with.
    pub(super) fn worth_moving(
        &self,
        model: &LocalModel,
        (now, now_pool): (&Placement, u32),
        (best, best_pool): (&Placement, u32),
    ) -> bool {
        if !clearly_more_on_gpu(model, now, best) {
            return false;
        }
        if best_pool >= now_pool {
            return true;
        }
        let largest_call = lock(&self.memory).largest_call(&model.id);
        if largest_call.is_some_and(|call| best_pool < call) {
            return false;
        }
        now.gpu_layers == 0
            || (best.all_layers_on_gpu
                && (largest_call.is_some() || best_pool >= moe_fit::MOE_MIN_CONTEXT))
    }

    /// Closes the books on upgrades that restarted, and puts off those whose calls did not drain.
    fn settle_upgrades(&self) {
        let now = tokio::time::Instant::now();
        let mut released = false;
        let mut state = lock(&self.state);
        let mut rebalance = lock(&self.rebalance);
        let ids: Vec<String> = rebalance.draining.keys().cloned().collect();
        for id in ids {
            let Some(upgrade) = rebalance.draining.get(&id).copied() else {
                continue;
            };
            let model = self.model(&id);
            let layers = |placement: &Placement| {
                model
                    .as_ref()
                    .map_or(placement.gpu_layers, |m| layers_on_gpu(m, placement))
            };
            match state.loaded.get_mut(&id) {
                // Unloaded for the restart: a call loads it again.
                None => {
                    if now.duration_since(upgrade.since) >= REBALANCE_COOLDOWN {
                        rebalance.draining.remove(&id);
                        rebalance.fallback.remove(&id);
                    }
                }
                Some(entry) if entry.loaded_at != upgrade.loaded_at => {
                    let landed = layers(&entry.placement);
                    tracing::info!(model = %id, from_layers = layers(&upgrade.from), to_layers = landed, wanted_layers = layers(&upgrade.to), reason = "vram_freed", "GPU offload rebalanced");
                    rebalance.draining.remove(&id);
                    rebalance.fallback.remove(&id);
                    rebalance.drain_failures.remove(&id);
                }
                Some(entry) if !entry.promoting => {
                    rebalance.draining.remove(&id);
                    rebalance.fallback.remove(&id);
                }
                Some(entry)
                    if entry.busy() && now.duration_since(upgrade.since) >= REBALANCE_DRAIN =>
                {
                    tracing::info!(model = %id, from_layers = layers(&upgrade.from), to_layers = layers(&upgrade.to), "calls did not drain in time; the GPU upgrade is tried again later");
                    entry.promoting = false;
                    entry.stale = entry.launch.restarts_for(&self.launch(&id));
                    rebalance.draining.remove(&id);
                    rebalance.fallback.remove(&id);
                    // A failed drain is an attempt like any other: the next one waits the
                    // whole cooldown, doubled for each failure in a row.
                    let failures = rebalance.drain_failures.entry(id.clone()).or_insert(0);
                    *failures = failures.saturating_add(1);
                    let wait = REBALANCE_COOLDOWN
                        .saturating_mul(1u32 << (*failures - 1).min(8))
                        .min(REBALANCE_BACKOFF_MAX);
                    rebalance.not_before.insert(id, now + wait);
                    released = true;
                }
                Some(_) => {}
            }
        }
        drop(rebalance);
        drop(state);
        if released {
            self.changed.notify_waiters();
        }
    }

    /// Flags the running llama.cpp models that would get clearly more of their layers on the
    /// GPU now, so their calls drain; returns them.
    fn start_upgrades(&self) -> Vec<GpuUpgrade> {
        // A load or unload in flight owns the memory: plan again once it is done.
        let Ok(idle) = self.swapping.try_lock() else {
            return Vec::new();
        };
        drop(idle);
        let now = tokio::time::Instant::now();
        let Some(candidates) = self.upgrade_candidates(now) else {
            return Vec::new();
        };
        let started: Vec<GpuUpgrade> = candidates
            .into_iter()
            .filter_map(|candidate| self.start_upgrade(now, candidate))
            .collect();
        if !started.is_empty() {
            self.changed.notify_waiters();
        }
        started
    }

    /// The loaded llama.cpp models running partly on the CPU that are due a look: `None` while a
    /// call waits for a model to load, or when nothing changed since the last look and it is
    /// not yet time for the next.
    fn upgrade_candidates(&self, now: tokio::time::Instant) -> Option<Vec<UpgradeCandidate>> {
        let state = lock(&self.state);
        // A call waiting for a model to load is about to take memory: leave it be.
        if state
            .calls
            .iter()
            .any(|call| !call.admitted && !state.loaded.contains_key(&call.model))
        {
            return None;
        }
        let mut ids: Vec<String> = state.loaded.keys().cloned().collect();
        ids.sort();
        let seen = (ids, self.budget().vram_bytes);
        {
            let mut rebalance = lock(&self.rebalance);
            let due = rebalance
                .looked
                .is_none_or(|at| now.duration_since(at) >= REBALANCE_EVERY)
                || rebalance.seen.as_ref() != Some(&seen);
            if !due {
                return None;
            }
            rebalance.looked = Some(now);
            rebalance.seen = Some(seen);
        }
        let rebalance = lock(&self.rebalance);
        let found = state
            .loaded
            .iter()
            .filter(|(id, entry)| {
                entry.runtime == backend::LLAMA_CPP
                    && !entry.cpu_pinned
                    && !entry.placement.all_layers_on_gpu
                    && !entry.has_crashed()
                    && !(entry.stale || entry.growing || entry.promoting)
                    && !lock(&self.memory).just_loaded(id)
                    && rebalance.not_before.get(*id).is_none_or(|at| now >= *at)
            })
            .map(|(id, entry)| {
                (
                    id.clone(),
                    entry.placement,
                    entry.pool.pool_tokens,
                    entry.loaded_at,
                )
            })
            .collect();
        drop(rebalance);
        Some(found)
    }

    /// Flags `candidate` to restart with clearly more of its layers on the GPU, if they fit now
    /// and it was not changed since it was found; returns the upgrade started.
    fn start_upgrade(
        &self,
        now: tokio::time::Instant,
        (id, now_placed, pool_tokens, loaded_at): UpgradeCandidate,
    ) -> Option<GpuUpgrade> {
        let model = self.model(&id)?;
        let (best, pool) = self.estimate_in(&model, false)?;
        if !self.worth_moving(&model, (&now_placed, pool_tokens), (&best, pool)) {
            return None;
        }
        let mut state = lock(&self.state);
        let entry = state.loaded.get_mut(&id)?;
        if entry.loaded_at != loaded_at || entry.stale || entry.growing || entry.promoting {
            return None;
        }
        entry.stale = true;
        entry.promoting = true;
        let from = Placement {
            ram_bytes: entry.placement.ram_bytes.saturating_sub(entry.cache_bytes),
            ..entry.placement
        };
        drop(state);
        let upgrade = GpuUpgrade {
            model_id: id.clone(),
            from_layers: layers_on_gpu(&model, &from),
            to_layers: layers_on_gpu(&model, &best),
        };
        tracing::info!(model = %id, from_layers = upgrade.from_layers, to_layers = upgrade.to_layers, reason = "vram_freed", "more of the model fits on the GPU now; it restarts with them once its running calls are done");
        let mut rebalance = lock(&self.rebalance);
        rebalance.draining.insert(
            id.clone(),
            Upgrade {
                since: now,
                from,
                to: best,
                loaded_at,
            },
        );
        rebalance.fallback.insert(id.clone(), from);
        rebalance.not_before.insert(id, now + REBALANCE_COOLDOWN);
        Some(upgrade)
    }

    /// Restarts the models whose calls have drained and loads them again at once, with their
    /// saved slots restored, unless a call waiting for them has done so already.
    async fn finish_upgrades(&self) {
        let drained: Vec<String> = {
            let state = lock(&self.state);
            let rebalance = lock(&self.rebalance);
            rebalance
                .draining
                .iter()
                .filter(|(id, upgrade)| {
                    state.loaded.get(*id).is_some_and(|entry| {
                        entry.loaded_at == upgrade.loaded_at && entry.promoting && !entry.busy()
                    })
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in drained {
            let Ok(swapping) = Arc::clone(&self.swapping).try_lock_owned() else {
                continue;
            };
            let idle_since = lock(&self.state).loaded.get(&id).map(|entry| {
                (
                    *lock(&entry.pool.last_used),
                    *lock(&entry.pool.last_interactive),
                )
            });
            self.restart_flagged(&id, swapping).await;
            if lock(&self.state).loaded.contains_key(&id) {
                continue;
            }
            // Waiting for a slot can take up to `max_wait_s`: in the background, so the
            // controller's tick (crash and idle unloads) is not held up meanwhile. The
            // loads guard is not held for it; `bring_back` takes it as any load does.
            match self.me.upgrade() {
                Some(supervisor) => {
                    tokio::spawn(async move {
                        supervisor.reload_after_upgrade(&id, idle_since).await;
                    });
                }
                None => self.reload_after_upgrade(&id, idle_since).await,
            }
        }
        self.settle_upgrades();
    }

    /// Loads `id` again after its GPU upgrade stopped it, keeping its idle clock as it was.
    async fn reload_after_upgrade(
        &self,
        id: &str,
        idle_since: Option<(tokio::time::Instant, Option<Instant>)>,
    ) {
        match self.bring_back(id, "residency", Reason::Promote).await {
            Ok(()) => {
                if let Some(idle_since) = idle_since {
                    self.keep_idle_since(id, idle_since);
                }
            }
            Err(error) => {
                tracing::warn!(model = %id, %error, "could not load the model again after moving it to the GPU; the next call loads it");
            }
        }
    }

    /// Restarts `id` if it waits to grow its pool or to move to the GPU and no call runs on it:
    /// the call waiting for it does this ([`Step::Restart`]).
    pub(super) async fn restart_flagged(&self, id: &str, swapping: OwnedMutexGuard<()>) {
        self.restart_where(swapping, |candidate| {
            candidate.0 == id && (candidate.1.growing || candidate.1.promoting)
        })
        .await;
    }

    /// Calls off the GPU upgrades of drained models that no longer win clearly more layers on
    /// the GPU: the memory they were planned for is gone (another model loaded, other programs
    /// took it) or a call waits to load a model. The model keeps running as it is, with its
    /// flags cleared and its waiting calls woken, and the upgrade counts as an attempt. Called
    /// with loads held off, so the fit it finds is the one the restart gets.
    fn cancel_unfit_upgrades(&self) {
        let drained: Vec<(String, Instant, Placement, u32)> = {
            let state = lock(&self.state);
            let rebalance = lock(&self.rebalance);
            rebalance
                .draining
                .iter()
                .filter_map(|(id, upgrade)| {
                    let entry = state.loaded.get(id)?;
                    (entry.loaded_at == upgrade.loaded_at && entry.promoting && !entry.busy()).then(
                        || {
                            (
                                id.clone(),
                                entry.loaded_at,
                                entry.placement,
                                entry.pool.pool_tokens,
                            )
                        },
                    )
                })
                .collect()
        };
        if drained.is_empty() {
            return;
        }
        let loading = {
            let state = lock(&self.state);
            state
                .calls
                .iter()
                .any(|call| !call.admitted && !state.loaded.contains_key(&call.model))
        };
        let mut cancelled = false;
        for (id, loaded_at, placed, pool_tokens) in drained {
            let wins = !loading
                && self.model(&id).is_some_and(|model| {
                    self.estimate_in(&model, false).is_some_and(|(best, pool)| {
                        self.worth_moving(&model, (&placed, pool_tokens), (&best, pool))
                    })
                });
            if wins {
                continue;
            }
            tracing::info!(model = %id, "the memory for the GPU upgrade is gone; the model keeps running as it is");
            let mut state = lock(&self.state);
            if let Some(entry) = state.loaded.get_mut(&id)
                && entry.loaded_at == loaded_at
            {
                entry.promoting = false;
                entry.stale = entry.launch.restarts_for(&self.launch(&id));
            }
            let mut rebalance = lock(&self.rebalance);
            rebalance.draining.remove(&id);
            rebalance.fallback.remove(&id);
            rebalance
                .not_before
                .insert(id, tokio::time::Instant::now() + REBALANCE_COOLDOWN);
            cancelled = true;
        }
        if cancelled {
            self.changed.notify_waiters();
        }
    }

    /// Restarts the stale models `chosen` picks that nobody is using (see
    /// [`Supervisor::unload_stale_now`]), holding loads (`swapping`) while they stop.
    pub(super) async fn restart_where(
        &self,
        swapping: OwnedMutexGuard<()>,
        chosen: impl Fn((&String, &Loaded)) -> bool,
    ) {
        // Loads are held off (`swapping`): what the upgrades were planned for is checked again.
        self.cancel_unfit_upgrades();
        let victims: Vec<_> = {
            let mut state = lock(&self.state);
            let users = lock(&self.presence.users);
            let stale: Vec<String> = state
                .loaded
                .iter()
                .filter(|(id, entry)| {
                    entry.stale
                        && !entry.busy()
                        && (entry.growing
                            || entry.promoting
                            || Presence::claims(&users, id, &entry.batch, None) == Claim::None)
                })
                .filter(|&(id, entry)| chosen((id, entry)))
                .map(|(id, _)| id.clone())
                .collect();
            stale
                .iter()
                .filter_map(|id| state.loaded.remove_entry(id))
                .collect()
        };
        // Told to the calls waiting while each comes back. A pool being shrunk is flagged like
        // one that grows, and is not named a growth.
        for (id, entry) in &victims {
            let next = lock(&self.grown).get(id).copied();
            let shrinks = next.is_some_and(|tokens| tokens < entry.pool.pool_tokens);
            if entry.promoting {
                lock(&self.memory).restarting(id, Restart::Promoting);
            } else if entry.growing && !shrinks {
                lock(&self.memory).restarting(id, Restart::Growing);
            } else if entry.growing && entry.balanced {
                lock(&self.memory).restarting(id, Restart::Shrinking);
            }
        }
        // Slots saved under a key the restarted server will not have could never be restored:
        // they are not saved.
        let victims = victims
            .into_iter()
            .map(|(id, mut entry)| {
                let restorable = self.model(&id).is_some_and(|model| {
                    entry.key == Some(slot_files::model_key(&model, &self.launch(&id)))
                });
                if !restorable {
                    entry.key = None;
                }
                (id, entry)
            })
            .collect::<Vec<_>>();
        let (promote, victims): (Vec<_>, Vec<_>) =
            victims.into_iter().partition(|(_, entry)| entry.promoting);
        let (grow, config): (Vec<_>, Vec<_>) =
            victims.into_iter().partition(|(_, entry)| entry.growing);
        let swapping = match self
            .swap_out_detached(promote, Reason::Promote, None, swapping)
            .await
        {
            Ok(swapping) => swapping,
            Err(error) => {
                tracing::warn!(%error, "could not restart models to place them on the GPU");
                return;
            }
        };
        let swapping = match self
            .swap_out_detached(grow, Reason::Grow, None, swapping)
            .await
        {
            Ok(swapping) => swapping,
            Err(error) => {
                tracing::warn!(%error, "could not restart models to grow their KV pool");
                return;
            }
        };
        if let Err(error) = self
            .swap_out_detached(config, Reason::Config, None, swapping)
            .await
        {
            tracing::warn!(%error, "could not restart models after a settings change");
        }
        self.changed.notify_waiters();
    }

    /// The wait a call shows while `id` is down for a restart: why it restarts.
    pub(super) fn restart_wait(&self, id: &str) -> Option<LocalWait> {
        lock(&self.memory).restart_of(id).map(|why| match why {
            Restart::Growing => LocalWait::GrowingPool,
            Restart::Promoting => LocalWait::MakingRoom,
            Restart::Shrinking => LocalWait::Loading,
        })
    }

    /// Why a call for `id` that must wait its turn waits.
    pub(super) fn why_waiting(&self, id: &str) -> LocalWait {
        let restart = self.restart_wait(id);
        match lock(&self.state).loaded.get(id) {
            None => restart.unwrap_or(LocalWait::OtherModel),
            // Its server exited: it is loaded again once the controller has unloaded it.
            Some(entry) if entry.crashed => LocalWait::Loading,
            Some(entry) if entry.growing || entry.growth.is_some() => LocalWait::GrowingPool,
            Some(entry) if entry.promoting => LocalWait::MakingRoom,
            // Stale: it restarts with new settings once free.
            Some(entry) if entry.stale => LocalWait::Loading,
            _ => LocalWait::OtherModel,
        }
    }
}

/// How many of `model`'s layers `placement` puts on the GPU: all of them when it holds every one.
pub(super) fn layers_on_gpu(model: &LocalModel, placement: &Placement) -> u32 {
    match (placement.all_layers_on_gpu, model.info.block_count) {
        (true, Some(layers)) => u32::try_from(layers).unwrap_or(u32::MAX),
        _ => placement.gpu_layers,
    }
}

/// Whether `best` puts all of `model`'s layers on the GPU where `now` does not, or at least a
/// quarter more layers than `now`: enough to be worth a restart.
fn clearly_more_on_gpu(model: &LocalModel, now: &Placement, best: &Placement) -> bool {
    if now.all_layers_on_gpu {
        return false;
    }
    if best.all_layers_on_gpu {
        return true;
    }
    let (now, best) = (layers_on_gpu(model, now), layers_on_gpu(model, best));
    best > now && u64::from(best) * 4 >= u64::from(now) * 5
}

/// A running model that may get more of its layers on the GPU: its id, placement, KV pool size
/// and when it was loaded.
type UpgradeCandidate = (String, Placement, u32, Instant);
