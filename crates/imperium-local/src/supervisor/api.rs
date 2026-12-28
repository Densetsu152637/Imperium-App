//! The [`LocalModels`] implementation and the availability the callers see.

use super::*;

impl Supervisor {
    /// The window the model's server has or would start with, before any refusal lowers it.
    fn raw_planned_context(&self, id: &str) -> Option<u64> {
        if !self.has_model(id) {
            return None;
        }
        self.look_at_growth_again(id);
        // A loaded server's context, else what the model would be started with.
        let context = self
            .loaded()
            .into_iter()
            .find(|loaded| loaded.model_id == id)
            .map_or_else(|| self.launch(id).context, |loaded| loaded.context);
        (context > 0).then_some(u64::from(context))
    }

    /// Which server of the balanced model `id` runs, by when it was loaded; `None` for any other.
    fn balanced_server(&self, id: &str) -> Option<Instant> {
        let state = lock(&self.state);
        let entry = state.loaded.get(id).filter(|entry| entry.balanced)?;
        Some(entry.loaded_at)
    }

    /// The model's reply cap, 0 for none: a loaded server's (settings apply without a restart),
    /// else its launch's.
    fn max_output_of(&self, id: &str) -> u32 {
        let loaded = lock(&self.state)
            .loaded
            .get(id)
            .map(|loaded| loaded.pool.max_output_tokens.load(Ordering::SeqCst));
        loaded.unwrap_or_else(|| self.launch(id).max_output_tokens)
    }

    /// Where `id` stands for a requester of `session` (`None`: every claim is another session's).
    fn availability_of(&self, id: &str, session: Option<&str>) -> Availability {
        let Some(model) = self.model(id) else {
            return Availability::Unavailable;
        };
        let Some(backend) = self.backend(model.format) else {
            return Availability::Unavailable;
        };
        let place = self.placer(&model, Arc::clone(backend));
        let mut state = lock(&self.state);
        if state.recovery_problem(id).is_some() {
            return Availability::Unavailable;
        }
        if let Some(entry) = state.loaded.get(id) {
            return if entry.pool.permits.available_permits() > 0 {
                Availability::Loaded
            } else {
                // Busy: it can take the work once a slot frees.
                Availability::Fits
            };
        }
        let users = lock(&self.presence.users);
        let (residents, _) = self.residents(&state, &users, None, session);
        drop(users);
        let policy = self.policy(&mut state);
        let outlook = arbiter::outlook(place, self.budget(), &residents, policy);
        match outlook {
            Outlook::Fits => Availability::Fits,
            Outlook::Swap => Availability::Swap {
                seconds: self.swap_seconds(&state, &model),
            },
            Outlook::Unavailable => Availability::Unavailable,
        }
    }
}

impl Supervisor {
    /// Starts or reuses a model for the user's explicit test, including one paused after a GPU
    /// failure. Call this only after authorizing the user action.
    pub async fn acquire_for_test(
        &self,
        id: &str,
        request: LocalRequest,
    ) -> Result<LocalLease, String> {
        self.acquire_slot(id, "models.test", request, AcquireMode::UserTest)
            .await
            .map_err(|error| error.to_string())
    }
}

impl LocalModels for Supervisor {
    fn availability(&self, id: &str) -> Availability {
        self.availability_of(id, None)
    }

    fn availability_for(&self, id: &str, session: &str) -> Availability {
        self.availability_of(id, Some(session))
    }

    fn has_model(&self, id: &str) -> bool {
        lock(&self.models).iter().any(|model| model.id == id)
    }

    fn problem(&self, id: &str) -> Option<String> {
        let model = self.model(id)?;
        if let Some(problem) = self.recovery_problem(id) {
            return Some(format!("is paused. {problem}"));
        }
        if let Some(problem) = model.info.load_problem {
            return Some(problem);
        }
        self.backend(model.format)
            .is_none()
            .then(|| "has no local runtime available that can serve it".into())
    }

    fn reasons(&self, id: &str) -> Option<bool> {
        let set = lock(&self.model_settings)
            .get(id)
            .and_then(|settings| settings.reasoning);
        set.or_else(|| {
            lock(&self.models)
                .iter()
                .find(|model| model.id == id)?
                .info
                .template_reasons
        })
    }

    fn effort_sent(&self, id: &str, effort: imperium_api::Effort) -> Option<String> {
        let model = self.model(id)?;
        let known = model.info.template_efforts?;
        let sent = known.nearest(effort.field()).unwrap_or("default");
        (sent != effort.field()).then(|| sent.to_owned())
    }

    fn refusals_removed(&self, id: &str) -> Option<String> {
        lock(&self.models)
            .iter()
            .find(|model| model.id == id)?
            .refusals_removed()
    }

    fn planned_context(&self, id: &str) -> Option<u64> {
        let planned = self.raw_planned_context(id)?;
        let refused = lock(&self.refused_context).get(id).copied();
        let window = match refused {
            Some(refused)
                if refused.planned == planned && refused.server == self.balanced_server(id) =>
            {
                planned.min(refused.limit)
            }
            _ => planned,
        };
        (window > 0).then_some(window)
    }

    fn note_context_limit(&self, id: &str, limit: u64) {
        let Some(planned) = self.raw_planned_context(id) else {
            return;
        };
        if limit == 0 || limit >= planned {
            return;
        }
        let server = self.balanced_server(id);
        let mut refused = lock(&self.refused_context);
        let lower = refused.get(id).is_none_or(|known| {
            known.planned != planned || known.server != server || limit < known.limit
        });
        if lower {
            refused.insert(
                id.to_owned(),
                RefusedContext {
                    limit,
                    planned,
                    server,
                },
            );
        }
    }

    fn pool_grows(&self, id: &str) -> bool {
        let loaded = lock(&self.state).loaded.get(id).map(|entry| entry.balanced);
        loaded.unwrap_or_else(|| self.balance(id).is_some())
    }

    fn context_refused(&self, id: &str, limit: u64, prompt: Option<u64>) -> bool {
        self.refused_at_pool(id, limit, prompt)
    }

    fn reply_reserve(&self, id: &str) -> Option<u64> {
        if !self.has_model(id) {
            return None;
        }
        Some(u64::from(context::reply_tokens(self.max_output_of(id))))
    }

    fn reply_cap(&self, id: &str) -> Option<u64> {
        if !self.has_model(id) {
            return None;
        }
        let cap = self.max_output_of(id);
        (cap > 0).then_some(u64::from(cap))
    }

    fn thinking_allowance(&self, _id: &str) -> Option<u32> {
        let limit = self.settings.max_thinking_tokens;
        (limit > 0).then_some(limit)
    }

    fn slots(&self, id: &str) -> Option<u32> {
        if !self.has_model(id) {
            return None;
        }
        // A loaded server's slots, else what the model would be started with.
        let loaded = lock(&self.state)
            .loaded
            .get(id)
            .map(|loaded| loaded.pool.slots);
        Some(loaded.unwrap_or_else(|| self.launch(id).slots).max(1))
    }

    fn wait_reason(&self, holder: &str) -> Option<LocalWait> {
        lock(&self.waits).get(holder).copied()
    }

    fn slots_in_use(&self, model: &str) -> Option<u32> {
        lock(&self.state)
            .loaded
            .get(model)
            .map(|loaded| loaded.in_use())
    }

    fn acquire<'a>(&'a self, id: &'a str, holder: &'a str) -> AcquireFuture<'a> {
        self.acquire_with(id, holder, LocalRequest::default())
    }

    fn acquire_as<'a>(
        &'a self,
        id: &'a str,
        holder: &'a str,
        priority: Priority,
    ) -> AcquireFuture<'a> {
        self.acquire_with(
            id,
            holder,
            LocalRequest {
                priority,
                ..LocalRequest::default()
            },
        )
    }

    fn acquire_with<'a>(
        &'a self,
        id: &'a str,
        holder: &'a str,
        request: LocalRequest,
    ) -> AcquireFuture<'a> {
        Box::pin(async move {
            self.acquire_slot(id, holder, request, AcquireMode::Automatic(Reason::Call))
                .await
                .map_err(|error| error.to_string())
        })
    }

    /// Never loads, restarts, grows or moves a model: decided where slots are handed out, so a
    /// swap-out between a caller's check and its call is answered with
    /// [`AcquireError::NotLoaded`], not a load.
    fn acquire_loaded<'a>(
        &'a self,
        id: &'a str,
        holder: &'a str,
        request: LocalRequest,
    ) -> LoadedFuture<'a> {
        Box::pin(self.acquire_slot(id, holder, request, AcquireMode::LoadedOnly))
    }

    fn attach(&self, model: &str, holder: &str) -> LocalPresence {
        self.presence
            .enter(&self.changed, model, holder, Mark::Working)
    }

    /// While it waits, `holder`'s slot on `model` is suspended as soon as another agent takes a
    /// slot on the same model ([`Supervisor::suspend`]); its next call restores it.
    fn waiting(&self, model: &str, holder: &str) -> LocalPresence {
        self.presence
            .enter(&self.changed, model, holder, Mark::Waiting)
    }

    fn keep(&self, model: &str, holder: &str) -> LocalPresence {
        self.presence
            .enter(&self.changed, model, holder, Mark::Kept)
    }

    fn save_kept<'a>(&'a self, model: &'a str, holder: &'a str) -> SuspendFuture<'a> {
        Box::pin(async move {
            self.save_kept_slot(model, holder).await;
        })
    }

    fn save_leased<'a>(&'a self, model: &'a str, holder: &'a str, slot: u32) -> ResumeFuture<'a> {
        Box::pin(async move {
            if self.save_leased_slot(model, holder, slot).await {
                Ok(())
            } else {
                Err("the slot could not be saved".to_string())
            }
        })
    }

    fn drop_saved(&self, holder: &str) {
        if let Some(files) = &self.slot_files {
            lock(files).forget_holder(holder);
        }
    }

    fn fork_fits(&self, _asker_model: &str, fork_model: &str) -> bool {
        let state = lock(&self.state);
        let Some(entry) = state.loaded.get(fork_model) else {
            return false;
        };
        // The asker holds no slot while it waits: one free permit is enough, even on its own
        // model.
        entry.pool.permits.available_permits() >= 1
    }

    fn swap_cache_bytes(&self) -> Option<u64> {
        self.slot_files
            .as_ref()
            .map(|files| lock(files).capacity_bytes())
    }

    fn kv_bytes_per_token(&self, id: &str) -> Option<u64> {
        let model = self.model(id)?;
        let launch = self.launch(id);
        model.info.kv_bytes_per_token_kv(
            crate::planner::cache_element_bytes(&launch.cache_type_k),
            crate::planner::cache_element_bytes(&launch.cache_type_v),
        )
    }

    fn suspended(&self, holder: &str) -> bool {
        self.slot_files
            .as_ref()
            .is_some_and(|files| lock(files).holds(holder))
    }

    fn suspend<'a>(&'a self, model: &'a str, holder: &'a str) -> SuspendFuture<'a> {
        Box::pin(self.suspend_slot(model, holder))
    }

    /// Brings `holder`'s context back ahead of its next call, reported as [`Reason::Resume`].
    fn resume<'a>(&'a self, model: &'a str, holder: &'a str) -> ResumeFuture<'a> {
        Box::pin(self.bring_back(model, holder, Reason::Resume))
    }

    fn record_throughput(&self, model: &str, completion_tokens: u64, generating: Duration) {
        if completion_tokens == 0 || generating.is_zero() {
            return;
        }
        lock(&self.state)
            .throughput
            .entry(model.to_string())
            .or_default()
            .add(completion_tokens as f64, generating.as_secs_f64());
    }

    fn tokens_per_s(&self, model: &str) -> Option<f64> {
        Supervisor::tokens_per_s(self, model)
    }

    fn load_s(&self, model: &str) -> u32 {
        let Some(known) = self.model(model) else {
            return 0;
        };
        let state = lock(&self.state);
        if state.loaded.contains_key(model) {
            return 0;
        }
        self.swap_seconds(&state, &known)
    }

    fn queue_wait_s(&self, model: &str) -> u32 {
        let state = lock(&self.state);
        let Some(loaded) = state.loaded.get(model) else {
            return 0;
        };
        if loaded.pool.permits.available_permits() > 0 {
            return 0;
        }
        // Every call queued ahead of this one, and this one, share the slots.
        let ahead = f64::from(loaded.pool.waiting.load(Ordering::SeqCst)) + 1.0;
        let slots = f64::from(loaded.pool.slots.max(1));
        let per_call = state
            .throughput
            .get(model)
            .and_then(Throughput::seconds_per_call)
            .unwrap_or(DEFAULT_CALL_SECONDS);
        (ahead / slots * per_call).ceil() as u32
    }
}
