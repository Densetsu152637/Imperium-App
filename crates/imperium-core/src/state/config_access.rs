use super::*;

impl DaemonState {
    /// The settings in effect. Saving model settings replaces the snapshot, so callers read it
    /// when they need it rather than keeping it.
    pub fn settings(&self) -> Arc<Settings> {
        Arc::clone(&self.settings.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Keeps the layers `config` merged, which the settings were built from: saving model
    /// settings then changes only what the app file sets, never what other files say now.
    pub fn remember_config(&self, config: &Config) {
        *self
            .config_layers
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(config.layers().to_vec());
    }

    /// The layers kept by [`DaemonState::remember_config`].
    pub(crate) fn config_layers(&self) -> Option<Vec<Layer>> {
        self.config_layers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Replaces the settings snapshot, such as after the app saved model settings.
    pub(crate) fn replace_settings(&self, mut settings: Settings) {
        // The team layer goes over whatever the files gave.
        imperium_config::apply_team_file(self.paths.config_dir(), &mut settings);
        self.resolve_isolation(&mut settings);
        protect_extension_dirs(&self.paths, &settings);
        // The user's permission lists apply to running sessions from their next call.
        self.permissions.set_lists(&settings.permissions);
        *self
            .settings
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(settings);
        // A changed `mcp.trusted_projects` can newly admit a project's plugin folders, so guard
        // them now rather than at that environment's next session.
        self.guard_environment_plugin_folders();
    }

    /// The store every secret is read from.
    pub fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }

    pub fn data_dir(&self) -> &Path {
        self.paths.data_dir()
    }

    /// Where Imperium's llama.cpp builds are installed: machine-wide, then the user's.
    pub fn runtime_roots(&self) -> imperium_local::runtime::Roots {
        imperium_local::runtime::Roots::of(&self.paths)
    }

    /// Sends a notification to every connected client.
    pub fn announce(&self, method: &str, params: impl serde::Serialize) {
        let params = serde_json::to_value(params).expect("notifications serialise to JSON");
        // No receivers just means no client is connected.
        let _ = self.announcements.send(Notification::new(method, params));
    }

    pub fn announcements(&self) -> broadcast::Receiver<Notification> {
        self.announcements.subscribe()
    }
    /// The local model runtime, when it is running.
    /// This state as an `Arc`, for work handed to another task; `None` while it is dropped.
    pub(crate) fn this(&self) -> Option<Arc<DaemonState>> {
        self.me.upgrade()
    }

    pub(crate) fn local_runtime(&self) -> Option<&LocalRuntime> {
        self.local.get()
    }

    /// Local models, the hardware they are planned against, and what is loaded.
    pub fn local_models(&self) -> LocalModelListResult {
        let settings = self.settings();
        match self.local.get() {
            Some(local) => local.listing_with(&settings),
            None => LocalModelListResult {
                configured_folders: settings
                    .models
                    .folders
                    .iter()
                    .map(|folder| folder.display().to_string())
                    .collect(),
                default_model: settings.models.default.clone(),
                local_enabled: settings.models.local.enabled,
                ..crate::local::disabled()
            },
        }
    }

    /// The resource monitor behind `system.resources`.
    pub fn resource_monitor(&self) -> &Arc<crate::resources::ResourceMonitor> {
        &self.resources
    }

    /// Local models loaded now, in use or idle.
    pub fn loaded_local_models(&self) -> Vec<imperium_local::supervisor::LoadedStatus> {
        self.local
            .get()
            .map(|local| local.supervisor.loaded())
            .unwrap_or_default()
    }

    /// The video memory local models may take (`None`: unknown), and what loading each of
    /// `models` that is not loaded would take.
    pub(crate) fn local_room(
        &self,
        models: &[String],
    ) -> (
        Option<u64>,
        std::collections::HashMap<String, imperium_api::Placement>,
    ) {
        let Some(local) = self.local.get() else {
            return Default::default();
        };
        let budget = Some(local.supervisor.budget().vram_bytes).filter(|bytes| *bytes > 0);
        let estimates = local
            .supervisor
            .models()
            .into_iter()
            .filter(|model| models.contains(&model.id))
            .filter_map(|model| {
                let (placed, _) = local.supervisor.estimate(&model)?;
                let placement = imperium_api::Placement {
                    vram_bytes: placed.vram_bytes,
                    ram_bytes: placed.ram_bytes,
                };
                Some((model.id, placement))
            })
            .collect();
        (budget, estimates)
    }

    /// Unloads an idle local model now.
    ///
    /// A model with a slot in use, a call queued, or an agent mid-turn on it is not unloaded.
    pub async fn unload_local_model(&self, model: &str) -> Result<(), String> {
        let residency = self
            .local
            .get()
            .map(|local| Arc::clone(&local.residency))
            .ok_or_else(|| format!("{model} is not loaded: no local runtime is running"))?;
        residency.unload(model).await
    }

    /// The memory local models may use, when the local runtime is running.
    pub fn local_budget(&self) -> Option<imperium_local::planner::Budget> {
        self.local.get().map(LocalRuntime::budget)
    }

    /// Scans the model folders again (after a download), starting the local runtime when it
    /// was not running for want of folders. Must run inside the Tokio runtime; it blocks.
    pub fn rescan_local_models(self: &Arc<Self>) {
        if let Some(local) = self.local.get() {
            local.rescan(&self.paths, &self.settings());
            return self.apply_local_settings(local);
        }
        let Some(started) = LocalRuntime::start(&self.paths, &self.settings()) else {
            return;
        };
        let installed = {
            let closed = self
                .local_start_closed
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if *closed {
                return;
            }
            self.local.set(started).is_ok()
        };
        if installed {
            if let Some(local) = self.local.get() {
                local.set_runtime_hooks(crate::llama_runtime::Hooks::new(self));
                self.apply_local_settings(local);
                self.announce_swaps(local);
                self.announce_moves(local);
            }
        } else if let Some(local) = self.local.get() {
            // Another download started it first, perhaps before this one's files landed.
            local.rescan(&self.paths, &self.settings());
            self.apply_local_settings(local);
        }
    }

    /// Closes lazy runtime installation and drains accepted recovery writes at daemon shutdown.
    pub async fn finish_local_recovery(&self) {
        let supervisor = {
            let mut closed = self
                .local_start_closed
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *closed = true;
            self.local_supervisor()
        };
        if let Some(supervisor) = supervisor {
            supervisor.finish_recovery_writes().await;
        }
    }

    /// Hands the local runtime the per-model settings in effect, read under the lock that
    /// serialises saves: a save is never overwritten by a snapshot taken before it.
    fn apply_local_settings(&self, local: &LocalRuntime) {
        let _saving = self
            .config_saves
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        local.apply_model_settings(&self.settings());
    }

    pub fn downloads(&self) -> &Downloads {
        &self.downloads
    }

    /// Local model benchmark runs ([`crate::bench`]).
    pub fn bench(&self) -> &Bench {
        &self.bench
    }

    /// The Hugging Face Hub: `HF_ENDPOINT` and a token from `HF_TOKEN` or the secret store,
    /// read on each use so a newly stored token is picked up.
    pub fn hub(&self) -> imperium_local::hf::Hub {
        self.hub
            .get()
            .cloned()
            .unwrap_or_else(|| imperium_local::hf::Hub::from_env(self.secrets.as_ref()))
    }

    /// Uses `gh` (GitHub's CLI) at this path instead of the one on the PATH, such as a fake in
    /// tests. Call once.
    pub fn use_gh(&self, gh: PathBuf) {
        let _ = self.gh.set(gh);
    }

    /// The `gh` set with [`Self::use_gh`], if any.
    pub(crate) fn gh_override(&self) -> Option<PathBuf> {
        self.gh.get().cloned()
    }

    /// The supervised local whisper, once local transcription has been used or set up.
    pub fn speech_server(&self) -> Option<Arc<imperium_local::speech::SpeechServer>> {
        self.speech_slot().server.clone()
    }

    /// Transcribes with `server` instead of one built from `[voice.local]`, such as one that
    /// starts a fake in tests. Call once, before the first recording; returns whether it was
    /// taken.
    pub fn use_speech_server(&self, server: Arc<imperium_local::speech::SpeechServer>) -> bool {
        let mut slot = self.speech_slot();
        if slot.server.is_some() {
            return false;
        }
        slot.server = Some(server);
        slot.fixed = true;
        true
    }

    /// Stops the local whisper, if one is running: the daemon is shutting down.
    pub async fn stop_speech(&self) {
        if let Some(server) = self.speech_server() {
            server.shutdown().await;
        }
    }

    pub(crate) fn speech_slot(&self) -> std::sync::MutexGuard<'_, crate::voice::SpeechSlot> {
        self.speech
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The language-model supervisor, when local models are supervised.
    pub(crate) fn local_supervisor(&self) -> Option<Arc<imperium_local::supervisor::Supervisor>> {
        self.local.get().map(|local| Arc::clone(&local.supervisor))
    }

    /// Uses `hub` instead of the environment's, such as a local fake in tests. Call once.
    pub fn use_hub(&self, hub: imperium_local::hf::Hub) {
        let _ = self.hub.set(hub);
    }

    /// Asks the daemon to stop; `main` waits on [`Self::shutdown_requested`].
    pub fn request_shutdown(&self) {
        // From here on no client may take a lease: it would be attached to a daemon on its way
        // out.
        self.lifetime.mark_exiting();
        self.shutdown.notify_one();
    }

    /// Completes when a client has asked the daemon to stop.
    pub async fn shutdown_requested(&self) {
        self.shutdown.notified().await;
    }

    pub fn uptime_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
    /// The budgets and the usage they count.
    pub fn budgets(&self) -> &crate::budgets::BudgetBook {
        &self.budgets
    }

    /// Whether the person approved this budget stop (an `ask` budget) for the session.
    pub(crate) fn budget_confirmed(&self, key: &str) -> bool {
        self.budget_confirmed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(key)
    }

    /// The day session gates count as today ([`DaemonState::set_budget_today`] overrides it in
    /// tests).
    pub(crate) fn budget_today(&self) -> chrono::NaiveDate {
        #[cfg(any(test, feature = "testing"))]
        if let Some(day) = *self
            .budget_day
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            return day;
        }
        chrono::Local::now().date_naive()
    }

    /// Test hook: session gates (`stops_for`, so turn-start checks and `CallGate`) count `day`
    /// as today; recording usage, standings, and alerts keep using the real date. `None` undoes
    /// it. Compiled only for this crate's tests or with the `testing` feature.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_budget_today(&self, day: Option<chrono::NaiveDate>) {
        *self
            .budget_day
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = day;
    }

    pub(crate) fn confirm_budget(&self, key: &str) {
        self.budget_confirmed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.to_string());
    }

    /// The permission rules running sessions check calls against, and the global grants.
    pub fn permissions(&self) -> &crate::permissions::PermissionStore {
        &self.permissions
    }
}
