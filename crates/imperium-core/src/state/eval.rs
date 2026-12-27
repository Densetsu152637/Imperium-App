//! Evaluation sessions (`session.eval_create`, `session.eval_result`, `session.prompt_preview`).

use imperium_protocol::session::StopCause;
use std::time::Duration;

use imperium_protocol::methods::{PromptPreview, SessionMode};

use super::*;
use crate::environments::FolderGuard;
use crate::eval::{EvalRun, PREVIEW_MESSAGE, Prepared};

/// How long a session that hit its deadline stays, so its client can still read the record.
const EVAL_GRACE: Duration = Duration::from_secs(30);

/// The longest a prompt preview waits for the stand-in model's turn.
const PREVIEW_WAIT: Duration = Duration::from_secs(60);

impl DaemonState {
    /// What the evaluation session `id` recorded, if it is one.
    pub(crate) fn eval_run(&self, id: &str) -> Option<Arc<EvalRun>> {
        self.evals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    /// Runs the suite of the evaluation `prepared` in the background.
    pub(crate) fn start_suite(
        &self,
        prepared: Arc<Prepared>,
        files: crate::eval::scored_suite::Files,
    ) {
        crate::eval::scored_suite::start(prepared, files, self.paths.config_dir().to_path_buf());
    }

    /// Forgets what the evaluation session `id` recorded, and deletes the environment the run
    /// made for its folder.
    pub(super) fn forget_eval(&self, id: &str) {
        let run = self
            .evals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        let Some(run) = run else {
            return;
        };
        run.suite.cancel();
        // The run folder goes with the session, read or not.
        run.discard_sandbox();
        if let Some(env) = run.take_ephemeral_env() {
            self.environments().release_run(&env);
        }
    }

    /// Whether evaluation sessions may be made over loopback TCP (only a local socket is let in
    /// otherwise, since a page in the app's window reaches the daemon over TCP).
    pub(crate) fn eval_over_tcp(&self) -> bool {
        self.eval_tcp.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Lets evaluation sessions be made over loopback TCP, for tests.
    #[cfg(feature = "testing")]
    pub fn allow_eval_over_tcp(&self) {
        self.eval_tcp
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether an evaluation client over loopback TCP stands in for the user.
    #[cfg(feature = "testing")]
    pub(crate) fn eval_as_user_over_tcp(&self) -> bool {
        self.eval_as_user_tcp
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Lets an evaluation client over loopback TCP stand in for the user, for tests of what the
    /// user's own run does. It admits nobody by itself: [`Self::allow_eval_over_tcp`] does that,
    /// and does not imply this.
    #[cfg(feature = "testing")]
    pub fn allow_eval_as_user_over_tcp(&self) {
        self.eval_as_user_tcp
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Starts an evaluation session in an environment, or in the environment of a folder, or in
    /// Home: the same choice `session.create` makes.
    pub(crate) fn create_eval(
        &self,
        environment_id: Option<&str>,
        project_dir: Option<&str>,
        prepared: Arc<Prepared>,
        guarded: bool,
    ) -> Result<(Arc<Session>, broadcast::Receiver<AgentEvent>), CreateError> {
        // A remote runtime's folders are reached only through its client, a process on this
        // machine, so every tool would fail mid-run: refused before anything is copied.
        // A run that names only a folder takes the environment that already has it, as
        // `claim_for_run` does below, so that environment's runtime is looked at here too. A
        // folder that cannot be resolved here is refused further down.
        let named = match environment_id {
            Some(id) => self.environments().get(id),
            None => project_dir
                .and_then(|dir| self.environments().existing_for_folder(dir).ok().flatten()),
        };
        if named.as_ref().is_some_and(|env| env.runtime.is_remote()) {
            return Err(CreateError::Runtime(
                "an evaluation session starts no process on this machine, and this \
                 environment's folders are reached only through one: run the evaluation on a \
                 local folder"
                    .into(),
            ));
        }
        // The folder copied is the one named, else the environment's first.
        let workspace = project_dir
            .map(str::to_owned)
            .or_else(|| named?.folders.first().cloned());
        // The throwaway sandbox first: its copy becomes the session's only folder (in the
        // caller's environment, whose deny rules and floor still apply), and its tier runs the
        // commands. A run it refuses (a workspace that must not be copied, `--sandbox require`
        // with none) starts no session and calls no model.
        prepared
            .run
            .make_sandbox(
                workspace.as_deref().map(std::path::Path::new),
                self.paths.config_dir().to_path_buf(),
                self.paths.data_dir().to_path_buf(),
                prepared.preview,
            )
            .map_err(CreateError::Runtime)?;
        // In the throwaway sandbox a command that passes the deny rules and the safety floor runs
        // without asking (pre-approval never settles a floored call); anything else that would
        // ask is denied, as nobody answers. Without a sandbox every command is refused where it
        // would start (`Workspace::without_host_processes`, `NoBackend`), so the model reads why
        // instead of a denied ask.
        let pre_approved = vec![imperium_policy::permissions::COMMAND_TOOL.to_string()];
        let options = || SessionOptions {
            permission_mode: Some(prepared.permission_mode),
            effort: prepared.effort,
            // A run that names no environment counts as Home, so chat, even though its folder
            // is given an environment below. `--mode` still wins over this.
            mode: environment_id.is_none().then_some(SessionMode::Chat),
            eval: Some(EvalSetup(Arc::clone(&prepared))),
            pre_approved: pre_approved.clone(),
            ..SessionOptions::default()
        };
        // A folder that is already an environment's uses it. Any other gets an environment for
        // the runs only, shared by runs on the same folder and deleted with the last of their
        // sessions; nobody is told of it.
        let mut claimed = None;
        let environment = match (environment_id, project_dir) {
            (Some(env), _) => env.to_string(),
            (None, Some(dir)) => {
                // A caller that is not the user gets no environment on a protected folder: the
                // store judges the folder it keeps.
                let guard =
                    guarded.then(|| crate::environment_access::protected_folder_guard(self));
                let env = self
                    .environments()
                    .claim_for_run(dir, guard.as_ref().map(|guard| guard as FolderGuard<'_>))?;
                claimed = Some(env.id.clone());
                env.id
            }
            (None, None) => crate::environments::HOME_ID.to_string(),
        };
        let created = self.create_in_environment(&environment, None, options());
        match (&created, claimed) {
            (Ok(_), claimed) => prepared.run.set_ephemeral_env(claimed),
            (Err(_), Some(claimed)) => self.environments().release_run(&claimed),
            (Err(_), None) => {}
        }
        if created.is_err() {
            prepared.run.discard_sandbox();
        }
        if let (Ok((session, _)), Some(seconds), Some(me)) =
            (&created, prepared.timeout_s, self.me.upgrade())
        {
            // The deadline is the daemon's: the session stops, and goes shortly after, even if
            // the client that made it has gone.
            let session = Arc::downgrade(session);
            let run = Arc::clone(&prepared.run);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(seconds)).await;
                let Some(session) = session.upgrade() else {
                    return;
                };
                // The session stops first, then its commands (the one running too) are killed
                // and waited for, then the copy is read back, all before the end is recorded.
                session.stop_for(StopCause::Timeout);
                run.end_sandbox_async(&session).await;
                run.mark_timeout();
                let id = session.id().to_string();
                drop(session);
                tokio::time::sleep(EVAL_GRACE).await;
                let _ = me.delete_session(&id, false);
            });
        }
        created
    }

    /// The system prompt and tools a session for `prepared` sends first, from a session started
    /// for the purpose, answered by a stand-in model, and deleted again.
    pub(crate) async fn prompt_preview(
        &self,
        environment_id: Option<&str>,
        project_dir: Option<&str>,
        prepared: Arc<Prepared>,
        owner: &crate::rpc::EvalSessions,
        guarded: bool,
    ) -> Result<PromptPreview, String> {
        let run = Arc::clone(&prepared.run);
        let preview_harness = prepared.preview_harness.clone();
        let (session, mut events) = self
            .create_eval(environment_id, project_dir, prepared, guarded)
            .map_err(|error| error.to_string())?;
        let id = session.id().to_string();
        // The connection that asked owns it: if that goes before the preview ends, the session
        // goes with it (and the wait below ends, as its events close) rather than lingering.
        if !owner.add(self, &id) {
            return Err("the client that asked for the preview has gone".to_string());
        }
        let root = session.project_dir().to_string();
        let waited = async {
            session
                .send(PREVIEW_MESSAGE.to_string())
                .map_err(|error| error.to_string())?;
            loop {
                match events.recv().await {
                    Ok(event) if event.agent_id == imperium_protocol::session::ROOT_AGENT => {
                        match event.event {
                            imperium_protocol::session::SessionEvent::TurnCompleted { .. } => {
                                return Ok(());
                            }
                            imperium_protocol::session::SessionEvent::TurnFailed {
                                message,
                                ..
                            } => {
                                return Err(message);
                            }
                            _ => {}
                        }
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err("the session closed".to_string());
                    }
                }
            }
        };
        let outcome = tokio::time::timeout(PREVIEW_WAIT, waited).await;
        drop(session);
        let _ = self.delete_session(&id, false);
        owner.remove(&id);
        match outcome {
            Ok(Ok(())) => {
                let mut preview = run
                    .preview(&root)
                    .ok_or_else(|| "the root agent made no request".to_string())?;
                // `--print-prompt --harness`: the entry's main system prompt over the engine's.
                if let Some(spec) = &preview_harness {
                    let (system, harness) = self.harness_preview(spec, &preview.system_prompt)?;
                    preview.system_prompt = system;
                    preview.prompt_hash =
                        crate::eval::variant::prompt_hash(&preview.system_prompt, &preview.tools);
                    preview.harness = Some(harness);
                }
                Ok(preview)
            }
            Ok(Err(message)) => Err(message),
            Err(_) => Err("the preview took too long".to_string()),
        }
    }
}
