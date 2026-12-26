//! Swapping models out, and saving, suspending and restoring agents' slots.

use super::*;

impl Supervisor {
    /// Gives the holders of slots saved from a model with `key` their slots back on its new
    /// server; returns how many.
    pub(super) fn reserve_saved_slots(&self, pool: &SlotPool, key: u64) -> u32 {
        let Some(files) = &self.slot_files else {
            return 0;
        };
        let files = lock(files);
        let mut table = lock(&pool.table);
        let reserved = files
            .saved_for(key)
            .filter(|saved| table.reserve(saved.slot, &saved.holder))
            .count();
        u32::try_from(reserved).unwrap_or(u32::MAX)
    }

    /// Swaps out `victims` in a task of its own that holds loads (`swapping`) until their
    /// servers have exited, then hands loads back. A caller cancelled meanwhile does not cut it
    /// short: the slots are still saved and the servers still stopped, and the next load waits
    /// for them rather than starting while their memory is held.
    pub(super) async fn swap_out_detached(
        &self,
        victims: Vec<(String, Loaded)>,
        reason: Reason,
        made_room_for: Option<&str>,
        swapping: OwnedMutexGuard<()>,
    ) -> Result<OwnedMutexGuard<()>, String> {
        if victims.is_empty() {
            return Ok(swapping);
        }
        let made_room_for = made_room_for.map(str::to_string);
        // Whoever calls holds an `Arc` to it, so it is always there.
        let Some(supervisor) = self.me.upgrade() else {
            self.swap_out(victims, reason, made_room_for.as_deref())
                .await;
            return Ok(swapping);
        };
        tokio::spawn(async move {
            supervisor
                .swap_out(victims, reason, made_room_for.as_deref())
                .await;
            swapping
        })
        .await
        .map_err(|error| format!("could not swap out a model: {error}"))
    }

    /// Saves the occupied slots of models taken out of the loaded set, then stops them.
    async fn swap_out(
        &self,
        victims: Vec<(String, Loaded)>,
        reason: Reason,
        made_room_for: Option<&str>,
    ) {
        if victims.is_empty() {
            return;
        }
        for (id, loaded) in victims {
            if let Some(exit) = loaded.exit_reason() {
                self.finish_crash(id, loaded, exit).await;
                continue;
            }
            let started = Instant::now();
            let pool_tokens = loaded.pool.pool_tokens;
            let experts_in_ram = loaded.placement.cpu_moe_layers;
            let (bytes, slots) = self.save_slots(&id, &loaded, reason).await;
            // Wait for the process to exit, so the next model finds its memory free.
            loaded.server.stop().await;
            drop(loaded);
            let seconds = started.elapsed().as_secs_f64();
            tracing::info!(model = %id, reason = reason.name(), made_room_for, slots, bytes, seconds, "swapped out local model");
            let (action, reason) = if reason == Reason::Grow {
                let tokens = lock(&self.grown).get(&id).copied().unwrap_or(pool_tokens);
                // A restart with a pool smaller than it ran with is a shrink; one that moves a
                // mixture-of-experts model's experts says so.
                let reason = match self.split_change(&id, experts_in_ram, tokens) {
                    Some(reason) => reason,
                    None if tokens < pool_tokens => Reason::Shrink,
                    None => reason,
                };
                (
                    Action::ResizePool {
                        model: id.clone(),
                        tokens,
                    },
                    reason,
                )
            } else {
                (Action::Unload { model: id.clone() }, reason)
            };
            let mut moved = Move::done(action, reason).took(seconds, bytes);
            if let Some(newcomer) = made_room_for {
                moved = moved.detail(format!("made room for {newcomer}"));
            }
            self.record(moved);
            self.emit(SwapEvent {
                direction: SwapDirection::Out,
                model_id: id,
                seconds,
                bytes,
                slots,
                reason: reason.swap_label(),
            });
        }
        self.changed.notify_waiters();
    }

    /// Saves each slot holding the prompt of a holder that can still come back (one mid-turn or
    /// waiting for subagents, not one whose turn is over); returns the bytes written and slots
    /// saved.
    async fn save_slots(&self, id: &str, loaded: &Loaded, reason: Reason) -> (u64, u32) {
        let (Some(key), Some(files)) = (loaded.key, &self.slot_files) else {
            return (0, 0);
        };
        let present: HashSet<String> = lock(&self.presence.users).keys().cloned().collect();
        let occupied: Vec<_> = lock(&loaded.pool.table)
            .occupied()
            .into_iter()
            .filter(|(_, holder)| present.contains(holder))
            .collect();
        let (mut bytes, mut slots) = (0, 0);
        for (slot, holder) in occupied {
            let file = SlotFiles::file_name(key, &holder);
            // Until it is recorded, a file the save wrote is removed if the save fails or is
            // cut short, so nothing on disk escapes `swap_cache_mb`.
            let unrecorded = Forget {
                files,
                holder: &holder,
                key,
            };
            let action = Action::SaveSlot {
                model: id.to_string(),
                holder: holder.clone(),
            };
            match loaded.server.save_slot(slot, &file).await {
                Ok(saved) => {
                    bytes += saved.bytes;
                    slots += 1;
                    self.record(Move::done(action, reason).took(0.0, saved.bytes));
                    let saved = Saved {
                        holder: holder.clone(),
                        key,
                        slot,
                        file,
                        bytes: saved.bytes,
                    };
                    lock(files).record(saved, |holder| present.contains(holder));
                    unrecorded.keep();
                }
                Err(error) => {
                    tracing::warn!(%holder, slot, %error, "could not save a slot before unloading its model");
                    self.record(Move::failed(action, reason, error));
                }
            }
        }
        (bytes, slots)
    }

    /// Suspends, in the background, the slots of the agents waiting (for subagents, an
    /// approval, an answer) whose prompts sit on `model`, now that `holder` uses it: they
    /// hold cells nobody uses until they resume.
    ///
    /// Which of them give way is the policy's to say ([`ResidencyPolicy::yield_slots`]).
    pub(super) fn yield_waiters(&self, model: &str, holder: &str) {
        if self.slot_files.is_none() {
            return;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let waiting: Vec<String> = lock(&self.presence.users)
            .iter()
            .filter(|(other, user)| {
                other.as_str() != holder && user.model == model && user.waiting > 0
            })
            .map(|(other, _)| other.clone())
            .collect();
        if waiting.is_empty() {
            return;
        }
        let policy = Arc::clone(&*lock(&self.policy));
        for other in policy.yield_slots(model, holder, waiting) {
            let (me, model) = (Arc::clone(&me), model.to_string());
            tokio::spawn(async move { me.suspend_for(&model, &other, Reason::Yield).await });
        }
    }

    /// Suspends `holder`'s slot on the loaded model `model` while it waits (for subagents, an
    /// approval, an answer): saves its prompt to the slot files and frees its cells, so the
    /// other agents on the model use the pool. Its next call restores the prompt into whatever
    /// slot it gets ([`Supervisor::restore`]). Nothing happens when slots are not saved, the
    /// model is not loaded, or the holder holds no idle slot on it.
    pub async fn suspend_slot(&self, model: &str, holder: &str) {
        self.suspend_for(model, holder, Reason::Stopped).await;
    }

    /// [`Supervisor::suspend_slot`], reporting the move with `reason`; returns whether the slot
    /// was saved.
    pub(super) async fn suspend_for(&self, model: &str, holder: &str, reason: Reason) -> bool {
        let Some(files) = &self.slot_files else {
            return false;
        };
        // The slot is taken like a call takes one, so nobody uses it while it is saved, and the
        // holder's next call on the model waits for the save (see `State::saving`).
        let found = {
            let mut state = lock(&self.state);
            // A yield planned while the holder waited, which has gone on since: its slot is in
            // use again, or about to be.
            if reason == Reason::Yield
                && !lock(&self.presence.users)
                    .get(holder)
                    .is_some_and(|user| user.model == model && user.waiting > 0)
            {
                return false;
            }
            let found = state.loaded.get(model).and_then(|entry| {
                let key = entry.key?;
                let permit = Arc::clone(&entry.pool.permits).try_acquire_owned().ok()?;
                let slot = lock(&entry.pool.table).take_own(holder)?;
                Some((
                    Arc::clone(&entry.server),
                    Arc::clone(&entry.pool),
                    key,
                    slot,
                    permit,
                ))
            });
            if found.is_some() {
                state.saving.insert((model.to_string(), holder.to_string()));
            }
            found
        };
        let Some((server, pool, key, slot, _permit)) = found else {
            return false;
        };
        // Cleared however the save ends, cancellation included.
        let _saving = SavingMark {
            supervisor: self,
            model,
            holder,
        };
        let action = Action::SaveSlot {
            model: model.to_string(),
            holder: holder.to_string(),
        };
        let started = Instant::now();
        let present: HashSet<String> = lock(&self.presence.users).keys().cloned().collect();
        let present = |holder: &str| present.contains(holder);
        let file = SlotFiles::file_name(key, holder);
        let unrecorded = Forget { files, holder, key };
        let kept = match server.save_slot(slot, &file).await {
            Ok(saved) => {
                lock(files).record(
                    Saved {
                        holder: holder.to_string(),
                        key,
                        slot,
                        file,
                        bytes: saved.bytes,
                    },
                    present,
                );
                unrecorded.keep();
                let erased = server.erase_slot(slot).await;
                let moved =
                    Move::done(action, reason).took(started.elapsed().as_secs_f64(), saved.bytes);
                match erased {
                    Ok(_) => {
                        tracing::info!(%holder, model, slot, tokens = saved.tokens, reason = reason.name(), "suspended a waiting agent's slot");
                        self.record(moved);
                        true
                    }
                    Err(error) => {
                        tracing::debug!(%holder, slot, %error, "could not free a suspended slot's cells");
                        self.record(moved.detail(format!("saved; its cells stay: {error}")));
                        false
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%holder, slot, %error, "could not save a waiting agent's slot");
                self.record(Move::failed(action, reason, error));
                false
            }
        };
        // Erased, the slot holds nobody's prompt: anyone may take it first.
        lock(&pool.table).give_back_suspended(slot, holder, kept);
        self.changed.notify_waiters();
        kept
    }

    /// Saves `holder`'s slot on the loaded model `model` to disk and leaves its cells where
    /// they are, for a knowledge agent whose fork just ended without a lease to save under (a
    /// fork that was cancelled or failed): its prompt is then restorable if another agent takes
    /// the slot. Best effort: a slot that is gone, or a model that is not loaded, is reported as a
    /// failed move rather than skipped silently.
    pub async fn save_kept_slot(&self, model: &str, holder: &str) -> bool {
        let Some(files) = &self.slot_files else {
            return false;
        };
        let action = Action::SaveSlot {
            model: model.to_string(),
            holder: holder.to_string(),
        };
        let found = {
            let mut state = lock(&self.state);
            let Some(entry) = state.loaded.get(model) else {
                drop(state);
                self.record(Move::failed(
                    action,
                    Reason::Kept,
                    "the model is not loaded",
                ));
                return false;
            };
            let Some(key) = entry.key else {
                drop(state);
                self.record(Move::failed(
                    action,
                    Reason::Kept,
                    "the model's slots cannot be saved",
                ));
                return false;
            };
            let taken = Arc::clone(&entry.pool.permits)
                .try_acquire_owned()
                .ok()
                .and_then(|permit| {
                    let slot = lock(&entry.pool.table).take_own(holder)?;
                    Some((permit, slot))
                });
            let found = taken.map(|(permit, slot)| {
                (
                    Arc::clone(&entry.server),
                    Arc::clone(&entry.pool),
                    key,
                    slot,
                    permit,
                )
            });
            if found.is_some() {
                state.saving.insert((model.to_string(), holder.to_string()));
            }
            found
        };
        let Some((server, pool, key, slot, _permit)) = found else {
            self.record(Move::failed(
                action,
                Reason::Kept,
                "its slot was taken by another agent, or every slot is busy",
            ));
            return false;
        };
        let _saving = SavingMark {
            supervisor: self,
            model,
            holder,
        };
        let saved = self
            .write_kept(files, server.as_ref(), key, model, holder, slot)
            .await;
        // Its cells are untouched, so the slot is still the holder's prompt.
        lock(&pool.table).give_back_suspended(slot, holder, false);
        self.changed.notify_waiters();
        saved
    }

    /// Saves `holder`'s slot `slot` on `model` while its lease on it is still held, so a call
    /// queued for a slot cannot take it before the save; the cells stay.
    pub async fn save_leased_slot(&self, model: &str, holder: &str, slot: u32) -> bool {
        let Some(files) = &self.slot_files else {
            return false;
        };
        let found = lock(&self.state)
            .loaded
            .get(model)
            .and_then(|entry| Some((Arc::clone(&entry.server), entry.key?)));
        let Some((server, key)) = found else {
            self.record(Move::failed(
                Action::SaveSlot {
                    model: model.to_string(),
                    holder: holder.to_string(),
                },
                Reason::Kept,
                "the model is not loaded",
            ));
            return false;
        };
        self.write_kept(files, server.as_ref(), key, model, holder, slot)
            .await
    }

    /// Writes a slot to its file and records it for `holder`; reports the move either way.
    async fn write_kept(
        &self,
        files: &Mutex<SlotFiles>,
        server: &dyn Server,
        key: u64,
        model: &str,
        holder: &str,
        slot: u32,
    ) -> bool {
        let action = Action::SaveSlot {
            model: model.to_string(),
            holder: holder.to_string(),
        };
        let started = Instant::now();
        let present: HashSet<String> = lock(&self.presence.users).keys().cloned().collect();
        let file = SlotFiles::file_name(key, holder);
        let unrecorded = Forget { files, holder, key };
        match server.save_slot(slot, &file).await {
            Ok(saved) => {
                lock(files).record(
                    Saved {
                        holder: holder.to_string(),
                        key,
                        slot,
                        file,
                        bytes: saved.bytes,
                    },
                    |other| present.contains(other),
                );
                unrecorded.keep();
                self.record(
                    Move::done(action, Reason::Kept)
                        .took(started.elapsed().as_secs_f64(), saved.bytes),
                );
                true
            }
            Err(error) => {
                tracing::warn!(%holder, slot, %error, "could not save a knowledge agent's slot");
                self.record(Move::failed(action, Reason::Kept, error));
                false
            }
        }
    }

    /// Restores `holder`'s saved slot, if it has one for this server's model, into the slot it
    /// was just leased, before the lease is used.
    pub(super) async fn restore(
        &self,
        model: &str,
        holder: &str,
        lease: LocalLease,
        restore: Restore,
        cause: Reason,
    ) -> LocalLease {
        let (Some(slot), Some(key), Some(files)) = (lease.slot, restore.key, &self.slot_files)
        else {
            return lease;
        };
        let Some(saved) = lock(files).find(holder, key) else {
            return lease;
        };
        // A knowledge agent's slot is restored only when its cells are gone: the slot it got
        // still holds its prompt (a hot hit), so nothing is read and the file stays.
        let kept = lock(&self.presence.users)
            .get(holder)
            .is_some_and(|user| user.kept > 0);
        if kept && restore.intact {
            return lease;
        }
        // Cleared when the call's wait ends (see `Waiting`).
        lock(&self.waits).insert(holder.to_string(), LocalWait::RestoringContext);
        // It stays recorded while it is read, and is forgotten with its file once read, failed,
        // or cancelled, so no file is left on disk outside the index. A kept holder's file
        // outlives the restore: the next interference restores it again.
        let forget = Forget { files, holder, key };
        let action = Action::RestoreSlot {
            model: model.to_string(),
            holder: holder.to_string(),
        };
        let started = Instant::now();
        match restore.server.restore_slot(slot, &saved.file).await {
            Ok(restored) => {
                tracing::info!(%holder, slot, tokens = restored.tokens, bytes = restored.bytes, "restored a saved slot");
                self.record(
                    Move::done(action, cause).took(started.elapsed().as_secs_f64(), restored.bytes),
                );
                if kept {
                    forget.keep();
                }
            }
            Err(error) => {
                tracing::warn!(%holder, slot, %error, "could not restore a saved slot; its prompt will be read again");
                self.record(Move::failed(action, cause, error));
            }
        }
        lease
    }

    pub(super) fn emit(&self, event: SwapEvent) {
        // No receivers just means nobody is listening.
        let _ = self.events.send(event);
    }

    /// Reports a move to whoever listens ([`Supervisor::moves`]).
    pub(super) fn record(&self, moved: Move) {
        let _ = self.moves.send(moved);
    }
}
