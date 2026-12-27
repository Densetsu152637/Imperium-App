//! `workflows.*`. A run starts under its starter's authority and only narrows it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use imperium_engine::{Session, WorkflowGuard, WorkflowOffer, WorkflowStarter};
use imperium_protocol::methods::{
    PermissionEnvelope, WORKFLOW_DEFAULT_BUDGET_TOKENS, WORKFLOW_DEFAULT_LIMIT,
    WORKFLOW_DEFAULT_MAX_AGENTS, WORKFLOW_DEFAULT_WALL_SECONDS, WORKFLOW_SESSION_KIND,
    WorkflowEvent, WorkflowInfo, WorkflowLimits, WorkflowRunRef, WorkflowSource, WorkflowStatus,
    WorkflowSummary, WorkflowsGet, WorkflowsGetResult, WorkflowsList, WorkflowsListParams,
    WorkflowsListResult, WorkflowsRun, WorkflowsRunParams, WorkflowsRunResult, WorkflowsStop,
    WorkflowsStopResult,
};
use serde_json::Value;

use crate::workflow_trigger;

use super::*;
use crate::DaemonState;
use crate::environments::FolderGuard;
use crate::workflow_runs::{Pending, Record, journal};

/// What holds a scheduled run's session before its first turn, or why it must not start.
pub(crate) type Hold<'a> = &'a mut dyn FnMut(&Arc<Session>) -> Result<(), String>;

fn invalid_params(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}

/// A stated cap only narrows the default.
fn limits(asked: Option<WorkflowLimits>) -> WorkflowLimits {
    let asked = asked.unwrap_or_default();
    let narrow32 = |value: Option<u32>, cap: u32| Some(value.map_or(cap, |v| v.min(cap)));
    let narrow64 = |value: Option<u64>, cap: u64| Some(value.map_or(cap, |v| v.min(cap)));
    WorkflowLimits {
        limit: narrow32(asked.limit, WORKFLOW_DEFAULT_LIMIT),
        max_agents: narrow32(asked.max_agents, WORKFLOW_DEFAULT_MAX_AGENTS),
        budget_tokens: narrow64(asked.budget_tokens, WORKFLOW_DEFAULT_BUDGET_TOKENS),
        wall_seconds: narrow64(asked.wall_seconds, WORKFLOW_DEFAULT_WALL_SECONDS),
    }
}

/// The package's `meta` and `args` schema from its folder's `contract.json`.
fn contract(folder: Option<&Path>) -> (Option<Value>, Option<Value>) {
    let read = || -> Option<Value> {
        let text = std::fs::read_to_string(folder?.join("contract.json")).ok()?;
        serde_json::from_str(&text).ok()
    };
    let field = |all: &Value, name: &str| all.get(name).filter(|v| !v.is_null()).cloned();
    read().map_or((None, None), |all| {
        (field(&all, "meta"), field(&all, "args"))
    })
}

impl Connection {
    /// The `workflows` methods: `None` for a method of another group.
    pub(super) fn dispatch_workflows(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            WorkflowsList::NAME => call::<WorkflowsList>(c.params.take(), |params| {
                Ok(self.state.workflow_list(&params))
            }),
            WorkflowsRun::NAME => call::<WorkflowsRun>(c.params.take(), |params| {
                // A key only for a run this call starts and no envelope bounds: an approved
                // envelope session takes its out-of-scope requests to the user alone.
                let wants_key = params.caller_key == Some(true)
                    && params.resume.is_none()
                    && params.permission_envelope_ref.is_none();
                let session_id = self.workflow_run(params)?;
                let caller_key = (wants_key && self.caller_key_grantable().is_ok())
                    .then(|| self.state.mint_caller_key(&session_id));
                Ok(WorkflowsRunResult {
                    session_id,
                    caller_key,
                })
            }),
            WorkflowsGet::NAME => call::<WorkflowsGet>(c.params.take(), |params| {
                let run = self.workflow_record(&params)?;
                Ok(WorkflowsGetResult { run })
            }),
            WorkflowsStop::NAME => call::<WorkflowsStop>(c.params.take(), |params| {
                // Not gated: stopping only narrows what a run does.
                let stopped = self
                    .state
                    .session(&params.session_id)
                    .is_some_and(|session| {
                        self.state.end_workflow(&session, WorkflowStatus::Stopped)
                    });
                Ok(WorkflowsStopResult { stopped })
            }),
            _ => return None,
        })
    }

    fn workflow_record(
        &self,
        params: &WorkflowRunRef,
    ) -> Result<imperium_protocol::methods::WorkflowRun, ErrorObject> {
        let recorded = self
            .state
            .session(&params.session_id)
            .and_then(|session| self.state.summary(&session).workflow);
        self.state
            .workflow_runs
            .run(&params.session_id, recorded)
            .ok_or_else(|| invalid_params("no such workflow run"))
    }

    fn workflow_run(&mut self, mut params: WorkflowsRunParams) -> Result<String, ErrorObject> {
        if params.permission_envelope_ref.is_some() {
            return self.enveloped_workflow_run(params);
        }
        if let Some(id) = params.resume.as_deref() {
            self.steering_gate(id, "resume this workflow run")?;
            // What a run started with stays: a hosted run is the user's own to continue.
            let hosted = crate::workflow_runs::journal::dir(self.state.paths().data_dir(), id)
                .and_then(|dir| crate::workflow_runs::journal::load(&dir).ok())
                .is_some_and(|header| header.hosted_strong);
            if hosted {
                self.user_only("resume a workflow run that may use hosted models")?;
            }
            self.state.resume_workflow(id).map_err(invalid_params)?;
            return Ok(id.to_owned());
        }
        // Allowing hosted models is the user's own choice, never an agent's.
        if params.hosted_strong {
            self.user_only("allow hosted models in a workflow run")?;
        }
        let parent = match params.session_id.as_deref() {
            Some(id) => {
                self.steering_gate(id, "start a workflow run from this session")?;
                Some(
                    self.state
                        .session(id)
                        .ok_or_else(|| invalid_params("the starting session is not running"))?,
                )
            }
            None => None,
        };
        let made = self.folder_environment(&mut params)?;
        // A named environment that allows more is the user's to start in, as in `session.create`.
        if made.is_none()
            && params
                .environment_id
                .as_deref()
                .and_then(|id| self.state.environments().get(id))
                .is_some_and(|env| widening_permissions(&env.permissions))
        {
            self.user_only_widening(
                false,
                "start a run in an environment whose own permissions allow more",
            )?;
        }
        // With no starting session, the run takes the default mode with the caller's own
        // words: one that runs calls without asking is the user's to start, as sending a
        // message to such a session is.
        if parent.is_none()
            && let Err(error) = self.unasked_run_gate(params.environment_id.as_deref())
        {
            return self.settle_environment(made, Err(error));
        }
        let started = self.state.start_workflow(params, parent);
        let id = self.settle_environment(made, started)?;
        self.created_sessions.insert(id.clone());
        Ok(id)
    }

    /// A run under a local operator's approval: bound to the approved folder, with none of the
    /// other ways to say where or how it runs.
    fn enveloped_workflow_run(
        &mut self,
        mut params: WorkflowsRunParams,
    ) -> Result<String, ErrorObject> {
        self.user_only("use an approved session permission envelope")?;
        let approval = params.permission_envelope_ref.take().unwrap_or_default();
        if params.environment_id.is_some()
            || params.session_id.is_some()
            || params.resume.is_some()
            || params.read_only
            || params.hosted_strong
            || params.caller_key.is_some()
        {
            return Err(invalid_params(
                "an approved envelope requires a project_dir run without overrides",
            ));
        }
        let dir = params
            .project_dir
            .take()
            .filter(|dir| Path::new(dir).is_absolute())
            .ok_or_else(|| {
                invalid_params("an approved permission envelope requires an absolute project_dir")
            })?;
        // Never resolve the caller's path again after consuming the approval.
        let (root, envelope) = self
            .state
            .claim_permission_envelope(&dir, &approval)
            .map_err(invalid_params)?;
        params.project_dir = Some(
            root.to_str()
                .ok_or_else(|| {
                    invalid_params("the approved project directory must be valid UTF-8")
                })?
                .to_owned(),
        );
        let made = self.folder_environment(&mut params)?;
        let started = self
            .state
            .start_enveloped_workflow(params, (root, envelope));
        let id = self.settle_environment(made, started)?;
        self.created_sessions.insert(id.clone());
        Ok(id)
    }

    /// Turns `project_dir` into `environment_id`, judged as `session.create` judges a bare
    /// folder. Answers with the environment when this call made it.
    fn folder_environment(
        &self,
        params: &mut WorkflowsRunParams,
    ) -> Result<Option<String>, ErrorObject> {
        let Some(dir) = params.project_dir.take() else {
            return Ok(None);
        };
        if params.environment_id.is_some() || params.session_id.is_some() {
            return Err(invalid_params(
                "give project_dir, or environment_id or session_id, not both",
            ));
        }
        if !Path::new(&dir).is_absolute() {
            return Err(invalid_params("project_dir must be an absolute folder"));
        }
        if !self.is_the_user()
            && let Some(reason) =
                crate::environment_access::protected_folder_refusal(&self.state, &dir)
        {
            return Err(invalid_params(reason.to_string()));
        }
        let guard = (!self.is_the_user())
            .then(|| crate::environment_access::protected_folder_guard(&self.state));
        let (env, made) = self
            .state
            .environments()
            .for_folder_marked(
                &dir,
                true,
                guard.as_ref().map(|guard| guard as FolderGuard<'_>),
            )
            .map_err(|error| invalid_params(error.to_string()))?;
        if super::sessions::widening_permissions(&env.permissions)
            && let Err(error) = self.user_only_widening(
                false,
                "start a run in an environment whose own permissions allow more",
            )
        {
            if made {
                self.state.sweep_temporary_environment(&env.id);
            }
            return Err(error);
        }
        params.environment_id = Some(env.id.clone());
        Ok(made.then_some(env.id))
    }

    fn unasked_run_gate(&self, environment_id: Option<&str>) -> Result<(), ErrorObject> {
        use imperium_api::PermissionMode::{AcceptEdits, Auto, Full};
        let mode = self
            .state
            .environment_settings(environment_id)
            .settings
            .permissions
            .mode;
        if matches!(
            self.state.settings().permissions.allowed_mode(mode),
            AcceptEdits | Auto | Full
        ) {
            // A paired phone that may send is the user, as for a message in that mode.
            let phone_may = self
                .allowed
                .as_ref()
                .is_some_and(|methods| methods.contains(&SessionSend::NAME));
            self.user_only_widening(
                phone_may,
                "start a run in a permission mode that runs calls without asking",
            )?;
        }
        Ok(())
    }

    /// A temporary environment made for a run that did not start is not left.
    fn settle_environment(
        &self,
        made: Option<String>,
        started: Result<String, ErrorObject>,
    ) -> Result<String, ErrorObject> {
        if let Some(id) = made {
            if started.is_err() {
                self.state.sweep_temporary_environment(&id);
            }
            self.state.announce_environments();
        }
        started
    }
}

impl DaemonState {
    /// The `std` packages with a `@task` entry, and the user's and trusted project's.
    fn workflow_list(&self, params: &WorkflowsListParams) -> WorkflowsListResult {
        let settings = self.settings();
        if !settings.ratio.enabled {
            return WorkflowsListResult::default();
        }
        let environment = params.environment_id.as_deref();
        let project: Option<PathBuf> = environment.and_then(|id| self.environment_folder(id));
        let sources = self.harness_sources(project.as_deref(), &settings, environment);
        let workflows = crate::harnesses::list(
            self.paths().config_dir(),
            &settings.harness.offered,
            &sources,
        )
        .into_iter()
        .filter(|p| p.has_task && p.active)
        .filter_map(|package| {
            let source = match package.source.as_str() {
                "std" => WorkflowSource::Std,
                "user" | "user (shipped)" => WorkflowSource::User,
                "project" => WorkflowSource::Project,
                // The protocol has no pack source; `meta.pack` says what it is.
                "pack" => WorkflowSource::User,
                _ => return None,
            };
            let (mut meta, args_schema) = contract(package.path.as_deref());
            if let Some(pack) = crate::harnesses::pack::describe(&package.name, &sources) {
                let mut object = match meta.take() {
                    Some(Value::Object(object)) => object,
                    _ => serde_json::Map::new(),
                };
                object.insert("pack".to_owned(), pack);
                meta = Some(Value::Object(object));
            }
            Some(WorkflowInfo {
                name: package.name,
                source,
                meta,
                args_schema,
            })
        })
        .collect();
        WorkflowsListResult { workflows }
    }

    /// The hash of the package's source as it is now.
    pub(crate) fn workflow_package_hash(
        &self,
        workflow: &str,
        environment: Option<&str>,
    ) -> Result<String, String> {
        let settings = self.settings();
        let project: Option<PathBuf> = environment.and_then(|id| self.environment_folder(id));
        let sources = self.harness_sources(project.as_deref(), &settings, environment);
        crate::harnesses::resolve_in(workflow, self.paths().config_dir(), &sources)
            .map(|resolved| resolved.program.closure_hash.clone())
    }

    /// Starts a run under `parent`'s authority, else the named environment's. The caller has
    /// already judged who asks.
    pub(crate) fn start_workflow(
        self: &Arc<Self>,
        params: WorkflowsRunParams,
        parent: Option<Arc<Session>>,
    ) -> Result<String, ErrorObject> {
        self.start_run(params, parent, None, None)
    }

    /// Starts a run bound to a claimed permission envelope. It is not journalled: a resume
    /// could not have the envelope, which is single use.
    fn start_enveloped_workflow(
        self: &Arc<Self>,
        params: WorkflowsRunParams,
        envelope: (PathBuf, PermissionEnvelope),
    ) -> Result<String, ErrorObject> {
        self.start_run(params, None, None, Some(envelope))
    }

    /// Starts a schedule's run: under the task's session options, held by `hold` before its
    /// first turn. It is not journalled, since a resume would not have the schedule's limits.
    pub(crate) fn start_scheduled_workflow(
        self: &Arc<Self>,
        params: WorkflowsRunParams,
        options: SessionOptions,
        model: Option<String>,
        hold: Hold<'_>,
    ) -> Result<String, ErrorObject> {
        self.start_run(params, None, Some((options, model, hold)), None)
    }

    fn start_run(
        self: &Arc<Self>,
        params: WorkflowsRunParams,
        parent: Option<Arc<Session>>,
        scheduled: Option<(SessionOptions, Option<String>, Hold<'_>)>,
        envelope: Option<(PathBuf, PermissionEnvelope)>,
    ) -> Result<String, ErrorObject> {
        if !self.settings().ratio.enabled {
            return Err(invalid_params(
                "`ratio.enabled` is off: set `[ratio] enabled = true` in your own config.toml to \
                 run a workflow",
            ));
        }
        let parent = match parent {
            Some(parent) => {
                let summary = self.summary(&parent);
                if summary.kind.as_deref() == Some(WORKFLOW_SESSION_KIND) {
                    return Err(invalid_params("a workflow run cannot start another run"));
                }
                if parent.has_permission_envelope() {
                    return Err(invalid_params(
                        "a run cannot carry this session's permission envelope",
                    ));
                }
                Some((parent, summary))
            }
            None => None,
        };
        let environment_id = match &parent {
            Some((_, summary)) => summary.environment_id.clone(),
            None => params.environment_id.clone(),
        };
        if parent.is_none() && environment_id.is_none() {
            return Err(invalid_params(
                "name the environment or the starting session",
            ));
        }
        let listed = self.workflow_list(&WorkflowsListParams {
            environment_id: environment_id.clone(),
        });
        if !listed.workflows.iter().any(|w| w.name == params.workflow) {
            return Err(invalid_params("no such workflow"));
        }
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| invalid_params("the daemon cannot watch a run now"))?;
        let environment_id =
            environment_id.ok_or_else(|| invalid_params("the run needs an environment"))?;
        let read_only = params.read_only
            || parent
                .as_ref()
                .is_some_and(|(session, _)| session.workspace().is_read_only());
        // What limits the starter's own turn limits the run: its schedule mark goes along, an
        // unattended starter's run is unattended, and a capped one's asks as the starter does.
        let starter = parent.as_ref().map(|(session, _)| {
            let id = session.id().to_string();
            let meta = std::fs::read_to_string(self.meta_path(&id))
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .unwrap_or_default();
            let flag = |name: &str| meta[name].as_bool().unwrap_or(false);
            let schedule = self.session_marks(&id).schedule;
            (
                flag("background") || schedule.is_some(),
                flag("unattended"),
                flag("capped") || session.workspace().permissions().is_capped(),
                schedule,
                serde_json::from_value(meta["agent_permissions"].clone()).ok(),
            )
        });
        let (background, unattended, capped, schedule, agent_recorded) =
            starter.unwrap_or_default();
        // A run started from an agent's session is that agent's: its profile and its limits.
        let agent_id = parent
            .as_ref()
            .and_then(|(session, _)| self.bound_agent(&session.id().to_string()));
        let (scheduled, model, hold) = match scheduled {
            Some((options, model, hold)) => (Some(options), model, Some(hold)),
            None => (None, None, None),
        };
        // A run started from a session stays on its model: a local one starts a local run or
        // none, so what it wrote into the run's arguments does not leave the machine.
        let model = match &parent {
            Some((session, _)) => session.model(),
            None => model,
        };
        let from_schedule = parent.is_some() && schedule.is_some();
        let enveloped = envelope.is_some();
        let journalled = scheduled.is_none() && !enveloped;
        let mut options = SessionOptions {
            harness: Some(params.workflow.clone()),
            kind: Some(WORKFLOW_SESSION_KIND.to_owned()),
            background,
            unattended,
            capped,
            schedule,
            read_only,
            ..SessionOptions::default()
        };
        if let Some(scheduled) = scheduled {
            options = SessionOptions {
                harness: options.harness,
                kind: options.kind,
                ..scheduled
            };
        }
        if agent_id.is_some() {
            options.agent_id = agent_id;
            options.agent_recorded = agent_recorded;
        }
        if let Some((root, envelope)) = envelope {
            options.permission_envelope_root = Some(root);
            options.permission_envelope = Some(envelope);
        }
        let package_hash = self
            .workflow_package_hash(&params.workflow, Some(&environment_id))
            .map_err(invalid_params)?;
        let (session, events) = self
            .create_in_environment(&environment_id, model.as_deref(), options)
            .map_err(|error| invalid_params(error.to_string()))?;
        let id = session.id().to_string();
        if enveloped && !session.has_permission_envelope() {
            let _ = self.archive(&id);
            return Err(invalid_params(
                "the approved permission envelope could not be activated",
            ));
        }
        if let Some((parent, summary)) = &parent {
            // Never wider than the starter: its folders and its mode.
            let folders = self.summary(&session).folders;
            if folders.iter().any(|f| !summary.folders.contains(f)) {
                let _ = self.archive(&id);
                return Err(invalid_params(
                    "the run would reach folders the starting session does not",
                ));
            }
            session.set_permission_mode(parent.permission_mode());
            // Nor wider in what it may do unasked: a scheduled run's allow rules go along,
            // and its run has no gate that would judge `auto`.
            session.restrict_allows_as(parent);
            if from_schedule {
                session.restrict_allows(&[]);
                if session.permission_mode() == imperium_api::PermissionMode::Auto {
                    session.set_permission_mode(imperium_api::PermissionMode::Default);
                }
            }
        }
        if let Some(hold) = hold
            && let Err(why) = hold(&session)
        {
            let _ = self.archive(&id);
            return Err(invalid_params(why));
        }
        let limits = limits(params.limits);
        // Weak: the session holds the guard, and the state holds the session.
        let state = Arc::downgrade(self);
        let note_id = id.clone();
        let guard = Arc::new(WorkflowGuard::new(
            params.workflow.clone(),
            params.hosted_strong,
            limits.limit.unwrap_or(WORKFLOW_DEFAULT_LIMIT),
            limits.max_agents.unwrap_or(WORKFLOW_DEFAULT_MAX_AGENTS),
            limits
                .budget_tokens
                .unwrap_or(WORKFLOW_DEFAULT_BUDGET_TOKENS),
            Duration::from_secs(limits.wall_seconds.unwrap_or(WORKFLOW_DEFAULT_WALL_SECONDS)),
            Box::new(move |note| {
                if let Some(state) = state.upgrade() {
                    state.workflow_note(&note_id, note);
                }
            }),
        ));
        session.set_workflow_guard(Arc::clone(&guard));
        // The caps live in memory only, so no turn of a run goes on after a restart.
        session.keep_turns(false);
        let args = params.args.unwrap_or(Value::Null);
        let mut record = Record::new(&id, &params.workflow, limits.clone(), params.hosted_strong);
        record.parent = parent.as_ref().map(|(session, _)| session.id().to_string());
        // A run whose journal cannot be written still runs; it cannot be resumed.
        if let Some(dir) = journal::dir(self.paths().data_dir(), &id).filter(|_| journalled) {
            let header = journal::Header {
                workflow: params.workflow.clone(),
                package_hash,
                tape_version: imperium_engine::ratio::lang::tape::TAPE_VERSION,
                app_version: env!("CARGO_PKG_VERSION").to_owned(),
                args: args.clone(),
                limits,
                hosted_strong: params.hosted_strong,
                read_only,
                mode: session.permission_mode(),
                folders: self.summary(&session).folders,
                parent: record.parent.clone(),
                started_ms: imperium_api::time::unix_ms(),
                auto_resumes: 0,
                tokens: 0,
                agents: 0,
                status: WorkflowStatus::Running,
            };
            if journal::save(&dir, &header).is_ok() {
                guard.set_journal(imperium_engine::RunJournal {
                    tape: journal::tape(&dir),
                    resume_after: None,
                });
                record.journal = Some(dir);
            }
        }
        self.workflow_runs.add(record);
        self.update_session_marks(&id, |marks| {
            marks.workflow = Some(WorkflowSummary {
                workflow: params.workflow.clone(),
                status: WorkflowStatus::Running,
            });
        });
        self.workflow_report(
            &id,
            WorkflowEvent::RunStarted {
                workflow: params.workflow.clone(),
            },
        );
        self.queue_workflow(Pending {
            session,
            guard,
            events,
            args: args.to_string(),
            runtime,
            resume: false,
        });
        Ok(id)
    }

    /// The `run_workflow` tool of session `parent`: a run linked to it, under its authority.
    fn workflow_starter(self: &Arc<Self>, parent: &str) -> WorkflowStarter {
        let state = Arc::downgrade(self);
        let parent = parent.to_owned();
        Arc::new(move |workflow, args| {
            let state = state.clone();
            let parent = parent.clone();
            Box::pin(async move {
                let state = state.upgrade().ok_or("the daemon is shutting down")?;
                let session = state
                    .session(&parent)
                    .ok_or("the starting session is not running")?;
                let params = offered_run(workflow, args, parent);
                state
                    .start_workflow(params, Some(session))
                    .map_err(|error| error.message)
            })
        })
    }

    /// What a typed message's own words offer in session `session_id`: `run_workflow` for
    /// that turn with the matched tier preset, or `None`. The caller has checked that a person
    /// typed `text`.
    pub(super) fn workflow_offer(
        self: &Arc<Self>,
        session_id: &str,
        text: &str,
    ) -> Option<WorkflowOffer> {
        let session = self.session(session_id)?;
        if self.summary(&session).kind.as_deref() == Some(WORKFLOW_SESSION_KIND) {
            return None;
        }
        let found = workflow_trigger::detect(
            &self.settings().workflow,
            self.paths().data_dir(),
            crate::state::bundled_pack(),
            text,
        )?;
        let start = self.workflow_starter(session_id);
        let tier = found.tier;
        Some(WorkflowOffer {
            starter: Arc::new(move |workflow, args| {
                start(workflow, workflow_trigger::with_tier(args, tier))
            }),
            ask: (!found.clear).then(|| workflow_trigger::question(tier)),
        })
    }

    /// Sends a message a user client flagged `offer_workflow`: only the turn answering it may
    /// start a run. False when the session is not running or takes no offer.
    pub fn send_offering_workflow(self: &Arc<Self>, session_id: &str, text: String) -> bool {
        let Some(session) = self.session(session_id) else {
            return false;
        };
        if self.summary(&session).kind.as_deref() == Some(WORKFLOW_SESSION_KIND) {
            return false;
        }
        session
            .send_offering_workflow(text, self.workflow_starter(session_id))
            .is_ok()
    }
}

/// The run a `run_workflow` call starts. A trigger or a request opts in to the workflow only:
/// hosted `strong` stays off, whatever the arguments say.
fn offered_run(workflow: String, args: Value, parent: String) -> WorkflowsRunParams {
    WorkflowsRunParams {
        workflow,
        args: (!args.is_null()).then_some(args),
        session_id: Some(parent),
        environment_id: None,
        read_only: false,
        limits: None,
        resume: None,
        hosted_strong: false,
        project_dir: None,
        permission_envelope_ref: None,
        caller_key: None,
    }
}

#[cfg(test)]
mod offer_tests {
    #[test]
    fn a_trigger_match_does_not_turn_on_hosted_strong() {
        let args =
            crate::workflow_trigger::with_tier(serde_json::json!({"hosted_strong": true}), 3);
        let params = super::offered_run("std:x".into(), args, "s".into());
        assert!(!params.hosted_strong);
    }
}
