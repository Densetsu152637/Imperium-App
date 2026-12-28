use super::*;

impl DaemonState {
    /// Starts reading the machine so the load view follows it (until then it reads quiet).
    pub fn start_load_monitor(self: &Arc<Self>) {
        load::start_sampling(self);
    }

    pub(crate) fn load_monitor(&self) -> Arc<LoadMonitor> {
        Arc::clone(&self.monitor)
    }

    /// Whether the machine is quiet, busy, or saturated, for work that gives way to the user.
    pub fn load_view(&self) -> Arc<dyn LoadView> {
        self.load_override.get().cloned().unwrap_or_else(|| {
            let monitor: Arc<dyn LoadView> = self.monitor.clone();
            monitor
        })
    }

    /// Uses `view` instead of the monitor, such as a fixed one in tests. Call once, before
    /// sessions start.
    pub fn use_load_view(&self, view: Arc<dyn LoadView>) {
        if self.load_override.set(view).is_ok() {
            self.apply_load_view();
        }
    }

    /// Tells the local models how background calls give way.
    pub(super) fn apply_load_view(&self) {
        if let Some(local) = self.local.get() {
            local.supervisor.set_background_policy(
                self.load_view(),
                Duration::from_secs(self.settings().load.interactive_hold_min * 60),
            );
        }
    }
    /// Slots in use and calls queued on the local models.
    pub(crate) fn local_activity(&self) -> imperium_local::supervisor::Activity {
        self.local
            .get()
            .map(|local| local.supervisor.activity())
            .unwrap_or_default()
    }

    pub(crate) fn recent_swaps(&self) -> u32 {
        self.local
            .get()
            .map_or(0, |local| local.supervisor.recent_swaps())
    }

    /// Tells every client when a local model is swapped out or in (`model.swapped_out`,
    /// `model.swapped_in`).
    pub(super) fn announce_swaps(self: &Arc<Self>, local: &LocalRuntime) {
        let mut swaps = local.supervisor.swap_events();
        let state = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let event = match swaps.recv().await {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                let Some(state) = state.upgrade() else {
                    return;
                };
                let method = match event.direction {
                    SwapDirection::Out => MODEL_SWAPPED_OUT,
                    SwapDirection::In => MODEL_SWAPPED_IN,
                };
                state.announce(
                    method,
                    ModelSwap {
                        model_id: event.model_id,
                        seconds: event.seconds,
                        bytes: event.bytes,
                        slots: event.slots,
                        reason: event.reason.to_string(),
                    },
                );
            }
        });
    }

    /// Tells every client each move of local-model memory, with its reason
    /// (`model.residency`).
    pub(super) fn announce_moves(self: &Arc<Self>, local: &LocalRuntime) {
        let mut moves = local.supervisor.moves();
        let state = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let moved = match moves.recv().await {
                    Ok(moved) => moved,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                let Some(state) = state.upgrade() else {
                    return;
                };
                let bytes = match moved.action {
                    imperium_local::residency::Action::SetBudget { vram_bytes, .. } => vram_bytes,
                    _ => moved.bytes,
                };
                state.announce(
                    MODEL_RESIDENCY,
                    ModelResidency {
                        action: moved.action.name().to_string(),
                        model_id: moved.action.model().map(str::to_string),
                        holder: moved.action.holder().map(str::to_string),
                        reason: moved.reason.name().to_string(),
                        ok: moved.ok,
                        detail: moved.detail,
                        seconds: moved.seconds,
                        bytes,
                    },
                );
            }
        });
    }

    /// What runs processes for remote runtimes (`docker`, `wsl.exe`, `ssh`).
    pub fn runner(&self) -> Arc<dyn Runner> {
        Arc::clone(self.runner.get_or_init(|| Arc::new(ProcessRunner)))
    }

    /// Uses `runner` for remote runtimes instead of starting real processes (for tests). Call
    /// before the first session.
    pub fn use_runner(&self, runner: Arc<dyn Runner>) {
        let _ = self.runner.set(runner);
    }
    /// What connector tests last learned about each MCP server.
    pub fn connector_status(&self) -> &crate::connectors::StatusCache {
        &self.connectors
    }

    /// Imperium Cloud's state on this daemon.
    pub fn cloud(&self) -> &crate::cloud::Cloud {
        &self.cloud
    }

    /// Starts Imperium Cloud's background work: the security-notice reader while signed in, and
    /// the retries of revocations queued by an offline sign-out.
    pub fn start_cloud(self: &Arc<Self>) {
        crate::cloud::start(self);
        crate::remote::link::start(self);
    }

    /// Model download suggestions and the live `models.suggest_downloads` switch.
    pub fn suggestions(&self) -> &Suggestions {
        &self.suggestions
    }

    /// For suggestions: whether `routing.prefer` is `local`, and what each local model can do.
    pub fn suggestion_inputs(&self) -> (bool, Vec<imperium_local::suggest::LocalCapability>) {
        let prefer_local = self.settings().routing.prefer == imperium_config::Preference::Local;
        let local = self.local.get().map_or_else(Vec::new, |local| {
            local
                .supervisor
                .models()
                .iter()
                .map(|model| imperium_local::suggest::LocalCapability {
                    context: model.info.context_length,
                    vision: model.mmproj.is_some(),
                })
                .collect()
        });
        (prefer_local, local)
    }

    /// Whether `model` (a spec or model table id) can view images: its model table row is
    /// tagged `vision`, or it is a local llama.cpp model with a multimodal projector beside it.
    pub fn model_has_vision(&self, model: &str) -> bool {
        let settings = self.settings();
        let tagged = settings.models.catalog.iter().any(|entry| {
            (entry.spec == model || entry.id == model)
                && entry
                    .tags
                    .iter()
                    .any(|tag| tag.eq_ignore_ascii_case("vision"))
        });
        if tagged {
            return true;
        }
        let Some(id) = model.strip_prefix(&format!("{}:", imperium_config::LLAMACPP_ENDPOINT))
        else {
            return false;
        };
        self.local.get().is_some_and(|local| {
            local
                .supervisor
                .models()
                .iter()
                .any(|found| found.id == id && found.mmproj.is_some())
        })
    }

    /// Media backends from `[media]` (for push-to-talk transcription).
    pub fn media_backends(&self) -> Option<Arc<Media>> {
        self.media()
    }

    /// Whether routing an ordinary task (default tier, no tags) for a session on `model` picks
    /// a local model; `None` when the session's model cannot be resolved.
    pub fn routes_locally(&self, model: &str) -> Option<bool> {
        let fallback = self.resolve_model(Some(model)).ok()?;
        let local = self.local.get().map(|local| {
            let supervisor: Arc<dyn LocalModels> = local.supervisor.clone();
            supervisor
        });
        let routed = route(
            &self.catalog(),
            &self.settings().routing,
            &fallback,
            TaskRequest::default(),
            local.as_deref(),
        );
        Some(routed.local)
    }

    /// Starts running `[[schedules]]`. Call once, inside the Tokio runtime.
    pub fn start_scheduler(self: &Arc<Self>) -> Arc<Scheduler> {
        Arc::clone(self.scheduler.get_or_init(|| Scheduler::start(self)))
    }

    pub fn remote(&self) -> &crate::remote::Remote {
        &self.remote
    }

    pub fn devices(&self) -> &Devices {
        &self.devices
    }

    pub(crate) fn openai(&self) -> &crate::openai::OpenAiApi {
        &self.openai
    }

    /// Starts the phone listener when `phone.bind` is set. Call once. Without `phone.allow_lan`
    /// the listener is plain HTTP, so only a loopback address is accepted; with it the listener
    /// serves HTTPS and WSS only, with a self-signed certificate kept under
    /// `<data>/phone-tls/`.
    pub async fn start_phone(self: &Arc<Self>) -> std::io::Result<Option<std::net::SocketAddr>> {
        let settings = self.settings();
        let Some(bind) = &settings.phone.bind else {
            return Ok(None);
        };
        let address = crate::phone::listen_address(bind, settings.phone.allow_lan)
            .map_err(std::io::Error::other)?;
        let tls = if settings.phone.allow_lan {
            let dir = self.paths.data_dir().join("phone-tls");
            let tls = crate::phone::open_tls(dir, address).map_err(std::io::Error::from)?;
            let spki = crate::tls_listener::normalise_fingerprint(&tls.spki_sha256());
            match tls.opened() {
                crate::tls_listener::Opened::Renewed {
                    names_changed: true,
                } => tracing::info!(
                    address = %address,
                    fingerprint = %tls.fingerprint(),
                    "this computer's host name or the phone bind address changed, so the phone \
                     listener's certificate was made again for the new names with the same key: \
                     paired phones, which pin the key, still connect; a browser that accepted \
                     the old certificate's warning asks again"
                ),
                crate::tls_listener::Opened::NewKey { replaced: true } => tracing::warn!(
                    spki_sha256 = %spki,
                    "the phone listener's key file could no longer be read as a key, so a new \
                     key and certificate were made: every paired phone must pair again \
                     (`imperium phone pair`)"
                ),
                _ => {}
            }
            Some(Arc::new(tls))
        } else {
            None
        };
        let bound = crate::phone::start(self, address, tls.clone()).await?;
        if let Some(tls) = tls {
            tracing::info!(
                address = %bound,
                fingerprint = %tls.fingerprint(),
                spki_sha256 = %crate::tls_listener::normalise_fingerprint(&tls.spki_sha256()),
                "the phone listener serves HTTPS with a self-signed certificate \
                 (phone.allow_lan): a phone compares this fingerprint with the browser's \
                 certificate details before accepting the warning"
            );
            let _ = self.phone_tls.set(tls);
        }
        let _ = self.phone_address.set(bound);
        Ok(Some(bound))
    }

    /// The phone app's address, when the phone listener is on: `https` when it serves TLS.
    pub fn phone_url(&self) -> Option<String> {
        let scheme = if self.phone_tls.get().is_some() {
            "https"
        } else {
            "http"
        };
        self.phone_address
            .get()
            .map(|address| format!("{scheme}://{address}/"))
    }

    /// The SHA-256 fingerprint of the phone listener's certificate, when it serves TLS.
    pub fn phone_fingerprint(&self) -> Option<String> {
        self.phone_tls.get().map(|tls| tls.fingerprint())
    }

    /// The SHA-256 of the phone listener's certificate's SubjectPublicKeyInfo (uppercase hex
    /// pairs joined by colons), when it serves TLS: what a paired phone pins. It stays the same
    /// when the certificate is made again for age, new names or a damaged file.
    pub fn phone_spki_sha256(&self) -> Option<String> {
        self.phone_tls.get().map(|tls| tls.spki_sha256())
    }

    /// Replaces the phone listener's key and certificate; new connections use them, and every
    /// paired phone, which pinned the old key, must pair again. The new fingerprint, or `None`
    /// when the listener does not serve TLS.
    pub fn regenerate_phone_certificate(&self) -> Result<Option<String>, String> {
        self.phone_tls
            .get()
            .map(|tls| tls.regenerate().map_err(|error| error.to_string()))
            .transpose()
    }

    /// Starts the pet engine (when pets are on and one is installed). Call once.
    pub fn start_pets(self: &Arc<Self>) {
        let engine = PetEngine::start(self);
        let _ = self.pets.set(engine);
    }

    pub fn pets(&self) -> Option<&Arc<PetEngine>> {
        self.pets.get().and_then(Option::as_ref)
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn config_dir(&self) -> &Path {
        self.paths.config_dir()
    }
    /// What persistent agents suggested and started on their own initiative.
    pub fn initiative(&self) -> &crate::initiative::InitiativeBook {
        &self.initiative
    }

    /// Keeps the joined team's copy fresh. Does nothing until the user joins one.
    pub fn start_team(self: &Arc<Self>) {
        crate::team::start(self);
    }

    /// Starts the timetable on which persistent agents with initiative review their
    /// environments.
    pub fn start_initiative(self: &Arc<Self>) {
        crate::initiative::start(self);
    }

    /// Whether a review of the agent is in flight.
    pub(crate) fn keep_awake(&self) -> &crate::keep_awake::KeepAwake {
        &self.project_agents().keep_awake
    }

    /// Puts another way of keeping the machine awake in place, for tests.
    pub fn set_awake_holder(&self, holder: std::sync::Arc<dyn imperium_ipc::Awake>) {
        self.keep_awake().set_holder(holder);
    }

    /// Whether a review of the agent is in flight.
    pub fn initiative_reviewing(&self, agent_id: &str) -> bool {
        self.initiative().is_reviewing(agent_id)
    }

    /// One look at every agent: reviews the ones that are due and may run now (the machine
    /// quiet, the user idle in the environment). Returns the agents reviewed.
    pub async fn initiative_tick(self: &Arc<Self>) -> Vec<String> {
        crate::initiative::tick(self).await
    }

    /// Reviews with an agent now, as if the user asked: it does not wait for the interval, a
    /// quiet machine, or an idle environment.
    pub async fn initiative_review_now(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<crate::initiative::Outcome, String> {
        crate::initiative::run_review(self, agent_id, crate::initiative::Trigger::User).await
    }
    /// The desktop app's terminals.
    pub fn terminals(&self) -> &crate::terminal::TerminalService {
        &self.terminals
    }

    pub fn approvals(&self) -> &Approvals {
        &self.approvals
    }

    /// The injected presence provider for mod trust, if any.
    pub(crate) fn trust_presence(
        &self,
    ) -> Option<Arc<dyn crate::app_identity::presence::PresenceProvider>> {
        self.trust_presence
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Replaces the presence provider of mod trust (tests).
    #[cfg(test)]
    pub(crate) fn set_trust_presence(
        &self,
        provider: Arc<dyn crate::app_identity::presence::PresenceProvider>,
    ) {
        *self
            .trust_presence
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(provider);
    }

    /// Starts GitHub auto-fix when it is enabled and repositories are watched, and the monitor
    /// of the pull requests sessions are bound to.
    pub fn start_autofix(self: &Arc<Self>, github: Arc<dyn imperium_github::GitHub>) {
        let poll = std::time::Duration::from_secs(self.settings().github.autofix.poll_s.max(10));
        self.attach_forge(Arc::clone(&github));
        self.pr_monitor.start(self, Arc::clone(&github), poll);
        crate::autofix::start(self, github);
    }

    /// Lets initiative reviews read issues and pull requests through `github`. The first source
    /// attached stays.
    pub fn attach_forge(&self, github: Arc<dyn imperium_github::GitHub>) {
        let _ = self.forge.set(github);
    }

    pub(crate) fn forge(&self) -> Option<&Arc<dyn imperium_github::GitHub>> {
        self.forge.get()
    }

    /// The pull requests sessions are bound to.
    pub fn pr_monitor(&self) -> &Arc<crate::pr_monitor::PrMonitor> {
        &self.pr_monitor
    }

    pub fn scheduler(&self) -> Option<&Arc<Scheduler>> {
        self.scheduler.get()
    }
}
