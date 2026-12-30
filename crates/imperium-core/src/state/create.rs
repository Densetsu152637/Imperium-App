use super::*;
use imperium_protocol::methods::{EnvironmentCodeMode, SessionMode, UNSORTED_ENVIRONMENT};

/// A session's harness request as [`DaemonState::early_harness`] answers it.
pub(super) struct EarlyHarness {
    /// What is recorded as the session's selection.
    pub spec: String,
    /// The hash a recorded selection pinned.
    pub pinned_hash: Option<String>,
    /// What selecting it gave.
    pub choice: Result<crate::harnesses::Choice, String>,
    /// What to tell the user about a choice that stands in for another.
    pub notice: Option<String>,
}

/// The meta key of the `code_mode` a session took from its environment, kept across resumes.
const ENVIRONMENT_CODE_MODE_KEY: &str = "environment_code_mode";

/// Why a run with the `code_mode` flag has no `run_script`.
const MISSING_WORKER: &str = "code mode is unavailable: the worker imperium-script is not \
                              installed beside the daemon (IMPERIUM_SCRIPT_WORKER names it)";

impl EarlyHarness {
    pub(super) fn new(
        spec: String,
        choice: Result<crate::harnesses::Choice, String>,
    ) -> EarlyHarness {
        EarlyHarness {
            spec,
            pinned_hash: None,
            choice,
            notice: None,
        }
    }
}

/// The allow rules that decide while a session is in `auto` mode: all of them with version 1 of
/// the classifier, without the broad ones with version 2.
fn auto_allows(
    settings: &imperium_config::AutoPermissionSettings,
) -> imperium_policy::permissions::AutoAllowRules {
    use imperium_policy::permissions::AutoAllowRules;
    match settings.classifier {
        imperium_config::AutoClassifier::V1 => AutoAllowRules::All,
        imperium_config::AutoClassifier::V2 if settings.classify_all_shell => {
            AutoAllowRules::NoCommands
        }
        imperium_config::AutoClassifier::V2 => AutoAllowRules::Narrow,
    }
}

/// What a question nobody answered is answered with.
const NO_ANSWER: &str = "no answer; take no irreversible step";
/// Told once to a chat session whose user bound escalation.
pub(crate) const CHAT_ESCALATION_NOTICE: &str =
    "escalation to Consul applies in work mode only: this chat session does not escalate";

/// Escalation in work mode; in chat nothing is bound and a bound user is told once.
fn work_mode_only<T>(bound: Option<T>, work: bool, notices: &mut Vec<String>) -> Option<T> {
    if bound.is_some() && !work {
        notices.push(CHAT_ESCALATION_NOTICE.into());
        return None;
    }
    bound
}

impl DaemonState {
    /// The workspace for a session in `project_dir` (plus `folders`) under `runtime`, with the
    /// path grants and permission rules of `environment_id` and the global ones. A remote
    /// runtime gets only the environment's grants, since the global ones are paths on this
    /// machine. `fixed_rules` and `repository_rules` are the environment configuration's ask and
    /// deny rules, in the older shape and as the repository's lists.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn workspace(
        &self,
        project_dir: &str,
        folders: &[String],
        runtime: &EnvironmentRuntime,
        environment_id: Option<&str>,
        isolation: &IsolationSettings,
        fixed_rules: Vec<imperium_api::PermissionRule>,
        repository_rules: imperium_policy::rules::RuleSet,
    ) -> Result<Workspace, CreateError> {
        let env = environment_id.and_then(|id| self.environments.get(id));
        let settings = self.settings();
        let permissions = self
            .permissions
            .for_session(
                env.as_ref()
                    .map(|env| (env.id.as_str(), env.permissions.rules.as_slice())),
            )
            .with_fixed_rules(fixed_rules)
            .with_repository_rules(repository_rules)
            .with_opt_ins(imperium_policy::permissions::OptIns {
                read_only_commands: settings.permissions.read_only_commands,
                check_redirect_targets: settings.permissions.check_redirect_targets,
            })
            .with_accept_edits_commands(settings.permissions.accept_edits_commands)
            .with_auto_allows(auto_allows(&settings.permissions.auto))
            .with_config_dir(&self.paths.config_dir().to_string_lossy())
            .with_subagent_push(settings.permissions.subagent_push);
        let mut grants: Vec<imperium_api::PathGrant> = env
            .iter()
            .flat_map(|env| &env.permissions.grants)
            .map(crate::permissions::grant_from_wire)
            .collect();
        Ok(self
            .bare_workspace(project_dir, folders, runtime, isolation, &mut grants)?
            .with_grants(&grants)
            .with_permissions(permissions))
    }

    /// The workspace's folders and sandbox; adds the global grants to `grants` for a local one.
    pub(super) fn bare_workspace(
        &self,
        project_dir: &str,
        folders: &[String],
        runtime: &EnvironmentRuntime,
        isolation: &IsolationSettings,
        grants: &mut Vec<imperium_api::PathGrant>,
    ) -> Result<Workspace, CreateError> {
        let remote = match runtime {
            EnvironmentRuntime::Local
            | EnvironmentRuntime::Docker {
                container: None, ..
            } => None,
            EnvironmentRuntime::Docker {
                container: Some(container),
                ..
            } => Some(Remote::Docker {
                container: container.clone(),
            }),
            EnvironmentRuntime::Wsl { distro } => Some(Remote::Wsl {
                distro: distro.clone(),
            }),
            EnvironmentRuntime::Ssh { host } => Some(Remote::Ssh { host: host.clone() }),
        };
        // `docker exec` needs the Docker socket too, which a server does not have to give.
        if self.settings().daemon.server && matches!(remote, Some(Remote::Docker { .. })) {
            return Err(CreateError::UnavailableOnServer(
                imperium_protocol::jsonrpc::server_features::CONTAINER_TIER,
            ));
        }
        if let Some(remote) = remote {
            let all: Vec<String> = std::iter::once(project_dir.to_string())
                .chain(folders.iter().cloned())
                .collect();
            return Workspace::remote(remote, &all, self.runner())
                .map_err(|error| CreateError::Runtime(error.to_string()));
        }
        // A Docker image without a container: each command runs in a fresh container with the
        // folders mounted, as the container isolation tier does.
        let sandbox = match runtime {
            EnvironmentRuntime::Docker { image, .. } => Sandbox::Container {
                runtime: "docker".into(),
                image: image.clone(),
                network: isolation.network,
            },
            _ => sandbox_for(isolation),
        };
        // A server has no Docker socket to give (it would be root on the host): neither the
        // container tier nor an image runtime starts there.
        if self.settings().daemon.server && matches!(sandbox, Sandbox::Container { .. }) {
            return Err(CreateError::UnavailableOnServer(
                imperium_protocol::jsonrpc::server_features::CONTAINER_TIER,
            ));
        }
        grants.extend(self.permissions.global_grants());
        Ok(Workspace::new(Path::new(project_dir))
            .map_err(|error| CreateError::Project(project_dir.to_string(), error))?
            .with_folders(folders)
            .map_err(|error| CreateError::Project(folders.join(", "), error))?
            .with_sandbox(sandbox))
    }

    /// The profile of the persistent agent `agent_id` of `environment_id`, as the agent has it
    /// now, and the profile as the protocol carries it. An agent that is gone keeps the profile
    /// its running sessions hold; after a restart the one recorded with the session, and with
    /// no record the strictest profile there is: a session never gets looser than its agent.
    pub(super) fn agent_profile(
        &self,
        environment_id: Option<&str>,
        agent_id: &str,
        recorded: Option<&imperium_protocol::agents::AgentPermissions>,
    ) -> (
        imperium_policy::AgentProfile,
        imperium_protocol::agents::AgentPermissions,
    ) {
        let live = environment_id
            .and_then(|id| self.environments.get(id))
            .and_then(|env| env.agents.into_iter().find(|agent| agent.id == agent_id))
            .map(|agent| agent.permissions);
        let permissions = match live {
            Some(permissions) => permissions,
            None => match self.permissions.known_agent(agent_id) {
                Some(known) => return known,
                None => recorded
                    .cloned()
                    .unwrap_or_else(crate::permissions::strictest_agent_permissions),
            },
        };
        (
            self.permissions.agent_profile(agent_id, &permissions),
            permissions,
        )
    }

    /// Media backends from `[media]`, using `[endpoints]` for URLs and keys.
    pub(super) fn media(&self) -> Option<Arc<Media>> {
        let all = self.settings();
        let settings = &all.media;
        let service = |endpoint: &str, model: &str| -> Option<Service> {
            let endpoint_settings = all.endpoints.get(endpoint)?;
            // The `imperium` endpoint is the model gateway only: no media service is built on
            // it, and any other endpoint naming Imperium's key is refused, so the key goes to no
            // host a media service names.
            if imperium_config::is_imperium_kind(endpoint_settings) {
                return None;
            }
            let key_secret = match imperium_config::endpoint_key_secret(endpoint, endpoint_settings)
            {
                Ok(secret) => secret,
                Err(refusal) => {
                    tracing::warn!("a media service is left out: {refusal}");
                    return None;
                }
            };
            let api_key = key_secret.and_then(|secret| self.secrets.load(&secret).ok().flatten());
            Some(Service {
                base_url: endpoint_settings.base_url.trim_end_matches('/').to_string(),
                api_key,
                model: model.to_string(),
            })
        };
        let image = settings.image.as_ref().and_then(|image| {
            let config = ImageConfig {
                comfyui_url: image.comfyui_url.as_deref(),
                workflow: image.workflow.as_deref(),
                service: &|| service(image.endpoint.as_deref()?, &image.model),
            };
            ImageGenerators::default().build(&image.backend, &config)
        });
        let speech = settings.speech.as_ref().and_then(|speech| {
            if speech.backend == "sidecar" {
                // Off until [media.sidecar] enables it.
                if !settings
                    .sidecar
                    .as_ref()
                    .is_some_and(|sidecar| sidecar.enabled)
                {
                    tracing::warn!("media.speech is left out: media.sidecar.enabled is false");
                    return None;
                }
                return Some(Arc::new(crate::media_sidecar::SidecarSpeech {
                    sidecar: self.media_sidecar(),
                    pipeline: speech.model.clone(),
                    voice: (speech.voice.clone())
                        .filter(|voice| !voice.is_empty())
                        .unwrap_or_else(|| imperium_local::media_sidecar::KOKORO_VOICE.into()),
                }) as Arc<dyn SpeechGenerator>);
            }
            Some(Arc::new(OpenAiSpeech {
                service: service(&speech.endpoint, &speech.model)?,
                voice: speech.voice.clone().unwrap_or_else(|| "alloy".into()),
            }) as Arc<dyn SpeechGenerator>)
        });
        let transcription = settings
            .transcription
            .as_ref()
            .and_then(|transcription| service(&transcription.endpoint, &transcription.model));
        // A video setting that cannot be used leaves the tool out; the daemon carries on.
        let video = settings.video.as_ref().and_then(|video| {
            imperium_media::Video::load(
                video.comfyui_url.as_deref(),
                video.workflow.as_deref(),
                video.image_workflow.as_deref(),
                video.timeout_minutes,
            )
            .unwrap_or_else(|warning| {
                tracing::warn!("media.video is left out: {warning}");
                None
            })
        });
        let media = Media {
            image,
            speech,
            transcription,
            video,
        };
        (!media.is_empty()).then(|| Arc::new(media))
    }

    /// Web tools from `[web]`; a provider whose key is missing is left out with a warning.
    /// `downloads` is the folder `browser_download` saves into unless `web.download_dir` names
    /// one, or `None` where the session cannot take downloads (a remote or read-only one).
    /// The folder is judged as a write by the session's workspace only when it is the default
    /// one (a folder the user named in `web.download_dir` is theirs to choose).
    /// The browser's site grants; the first time, the user's own `web.allow_domains` become
    /// read-only ones.
    pub(crate) fn browser_sites(&self) -> imperium_web::SiteStore {
        let sites =
            imperium_web::SiteStore::new(self.paths.data_dir().join(imperium_web::SITES_FILE_NAME));
        if let Some(layers) = self.config_layers() {
            let allowed: Vec<String> = layers
                .iter()
                .filter(|layer| matches!(layer.source(), imperium_config::Source::User(_)))
                .filter_map(|layer| layer.table().get("web")?.get("allow_domains")?.as_array())
                .flatten()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect();
            if let Err(error) = sites.migrate(&allowed) {
                tracing::warn!(%error, "web.allow_domains was not turned into browser site grants");
            }
        }
        sites
    }

    pub(super) fn web_tools(
        &self,
        session_id: &str,
        downloads: Option<(PathBuf, Workspace)>,
        unattended: bool,
    ) -> Option<WebTools> {
        let web = &self.settings().web;
        if !web.enabled {
            return None;
        }
        // A provider's own key, else the shared `web.api_key`.
        let key = |provider: &str| {
            let own = match provider {
                "brave" => web.brave_key.as_ref(),
                "tavily" => web.tavily_key.as_ref(),
                "kagi" => web.kagi_key.as_ref(),
                "exa" => web.exa_key.as_ref(),
                _ => None,
            };
            let name = &own.or(web.api_key.as_ref())?.secret;
            self.secrets.load(name).ok().flatten()
        };
        let local = self.local_search();
        let config = SearchConfig {
            local: Some(&local),
            searxng_url: &web.searxng_url,
            api_key: &key,
        };
        // `web.search` first, then each `web.search_fallback` once, in order. A provider whose
        // URL or key is missing is left out with a warning, never with its settings logged.
        let registry = SearchProviders::default();
        let mut chain: Vec<(String, Arc<dyn imperium_web::SearchProvider>)> = Vec::new();
        for name in std::iter::once(&web.search).chain(&web.search_fallback) {
            if name == "none" || chain.iter().any(|(known, _)| known == name) {
                continue;
            }
            match registry.build(name, &config) {
                Some(provider) => chain.push((name.clone(), provider)),
                None => {
                    tracing::warn!(provider = %name, "web search is not configured completely (URL or key missing)");
                }
            }
        }
        let browser = web
            .browser
            .then(|| {
                web.browser_path
                    .clone()
                    .or_else(imperium_web::browser::find_browser)
            })
            .flatten()
            .map(|program| {
                // `web.headless` is read and ignored: the browser is always headless, and
                // the user watches it in the Browser panel.
                let policy = Arc::new(crate::browser_policy::SessionCookiePolicy {
                    state: self.me.clone(),
                    session_id: session_id.to_string(),
                    unattended,
                });
                self.browser_service(program, true)
                    .session(session_id, ProfileMode::Off)
                    .with_policy(policy)
                    .with_diagnostics(self.settings().browser.diagnostics)
                    .with_sites(
                        Arc::new(self.browser_sites()),
                        self.settings().browser.blocked_sites.clone(),
                    )
            });
        Some(WebTools {
            web: Web::with_chain(
                chain,
                FetchOptions {
                    cache_dir: Some(self.paths.cache_dir().join("web")),
                    cache_ttl: Duration::from_secs(web.cache_ttl_s),
                    cache_max_bytes: web.cache_max_mb.saturating_mul(1024 * 1024),
                    respect_robots: web.robots == "respect",
                    robots_fail_closed: web.robots_unreachable == "deny",
                    archive_base: web
                        .archive_fallback
                        .then(|| imperium_web::WAYBACK_URL.to_string()),
                },
            ),
            allow_domains: web.allow_domains.clone(),
            downloads: downloads.filter(|_| web.download_max_mb > 0).map(
                |(default_dir, workspace)| {
                    let chosen = web
                        .download_dir
                        .clone()
                        .filter(|dir| !dir.as_os_str().is_empty());
                    imperium_web::Downloads {
                        workspace: chosen.is_none().then_some(workspace),
                        dir: chosen.unwrap_or(default_dir),
                        max_bytes: web.download_max_mb.saturating_mul(1024 * 1024),
                    }
                },
            ),
            browser,
        })
    }

    /// The permission mode an unattended session (a background one, or one with pre-approved
    /// tools) starts in with `settings` (an environment's narrowed ones): `default`, never the
    /// user's own `permissions.mode` (plan would stall it), but a stricter mode the
    /// environment's own file asked for.
    /// The permission mode and effort a session's record holds.
    pub(crate) fn recorded_run_settings(
        &self,
        session_id: &str,
    ) -> (
        Option<imperium_api::PermissionMode>,
        Option<imperium_api::Effort>,
    ) {
        let meta: serde_json::Value = std::fs::read_to_string(self.meta_path(session_id))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        (
            meta["permission_mode"]
                .as_str()
                .and_then(|m| m.parse().ok()),
            meta["effort"].as_str().and_then(|e| e.parse().ok()),
        )
    }

    pub(crate) fn unattended_mode(&self, settings: &Settings) -> imperium_api::PermissionMode {
        let strictness = |mode: imperium_api::PermissionMode| {
            imperium_api::PermissionMode::ALL
                .iter()
                .position(|known| *known == mode)
        };
        let default = imperium_api::PermissionMode::Default;
        let narrowed = settings.permissions.mode != self.settings().permissions.mode;
        if narrowed && strictness(settings.permissions.mode) < strictness(default) {
            settings.permissions.mode
        } else {
            default
        }
    }

    /// Starts a session and returns it with a subscription that sees all of its events.
    pub fn create_session(
        &self,
        project_dir: &str,
        model: Option<&str>,
    ) -> Result<(Arc<Session>, broadcast::Receiver<AgentEvent>), CreateError> {
        self.create_session_with(project_dir, model, SessionOptions::default())
    }

    /// Runs `prompt` in a new session and waits for the root's turn to end:
    /// `(ok, the reply or error, session id)`. Permission requests become approval requests.
    pub async fn run_prompt(
        self: &Arc<Self>,
        project_dir: &str,
        model: Option<&str>,
        prompt: String,
        options: SessionOptions,
        timeout: std::time::Duration,
    ) -> (bool, String, Option<String>) {
        let source = options.budget_source.clone();
        let created = self.create_session_with(project_dir, model, options);
        if let (Ok((session, _)), Some(source)) = (&created, source) {
            self.budgets().tag_session(session.id(), &source);
        }
        self.run_created(created, prompt, timeout).await
    }

    pub(super) async fn run_created(
        self: &Arc<Self>,
        created: Result<(Arc<Session>, broadcast::Receiver<AgentEvent>), CreateError>,
        prompt: String,
        timeout: std::time::Duration,
    ) -> (bool, String, Option<String>) {
        let (session, events) = match created {
            Ok(created) => created,
            Err(error) => return (false, error.to_string(), None),
        };
        let session_id = Some(session.id().to_string());
        if let Err(stop) = crate::budgets::check(self, session.id(), false) {
            return (false, stop.message, session_id);
        }
        if session.send(prompt.clone()).is_err() {
            return (
                false,
                "the session closed before it started".into(),
                session_id,
            );
        }
        match self
            .wait_for_sent(&session, events, timeout, Some(&prompt), false)
            .await
        {
            Ok(reply) => (true, reply, session_id),
            Err(message) => (false, message, session_id),
        }
    }

    /// Waits for the root agent's turn to end, returning its reply. Permission requests from
    /// any of the session's agents are queued as approval requests, since nobody may be
    /// watching the session. Archiving or deleting the session ends the wait with an error.
    pub async fn wait_for_turn(
        self: &Arc<Self>,
        session: &Arc<Session>,
        events: broadcast::Receiver<AgentEvent>,
        timeout: std::time::Duration,
    ) -> Result<String, String> {
        self.wait_for_turn_watched(session, events, timeout, true, |_, _| {})
            .await
    }

    /// [`DaemonState::wait_for_turn`], showing every event to `watch` (with whether it is the
    /// root agent's). Unless `answer_questions`, a question is left for the user to answer.
    pub(crate) async fn wait_for_turn_watched(
        self: &Arc<Self>,
        session: &Arc<Session>,
        events: broadcast::Receiver<AgentEvent>,
        timeout: std::time::Duration,
        answer_questions: bool,
        watch: impl FnMut(bool, &SessionEvent) + Send,
    ) -> Result<String, String> {
        self.wait_watching(
            session,
            events,
            timeout,
            None,
            false,
            answer_questions,
            watch,
        )
        .await
    }

    /// [`Self::wait_for_turn`] for the turn answering `sent`, which is read back from the
    /// history when events were lost. With `last_only` the reply is only what was written after
    /// the turn's last tool call.
    pub(crate) async fn wait_for_sent(
        self: &Arc<Self>,
        session: &Arc<Session>,
        events: broadcast::Receiver<AgentEvent>,
        timeout: std::time::Duration,
        sent: Option<&str>,
        last_only: bool,
    ) -> Result<String, String> {
        self.wait_watching(session, events, timeout, sent, last_only, true, |_, _| {})
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn wait_watching(
        self: &Arc<Self>,
        session: &Arc<Session>,
        mut events: broadcast::Receiver<AgentEvent>,
        timeout: std::time::Duration,
        sent: Option<&str>,
        last_only: bool,
        answer_questions: bool,
        mut watch: impl FnMut(bool, &SessionEvent) + Send,
    ) -> Result<String, String> {
        let mut reply = String::new();
        let every = crate::turn_watch::RECONCILE_EVERY;
        let mut look = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        let turn = async {
            loop {
                let received = tokio::select! {
                    received = events.recv() => received,
                    _ = look.tick() => Err(broadcast::error::RecvError::Lagged(0)),
                };
                let event = match received {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let Some(sent) = sent else { continue };
                        let (history, fresh) = session.subscribe_with_history();
                        let Some(found) = crate::turn_watch::read_turn(&history, |t| t == sent)
                        else {
                            continue;
                        };
                        events = fresh;
                        reply = if last_only { found.last } else { found.reply };
                        if let Some(end) = found.end {
                            return end;
                        }
                        for ask in found.asks {
                            self.answer_missed(session, ask);
                        }
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err("the session ended".to_string());
                    }
                };
                let root = event.agent_id == ROOT_AGENT;
                watch(root, &event.event);
                match event.event {
                    SessionEvent::PermissionRequested {
                        request_id,
                        tool,
                        summary,
                        ..
                    } => {
                        self.bridge_permission(session, &event.agent_id, request_id, &tool, summary)
                    }
                    SessionEvent::QuestionsAsked {
                        request_id,
                        questions,
                    } if answer_questions => {
                        answer_with_recommendations(session, request_id, &questions)
                    }
                    SessionEvent::TextDelta { text } if root => reply.push_str(&text),
                    SessionEvent::ToolStarted { .. } if root && last_only => reply.clear(),
                    SessionEvent::TurnCompleted { .. } if root => return Ok(()),
                    SessionEvent::TurnFailed { message, .. } if root => return Err(message),
                    _ => {}
                }
            }
        };
        // Archiving or deleting stops the session, so its turn never ends; the handle held here
        // would keep that turn waiting for a resume.
        let ended = async {
            tokio::select! {
                biased;
                ended = turn => ended,
                why = self.until_gone(session) => Err(why),
            }
        };
        let outcome = crate::autofix::review::in_time(session.id(), timeout, ended).await;
        match outcome {
            Some(Ok(())) => Ok(reply.trim().to_string()),
            Some(Err(message)) => Err(message),
            None => Err(format!(
                "timed out after {} s (an approval may be waiting)",
                timeout.as_secs()
            )),
        }
    }

    /// Handles a permission request or question found in the history, when it still waits.
    pub(crate) fn answer_missed(self: &Arc<Self>, session: &Arc<Session>, ask: AgentEvent) {
        match ask.event {
            SessionEvent::PermissionRequested {
                request_id,
                tool,
                summary,
                ..
            } if session.request_pending(request_id) => {
                self.bridge_permission(session, &ask.agent_id, request_id, &tool, summary)
            }
            // An answered question refuses a second answer by itself.
            SessionEvent::QuestionsAsked {
                request_id,
                questions,
            } => answer_with_recommendations(session, request_id, &questions),
            _ => {}
        }
    }

    /// Whether `session` is still what runs under its id: not archived or deleted, nor followed
    /// by another run of it (unarchived again, moved).
    pub(crate) fn is_live(&self, session: &Arc<Session>) -> bool {
        self.session(session.id())
            .is_some_and(|live| Arc::ptr_eq(&live, session))
    }

    /// Waits until `session` is gone ([`DaemonState::is_live`]) and says why. A stopped turn of
    /// it never ends then, so whatever waits for the turn ends its wait with this.
    pub(crate) async fn until_gone(&self, session: &Arc<Session>) -> String {
        while self.is_live(session) {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        // Archiving writes the record before the session leaves the map, and lists it as
        // archived after that: the record tells the two apart at every moment.
        let archived = || {
            let record = std::fs::read_to_string(self.meta_path(session.id())).ok()?;
            let record: serde_json::Value = serde_json::from_str(&record).ok()?;
            Some(record["archived"] == true)
        };
        if self.session(session.id()).is_some() {
            "the session was started again".to_string()
        } else if archived() == Some(true) {
            "the session was archived".to_string()
        } else {
            "the session was deleted".to_string()
        }
    }

    /// Answers a session's permission request, which its agent `agent_id` waits on, through the
    /// approval queue. A request declined there
    /// is denied with a comment: nobody is watching the session to say what to do instead, so its
    /// turn goes on rather than stopping as it does on a bare No. A request of a session archived
    /// or deleted meanwhile is denied without asking, with a bare No: its turn is over.
    pub fn bridge_permission(
        self: &Arc<Self>,
        session: &Arc<Session>,
        agent_id: &str,
        request_id: u64,
        tool: &str,
        summary: String,
    ) {
        if !crate::turn_watch::first_bridge(session, request_id) {
            return;
        }
        // The approvals list can be answered from more places than a session can, and this yes is
        // the user's own, given in the session (`session.respond`).
        if tool == imperium_engine::FLAGGED_CLASSIFIER_REQUEST {
            let _ = session.respond(
                request_id,
                PermissionDecision::deny_with("only the user can allow this, in the session"),
            );
            return;
        }
        // Read before the lock below: it takes the agents' own locks.
        let agent = self.agent_card(session, request_id, Vec::new());
        // Held while the card is queued: archiving and deleting take the session out of this map
        // and then take its cards back, so a card is either taken back there or not queued at all.
        let live = self
            .sessions
            .lock()
            .expect("session map lock is never poisoned by a panic while held");
        if !live
            .get(session.id())
            .is_some_and(|live| Arc::ptr_eq(live, session))
        {
            drop(live);
            let _ = session.respond(request_id, PermissionDecision::Deny);
            return;
        }
        let summary = format!("{tool} in session {}: {summary}", session.id());
        let (card, answer) = match agent {
            Some(card) => {
                let expires_in = card.expires_in;
                let queued = self.approvals.request_for_agent(
                    self,
                    "tool",
                    session.id(),
                    agent_id,
                    summary,
                    card,
                );
                ((queued.0, expires_in, true), queued.1)
            }
            None => {
                let queued = self.approvals.request_for_session(
                    self,
                    "tool",
                    session.id(),
                    agent_id,
                    summary,
                );
                ((queued.0, None, false), queued.1)
            }
        };
        drop(live);
        let (card, expires_in, of_agent) = card;
        let expired_note = format!("permission to use {tool} was not answered and was denied");
        // Subscribed before the task starts, so a withdrawal from here on is not missed; the task
        // looks for an earlier one itself.
        let (history, mut events) = session.subscribe_with_history();
        let answered_already = history.iter().any(|event| {
            matches!(
                event.event,
                SessionEvent::PermissionResolved { request_id: id } if id == request_id
            )
        });
        let session = Arc::clone(session);
        let daemon = Arc::clone(self);
        tokio::spawn(async move {
            if answered_already {
                daemon
                    .approvals
                    .withdraw(&daemon, card, "answered in the session");
                return;
            }
            let mut answer = answer;
            let mut may_expire = expires_in.is_some();
            let deadline = tokio::time::sleep(expires_in.unwrap_or_default());
            tokio::pin!(deadline);
            let reason = request_withdrawn(&session, &mut events, request_id);
            tokio::pin!(reason);
            loop {
                tokio::select! {
                    reason = &mut reason => {
                        // The session no longer waits (answered there, or a program's time for
                        // approvals ran out): the card goes, and nothing is answered.
                        daemon.approvals.withdraw(&daemon, card, &reason);
                    }
                    answer = &mut answer => {
                        let comment = daemon.approvals.take_comment(card);
                        let decision = if matches!(answer, Ok(true)) {
                            PermissionDecision::Allow
                        } else {
                            PermissionDecision::deny_with(comment.unwrap_or_else(|| {
                                if of_agent && answer.is_ok() {
                                    "declined".into()
                                } else {
                                    "declined in the approvals list, or not answered".into()
                                }
                            }))
                        };
                        let _ = session.respond(request_id, decision);
                    }
                    () = &mut deadline, if may_expire => {
                        may_expire = false;
                        // The user steered the turn meanwhile: it waits as an attended one.
                        if !daemon.approvals.expire(&daemon, card) {
                            continue;
                        }
                        if let Some(owner) = daemon.bound_agent(session.id()) {
                            crate::agent_store::status::request_expired(
                                &daemon,
                                &owner,
                                &expired_note,
                            );
                        }
                        let _ = session
                            .respond(request_id, PermissionDecision::deny_with("not answered"));
                    }
                }
                return;
            }
        });
    }

    /// The card details for a request of a persistent or project agent's session; `None` for
    /// any other session. Only a turn nobody waits for gets a time to expire at.
    fn agent_card(
        &self,
        session: &Session,
        request_id: u64,
        questions: Vec<imperium_protocol::session::Question>,
    ) -> Option<crate::approvals::AgentCard> {
        // A review runs in a session of its own, which is not the agent's own session: what it
        // asks is still the agent's, and expires as the agent's requests do.
        let identity = self.project_agents.identity(session.id()).or_else(|| {
            let agent_id = self.initiative().reviewing_in(session.id())?;
            let environment_id = self
                .environments
                .list()
                .into_iter()
                .find(|env| env.agents.iter().any(|agent| agent.id == agent_id))
                .map(|env| env.id);
            Some(crate::project_agent::AgentIdentity {
                environment_id,
                agent_id: Some(agent_id),
                project: None,
            })
        })?;
        let agent_name = match (&identity.environment_id, &identity.agent_id) {
            (Some(environment), Some(agent)) => self
                .environments
                .get(environment)
                .and_then(|env| {
                    env.agents
                        .iter()
                        .find(|candidate| &candidate.id == agent)
                        .map(|found| found.name.clone())
                })
                .unwrap_or_else(|| agent.clone()),
            _ => identity
                .project
                .as_deref()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "project agent".into()),
        };
        let review = identity
            .agent_id
            .as_deref()
            .is_some_and(|agent| crate::initiative::initiative_turn(self, agent));
        let unattended = self
            .approvals
            .is_unattended(session.id(), session.turn_message(), review);
        // The agent's own time, else the global setting.
        let own = identity.environment_id.as_ref().and_then(|environment| {
            let env = self.environments.get(environment)?;
            env.agents
                .iter()
                .find(|agent| identity.agent_id.as_ref() == Some(&agent.id))?
                .request_expiry_minutes
        });
        let minutes = own.map_or_else(|| self.settings().initiative.request_expiry_min, u64::from);
        Some(crate::approvals::AgentCard {
            environment_id: identity.environment_id,
            persistent_agent_id: identity.agent_id,
            agent_name,
            request_id,
            expires_in: (unattended && minutes > 0)
                .then(|| std::time::Duration::from_secs(minutes.saturating_mul(60))),
            questions,
        })
    }

    /// Queues an agent's questions as a `question` card. The list can only decline it; the
    /// answers are given in the session, which takes the card back. A session that is no agent's
    /// gets the recommended answers.
    pub(crate) fn bridge_questions(
        self: &Arc<Self>,
        session: &Arc<Session>,
        agent_id: &str,
        request_id: u64,
        questions: Vec<imperium_protocol::session::Question>,
    ) {
        let Some(card) = self.agent_card(session, request_id, questions.clone()) else {
            answer_with_recommendations(session, request_id, &questions);
            return;
        };
        let expires_in = card.expires_in;
        // Shown as plain text by every client; the model wrote it.
        let summary = format!(
            "question in session {}: {}",
            session.id(),
            questions
                .first()
                .map(|question| question.question.as_str())
                .unwrap_or_default()
        );
        let (card, answer) = self.approvals.request_for_agent(
            self,
            "question",
            session.id(),
            agent_id,
            summary,
            card,
        );
        let (history, mut events) = session.subscribe_with_history();
        let answered_already = history.iter().any(|event| {
            matches!(
                event.event,
                SessionEvent::QuestionsAnswered { request_id: id } if id == request_id
            )
        });
        let session = Arc::clone(session);
        let daemon = Arc::clone(self);
        let count = questions.len();
        tokio::spawn(async move {
            let in_session = async {
                loop {
                    match events.recv().await {
                        Ok(AgentEvent {
                            event: SessionEvent::QuestionsAnswered { request_id: id },
                            ..
                        }) if id == request_id => return,
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => return,
                    }
                }
            };
            let no_answer = || {
                let _ = session.answer(request_id, vec![NO_ANSWER.to_string(); count]);
            };
            if answered_already {
                daemon
                    .approvals
                    .withdraw(&daemon, card, "answered in the session");
                return;
            }
            let mut answer = answer;
            let mut may_expire = expires_in.is_some();
            let deadline = tokio::time::sleep(expires_in.unwrap_or_default());
            tokio::pin!(deadline);
            tokio::pin!(in_session);
            loop {
                tokio::select! {
                    () = &mut in_session => {
                        daemon.approvals.withdraw(&daemon, card, "answered in the session");
                    }
                    // Declined (approving a question is refused), or taken back.
                    answer = &mut answer => {
                        if answer.is_ok() {
                            no_answer();
                        }
                    }
                    () = &mut deadline, if may_expire => {
                        may_expire = false;
                        if !daemon.approvals.expire(&daemon, card) {
                            continue;
                        }
                        if let Some(owner) = daemon.bound_agent(session.id()) {
                            crate::agent_store::status::request_expired(
                                &daemon,
                                &owner,
                                "a question was not answered in time",
                            );
                        }
                        no_answer();
                    }
                }
                return;
            }
        });
    }

    /// Starts a session with extra options: pre-approved tools, or a project agent's launcher
    /// and instructions.
    // `SessionOptions` gains `read_gate` with the engine's `testing` feature, so its update is
    // needed in some builds only.
    #[allow(clippy::needless_update)]
    pub fn create_session_with(
        &self,
        project_dir: &str,
        model: Option<&str>,
        options: SessionOptions,
    ) -> Result<(Arc<Session>, broadcast::Receiver<AgentEvent>), CreateError> {
        let eval = options.eval.as_ref().map(|setup| Arc::clone(&setup.0));
        // The user's settings, narrowed by the environment's own configuration files.
        let env_config = self.environment_settings(options.environment_id.as_deref());
        let settings = &env_config.settings;
        // Read while `options` is whole; empty unless a person starts a new session.
        let environment_start = self.environment_start(&options, options.environment_id.as_deref());
        // The harness the session starts with is chosen before anything is made, so a refused
        // selection leaves no scratch folder, store or browser behind, and its profile's model
        // is the one the session resolves.
        let early_harness = if options.eval.is_some() {
            None
        } else {
            self.early_harness(
                &options,
                settings,
                Some(Path::new(project_dir)),
                options.environment_id.as_deref(),
            )?
        };
        let profile_agent = early_harness
            .as_ref()
            .and_then(|early| early.choice.as_ref().ok())
            .and_then(crate::harnesses::Choice::agent)
            .cloned();
        // A resumed session keeps the tools and instructions of the profile it started with,
        // recorded apart from its harness: a later `set_harness`, or a profile that no longer
        // selects, never widens it.
        let resumed_profile = match options.resume_id.as_deref() {
            Some(id) if options.eval.is_none() => self
                .resumed_root_profile(id, early_harness.as_ref().map(|early| &early.choice))
                .map_err(CreateError::Harness)?,
            _ => None,
        };
        let profile_model = profile_agent
            .as_ref()
            .and_then(|agent| agent.model.clone())
            .filter(|spec| spec != "inherit");
        // A model the caller names wins over the profile's own.
        let model = model.or(profile_model.as_deref());
        let mut notices: Vec<String> = Vec::new();
        let mut fixed_rules = Vec::new();
        for rule in &env_config.permission_rules {
            match imperium_policy::permissions::validate_rule(rule) {
                Ok(()) => fixed_rules.push(rule.clone()),
                Err(error) => notices.push(format!(
                    "The environment's configuration has a permission rule that was ignored: \
                     {error}"
                )),
            }
        }
        // The repository's ask and deny lists (`.imperium/config.toml`, `.claude/settings.json`)
        // apply from the first call; its allow rules wait for the trust step and are not given.
        let repository = &env_config.repository_permissions;
        let ask: Vec<String> = repository
            .ask
            .iter()
            .map(|rule| rule.rule.clone())
            .collect();
        let deny: Vec<String> = repository
            .deny
            .iter()
            .map(|rule| rule.rule.clone())
            .collect();
        let (repository_rules, skipped) =
            imperium_policy::permissions::parse_lists(&[], &ask, &deny);
        for line in skipped {
            notices.push(format!(
                "The repository's configuration has a permission rule that was ignored: {line}"
            ));
        }
        if !env_config.refused.is_empty() {
            notices.push(format!(
                "The environment's own configuration was only partly applied (it can only \
                 narrow your settings): {}",
                env_config.refused.join("; ")
            ));
        }
        if let Some(id) = &options.environment_id {
            self.budgets
                .set_environment_limits(id, env_config.budgets.clone());
        }
        let mut workspace = self.workspace(
            project_dir,
            &options.folders,
            &options.runtime,
            options.environment_id.as_deref(),
            &settings.isolation,
            fixed_rules,
            repository_rules,
        )?;
        envelopes::check_envelope_workspace(&options, &workspace)?;
        // The repository's allow rules, which decide only while the user's signed record holds
        // their hash. Read from the environment's first folder; never for an evaluation run.
        if eval.is_none()
            && let Some(environment) = options
                .environment_id
                .as_deref()
                .and_then(|id| self.environments.get(id))
            && !environment.runtime.is_remote()
            && let Some(folder) = environment.folders.first()
        {
            let allows = imperium_config::repository_trust::session_allows(
                self.paths.data_dir().to_path_buf(),
                Arc::clone(self.secrets()),
                std::path::PathBuf::from(folder),
                environment.id.clone(),
            );
            let held = &env_config.repository_permissions.held_allow;
            if let Some(hash) =
                imperium_config::repository_trust::rules_hash(std::path::Path::new(folder), held)
                && !imperium_config::repository_trust::is_trusted(
                    self.paths.data_dir(),
                    self.secrets().as_ref(),
                    std::path::Path::new(folder),
                    &hash,
                )
            {
                notices.push(
                    "This repository's allow rules are not trusted, so they decide nothing. To \
                     review and trust them, run `imperium permissions trust` in its folder."
                        .to_string(),
                );
            }
            let permissions = workspace
                .permissions()
                .clone()
                .with_repository_allows(allows);
            workspace = workspace.with_permissions(permissions);
        }
        // An evaluation session (a headless run) never starts a process on this machine, in any
        // permission mode and any tier: its commands run only in a throwaway sandbox, and none
        // exists yet. The flag is on the workspace, so every
        // subagent's workspace and every background command has it too.
        if let Some(eval) = &eval {
            workspace = workspace.without_host_processes();
            // With a throwaway sandbox, commands run in it against the run's copy (the
            // session's only folder); the environment's path grants, which name host folders,
            // do not apply there (its read grants are the run's own `--sandbox-read`).
            if let Some(tier) = eval.run.sandbox_tier() {
                // Rules naming the original's paths (`Read(/abs/orig/secrets/**)`) cover the
                // copy too: the session's folder is the copy.
                // `--allow` decides here alone: what it allows runs in the throwaway sandbox.
                let mut permissions = workspace
                    .permissions()
                    .clone()
                    .with_run_allows(Arc::clone(&eval.allows));
                if let Some(original) = eval.run.sandbox_original() {
                    let mut from = vec![original.display().to_string()];
                    if let Ok(real) = original.canonicalize() {
                        from.push(real.display().to_string());
                    }
                    let from: Vec<&str> = from.iter().map(String::as_str).collect();
                    permissions = permissions
                        .with_paths_mirrored(&from, &tier.workspace().display().to_string());
                }
                workspace = workspace
                    .without_grants()
                    .with_permissions(permissions)
                    .with_sandbox(imperium_tools::Sandbox::Throwaway(tier));
            } else {
                // `--sandbox none` (and a prompt preview) makes no copy, so the session is in the
                // caller's own folders: read-only, whatever the user's rules allow, and without
                // the grants, whose folders are the host's too. The path stays the same for every
                // run, which a replayed tape needs.
                workspace = workspace.without_grants().with_read_only();
            }
            // A remote runtime's folders are reached only through its client, a process on
            // this machine, so every tool would fail mid-run: refused before the session starts.
            if workspace.runtime().is_some() {
                return Err(CreateError::Runtime(format!(
                    "an evaluation session starts no process on this machine, and this \
                     environment's folders are reached only through one ({}): run the \
                     evaluation on a local folder",
                    workspace.isolation_label()
                )));
            }
        }
        // The paths the user calls secret, while they have secrecy labels on: a command that
        // names one asks every time, and is refused where nobody can answer.
        if settings.ratio.secrets.enabled {
            let roots: Vec<String> = workspace
                .roots()
                .iter()
                .map(|root| imperium_tools::plain_path(root))
                .collect();
            let attended = eval.is_none() && session_attended(&options);
            let permissions = workspace.permissions().clone().with_secrecy(
                imperium_policy::permissions::Secrecy::new(
                    &settings.ratio.secret_paths,
                    &roots,
                    None,
                    attended,
                ),
            );
            workspace = workspace.with_permissions(permissions);
        }
        // A session bound to an agent is limited by the agent's profile, and fails closed.
        let bound = options.agent_id.as_deref().map(|agent_id| {
            self.agent_profile(
                options.environment_id.as_deref(),
                agent_id,
                options.agent_recorded.as_ref(),
            )
        });
        if let Some((profile, _)) = &bound {
            workspace = workspace
                .with_profile(profile.clone())
                .with_protected_folders([self.paths.config_dir(), self.paths.data_dir()]);
        }
        if options.read_only {
            workspace = workspace.with_read_only();
        }
        // Commands drop the GitHub CLI's login unless the user listed this environment.
        let session_gh = options.environment_id.as_ref().is_some_and(|id| {
            self.settings()
                .github
                .session_gh
                .iter()
                .any(|listed| listed == id)
        });
        workspace = workspace.with_session_gh(session_gh);
        // An environment's sessions also get its repositories' worktrees, unless it turned them
        // off. A session started on its own worktrees keeps to them, so its edits stay apart
        // from the user's checkout. An approval reference opens only its approved folder.
        if options.permission_envelope_root.is_none()
            && options.worktrees.is_empty()
            && eval.is_none()
            && options
                .environment_id
                .as_deref()
                .and_then(|id| self.environments.get(id))
                .is_some_and(|env| env.project_worktrees)
        {
            workspace = workspace.with_project_worktrees();
        }
        // A session on its own worktrees commits through the repository's git folder, which
        // lies outside them.
        if !options.worktrees.is_empty() {
            workspace =
                workspace.with_worktree_git(crate::worktrees::command_git(&options.worktrees));
        }
        let unattended = options.background || !options.pre_approved.is_empty();
        // Saved allow rules that are not applied, named once: in the first session someone
        // watches.
        if !unattended && eval.is_none() {
            let notice = self
                .over_broad_notice
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            notices.extend(notice);
        }
        let permission_mode = options.permission_mode.unwrap_or(if unattended {
            self.unattended_mode(settings)
        } else {
            settings.permissions.mode
        });
        // A mode the user turned off since (a resumed session, a saved default) is `default`.
        let mut permission_mode = self.settings().permissions.allowed_mode(permission_mode);
        workspace.permissions().set_mode(permission_mode);
        // `plan.approval = "review"`: writes are refused until the user approves a plan. A
        // session nobody watches has nobody to ask, and is left as it was.
        if settings.plan.approval == imperium_config::PlanApproval::Review
            && !unattended
            && eval.is_none()
        {
            workspace.permissions().plan_gate().require_plan_review();
        }
        if options.capped {
            workspace.permissions().cap_for_life();
        }
        let mut placement = Placement {
            environment_id: options.environment_id.clone(),
            agent_id: options.agent_id.clone(),
            folders: workspace.folders_display(),
            persistent: options.persistent,
            worktrees: options.worktrees.clone(),
            pinned: false,
            title: None,
            title_by_user: false,
            project_agent: options.launcher.is_some(),
            branched_from: None,
            branch_base: Vec::new(),
            comparison_id: None,
            read_only: options.read_only,
            started_by: options.started_by.clone(),
            marks: super::SessionMarks {
                schedule: options.schedule.clone(),
                kind: options.kind.clone(),
                imported_from: options.imported_from.clone(),
                ..Default::default()
            },
        };
        // A remote runtime's folders are not on this machine: project files (instructions,
        // skills, project memory) are not read from them.
        let remote = workspace.runtime().is_some();
        let local_project = if remote {
            self.paths.data_dir().join("runtimes").join("none")
        } else {
            PathBuf::from(project_dir)
        };
        let project_dir_path = local_project.as_path();
        // A model table id or a spec, as the model pickers offer them.
        // A resumed session keeps the model it was journalled with even if the user has since
        // switched it off; a new session is refused one.
        // (One that never had a model, resumed, is refused an off default like a new one: it
        // waits for a model instead.)
        let resolved = if let Some(eval) = &eval {
            Ok(eval.model.clone())
        } else if options.resume_id.is_some() && model.is_some() {
            self.resolve_model(model)
        } else {
            self.resolve_usable_model(model)
        };
        // A resumed session on a local model does not start it while local models are off: it
        // waits for a model like one that never had any, and keeps the recorded model for when
        // they are turned on again.
        let mut parked_spec = None;
        let model = match resolved {
            Ok(model)
                if eval.is_none()
                    && options.resume_id.is_some()
                    && model.local
                    && self.settings().models.local_off_for(&model.spec) =>
            {
                tracing::info!(
                    model = %model.spec,
                    "a resumed session's local model is not started: local models are off"
                );
                parked_spec = Some(model.spec);
                None
            }
            Ok(model) => Some(model),
            Err(ModelError::NoDefault) if options.may_wait_for_model => None,
            // The same wait, and the user is told why once for each model.
            Err(error @ ModelError::UnsupportedDefault(..)) if options.may_wait_for_model => {
                if let ModelError::UnsupportedDefault(spec, problem) = &error
                    && self.local_runtime().is_some_and(|local| local.tell(spec))
                {
                    notices.push(format!(
                        "Your default model {spec} cannot run: it {problem}. Your setting is kept. \
                         This session has no model until you pick one."
                    ));
                }
                None
            }
            // No model named and the default is off: the session waits for a model as it does
            // with no default.
            Err(ModelError::Disabled(_)) if model.is_none() && options.may_wait_for_model => None,
            Err(error) => return Err(error.into()),
        };
        // An evaluation session's subagents use its own model, never one of the user's.
        let catalog = if eval.is_some() {
            Vec::new()
        } else {
            self.session_catalog()
        };
        // `auto` as the default: a new session that qualifies, or a resumed one still marked.
        let new_default_auto = self.starts_in_default_auto(&default_auto::DefaultAutoFacts {
            options: &options,
            settings,
            workspace: &workspace,
            model: model.as_ref(),
            catalog: &catalog,
        });
        if new_default_auto {
            permission_mode = imperium_api::PermissionMode::Auto;
        }
        let default_auto = new_default_auto
            || (permission_mode == imperium_api::PermissionMode::Auto
                && options
                    .resume_id
                    .as_deref()
                    .is_some_and(|id| self.recorded_default_auto(id)));
        // A default `auto` is judged by classifier v2, whatever the version setting says.
        let mut auto_permissions = self.settings().permissions.auto.clone();
        if default_auto {
            auto_permissions.classifier = imperium_config::AutoClassifier::V2;
            let rules = workspace
                .permissions()
                .clone()
                .with_auto_allows(auto_allows(&auto_permissions));
            workspace = workspace.with_permissions(rules);
            workspace.permissions().set_mode(permission_mode);
        }
        if new_default_auto {
            notices.extend(self.default_auto_notice());
        }
        // Connectors added or changed in the app since the daemon started apply to new sessions.
        let fresh = crate::connectors::saved_settings(&self.paths);
        // The servers the environment's own file adds (it needs the user's trust for that) start
        // beside the connectors, the user's of the same name winning.
        let running = self.settings();
        let mut mcp_settings = fresh.unwrap_or_else(|| (*running).clone());
        for (name, server) in &settings.mcp.servers {
            // Only what the environment's file added: a connector the user removed since the
            // daemon started stays removed.
            if !running.mcp.servers.contains_key(name) {
                mcp_settings
                    .mcp
                    .servers
                    .entry(name.clone())
                    .or_insert_with(|| server.clone());
            }
        }
        let (mut mcp, mcp_notices) = if eval.is_some() {
            (Vec::new(), Vec::new())
        } else {
            let held = crate::project_trust::verified(&self.paths, &mcp_settings, project_dir_path);
            crate::mcp::session_servers(&held, project_dir_path, |name| self.secrets.load(name))
        };
        notices.extend(mcp_notices);
        // An evaluation gets the reference server only when its own `lookup` flag asks.
        if eval.as_ref().is_none_or(|eval| eval.flags.lookup) {
            crate::lookup_server::add(self.paths.data_dir(), &mcp_settings, &mut mcp, &mut notices);
        }
        // Plugins' servers are not among `mcp`: they start when an agent activates the plugin.
        // An evaluation has none of the user's extensions, only the skills of its
        // `--plugin-dir` folders (none when it names no folder).
        let mut extensions = if let Some(eval) = &eval {
            imperium_extensions::Extensions::plugin_skills(&eval.plugin_dirs)
        } else {
            self.extensions(
                project_dir_path,
                settings,
                bound.as_ref().map(|(profile, _)| profile),
                options.environment_id.as_deref(),
                &env_config.repo_disabled_plugins,
            )
        };
        // A profile also keeps servers from starting at all: a project's own `.mcp.json` names
        // commands, and an agent that may write files must not get one run by starting a session.
        if let Some((profile, _)) = &bound {
            mcp.retain(|server| profile.allows_mcp(Some(&server.name)));
            let profile = profile.clone();
            extensions
                .plugins
                .set_filter(Arc::new(move |name| profile.allows_plugin(name)));
        }
        let (context, personality) = if let Some(eval) = &eval {
            let context = eval
                .workflow_pack
                .as_ref()
                .map(|pack| Arc::new(ContextIndex::pack_only(project_dir_path, pack.clone())));
            (context, None)
        } else {
            (
                self.context(project_dir_path, &mut notices),
                self.personality(
                    &settings.policy.personality,
                    settings.policy.voice_strength,
                    &mut notices,
                ),
            )
        };
        if let Some(index) = &context {
            super::extensions::with_pack_agents(&mut extensions, index);
            if settings.ratio.enabled {
                notices.extend(crate::harnesses::pack::problems(index.packs()));
            }
        }
        // A named eval root with a workflow pack resolves from the same pack as delegation.
        // Keep the existing explicit agent lookup for evaluations without a workflow pack.
        let tool_less = eval.as_ref().is_some_and(|eval| eval.tool_less);
        let root_agent = match eval.as_ref().and_then(|eval| eval.agent.as_deref()) {
            _ if tool_less => Some(crate::eval::tool_less_agent()),
            Some(name) => {
                let agent = if context.is_some() {
                    extensions.agent(name).cloned()
                } else {
                    self.extensions(
                        project_dir_path,
                        settings,
                        None,
                        options.environment_id.as_deref(),
                        &env_config.repo_disabled_plugins,
                    )
                    .agent(name)
                    .cloned()
                };
                let agent = agent
                    .ok_or_else(|| CreateError::Runtime(format!("no agent file named {name:?}")))?;
                Some(agent)
            }
            None => None,
        };
        notices.append(&mut extensions.notices);
        let resume = options.resume_id.is_some();
        // Commands that run with the user's own rights because the OS sandbox is not available
        // here: said once per session, in its transcript (the header keeps showing it).
        if !resume {
            notices.extend(self.isolation_notice(&workspace));
        }
        let id = match options.resume_id.clone().or_else(|| options.id.clone()) {
            Some(id) => id,
            None => new_session_id().map_err(|error| CreateError::Start(error.to_string()))?,
        };
        // A persistent agent has a launcher too, but keeps its session across restarts.
        let remember = eval.is_none() && (options.launcher.is_none() || options.persistent);
        // The session's commands count against its aggregate cap, and its environment's own
        // command cap applies to them.
        let workspace = workspace.with_cap_scope(Some(id.clone()), options.environment_id.clone());
        // A headless eval keeps the old behaviour unless its variant asks for the check.
        let harness = self.settings().harness.clone();
        let workspace = match eval.as_ref() {
            None => {
                workspace.with_edit_tracking(harness.stale_write_check, harness.user_edit_notes)
            }
            Some(eval) if eval.flags.stale_write_check => workspace.with_edit_tracking(true, false),
            Some(_) => workspace,
        };
        // Files attached from outside the session's folders are copied into its attachments
        // folder, which its tools may read. A remote runtime cannot reach this machine's
        // folders, so it gets no grant (attached text is inlined either way).
        let workspace = if workspace.runtime().is_none() && eval.is_none() {
            let store = crate::attachments::store_dir(self.paths.data_dir(), &id);
            match std::fs::create_dir_all(&store) {
                Ok(()) => workspace.with_grants(&[imperium_api::PathGrant {
                    path: store.display().to_string(),
                    mode: imperium_api::PathMode::Read,
                }]),
                Err(error) => {
                    tracing::warn!(%error, "could not create the session's attachments folder");
                    workspace
                }
            }
        } else {
            workspace
        };
        // Its own scratch folder, in its environment's working folder: made now (an unarchived
        // session gets a new, empty one), deleted when the session is archived or deleted.
        let local = workspace.runtime().is_none();
        // Held until the session is in the maps, so a move of the working folders sees it.
        let _workspaces = (!options.workspaces_locked).then(|| {
            self.workspaces_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        });
        let workspace = match (&placement.environment_id, remember && local) {
            (Some(environment), true) => match self.session_scratch(environment, &id) {
                Some(dir) => workspace.with_scratch(&dir),
                None => workspace,
            },
            _ => workspace,
        };
        let workspace = match protected_pack() {
            Some(pack) if local && eval.is_none() => workspace.with_shipped_pack(pack),
            _ => workspace,
        };
        // What the file pane may show: the folders and scratch folder, before the workspace
        // moves into the session.
        let file_roots = crate::files::roots_of(&workspace, &options.worktrees);
        let files_remote = !local;
        // Evaluations return delegated reports inline, including with a workflow pack.
        let report_inbox = context.as_ref().filter(|_| eval.is_none()).and_then(|_| {
            crate::report_inbox::ScratchInbox::registered(self.me.clone(), &id, &file_roots)
        });
        if resume {
            // A resumed session keeps its pin and its title.
            let meta = std::fs::read_to_string(self.meta_path(&id))
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .unwrap_or_default();
            placement.pinned = meta["pinned"].as_bool() == Some(true);
            placement.title = meta["title"]
                .as_str()
                .filter(|title| !title.trim().is_empty())
                .map(str::to_string);
            placement.title_by_user =
                placement.title.is_some() && meta["title_by_user"].as_bool() == Some(true);
            placement.branched_from = serde_json::from_value(meta["branched_from"].clone()).ok();
            placement.branch_base =
                serde_json::from_value(meta["base"].clone()).unwrap_or_default();
            placement.comparison_id = meta["comparison_id"].as_str().map(str::to_string);
            placement.started_by = serde_json::from_value(meta["started_by"].clone()).ok();
            let recorded = super::SessionMarks::read(&meta);
            let given = placement.marks;
            placement.marks = super::SessionMarks {
                schedule: given.schedule.or(recorded.schedule),
                kind: given.kind.or(recorded.kind),
                imported_from: given.imported_from.or(recorded.imported_from),
                ..recorded
            };
        }
        // Older project memory of the environment's folder is in its Memory.md before the
        // session reads it (a no-op once merged).
        if let Some(environment) = &placement.environment_id {
            self.migrate_environment_memory(environment);
        }
        // Tool providers in the order their tools are offered (MCP tools always come first).
        let mut tools: Vec<Arc<dyn ToolProvider>> = Vec::new();
        if !mcp.is_empty() {
            let auths = crate::mcp::oauth_sources(&mcp, &self.secrets, self.connector_status());
            tools.push(Arc::new(McpTools::new(mcp).with_auth(auths)));
        }
        if let Some(media) = self.media() {
            let mut media_tools = MediaTools::new(media);
            let settings = self.settings();
            if (settings.media.speech.as_ref()).is_some_and(|speech| speech.backend == "sidecar") {
                media_tools =
                    media_tools.with_setup(Arc::new(crate::media_sidecar::SetupConsent {
                        state: self.me.clone(),
                        session_id: id.clone(),
                    }));
            }
            let local_speech =
                (settings.media.speech.as_ref()).is_some_and(|speech| speech.backend == "sidecar");
            media_tools = media_tools.with_scheduler(
                Arc::new(crate::media_schedule::SessionScheduler {
                    state: self.me.clone(),
                    session_id: id.clone(),
                }),
                local_speech,
            );
            tools.push(Arc::new(media_tools));
        }
        // Files a page offers are saved in the session's scratch folder (which its agents may
        // read), or its working folder when it has none; never on a remote machine's behalf.
        let downloads = (!remote && !options.read_only).then(|| {
            (
                workspace
                    .scratch()
                    .unwrap_or_else(|| workspace.root())
                    .join("downloads"),
                workspace.clone(),
            )
        });
        // What the record of a resumed session says about its browser.
        let saved: serde_json::Value = if resume {
            std::fs::read_to_string(self.meta_path(&id))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default()
        } else {
            serde_json::Value::Null
        };
        // The environment's `code_mode` for a new session a person starts; a resumed one keeps
        // what it recorded.
        let environment_code_mode: Option<imperium_config::HarnessMode> = if resume {
            serde_json::from_value(saved[ENVIRONMENT_CODE_MODE_KEY].clone()).ok()
        } else {
            environment_start.code_mode.map(|mode| match mode {
                EnvironmentCodeMode::Off => imperium_config::HarnessMode::Off,
                EnvironmentCodeMode::On => imperium_config::HarnessMode::On,
                EnvironmentCodeMode::Auto => imperium_config::HarnessMode::Auto,
            })
        };
        let browser_off = saved[crate::browser_policy::RECORD_KEY].as_bool() == Some(true);
        let no_cookies = unattended || saved["background"].as_bool() == Some(true);
        if let Some(web) = self
            .web_tools(&id, downloads, no_cookies)
            .filter(|_| eval.is_none())
        {
            if let Some(browser) = &web.browser {
                if browser_off {
                    browser.set_opted_out();
                }
                self.browsers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(id.clone(), browser.clone());
            }
            tools.push(Arc::new(web));
        }
        // A preview's dev server runs where the session's commands do, so only a session on
        // this machine offers one; it stops when the session's tools are dropped. A read-only
        // mount gets none, since a dev server writes to its folders.
        if !remote && !options.read_only {
            tools.push(Arc::new(
                PreviewTools::new(workspace.clone())
                    .with_ports(self.preview_ports.for_session(&id)),
            ));
        }
        if let Some(agent_id) = &options.initiative_agent {
            tools.push(Arc::new(crate::initiative::InitiativeTools {
                daemon: self.me.clone(),
                agent_id: agent_id.clone(),
                session_id: id.clone(),
            }));
            tools.push(Arc::new(crate::agent_store::notes::NotesTool::new(
                self.me.clone(),
                agent_id.clone(),
            )));
        }
        if self.suggestions.enabled() {
            tools.push(Arc::new(SuggestTool {
                daemon: self.me.clone(),
                session_id: id.clone(),
            }));
        }
        crate::lang::diagnostics::register(&self.me);
        // Questions about code structure; read-only, and on this machine's files only.
        if !remote && self.settings().harness.code_query {
            tools.push(Arc::new(imperium_tools::codeq::CodeqTool::new(
                workspace.clone(),
                // A language server that is already running proves answers; none is started.
                Some(Arc::new(crate::lang::query::ServerBackend {
                    daemon: self.me.clone(),
                    root: workspace.root().to_path_buf(),
                })),
            )));
        }
        if self.settings().memory.session_search {
            tools.push(Arc::new(session_search::SessionSearchTool {
                daemon: self.me.clone(),
                session_id: id.clone(),
            }));
        }
        let list_models = self.settings().models.list_models;
        if list_models != imperium_config::ListModelsScope::Off {
            tools.push(Arc::new(model_awareness::ListModelsTool {
                daemon: self.me.clone(),
                catalog: catalog.clone(),
                subagents: list_models == imperium_config::ListModelsScope::All,
                session_id: id.clone(),
            }));
        }
        // The maths tool runs a fixed program in its own confinement, on this machine only.
        let cas_here = !remote && self.settings().tools.cas.enabled && eval.is_none();
        if cas_here && let Some(tool) = crate::cas_tool::for_session(self.paths.data_dir(), &id) {
            tools.push(Arc::new(tool));
        }
        // Whether this session may lead to the setup question or a rebuild: someone watches it
        // and no rule takes the tool from it (its profile is looked at below).
        let cas_watched = cas_here
            && options.schedule.is_none()
            && session_attended(&options)
            && !workspace.permissions().removes_tool("cas");
        // Every session may change the app config through the daemon, wherever it runs; the
        // permission rules decide whether each change asks.
        tools.push(Arc::new(agent_config::AgentConfigTools {
            daemon: self.me.clone(),
            session_id: id.clone(),
        }));
        // How every agent uses the bundled pack. Its tools are not named where commands run
        // elsewhere (a remote runtime or a container), which cannot see the pack.
        let pack_here = !remote && !matches!(workspace.sandbox(), Sandbox::Container { .. });
        if let Some(note) = context
            .as_deref()
            .and_then(|index| pack_note::BundledPackNote::of(index, pack_here))
        {
            tools.push(Arc::new(note));
        }
        // An evaluation session offers its own tools: the engine's and the offline web tools.
        if let Some(eval) = &eval {
            tools = eval.tools.clone();
        }
        let model_spec = model
            .as_ref()
            .map(|model| model.spec.clone())
            .or(parked_spec);
        let effort = options.effort.unwrap_or(self.settings().models.effort);
        let journal_path = self
            .paths
            .data_dir()
            .join("sessions")
            .join(format!("{id}.jsonl"));
        // A scheduled run's turn that the daemon stopped under does not go on: the budget and
        // the stop that held it were in that daemon. A run that ended leaves the user's own
        // later turns as any session's.
        let run_cut_off = options.schedule.is_none()
            && placement.marks.schedule_over != Some(true)
            && placement.marks.schedule.as_ref().is_some_and(|run| {
                crate::scheduler::run_was_cut_off(self.paths().data_dir(), &run.run_id)
            });
        // Recorded with the session, so a later change of the default does not reach it.
        // An evaluation runs unchanged (off) unless its `task_scope` flag says otherwise.
        let marked = std::fs::read_dir(imperium_engine::scopes_dir(&journal_path))
            .is_ok_and(|mut entries| entries.next().is_some());
        let task_scope = placement.marks.task_scope_mode(
            resume,
            marked,
            eval.as_ref()
                .map_or(settings.harness.task_scope, |eval| eval.flags.task_scope),
        );
        placement.marks.task_scope = Some(task_scope);
        // Writer subagents started with `access: "write"` get worktrees of their own (local
        // folders only, and not for a read-only mount). Not in an evaluation session: making one
        // runs `git worktree add` (and later `git add -A`) in the host repository, whose filter
        // drivers git would run; its writers share the session's folder instead.
        // With `worktrees.mode = "off"` they share the session's folder as they do outside git.
        let worktrees_off =
            self.worktree_settings().worktrees.mode == imperium_config::WorktreeMode::Off;
        let workspace = if remote || options.read_only || eval.is_some() || worktrees_off {
            workspace
        } else {
            workspace.with_writer_trees(Arc::new(
                crate::writers::GitWriterTrees::new(&id, &journal_path, None)
                    .with_daemon(self.me.clone())
                    .with_layout(self.worktree_layout_for(options.environment_id.as_deref(), &id))
                    .with_recorded(crate::writers::RecordedPaths::new({
                        let me = self.me.clone();
                        move || {
                            me.upgrade()
                                .map(|state| state.worktree_paths_in_use())
                                .unwrap_or_default()
                        }
                    })),
            ))
        };
        // Remembered sessions on this machine checkpoint their repositories' files before each
        // turn that changes them.
        let checkpoints =
            (remember && !remote && self.settings().sessions.checkpoints).then(|| {
                Arc::new(crate::checkpoints::SessionCheckpoints::new(
                    self.me.clone(),
                    self.paths.data_dir(),
                    &id,
                    journal_path.clone(),
                    workspace
                        .roots()
                        .into_iter()
                        .map(Path::to_path_buf)
                        .collect(),
                ))
            });
        // Nobody reads the turns of a background session, one with pre-approved tools (auto-fix),
        // or a project or persistent agent: the harness aids that talk to a person stay off.
        let attended = eval
            .as_ref()
            .map_or_else(|| session_attended(&options), |eval| eval.flags.attended);
        // For both kinds, a runner exists only when code mode is on or `auto` and the worker
        // is installed beside the daemon.
        let script = match &eval {
            // A run takes code mode from its own flag, never the user's setting.
            Some(eval) => {
                let harness = imperium_config::HarnessSettings {
                    code_mode: eval.flags.code_mode,
                    script_workers: self.settings().harness.script_workers,
                    ..imperium_config::HarnessSettings::default()
                };
                let runner =
                    crate::code_mode::runner(&self.paths, &self.workspaces_root(), &harness);
                if runner.is_none() && harness.code_mode != imperium_config::HarnessMode::Off {
                    // Never run elsewhere: `on` is refused, `auto` goes without.
                    if harness.code_mode == imperium_config::HarnessMode::On {
                        return Err(CreateError::Start(MISSING_WORKER.to_string()));
                    }
                    eval.run.warn(MISSING_WORKER);
                }
                runner
            }
            None => {
                let mut harness = self.settings().harness.clone();
                if let Some(mode) = environment_code_mode {
                    harness.code_mode = mode;
                }
                // An environment that turns code mode on goes on without `run_script` when the
                // worker is not there, and says why. Asked before `runner`, which would keep
                // the miss until the daemon restarts.
                let missing = (environment_code_mode == Some(imperium_config::HarnessMode::On))
                    .then(|| crate::code_mode::unavailable(harness.code_mode))
                    .flatten();
                match missing {
                    Some(reason) => {
                        notices.push(format!("This environment turns code mode on. {reason}"));
                        None
                    }
                    None => {
                        crate::code_mode::runner(&self.paths, &self.workspaces_root(), &harness)
                    }
                }
            }
        };
        let eval_flags = eval.as_ref().map(|eval| eval.flags.clone());
        // A run's Ratio harness: only when the user's own
        // configuration turns `ratio.enabled` on and the environment's does not turn it off.
        // An interactive session's: what `session.create` named, what a resumed session
        // recorded, else `harness.select` for a session a person starts.
        let mut interactive_harness = None;
        let mut profile_agent = profile_agent;
        let ratio_harness = match eval.as_ref() {
            Some(eval) => match &eval.harness {
                Some(spec) => {
                    let (harness, agent) = self.ratio_harness(
                        eval,
                        spec,
                        settings,
                        Path::new(project_dir),
                        options.environment_id.as_deref(),
                    )?;
                    // A run's model is its `--model`: a profile's own is not applied, and the
                    // run says so.
                    if let Some(agent) = &agent
                        && let Some(wanted) =
                            agent.model.as_deref().filter(|wanted| *wanted != "inherit")
                    {
                        notices.push(format!(
                            "The profile {} sets the model {wanted}, which a run does not apply: it runs on the model --model names",
                            agent.name
                        ));
                    }
                    profile_agent = agent;
                    harness
                }
                // `--print-prompt --harness` runs the native loop, but the engine composes the
                // profile's tools and body into the prompt the way the harness session would,
                // so the preview prints what the entry sees.
                None => {
                    // No `--harness`: the run's mode decides, as for an interactive session
                    // (`--mode`, else chat for a run that named no environment, else the
                    // environment's default). A preview shows the native prompt unless it names
                    // a harness.
                    let named = eval.mode;
                    let mode = named.or(options.mode).unwrap_or_else(|| {
                        Self::default_mode(
                            options.environment_id.as_deref(),
                            settings.ratio.enabled,
                        )
                    });
                    // The environment defaults to code: when that cannot run, the run keeps the
                    // tools and instructions of the profile code mode would have used.
                    let code_by_default = named.or(options.mode).is_none()
                        && Self::default_mode(options.environment_id.as_deref(), true)
                            == SessionMode::Code;
                    if mode == SessionMode::Code && eval.preview_harness.is_none() && !eval.preview
                    {
                        let spec = self.code_harness_spec();
                        match self.ratio_harness(
                            eval,
                            &spec,
                            settings,
                            Path::new(project_dir),
                            options.environment_id.as_deref(),
                        ) {
                            Ok((harness, agent)) => {
                                profile_agent = agent;
                                harness
                            }
                            // The default that cannot run falls back to chat with a notice, as
                            // an interactive session does; a `--mode code` the user named is
                            // refused.
                            Err(error) if named.is_none() => {
                                notices.push(format!(
                                    "The default mode for this run is code, but its harness \
                                     {spec} cannot run, so it runs in chat mode: {error}"
                                ));
                                profile_agent = self.selected_profile();
                                None
                            }
                            Err(error) => return Err(error),
                        }
                    } else {
                        if let Some(spec) = &eval.preview_harness {
                            profile_agent = crate::harnesses::select(
                                spec,
                                &self.harness_profiles(),
                                &settings.harness.settings,
                                self.paths.config_dir(),
                                &self.harness_sources(
                                    Some(Path::new(project_dir)),
                                    settings,
                                    options.environment_id.as_deref(),
                                ),
                                &self.settings().harness.offered,
                            )
                            .map_err(|error| {
                                CreateError::Harness(format!("--harness {spec}: {error}"))
                            })?
                            .agent()
                            .cloned();
                        } else if code_by_default && !eval.preview {
                            profile_agent = self.selected_profile();
                        }
                        None
                    }
                }
            },
            None => {
                let local = model.as_ref().is_some_and(|model| model.local);
                let chosen = self.interactive_selection(
                    &id,
                    &options,
                    early_harness,
                    settings,
                    remember.then_some(journal_path.as_path()),
                    local,
                    &mut notices,
                )?;
                let harness = chosen.as_ref().and_then(|(harness, _, _)| harness.clone());
                interactive_harness = chosen.map(|(_, info, spec)| (info, spec));
                harness
            }
        };
        // The harnesses subagents may run share the run's (or the session's) limits and caps.
        let subagent_base = match &eval {
            Some(eval) => eval.subagent_base(settings).map_err(CreateError::Harness)?,
            None => crate::harnesses::HarnessBase::interactive(settings),
        };
        let run_subagents = match &eval {
            Some(eval) => self.run_subagents(
                eval,
                settings,
                Path::new(project_dir),
                options.environment_id.as_deref(),
            )?,
            None => None,
        };
        // The selected profile's tools and instructions apply to the root the way an agent file's
        // do to a subagent (narrowing only); an evaluation's own `--agent` file comes first.
        // A resumed session takes them from its record, not from the profile as it is now.
        let start_profile = match (&resumed_profile, &eval) {
            (Some(recorded), _) => Some(recorded.clone()),
            (None, None) => profile_agent.as_ref().map(super::harness::RootProfile::of),
            (None, Some(_)) => None,
        };
        let root_agent = root_agent.or(match &resumed_profile {
            Some(recorded) => recorded.agent(),
            None => profile_agent.filter(|agent| {
                agent.tools.is_some() || agent.no_tools || !agent.prompt.trim().is_empty()
            }),
        });
        let cas_denied = root_agent.as_ref().is_some_and(|agent| {
            agent.no_tools
                || agent
                    .tools
                    .as_ref()
                    .is_some_and(|tools| !tools.iter().any(|tool| tool == "cas"))
        });
        if cas_watched && !cas_denied {
            notices.extend(self.note_cas_session(&id));
        }
        envelopes::check_envelope_workspace(&options, &workspace)?;
        // Off unless the user turns it on: only a persistent agent's journal grows without end.
        let rotate = options.persistent
            && std::env::var("IMPERIUM_JOURNAL_ROTATION").is_ok_and(|value| value == "1");
        let scheduled = options.schedule.is_some();
        // Escalation: the user's own config for a session (schedules and environment agents
        // included); a headless run only by its `--escalation` flag, never by config. Only work
        // mode (a Ratio harness) escalates: chat gets no takeover and one notice.
        let escalation = match &eval {
            Some(eval) => eval
                .escalation
                .then(|| crate::harnesses::flag_escalation(self.paths.config_dir()))
                .flatten(),
            None => {
                crate::harnesses::escalation(&self.settings().escalation, self.paths.config_dir())
            }
        };
        let escalation = work_mode_only(escalation, ratio_harness.is_some(), &mut notices);
        let session = Session::spawn_with(
            SessionConfig {
                attended,
                effort,
                journal_path,
                budget_gate: {
                    let gate: Arc<dyn imperium_engine::BudgetGate> = match &eval {
                        Some(eval) => eval.gate.clone(),
                        None => {
                            Arc::new(crate::budgets::CallGate::new(self.me.clone(), id.clone()))
                        }
                    };
                    Some(gate)
                },
                checkpoints: checkpoints.clone().map(|checkpoints| {
                    let hook: Arc<dyn imperium_engine::TurnCheckpoints> = checkpoints;
                    hook
                }),
                id: id.clone(),
                workspace,
                model,
                catalog,
                clients: eval.as_ref().map_or_else(
                    || {
                        #[allow(unused_mut)]
                        let mut clients = ChatClients::default();
                        // The daemon itself: what `pool/...` models are called through.
                        #[cfg(feature = "pool")]
                        if let Some(daemon) = self.me.upgrade() {
                            crate::pool::register_models(&mut clients, &daemon);
                        }
                        clients
                    },
                    |eval| eval.clients(),
                ),
                routing: {
                    let mut routing = settings.routing.clone();
                    // As a spec, a local `knowledge_model` reads as local even while its row
                    // cannot be used.
                    routing.knowledge_model = settings
                        .models
                        .spec_of(&routing.knowledge_model)
                        .to_string();
                    for rule in &mut routing.rules {
                        let local = |id: &String| {
                            settings.models.catalog.iter().any(|entry| {
                                &entry.id == id
                                    && entry.location == imperium_config::Location::Local
                            })
                        };
                        rule.local_only =
                            !rule.use_models.is_empty() && rule.use_models.iter().all(local);
                    }
                    routing
                },
                local: self.local.get().filter(|_| eval.is_none()).map(|local| {
                    let supervisor: Arc<dyn LocalModels> = local.supervisor.clone();
                    supervisor
                }),
                tools,
                notices,
                extensions,
                context,
                enforce: self.settings().workflow.enforce,
                pre_approved: options.pre_approved,
                resume,
                resume_policy: self.resume_policy(),
                launcher: options.launcher,
                instructions: match (options.instructions, env_config.instructions.as_deref()) {
                    _ if eval.is_some() => None,
                    (Some(own), Some(added)) => {
                        Some(format!("{own}\n\n{}", environment_text(added)))
                    }
                    (Some(own), None) => Some(own),
                    (None, Some(added)) => Some(environment_text(added)),
                    (None, None) => None,
                },
                personality,
                background: options.background.then(|| Background {
                    load: self.load_view(),
                }),
                memory: (self.settings().memory.enabled && eval.is_none()).then(|| {
                    let mut memory = SessionMemory {
                        // The global store only; an environment's Memory.md lives in its working folder,
                        // outside the project, so a read-only session may write it (under the policy).
                        store: Store::new(self.paths.data_dir())
                            .with_sink(crate::memory_history::sink(self.paths.data_dir())),
                        settings: self.settings().memory.clone(),
                        embedder: self.embedder().map(|embedder| {
                            embedder as std::sync::Arc<dyn imperium_memory::retrieval::Embedder>
                        }),
                        // Looked up on each use, so it follows the working folders when they move.
                        environment: placement
                            .environment_id
                            .clone()
                            .filter(|environment| crate::workspaces::safe_id(environment))
                            // Sessions outside every project share no memory.
                            .filter(|environment| environment != UNSORTED_ENVIRONMENT)
                            .map(|environment| {
                                let place = environment.clone();
                                let history = crate::memory_history::sink(self.paths.data_dir());
                                let me = self.me.clone();
                                let fallback = self.workspaces_root();
                                imperium_memory::environment::EnvironmentMemory::live(move || {
                                    let root = me.upgrade().map_or_else(
                                        || fallback.clone(),
                                        |state| state.workspaces_root(),
                                    );
                                    crate::workspaces::memory_file(&root, &place)
                                        .unwrap_or_default()
                                })
                                .with_sink(environment, history)
                            }),
                    };
                    // A branch's writes wait in its overlay until it is merged (MG/6).
                    // Not without a source that can take a merge: an imported session never
                    // runs, and one with no record is gone.
                    if placement
                        .branched_from
                        .as_ref()
                        .is_some_and(|origin| !self.never_mergeable(&origin.session_id))
                        && self.settings().memory.branch_writes
                            == imperium_config::MemoryBranchWrites::Overlay
                    {
                        let (store, environment) = imperium_memory::overlay::branch(
                            self.paths.data_dir(),
                            &id,
                            memory.environment.take(),
                        );
                        memory.store = store;
                        memory.environment = environment;
                    }
                    memory
                }),
                max_steps: eval_flags
                    .as_ref()
                    .map_or(self.settings().agents.max_steps, |flags| flags.max_steps),
                // Evaluations run bounded and unchanged: no loop guard.
                loop_guard: if eval_flags.is_some() {
                    imperium_engine::LoopGuardConfig::off()
                } else {
                    let agents = &self.settings().agents;
                    imperium_engine::LoopGuardConfig {
                        enabled: agents.loop_detection,
                        repeat_limit: agents.loop_repeat_limit,
                        window: agents.loop_window,
                    }
                },
                auto_compact: eval_flags
                    .as_ref()
                    .map_or(options.auto_compact, |flags| flags.auto_compact),
                auto_compact_at: match &eval_flags {
                    Some(flags) => flags.auto_compact_at,
                    None => Some(self.settings().context.auto_compact_at),
                },
                harness: match &eval_flags {
                    Some(flags) => imperium_config::HarnessSettings {
                        dereference: flags.harness,
                        state: flags.harness,
                        hints: flags.harness,
                        clarify: flags.harness,
                        tool_loading: flags.tool_loading,
                        // A run is judged with the workflow it names, whole.
                        workflow_core: imperium_config::HarnessMode::Off,
                        result_spill: flags.result_spill,
                        diagnostics_tool: flags.diagnostics_tool,
                        clear_stale_results: flags.clear_stale_results,
                        parallel_reads: flags.parallel_reads,
                        code_mode: flags.code_mode,
                        script_calls: flags.script_calls,
                        script_exec_secs: flags.script_exec_secs,
                        script_output_chars: flags.script_output_chars,
                        task_scope,
                        ..imperium_config::HarnessSettings::default()
                    },
                    None => {
                        let mut harness = self.settings().harness.clone();
                        harness.task_scope = task_scope;
                        harness.code_mode = environment_code_mode.unwrap_or(harness.code_mode);
                        harness
                    }
                },
                attachments: self.settings().attachments.clone(),
                auto_permissions,
                keep_agent_state: remember && self.settings().sessions.agent_state_keep,
                knowledge: imperium_engine::KnowledgeConfig {
                    settings: match &eval_flags {
                        Some(flags) => imperium_config::KnowledgeSettings {
                            enabled: flags.knowledge,
                            ..imperium_config::KnowledgeSettings::default()
                        },
                        None => self.settings().knowledge.clone(),
                    },
                    models: Some(Arc::new(crate::knowledge::ModelSwitch::new(
                        self.me.clone(),
                    ))),
                    cache_lifetime_s: settings
                        .models
                        .catalog
                        .iter()
                        .filter_map(|entry| {
                            entry
                                .cache_lifetime_s
                                .map(|seconds| (entry.spec.clone(), u64::from(seconds)))
                        })
                        .collect(),
                },
            },
            imperium_engine::SessionOptions {
                // A cut-off run's session opened again: its budget and time limit are over.
                end_cut_off: run_cut_off,
                replay: eval.as_ref().and_then(|eval| eval.subagent_replay.clone()),
                report_inbox,
                queue_store: options.queue_store,
                permission_envelope: options.permission_envelope,
                permission_envelope_root: options.permission_envelope_root,
                root_agent,
                tool_edits: eval
                    .as_ref()
                    .map(|eval| eval.run.tool_edits())
                    .unwrap_or_default(),
                tool_watch: eval.as_ref().map(|eval| eval.run.tool_watch()),
                // An evaluation answers every permission request with a deny (nobody is there).
                headless: eval.is_some(),
                ratio_harness,
                escalation,
                // The harnesses subagents may run (RatioHost stage 6): `ratio.enabled` and
                // `harness.offered` as the session has them, the user's own harness settings.
                subagent_harnesses: Some(Arc::new(crate::harnesses::SubagentRegistry {
                    config_dir: self.paths.config_dir().to_path_buf(),
                    paths: self.paths.clone(),
                    enabled: settings.ratio.enabled,
                    offered: settings.harness.offered.clone(),
                    settings: self.settings().harness.settings.clone(),
                    base: subagent_base,
                    run: run_subagents,
                    trust: eval.as_ref().map(|eval| eval.trust(settings)),
                    evaluator: eval
                        .is_none()
                        .then(|| (self.me.clone(), options.environment_id.clone(), id.clone())),
                })
                    as Arc<dyn imperium_engine::ratio::SubagentHarnesses>),
                // Harnesses the model writes (`ratio.authored`, off by default): the user's own
                // switch, which an environment cannot turn on. An evaluation has none.
                authored: (eval.is_none()
                    && settings.ratio.enabled
                    && self.settings().ratio.authored.enabled)
                    .then(|| imperium_engine::ratio::AuthoredConfig {
                        budget: self.settings().ratio.authored.contained_budget.clone(),
                        limits: crate::harnesses::limits(&settings.ratio.limits),
                        provider_tools: imperium_config::ProviderTools::of(
                            &self.settings().models.catalog,
                            &self.settings().endpoints,
                        ),
                    }),
                script,
                // The worker is OS-confined and each of its calls goes through dispatch, so a
                // run's programs start although its workspace starts no process here.
                script_confined: eval.is_some(),
                // Harness candidates, per environment, in the daemon's data folder; only where
                // the model may write harnesses.
                candidate_dir: (eval.is_none()
                    && settings.ratio.enabled
                    && self.settings().ratio.authored.enabled)
                    .then(|| {
                        crate::state::protect::candidates_dir(
                            &self.paths,
                            options.environment_id.as_deref(),
                        )
                    }),
                // `read_gate` exists only with the engine's `testing` feature.
                ..imperium_engine::SessionOptions::default()
            },
        )
        .map_err(|error| CreateError::Start(error.to_string()))?;
        if rotate {
            session.rotate_journal(imperium_engine::SEGMENT_BYTES);
        }
        // The folders' identities are recorded now (a resumed session keeps the ones it had).
        let root_ids = if eval.is_none() {
            self.files()
                .register(&id, files_remote, file_roots, &options.root_ids)
        } else {
            Vec::new()
        };
        // Ordinary and persistent agent sessions are remembered so they continue after a
        // restart; project agents start afresh with the daemon.
        if remember {
            let mut meta = serde_json::json!({
                "project_dir": project_dir,
                "model": model_spec,
                "background": options.background,
                "unattended": !attended,
                "capped": options.capped,
                "browser_off": browser_off,
                "run_now": options.run_now,
                "environment_id": placement.environment_id,
                "folders": placement.folders,
                "worktrees": placement.worktrees,
                "root_ids": root_ids,
                "pinned": placement.pinned,
                "title": placement.title,
                "title_by_user": placement.title_by_user,
                "branched_from": placement.branched_from,
                "base": placement.branch_base,
                "comparison_id": placement.comparison_id,
                "subfolder": options.subfolder,
                "read_only": placement.read_only,
                "own_folder": options.own_folder,
                "started_by": placement.started_by,
                // Only its agent resumes such a session, never `resume_sessions`.
                "persistent": placement.persistent,
                "effort": effort.as_str(),
                "permission_mode": permission_mode.as_str(),
                "auto_by_default": default_auto,
                "agent_id": options.agent_id,
                "agent_permissions": bound.as_ref().map(|(_, permissions)| permissions),
                // `super::harness::ROOT_PROFILE_KEY`.
                "root_profile": start_profile,
            });
            if let Some(mode) = environment_code_mode {
                meta[ENVIRONMENT_CODE_MODE_KEY] = serde_json::json!(mode);
            }
            if let Some(record) = meta.as_object_mut() {
                placement.marks.write_into(record);
            }
            let path = self.meta_path(&id);
            if let Err(error) = write_meta(&path, &meta.to_string()) {
                tracing::warn!(path = %path.display(), %error, "could not record the session");
            }
        }
        if let Some((info, spec)) = interactive_harness {
            if remember {
                self.record_harness(&id, &info, &spec);
            }
            self.set_session_harness_info(&id, Some(info));
        }
        if options.run_now {
            session.run_now().release();
        }
        let events = session.subscribe();
        if let Some(pets) = self.pets().filter(|_| eval.is_none()) {
            pets.watch(id.clone(), session.subscribe());
        }
        if let Some(me) = self.me.upgrade().filter(|_| eval.is_none()) {
            crate::suggestions::watch(&me, id.clone(), session.subscribe());
            if placement.title.is_none() {
                titles::watch(&me, id.clone(), session.subscribe());
            }
            crate::resources::watch_session(&me, id.clone(), session.subscribe());
            me.watch_release(id.clone(), session.subscribe());
            super::effort::watch(&me, id.clone(), session.subscribe());
            crate::budgets::watch_session(
                &me,
                id.clone(),
                placement.environment_id.clone(),
                session.subscribe(),
            );
        }
        session.set_hosted_secrets(Arc::new(crate::export::redaction::SessionSecrets {
            state: self.me.clone(),
            session_id: id.clone(),
        }));
        session.set_agent_cap(settings.agents.max_concurrent);
        session.set_unattended_turns(Arc::new(crate::unattended::SessionTurns {
            load: self.load_view(),
            gate: Arc::clone(&self.load_monitor().unattended),
            session_id: id.clone(),
            schedule: options.schedule.as_ref().map(|run| run.task_id.clone()),
            run_now: options.run_now,
            workflow: (options.kind.as_deref()
                == Some(imperium_protocol::methods::WORKFLOW_SESSION_KIND))
            .then(|| self.me.clone()),
        }));
        if scheduled {
            session.set_always_unattended();
        } else if placement.marks.schedule.is_some() {
            // A run's session opened again, as after a restart: its run and the gate that held
            // it are over. No saved allow rule starts to apply to it, and nothing judges for
            // the person.
            session.restrict_allows(&[]);
            if session.permission_mode() == imperium_api::PermissionMode::Auto {
                session.set_permission_mode(imperium_api::PermissionMode::Default);
            }
        }
        if default_auto {
            session.set_default_auto(self.default_auto_mark(&id));
        }
        let session = Arc::new(session);
        if let Some(eval) = &eval {
            crate::eval::watch(&session, Arc::clone(&eval.run));
            self.evals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id.clone(), Arc::clone(&eval.run));
        }
        if let Some(checkpoints) = checkpoints {
            self.checkpoints
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id.clone(), checkpoints);
        }
        self.placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), placement);
        // A session resumed or unarchived counts as a user of local models again.
        if let Some(local) = self.local_supervisor() {
            local.resume_session(&id);
        }
        self.sessions
            .lock()
            .expect("session map lock is never poisoned by a panic while held")
            .insert(id, Arc::clone(&session));
        // An evaluation session is not announced: it belongs to the connection that made it.
        if eval.is_none() {
            self.announce(SESSION_CREATED, self.summary(&session));
        }
        Ok((session, events))
    }

    /// Starts a session in an environment: its first folder is the working directory and every
    /// folder is open to the session's tools.
    pub fn create_in_environment(
        &self,
        environment_id: &str,
        model: Option<&str>,
        options: SessionOptions,
    ) -> Result<(Arc<Session>, broadcast::Receiver<AgentEvent>), CreateError> {
        // For a temporary environment the lookup and the session's registration are one step
        // against its sweep ([`Self::sweep_temporary_environment`]). The hold covers only this
        // synchronous start, never a wait on a model.
        let _temporary_guard = self
            .environments
            .get(environment_id)
            .is_some_and(|env| env.temporary)
            .then(|| {
                self.temporary_lock
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
            });
        let env = self
            .environments
            .get(environment_id)
            .ok_or_else(|| EnvironmentError::NotFound(environment_id.to_string()))?;
        let mut options = options;
        // A harness the caller names is checked before a worktree, a folder or a branch is made,
        // so a refused selection leaves nothing behind.
        if options.eval.is_none() && Self::selection_is_explicit(&options) {
            let narrowed = self.environment_settings(Some(&env.id)).settings;
            let project = env.folders.first().map(Path::new);
            self.early_harness(&options, &narrowed, project, Some(&env.id))?;
        }
        if options.subfolder.is_some() && env.folders.is_empty() {
            return Err(EnvironmentError::Invalid(format!(
                "the environment {} has no folders to narrow a session to",
                env.name
            ))
            .into());
        }
        if (options.subfolder.is_some() || options.read_only)
            && (options.worktree || !options.worktrees.is_empty())
        {
            return Err(CreateError::Worktree(
                "a session narrowed to a subfolder or mounted read-only cannot start on a \
                 worktree"
                    .into(),
            ));
        }
        // Home with no project folders works in its session's own scratch folder. The folder
        // is made under the working-folders lock, which the session keeps until it exists.
        let _home_lock;
        // The id of a new Home session whose folder this call made, to take it back if the
        // session does not start.
        let mut made_home_folder = None;
        // A headless run with a throwaway sandbox works in its copy only.
        let throwaway = options
            .eval
            .as_ref()
            .and_then(|eval| eval.0.run.sandbox_folder());
        if env.folders.is_empty()
            && env.builtin
            && !options.workspaces_locked
            && throwaway.is_none()
        {
            if options.worktree {
                return Err(CreateError::Worktree(
                    "Home has no project folders to start on a worktree".into(),
                ));
            }
            // The model is checked first, so a refusal leaves no folder behind.
            // (An evaluation session brings its own model.)
            let resolved = if options.eval.is_some() {
                Ok(None)
            } else if options.resume_id.is_some() && model.is_some() {
                self.resolve_model(model).map(Some)
            } else {
                self.resolve_usable_model(model).map(Some)
            };
            match resolved {
                Ok(_) => {}
                Err(ModelError::NoDefault | ModelError::UnsupportedDefault(..))
                    if options.may_wait_for_model => {}
                Err(ModelError::Disabled(_)) if model.is_none() && options.may_wait_for_model => {}
                Err(error) => return Err(error.into()),
            }
            _home_lock = self
                .workspaces_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            options.workspaces_locked = true;
            let id = match options.resume_id.clone().or_else(|| options.id.clone()) {
                Some(id) => id,
                None => new_session_id().map_err(|error| CreateError::Start(error.to_string()))?,
            };
            let dir = crate::workspaces::ensure_session_dir(&self.workspaces_root(), &env.id, &id)
                .map_err(|error| {
                    CreateError::Start(format!("could not make Home's working folder: {error}"))
                })?;
            if options.resume_id.is_none() {
                made_home_folder = Some(id.clone());
            }
            options.id = Some(id);
            options.home_dir = Some(dir.display().to_string());
        }
        if env.folders.is_empty() && options.home_dir.is_none() && throwaway.is_none() {
            return Err(EnvironmentError::Invalid(format!(
                "the environment {} has no folders yet; add one first",
                env.name
            ))
            .into());
        }
        let mut folders = match (throwaway, options.home_dir.take()) {
            (Some(copy), _) => vec![copy.display().to_string()],
            (None, Some(dir)) => vec![dir],
            (None, None) => env.folders.clone(),
        };
        // Narrowed to a subfolder: it is the session's only folder, so the environment's other
        // folders (and the rest of this one) are closed to its tools.
        if let Some(sub) = options.subfolder.take() {
            let narrowed = crate::environments::narrowed_folder(&env.runtime, &env.folders, &sub)?;
            options.subfolder = Some(narrowed.clone());
            folders = vec![narrowed];
        }
        if !options.worktrees.is_empty() {
            // A resumed session goes back to its worktrees.
            folders = crate::worktrees::apply(&folders, &options.worktrees);
        } else if options.worktree && self.worktrees_off() {
            // `worktrees.mode = "off"`: the session shares the environment's folders, as it
            // does outside git.
            tracing::info!(
                environment = %env.id,
                "worktrees.mode is off: the session shares the environment's folders"
            );
        } else if options.worktree {
            if env.runtime.is_remote() {
                return Err(CreateError::Worktree(
                    "worktrees are made only for folders on this machine".into(),
                ));
            }
            let id = match options.id.clone() {
                Some(id) => id,
                None => new_session_id().map_err(|error| CreateError::Start(error.to_string()))?,
            };
            let branch = options
                .worktree_branch
                .clone()
                .filter(|branch| !branch.trim().is_empty())
                .unwrap_or_else(|| {
                    format!(
                        "{}{}",
                        self.worktree_settings().worktrees.branch_prefix,
                        &id[..id.len().min(8)]
                    )
                });
            let layout = self.worktree_layout_for(Some(&env.id), &id);
            let (used, made) = crate::worktrees::create(&folders, branch.trim(), &layout)
                .map_err(CreateError::Worktree)?;
            if options.worktree_required && made.is_empty() {
                return Err(CreateError::Worktree(format!(
                    "a worktree was asked for but no folder of the environment is in a git repository ({}), so there is nothing to make one of",
                    folders.join(", ")
                )));
            }
            folders = used;
            options.worktrees = made;
            options.id = Some(id);
        }
        let (first, rest) = folders.split_first().expect("checked above");
        let options = SessionOptions {
            environment_id: Some(env.id.clone()),
            folders: rest.to_vec(),
            runtime: env.runtime.clone(),
            ..options
        };
        let created = self.create_session_with(first, model, options);
        if created.is_err()
            && let Some(id) = made_home_folder
        {
            self.remove_session_scratch(&env.id, &id);
        }
        created
    }
}

/// Resolves with the reason once `session` takes the permission request `request_id` back
/// unanswered; never otherwise.
async fn request_withdrawn(
    session: &Session,
    events: &mut broadcast::Receiver<AgentEvent>,
    request_id: u64,
) -> String {
    // For a withdrawal whose event was sent before the subscription, or lost to lag.
    const TAKEN_BACK: &str = "the request was taken back before it was answered";
    if session.request_expired(request_id) {
        return TAKEN_BACK.to_string();
    }
    loop {
        match events.recv().await {
            Ok(AgentEvent {
                event:
                    SessionEvent::PermissionWithdrawn {
                        request_id: withdrawn,
                        reason,
                    },
                ..
            }) if withdrawn == request_id => return reason,
            Ok(AgentEvent {
                event: SessionEvent::PermissionResolved { request_id: id },
                ..
            }) if id == request_id => return "answered in the session".to_string(),
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => {
                if session.request_expired(request_id) {
                    return TAKEN_BACK.to_string();
                }
            }
            Err(broadcast::error::RecvError::Closed) => std::future::pending::<()>().await,
        }
    }
}

impl DaemonState {
    /// What the session names as its harness, selected now: the spec and the hash its record
    /// pinned, with the selection's outcome. A refusal of one the caller made (`session.create`'s
    /// `harness`) is returned at once; any other refusal waits for [`Self::interactive_selection`]
    /// to turn it into a notice. `None`: the native loop with nothing to record.
    pub(super) fn early_harness(
        &self,
        options: &SessionOptions,
        settings: &imperium_config::Settings,
        project: Option<&Path>,
        environment_id: Option<&str>,
    ) -> Result<Option<EarlyHarness>, CreateError> {
        let recorded = options.resume_id.as_ref().and_then(|id| {
            let text = std::fs::read_to_string(self.meta_path(id)).ok()?;
            let meta: serde_json::Value = serde_json::from_str(&text).ok()?;
            Self::recorded_harness(meta.as_object()?)
        });
        let attended_start = options.resume_id.is_none()
            && !options.background
            && !options.persistent
            && options.launcher.is_none();
        let (spec, pinned_hash) = match (&options.harness, options.mode, recorded) {
            (Some(spec), _, _) => (spec.clone(), None),
            // Chat is the native loop, still under the selected profile's limits. A resumed
            // session keeps the ones it recorded.
            (None, Some(SessionMode::Chat), _) => {
                let profile = self.environment_start(options, environment_id).profile;
                return Ok(options
                    .resume_id
                    .is_none()
                    .then(|| {
                        self.chat_harness(
                            settings,
                            project,
                            environment_id,
                            false,
                            profile.as_deref(),
                        )
                    })
                    .flatten());
            }
            (None, Some(SessionMode::Code), _) => {
                let profile = self.environment_start(options, environment_id).profile;
                let spec = self.environment_code_spec(
                    profile.as_deref(),
                    settings,
                    project,
                    environment_id,
                );
                (spec, None)
            }
            (None, None, Some((spec, hash))) => (spec, hash),
            // The default of the environment: its own record, the user's alone to set (a
            // project's configuration cannot), else `harness.select`.
            (None, None, None) if attended_start => {
                return Ok(self.default_harness(options, settings, project, environment_id));
            }
            (None, None, None) => return Ok(None),
        };
        let choice = self.select_harness(&spec, settings, project, environment_id);
        if Self::selection_is_explicit(options)
            && let Err(error) = &choice
        {
            return Err(CreateError::Harness(error.clone()));
        }
        // A mode and a harness named together must agree.
        if let (Some(mode), Ok(choice)) = (options.mode, &choice) {
            let actual = match choice {
                crate::harnesses::Choice::Ratio(_) => SessionMode::Code,
                crate::harnesses::Choice::Native { .. } => SessionMode::Chat,
            };
            if actual != mode {
                return Err(CreateError::Harness(format!(
                    "the harness {spec} runs in {} mode, not {}",
                    actual.as_str(),
                    mode.as_str()
                )));
            }
        }
        Ok(Some(EarlyHarness {
            pinned_hash,
            ..EarlyHarness::new(spec, choice)
        }))
    }

    /// What a session a person starts runs when nothing names a mode or a harness: the mode and
    /// profile of the environment's record, else its default mode and `harness.select`. Code
    /// that cannot run (Ratio is off, or the selection does not resolve) falls back to chat,
    /// which keeps the selected profile's tools and instructions.
    fn default_harness(
        &self,
        options: &SessionOptions,
        settings: &imperium_config::Settings,
        project: Option<&Path>,
        environment_id: Option<&str>,
    ) -> Option<EarlyHarness> {
        let own = self.environment_start(options, environment_id);
        let profile = own.profile.as_deref();
        let mode = |ratio_enabled| match own.mode {
            Some(SessionMode::Code) if ratio_enabled => SessionMode::Code,
            Some(_) => SessionMode::Chat,
            None => Self::default_mode(options.environment_id.as_deref(), ratio_enabled),
        };
        let instead_of_code = mode(true) == SessionMode::Code;
        let chat =
            || self.chat_harness(settings, project, environment_id, instead_of_code, profile);
        match mode(settings.ratio.enabled) {
            // Chat in place of code (Ratio is off): `chat` says why code cannot run.
            SessionMode::Chat if instead_of_code => chat(),
            // Chat is the default here, so a selected Ratio harness is replaced: say so. Only
            // this path does, so a resumed session or a mode the user named never does.
            SessionMode::Chat => {
                // A mode or profile the environment names is what the user asked for: nothing
                // is replaced behind their back.
                let Some(notice) = (own.mode.is_none() && profile.is_none())
                    .then(|| self.chat_default_notice(settings, project, environment_id))
                    .flatten()
                else {
                    return chat();
                };
                // A selected package has no profile to narrow the chat, and so nothing from
                // `chat`: the native loop carries the notice.
                let early = chat().unwrap_or_else(|| {
                    EarlyHarness::new(
                        "native".to_owned(),
                        Ok(crate::harnesses::Choice::Native {
                            profile: None,
                            agent: None,
                        }),
                    )
                });
                Some(EarlyHarness {
                    notice: Some(notice),
                    ..early
                })
            }
            SessionMode::Code => {
                let spec = profile.map_or_else(|| self.code_harness_spec(), str::to_owned);
                let choice = self.select_harness(&spec, settings, project, environment_id);
                if choice.is_err()
                    && let Some(fallback) = chat()
                {
                    return Some(fallback);
                }
                Some(EarlyHarness::new(spec, choice))
            }
        }
    }

    /// Whether the caller named the session's harness or mode, so a selection that does not
    /// resolve is refused rather than falling back to the native loop with a notice.
    fn selection_is_explicit(options: &SessionOptions) -> bool {
        options.harness.is_some() || options.mode == Some(SessionMode::Code)
    }

    /// The harness an interactive session starts with, compiled and pinned: the one
    /// `session.create` named; for a resumed session, the one its record names (recompiled:
    /// when the files changed since, the session runs the native loop and says so rather than
    /// running another version); else `harness.select` for a session a person starts.
    /// `early` is [`Self::early_harness`]'s answer. `Ok(None)`: the native loop with nothing to
    /// record.
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    fn interactive_selection(
        &self,
        id: &str,
        options: &SessionOptions,
        early: Option<EarlyHarness>,
        settings: &imperium_config::Settings,
        journal: Option<&Path>,
        local: bool,
        notices: &mut Vec<String>,
    ) -> Result<
        Option<(
            Option<Arc<imperium_engine::ratio::Harness>>,
            imperium_protocol::methods::HarnessInfo,
            String,
        )>,
        CreateError,
    > {
        use crate::harnesses::Choice;
        let Some(EarlyHarness {
            spec,
            pinned_hash,
            choice,
            notice,
        }) = early
        else {
            return Ok(None);
        };
        notices.extend(notice);
        let choice = match choice {
            Ok(choice) => choice,
            // A resumed session or the default selection that no longer resolves runs the
            // native loop with a notice; a selection the caller made now is refused.
            Err(error) if !Self::selection_is_explicit(options) => {
                notices.push(format!("{error}; this session runs the native loop"));
                return Ok(None);
            }
            Err(error) => return Err(CreateError::Harness(error)),
        };
        match choice {
            Choice::Native { profile, .. } => Ok(Some((
                None,
                imperium_protocol::methods::HarnessInfo {
                    profile,
                    ..imperium_protocol::methods::HarnessInfo::native()
                },
                spec,
            ))),
            Choice::Ratio(selection) => {
                if let Some(pinned) = pinned_hash
                    && pinned != selection.resolved.program.hash
                {
                    notices.push(format!(
                        "The harness {spec} changed since this session pinned it (hash {pinned}); \
                         the session runs the native loop until you select a harness again"
                    ));
                    return Ok(None);
                }
                notices.extend(selection.notices.iter().cloned());
                let harness = self
                    .session_harness(notices, id, journal, &selection, settings, local)
                    .map_err(CreateError::Harness)?;
                Ok(Some((
                    Some(Arc::new(harness)),
                    super::harness::info(&selection),
                    spec,
                )))
            }
        }
    }

    /// The Ratio harness an evaluation run names (`--harness`: a profile, a package or a file),
    /// checked against `ratio.enabled` (the user's own, narrowed by the environment's) and
    /// selected as a session's is, so a profile's `harness_settings` reach the package.
    /// `Ok(None)`: the selection is the native loop.
    fn ratio_harness(
        &self,
        eval: &crate::eval::Prepared,
        spec: &str,
        settings: &imperium_config::Settings,
        project: &Path,
        environment_id: Option<&str>,
    ) -> Result<
        (
            Option<Arc<imperium_engine::ratio::Harness>>,
            Option<imperium_extensions::AgentDef>,
        ),
        CreateError,
    > {
        let choice = crate::harnesses::select(
            spec,
            &self.harness_profiles(),
            &settings.harness.settings,
            self.paths.config_dir(),
            &self.harness_sources(Some(project), settings, environment_id),
            &self.settings().harness.offered,
        )
        .map_err(|error| CreateError::Harness(format!("--harness {spec}: {error}")))?;
        if matches!(choice, crate::harnesses::Choice::Ratio(_)) && !settings.ratio.enabled {
            let why = if self.settings().ratio.enabled {
                "the environment's .imperium/config.toml turns `ratio.enabled` off"
            } else {
                "`ratio.enabled` is off: set `[ratio] enabled = true` in your own config.toml to \
                 run a Ratio harness"
            };
            return Err(CreateError::Harness(format!(
                "--harness {spec} was refused: {why}"
            )));
        }
        let agent = choice.agent().cloned();
        let crate::harnesses::Choice::Ratio(selection) = choice else {
            return Ok((None, agent));
        };
        let trust_sites = eval
            .trust(settings)
            .check(
                &selection.resolved,
                self.paths.config_dir(),
                &self.harness_sources(Some(project), settings, environment_id),
            )
            .map_err(|error| {
                CreateError::Harness(format!("--harness {spec} was refused: {error}"))
            })?;
        // Without the secret store the run's tape names labelled values under a key of its
        // own (as a key the store cannot keep would): the tape then replays only in this run.
        let tape_key = match self.ratio_state().tape_key() {
            Ok(key) => Some(key),
            Err(error) => {
                tracing::warn!(%error, "the run's tape uses a key of its own");
                None
            }
        };
        eval.harness_for(
            selection.resolved,
            trust_sites,
            settings,
            selection.settings,
            tape_key.as_ref(),
        )
        .map(|harness| (Some(Arc::new(harness)), agent))
        .map_err(CreateError::Harness)
    }

    /// The harness a run chose for its subagents (`--subagent-harness`: a profile, a package, a
    /// file or `native`), selected and checked as the root's is. A profile that also sets a
    /// model, tools or instructions is refused: only its package and settings would apply, and a
    /// narrowing is never dropped silently.
    fn run_subagents(
        &self,
        eval: &crate::eval::Prepared,
        settings: &imperium_config::Settings,
        project: &Path,
        environment_id: Option<&str>,
    ) -> Result<Option<crate::eval::RunSubagents>, CreateError> {
        use crate::harnesses::Choice;
        let Some(spec) = &eval.subagent_harness else {
            return Ok(None);
        };
        let refused = |error: String| {
            CreateError::Harness(format!("--subagent-harness {spec} was refused: {error}"))
        };
        let force = eval.force_subagent_harness;
        let choice = self
            .select_harness(spec, settings, Some(project), environment_id)
            .map_err(refused)?;
        if let Some(agent) = choice.agent()
            && let Some(what) = crate::harnesses::start_only(agent)
        {
            return Err(refused(format!(
                "the profile {} sets {what}, which this does not apply; name its package instead",
                agent.name
            )));
        }
        let (harness, info) = match choice {
            Choice::Native { .. } => (None, imperium_protocol::methods::HarnessInfo::native()),
            Choice::Ratio(selection) => {
                let resolved = &selection.resolved;
                if !resolved.program.has_task() && resolved.program.turn_entry().is_none() {
                    return Err(refused(format!(
                        "{} has neither a `@task` nor a `@turn` entry",
                        resolved.program.name
                    )));
                }
                eval.trust(settings)
                    .check(
                        resolved,
                        self.paths.config_dir(),
                        &self.harness_sources(Some(project), settings, environment_id),
                    )
                    .map_err(refused)?;
                let info = super::harness::info(&selection);
                let harness = crate::eval::RunHarness {
                    program: selection.resolved.program,
                    source: selection.resolved.source,
                    settings: selection.settings,
                };
                (Some(Box::new(harness)), info)
            }
        };
        eval.run
            .set_subagent_harness(imperium_protocol::methods::EvalSubagentHarness {
                harness: info,
                forced: force,
            });
        Ok(Some(crate::eval::RunSubagents { harness, force }))
    }
}

#[cfg(test)]
mod imperium_key_tests {
    use std::sync::Arc;

    use imperium_config::{
        CloudSecret, CloudSecrets, Config, EndpointSettings, Layer, MemorySecrets, Paths,
        SecretStore,
    };

    use crate::DaemonState;

    fn endpoint(kind: &str, key: &str) -> EndpointSettings {
        let text = format!(
            "base_url = \"https://gpu.example/v1\"
kind = \"{kind}\"
api_key = {{ secret = \"{key}\" }}
"
        );
        toml::from_str(&text).unwrap()
    }

    /// T9: a `[media]` service whose endpoint names `imperium.cloud` (set in code here, since the
    /// loader already drops such an endpoint) is refused and built from nothing, and the
    /// `imperium` endpoint itself is never a media backend.
    #[test]
    fn a_media_service_never_takes_the_cloud_key() {
        let home = tempfile::tempdir().unwrap();
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        settings
            .endpoints
            .insert("voice".into(), endpoint("openai", "imperium.cloud"));
        settings
            .endpoints
            .insert("imperium".into(), endpoint("imperium", "imperium.cloud"));
        let speech = |endpoint: &str| -> imperium_config::MediaServiceSettings {
            toml::from_str(&format!(
                "endpoint = \"{endpoint}\"
model = \"tts\"
"
            ))
            .unwrap()
        };
        let secrets = Arc::new(MemorySecrets::new());
        CloudSecrets::new(Arc::clone(&secrets) as Arc<dyn SecretStore>)
            .store(CloudSecret::Key, "imk_test_secret")
            .unwrap();
        for endpoint in ["voice", "imperium"] {
            settings.media.speech = Some(speech(endpoint));
            let state = DaemonState::with_secrets(
                Paths::under(home.path()),
                settings.clone(),
                None,
                secrets.clone(),
            );
            assert!(state.media().is_none(), "{endpoint}");
        }
    }
}

#[cfg(test)]
mod escalation_mode_tests {
    use super::*;

    #[test]
    fn chat_gets_no_takeover_and_one_notice_and_work_mode_gets_it() {
        let mut notices = Vec::new();
        assert_eq!(work_mode_only(Some(1), false, &mut notices), None);
        assert_eq!(notices, [CHAT_ESCALATION_NOTICE]);
        assert_eq!(work_mode_only(Some(1), true, &mut notices), Some(1));
        assert_eq!(work_mode_only(None::<u8>, false, &mut notices), None);
        assert_eq!(notices.len(), 1);
    }
}
