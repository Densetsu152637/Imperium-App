//! Executing residency actions, background policy, and per-model settings and lanes.

use super::*;

impl Supervisor {
    /// Carries out what the residency controller decided. Nothing in use is ever moved:
    ///
    /// - [`Action::Unload`] unloads a model nobody uses (no slot in use, no call queued, no
    ///   agent mid-turn on it), saving its slots; [`Reason::Config`] restarts a model whose
    ///   settings changed the same way. [`Reason::Crashed`] takes a model whose server exited out
    ///   of the loaded set whoever holds it (there is nothing left to save or wait for), and
    ///   refuses one whose server still runs.
    /// - [`Action::SaveSlot`] saves an agent's slot and frees its cells (it must not be in use).
    /// - [`Action::RestoreSlot`] and [`Action::Load`] bring an agent's context back ahead of its
    ///   next call, loading its model if needed, with a call that reserves almost nothing.
    /// - [`Action::ResizePool`] makes a model restart with a pool of `tokens` once no call runs
    ///   on it: at least that many to grow (a waiting call restarts it, else it restarts and is
    ///   loaded again at once), exactly that many to shrink. A shrink is refused, changing
    ///   nothing, while the model is in use, waited for, claimed by an agent mid-turn, or while
    ///   a load or unload is in flight; it restarts the model and loads it again at once. The same
    ///   holds for a balanced pool either way: a call that needs a larger one restarts the model
    ///   itself ([`Supervisor::settle_growth`]).
    /// - [`Action::SetBudget`] replaces the memory budget.
    pub async fn execute(&self, action: Action, reason: Reason) -> Result<(), String> {
        match action {
            Action::Unload { model } if reason == Reason::Config => {
                let swapping = Arc::clone(&self.swapping).lock_owned().await;
                self.restart_where(swapping, |(id, entry)| {
                    *id == model && !entry.growing && !entry.promoting
                })
                .await;
                Ok(())
            }
            Action::Unload { model } if reason == Reason::Crashed => {
                self.unload_crashed(&model).await
            }
            Action::Pause { .. } => Err("a recovery pause requires a runtime failure".into()),
            Action::Unload { model } => self
                .unload_for(&model, reason)
                .await
                .map_err(|error| error.to_string()),
            Action::SaveSlot { model, holder } => {
                if self.suspend_for(&model, &holder, reason).await {
                    Ok(())
                } else {
                    Err(format!("{holder} holds no idle saved-able slot on {model}"))
                }
            }

            Action::RestoreSlot { model, holder } => self.bring_back(&model, &holder, reason).await,
            Action::Load { model } => self.bring_back(&model, "residency", reason).await,
            Action::ResizePool { model, tokens } => self.resize_pool(model, tokens, reason).await,
            Action::SetBudget {
                vram_bytes,
                ram_bytes,
            } => {
                let unified = self.budget().unified;
                self.set_budget(
                    Budget {
                        vram_bytes,
                        ram_bytes,
                        unified,
                    },
                    reason,
                );
                Ok(())
            }
        }
    }

    /// [`Action::ResizePool`]: restarts `model` with a pool of `tokens` once no call runs on it.
    async fn resize_pool(&self, model: String, tokens: u32, reason: Reason) -> Result<(), String> {
        let (busy, held, idle_since, previous) = {
            let mut state = lock(&self.state);
            let users = lock(&self.presence.users);
            let called = state.calls.iter().any(|call| call.model == model);
            let Some(entry) = state.loaded.get_mut(&model) else {
                return Err(format!("{model} is not loaded"));
            };
            if entry.pool.tokens.is_none() || entry.launch.pool_fixed {
                return Err(format!("the KV pool of {model} cannot grow"));
            }
            // A shrink is never worth holding calls back for: it happens only while
            // nothing runs on the model, no call waits for it, no agent is mid-turn on
            // it (between its calls), and no load or unload is in flight, so a call
            // arriving meanwhile never waits out another model's load behind it. The
            // next look decides afresh.
            let held = if tokens < entry.pool.pool_tokens || entry.balanced {
                let waited_for = entry.balanced && called;
                if entry.busy() || entry.stale || entry.growing || entry.promoting || waited_for {
                    return Err(format!("{model} is in use, so its KV pool is not shrunk"));
                }
                if Presence::claims(&users, &model, &entry.batch, None) != Claim::None {
                    return Err(format!(
                        "an agent is mid-turn on {model}, so its KV pool is not shrunk"
                    ));
                }
                let Ok(swapping) = Arc::clone(&self.swapping).try_lock_owned() else {
                    return Err(format!(
                        "a model is loading or unloading, so the KV pool of {model} is \
                         not shrunk now"
                    ));
                };
                Some(swapping)
            } else {
                None
            };
            entry.flag_growth();
            if entry.balanced {
                lock(&self.memory).balanced.move_idle(&model);
            }
            let idle_since = (
                *lock(&entry.pool.last_used),
                *lock(&entry.pool.last_interactive),
            );
            (entry.busy(), held, idle_since, entry.pool.pool_tokens)
        };
        if held.is_some() {
            // The pool it starts with next is the one asked for, not the most it grew to.
            lock(&self.grown).insert(model.clone(), tokens);
            lock(&self.memory).remember(&model, previous);
        } else {
            self.grow_to(&model, tokens);
        }
        self.changed.notify_waiters();
        if busy {
            // A call waits for it: that call restarts it ([`Step::Restart`]).
            return Ok(());
        }
        let swapping = match held {
            Some(swapping) => swapping,
            None => Arc::clone(&self.swapping).lock_owned().await,
        };
        self.restart_flagged(&model, swapping).await;
        // Nothing waited to load it again: it is loaded with its new pool now, so a
        // resize never unloads a model (only `idle_unload_s` does).
        if !lock(&self.state).loaded.contains_key(&model) {
            self.bring_back(&model, "residency", reason).await?;
            self.keep_idle_since(&model, idle_since);
        }
        Ok(())
    }

    /// Takes a slot on `model` for `holder` with a call that reserves almost nothing, so its
    /// saved context (if any) is restored and the model loaded if needed, then lets it go: the
    /// slot stays `holder`'s for its next call.
    pub(super) async fn bring_back(
        &self,
        model: &str,
        holder: &str,
        reason: Reason,
    ) -> Result<(), String> {
        let request = LocalRequest {
            priority: Priority::Interactive,
            prompt_tokens: Some(0),
            uncapped: false,
            extra_reply: 0,
            expected_prompt: None,
        };
        self.acquire_slot(model, holder, request, AcquireMode::Automatic(reason))
            .await
            .map(drop)
            .map_err(|error| error.to_string())
    }

    /// A slot on `id` for `holder`'s call that never swaps a loaded model out: it fails with
    /// "needs eviction of <model>" when loading `id` would take one out.
    pub async fn acquire_beside(
        &self,
        id: &str,
        holder: &str,
        request: LocalRequest,
    ) -> Result<LocalLease, String> {
        self.acquire_slot(id, holder, request, AcquireMode::NoSwap)
            .await
            .map_err(|error| error.to_string())
    }

    /// Puts back when `id` was last used, and last used by the user's own calls, after a
    /// restart that only resized its pool, so the reload does not count as use: the idle unload
    /// and the interactive hold still run from the last real call. Left alone when a call runs
    /// on it or waits for it by now.
    pub(super) fn keep_idle_since(
        &self,
        id: &str,
        (used, interactive): (tokio::time::Instant, Option<Instant>),
    ) {
        let state = lock(&self.state);
        if let Some(entry) = state.loaded.get(id)
            && !entry.busy()
        {
            *lock(&entry.pool.last_used) = used;
            *lock(&entry.pool.last_interactive) = interactive;
        }
    }

    /// Sets how background calls give way to the user's: they wait while `view` reports
    /// `Saturated`, and may not swap out a model the user's own calls used within
    /// `interactive_hold`.
    pub fn set_background_policy(&self, view: Arc<dyn LoadView>, interactive_hold: Duration) {
        *lock(&self.background) = BackgroundPolicy {
            view: Some(view),
            hold: interactive_hold,
        };
        self.changed.notify_waiters();
    }

    /// Slots in use and calls queued, by whose they are.
    pub fn activity(&self) -> Activity {
        let state = lock(&self.state);
        let mut activity = Activity::default();
        for loaded in state.loaded.values() {
            let interactive = loaded.pool.held_interactive.load(Ordering::SeqCst);
            activity.interactive_in_use += interactive;
            activity.background_in_use += loaded.in_use().saturating_sub(interactive);
            activity.interactive_queued += loaded.pool.waiting_interactive.load(Ordering::SeqCst);
        }
        // The user's calls waiting for room to load their model count as queued too.
        let loading = state
            .calls
            .iter()
            .filter(|call| call.priority == Priority::Interactive && !call.admitted)
            .count();
        activity.interactive_queued += u32::try_from(loading).unwrap_or(u32::MAX);
        activity
    }

    /// Models swapped out to make room in the last minute.
    pub fn recent_swaps(&self) -> u32 {
        let mut state = lock(&self.state);
        // Counts over the window `max_swaps_per_min` counts over.
        state.swaps(u32::MAX);
        u32::try_from(state.swaps.len()).unwrap_or(u32::MAX)
    }

    /// Whether the machine is saturated, so background calls wait.
    pub(super) fn saturated(&self) -> bool {
        lock(&self.background)
            .view
            .as_ref()
            .is_some_and(|view| view.level() == MachineLoad::Saturated)
    }

    /// Pins the models named in `pins` (model id to how it is served) to the CPU lane,
    /// replacing the earlier pins. Models already loaded keep the placement they were started
    /// with until they restart; one whose settings changed restarts once nothing is using it.
    pub fn set_cpu_pinned(&self, pins: HashMap<String, CpuLane>) {
        *lock(&self.cpu_pinned) = pins;
        self.mark_stale();
    }

    /// Replaces the per-model settings. Loaded models whose launch shape changed are marked
    /// stale; the residency controller restarts them once nothing is using them (see
    /// `unload_stale_now`). This never waits.
    pub fn set_model_settings(&self, settings: BTreeMap<String, LocalModelSettings>) {
        {
            let previous = lock(&self.model_settings);
            lock(&self.load_failures).retain(|id, _| previous.get(id) == settings.get(id));
            lock(&self.vram_reserve).retain(|id, _| previous.get(id) == settings.get(id));
            lock(&self.memory)
                .balanced
                .retain_caps(|id| previous.get(id) == settings.get(id));
        }
        *lock(&self.model_settings) = settings;
        lock(&self.draft_failed).clear();
        self.mark_stale();
    }

    /// Marks the loaded models whose launch shape differs from the settings now. The residency
    /// controller restarts them once nothing is using them ([`Reason::Config`]).
    pub(super) fn mark_stale(&self) {
        {
            let mut state = lock(&self.state);
            let ids: Vec<String> = state.loaded.keys().cloned().collect();
            for id in ids {
                let now = self.launch(&id);
                if let Some(entry) = state.loaded.get_mut(&id) {
                    // A model waiting to grow or to move to the GPU stays flagged: its
                    // restart picks the new settings up too.
                    entry.stale =
                        entry.launch.restarts_for(&now) || entry.growing || entry.promoting;
                    entry.retune(&now);
                }
            }
        }
        self.changed.notify_waiters();
    }

    /// How `id` is served if it is pinned to the CPU lane.
    pub fn cpu_lane(&self, id: &str) -> Option<CpuLane> {
        lock(&self.cpu_pinned).get(id).copied().map(|lane| CpuLane {
            slots: lane.slots.max(1),
            ..lane
        })
    }

    /// The slots of `id` if it is pinned to the CPU lane.
    pub fn cpu_slots(&self, id: &str) -> Option<u32> {
        self.cpu_lane(id).map(|lane| lane.slots)
    }
}
