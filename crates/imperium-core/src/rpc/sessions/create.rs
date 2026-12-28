use std::path::{Path, PathBuf};

use imperium_protocol::methods::{SessionBranchParams, SessionBranchResult};

use imperium_protocol::methods::{EnvironmentInfo, SessionPrepareEnvelopeResult};

use super::*;
use crate::environments::FolderGuard;

impl Connection {
    /// Records a reviewed approval for a process that passed the local user check.
    pub(super) fn dispatch_prepare_envelope(
        &self,
        c: &mut Dispatch<'_>,
    ) -> Result<Value, ErrorObject> {
        // Decoded before the gate, as every method is; the decode error is not repeated, so no
        // grant input is echoed.
        let params = decode::<SessionPrepareEnvelope>(c.params.take()).map_err(|_| {
            invalid_params(format!(
                "invalid params for {}",
                SessionPrepareEnvelope::NAME
            ))
        })?;
        self.user_only("prepare a session permission envelope")?;
        let approval_id = self
            .state
            .prepare_permission_envelope(&params.project_dir, params.permission_envelope)
            .map_err(invalid_params)?;
        Ok(to_value(&SessionPrepareEnvelopeResult { approval_id }))
    }

    /// Creates the session before subscribing the caller to its events.
    pub(super) fn dispatch_create_session(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Result<Value, ErrorObject> {
        let has_reference = c
            .params
            .as_ref()
            .and_then(|params| params.get("permission_envelope_ref"))
            .is_some_and(|value| !value.is_null());
        // Keep legacy diagnostics for ordinary calls and avoid echoing grant input.
        let params = decode::<SessionCreate>(c.params.take()).map_err(|error| {
            if has_reference {
                invalid_params("invalid parameters for a session with an approved envelope")
            } else {
                error
            }
        })?;
        let (result, events) = self.create_session(params)?;
        self.created_sessions.insert(result.session_id.clone());
        // Only the user's own connection may lead to the question: never a phone, a token
        // holder, an agent's command or a server's client.
        if self.user_only("set up the maths tool").is_ok() {
            self.state.offer_cas_setup(&result.session_id);
        }
        *c.subscription = Some(Subscription {
            session_id: result.session_id.clone(),
            events,
        });
        Ok(to_value(&result))
    }

    /// Starts an ordinary session or consumes a local approval for a pinned session.
    pub(in crate::rpc) fn create_session(
        &self,
        mut params: SessionCreateParams,
    ) -> Result<(SessionCreateResult, broadcast::Receiver<AgentEvent>), ErrorObject> {
        let envelope_root = self.bind_approved_envelope(&mut params)?;
        // A phone's `native` names no profile: it must not lift what the session would have
        // without one.
        if self.allowed.is_some()
            && params
                .harness
                .as_deref()
                .is_some_and(|spec| spec.trim() == "native")
        {
            params.harness = None;
        }
        let target = self.session_create_target(&params)?;
        self.refuse_unmet_strict_worktree(&params, target.as_ref())?;
        let model = params.model.as_deref();
        // A model picked for the session is checked without loading it; its first turn loads it.
        if model.is_some()
            && let Ok(resolved) = self.state.resolve_model(model)
        {
            self.state
                .check_selectable(&resolved)
                .map_err(|error| ErrorObject::new(codes::MODEL_UNAVAILABLE, error))?;
        }
        // With `worktrees.mode = "per-session"`, a session in an environment with local folders
        // starts on worktrees unless it says `worktree: false`.
        let per_session = self.state.worktrees_per_session()
            && params.subfolder.is_none()
            && !params.read_only.unwrap_or(false)
            && match &target {
                Some(env) => !env.folders.is_empty() && !env.runtime.is_remote(),
                None => params.project_dir.is_some(),
            };
        // Without a model (and no models.default) the session still starts; it waits for one.
        let referenced = envelope_root.is_some();
        let options = SessionOptions {
            may_wait_for_model: true,
            worktree: params.worktree.unwrap_or(per_session),
            worktree_required: params.worktree == Some(true),
            worktree_branch: params.worktree_branch.clone(),
            subfolder: params.subfolder.clone(),
            read_only: params.read_only.unwrap_or(false),
            harness: params.harness.clone(),
            mode: params.mode,
            permission_envelope: params.permission_envelope.take(),
            permission_envelope_root: envelope_root,
            ..SessionOptions::default()
        };
        let (session, events) = self.launch_session(&params, options)?;
        let permission_envelope_id = session
            .has_permission_envelope()
            .then(|| format!("{}:envelope", session.id()));
        if referenced && permission_envelope_id.is_none() {
            // Binding can still fail or the approval can expire during startup.
            let _ = self.state.archive(session.id());
            return Err(invalid_params(
                "the approved permission envelope could not be activated",
            ));
        }
        if params.release_on_idle == Some(true) {
            self.state.claim_release(session.id(), self.release_id);
        }
        let summary = self.state.summary(&session);
        if let Some(environment) = &summary.environment_id {
            self.state
                .record_session_worktrees(environment, &summary.worktrees);
        }
        let (warnings, caller_key) = self.session_create_warnings_and_key(&params, session.id());
        Ok((
            SessionCreateResult {
                session_id: session.id().to_string(),
                model: session.model(),
                isolation: session.isolation().to_string(),
                isolation_notice: summary.isolation_notice,
                environment_id: summary.environment_id,
                folders: summary.folders,
                worktrees: summary.worktrees,
                warnings,
                caller_key,
                permission_envelope_id,
            },
            events,
        ))
    }

    fn bind_approved_envelope(
        &self,
        params: &mut SessionCreateParams,
    ) -> Result<Option<PathBuf>, ErrorObject> {
        let Some(approval_id) = params.permission_envelope_ref.as_deref() else {
            return Ok(None);
        };
        self.user_only("use an approved session permission envelope")?;
        let project_dir = params
            .project_dir
            .as_deref()
            .filter(|dir| Path::new(dir).is_absolute())
            .ok_or_else(|| {
                invalid_params("an approved permission envelope requires an absolute project_dir")
            })?;
        if params.permission_envelope.is_some()
            || params.environment_id.is_some()
            || params.model.is_some()
            || params.mode.is_some()
            || params.worktree == Some(true)
            || params.worktree_branch.is_some()
            || params.subfolder.is_some()
            || params.read_only.is_some()
            || params
                .harness
                .as_deref()
                .is_some_and(|spec| spec != "native")
            || params.caller_key.is_some()
        {
            return Err(invalid_params(
                "an approved envelope requires a native project session without overrides",
            ));
        }
        // Never resolve the caller's path again after consuming the approval.
        let (root, envelope) = self
            .state
            .claim_permission_envelope(project_dir, approval_id)
            .map_err(invalid_params)?;
        let project_dir = root
            .to_str()
            .ok_or_else(|| invalid_params("the approved project directory must be valid UTF-8"))?;
        *params = SessionCreateParams {
            project_dir: Some(project_dir.to_owned()),
            worktree: Some(false),
            harness: Some("native".to_owned()),
            permission_envelope: Some(envelope),
            temporary_environment: params.temporary_environment,
            release_on_idle: params.release_on_idle,
            ..SessionCreateParams::default()
        };
        Ok(Some(root))
    }

    fn session_create_target(
        &self,
        params: &SessionCreateParams,
    ) -> Result<Option<EnvironmentInfo>, ErrorObject> {
        // A bare folder becomes (or finds) an environment for it: a caller that is not the user
        // may name only a folder the daemon would hand out to `environments.request_folder`,
        // never a protected one (the home folder, a credential store, the daemon's own data).
        if params.environment_id.is_none()
            && let Some(dir) = &params.project_dir
            && !self.is_the_user()
            && let Some(reason) =
                crate::environment_access::protected_folder_refusal(&self.state, dir)
        {
            return Err(forbidden(reason));
        }
        // A session's mode is the user's own choice, like its harness: it has the rule
        // `set_mode` has.
        if params.mode.is_some() {
            self.user_only("select a session's mode")?;
        }
        if params.permission_envelope.is_some() {
            self.user_only("grant a session permission envelope")?;
        }
        let target = match (&params.environment_id, &params.project_dir) {
            (Some(env), _) => self.state.environments().get(env),
            (None, Some(dir)) => self
                .state
                .environments()
                .existing_for_folder(dir)
                .ok()
                .flatten(),
            (None, None) => self.state.environments().get(crate::environments::HOME_ID),
        };
        if target
            .as_ref()
            .is_some_and(|env| widening_permissions(&env.permissions))
        {
            self.user_only_widening(
                false,
                "start a session in an environment whose own permissions allow more",
            )?;
        }
        if let Some(spec) = params
            .harness
            .as_deref()
            .filter(|spec| spec.trim() != "native")
        {
            self.profile_gate(spec, params, target.as_ref())?;
        }
        if let Some(envelope) = &params.permission_envelope {
            if target.as_ref().is_some_and(|env| env.runtime.is_remote()) {
                return Err(ErrorObject::new(
                    codes::INVALID_PARAMS,
                    "permission envelopes require a local workspace",
                ));
            }
            imperium_engine::validate_permission_envelope(envelope)
                .map_err(|why| ErrorObject::new(codes::INVALID_PARAMS, why))?;
        }
        Ok(target)
    }

    /// Who may choose a session's profile: the user's own process any one; a paired phone that
    /// may create sessions, and a client of the remote TLS listener or of a server, one this
    /// computer accepts (`profile.remote`); nobody else.
    fn profile_gate(
        &self,
        spec: &str,
        params: &SessionCreateParams,
        target: Option<&EnvironmentInfo>,
    ) -> Result<(), ErrorObject> {
        let Err(refused) = self.user_only("select a session's harness") else {
            return Ok(());
        };
        let may_choose = match &self.allowed {
            Some(methods) => methods.contains(&SessionCreate::NAME),
            None => self.remote_tls || self.on_server(),
        };
        if !may_choose {
            return Err(refused);
        }
        // Judged as the session will select it: in its environment, with its project.
        let environment = target.map(|env| env.id.as_str());
        let settings = self.state.environment_settings(environment).settings;
        let project = target
            .and_then(|env| env.folders.first())
            .or(params.project_dir.as_ref())
            .map(Path::new);
        self.state
            .remote_profile(spec, &settings, project, environment)
            .map(|_| ())
            .map_err(forbidden)
    }

    /// `worktree_strict`: what would keep the requested worktree from being made is found
    /// before `launch_session` can make an environment, a folder or a session.
    fn refuse_unmet_strict_worktree(
        &self,
        params: &SessionCreateParams,
        target: Option<&EnvironmentInfo>,
    ) -> Result<(), ErrorObject> {
        if params.worktree_strict != Some(true) || params.worktree != Some(true) {
            return Ok(());
        }
        let why = if self.state.worktrees_off() {
            "worktrees.mode is off, so no worktree can be made".to_string()
        } else if params.subfolder.is_some() || params.read_only == Some(true) {
            "a session narrowed to a subfolder or mounted read-only cannot start on a worktree"
                .to_string()
        } else if let Some(dir) = &params.project_dir
            // A folder no environment has yet would get one made for it. An existing
            // environment is judged by `create_in_environment`, which makes nothing first.
            && params.environment_id.is_none()
            && target.is_none()
            && crate::worktrees::repository(Path::new(dir)).is_none()
        {
            format!("a worktree was asked for but the folder is not in a git repository ({dir})")
        } else {
            return Ok(());
        };
        Err(create_error(CreateError::Worktree(why)))
    }

    pub(in crate::rpc) fn launch_session(
        &self,
        params: &SessionCreateParams,
        options: SessionOptions,
    ) -> Result<(Arc<Session>, broadcast::Receiver<AgentEvent>), ErrorObject> {
        let model = params.model.as_deref();
        // The store judges a bare folder again as it saves its environment, so a link swapped
        // after the check in `session_create_target` is refused too.
        let guard = (!self.is_the_user())
            .then(|| crate::environment_access::protected_folder_guard(&self.state));
        match (&params.environment_id, &params.project_dir) {
            (Some(env), _) => self
                .state
                .create_in_environment(env, model, options)
                .map_err(create_error),
            // A bare folder: the environment it is the working directory of, made if needed.
            (None, Some(dir)) => match self.state.environments().for_folder_marked(
                dir,
                params.temporary_environment == Some(true),
                guard.as_ref().map(|guard| guard as FolderGuard<'_>),
            ) {
                Ok((env, made)) => {
                    // The environment the store returned is the one judged, not the one the
                    // early lookup saw: a link flipped in between changes nothing here.
                    if widening_permissions(&env.permissions)
                        && let Err(error) = self.user_only_widening(
                            false,
                            "start a session in an environment whose own permissions allow more",
                        )
                    {
                        if made {
                            self.state.sweep_temporary_environment(&env.id);
                        }
                        return Err(error);
                    }
                    let created = self.state.create_in_environment(&env.id, model, options);
                    // A temporary environment made for a session that did not start is not left.
                    if made && created.is_err() {
                        self.state.sweep_temporary_environment(&env.id);
                    }
                    self.state.announce_environments();
                    created.map_err(create_error)
                }
                Err(error) => Err(create_error(error.into())),
            },
            // No environment or project chosen: the built-in Home environment.
            (None, None) => self
                .state
                .create_in_environment(crate::environments::HOME_ID, model, options)
                .map_err(create_error),
        }
    }

    fn session_create_warnings_and_key(
        &self,
        params: &SessionCreateParams,
        session_id: &str,
    ) -> (Vec<String>, Option<String>) {
        // A request the settings overrule is answered, not silently dropped.
        let mut warnings = Vec::new();
        if params.worktree == Some(true) && self.state.worktrees_off() {
            warnings.push(
                "worktrees.mode is off: the session shares the environment's folders instead of \
                 starting on a worktree"
                    .to_string(),
            );
        }
        // The creator asked for the right to answer this session's permission requests itself.
        let caller_key = if params.caller_key == Some(true) {
            match self.caller_key_grantable() {
                Ok(()) => Some(self.state.mint_caller_key(session_id)),
                Err(refused) => {
                    warnings.push(format!(
                        "no caller key was given, so only the user can allow this session's \
                         permission requests ({})",
                        refused.message
                    ));
                    None
                }
            }
        } else {
            None
        };
        (warnings, caller_key)
    }
}

pub(super) fn invalid_params(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}

fn create_error(error: CreateError) -> ErrorObject {
    let code = match &error {
        CreateError::UnavailableOnServer(feature) => {
            return errors::unavailable_on_server(feature);
        }
        CreateError::Environment(crate::environments::EnvironmentError::Refused(_)) => {
            codes::FORBIDDEN
        }
        CreateError::Project(..)
        | CreateError::Environment(_)
        | CreateError::Runtime(_)
        | CreateError::Worktree(_)
        | CreateError::Harness(_) => codes::INVALID_PARAMS,
        CreateError::Model(ModelError::NoDefault) => {
            return ErrorObject::new(
                codes::MODEL_UNAVAILABLE,
                "No model chosen and no default model is configured. Pick a model for \
                 the session, or set models.default in Settings → Models.",
            );
        }
        CreateError::Model(_) => codes::MODEL_UNAVAILABLE,
        CreateError::Start(_) => codes::INTERNAL_ERROR,
    };
    ErrorObject::new(code, error.to_string())
}

impl Connection {
    /// `session.branch` of an imported session: the user's own call. The new session takes its
    /// folders, permission mode, model and harness from the named environment and the user's
    /// settings, as any new session there does; only the conversation comes from the bundle.
    pub(super) fn fork_imported(
        &self,
        params: &SessionBranchParams,
        picks: &[Option<String>],
    ) -> Result<SessionBranchResult, ErrorObject> {
        self.user_only("fork an imported session")?;
        let environment_id = params.environment_id.clone().ok_or_else(|| {
            invalid_params("name the environment to fork the imported session into")
        })?;
        let fork = self
            .state
            .plan_import_fork(&params.session_id, params.at, params.title.as_deref())
            .map_err(invalid_params)?;
        let (created, events) = self.create_session(SessionCreateParams {
            environment_id: Some(environment_id),
            worktree: params.worktree.then_some(true),
            ..SessionCreateParams::default()
        })?;
        drop(events);
        if let Err(error) = self
            .state
            .seed_import_fork(&created.session_id, &fork, picks)
        {
            let _ = self.state.delete_session(&created.session_id, true);
            return Err(invalid_params(error));
        }
        Ok(SessionBranchResult {
            session_id: created.session_id,
            prompt: fork.prompt,
            worktree: !created.worktrees.is_empty(),
        })
    }
}
