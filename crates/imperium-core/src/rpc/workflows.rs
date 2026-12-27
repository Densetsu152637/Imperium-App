//! `workflows.*`. A run starts under its starter's authority and only narrows it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use imperium_engine::WorkflowGuard;
use imperium_protocol::methods::{
    SessionCreateParams, WORKFLOW_DEFAULT_BUDGET_TOKENS, WORKFLOW_DEFAULT_LIMIT,
    WORKFLOW_DEFAULT_MAX_AGENTS, WORKFLOW_DEFAULT_WALL_SECONDS, WORKFLOW_SESSION_KIND,
    WorkflowEvent, WorkflowInfo, WorkflowLimits, WorkflowRunRef, WorkflowSource, WorkflowStatus,
    WorkflowSummary, WorkflowsGet, WorkflowsGetResult, WorkflowsList, WorkflowsListParams,
    WorkflowsListResult, WorkflowsRun, WorkflowsRunParams, WorkflowsRunResult, WorkflowsStop,
    WorkflowsStopResult,
};
use serde_json::Value;

use super::*;
use crate::workflow_runs::{Record, watch};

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
            WorkflowsList::NAME => {
                call::<WorkflowsList>(c.params.take(), |params| Ok(self.workflow_list(&params)))
            }
            WorkflowsRun::NAME => call::<WorkflowsRun>(c.params.take(), |params| {
                let session_id = self.workflow_run(params)?;
                Ok(WorkflowsRunResult { session_id })
            }),
            WorkflowsGet::NAME => call::<WorkflowsGet>(c.params.take(), |params| {
                let run = self.workflow_record(&params)?;
                Ok(WorkflowsGetResult { run })
            }),
            WorkflowsStop::NAME => call::<WorkflowsStop>(c.params.take(), |params| {
                self.steering_gate(&params.session_id, "stop this workflow run")?;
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

    /// The `std` packages with a `@task` entry, and the user's and trusted project's.
    fn workflow_list(&self, params: &WorkflowsListParams) -> WorkflowsListResult {
        let settings = self.state.settings();
        if !settings.ratio.enabled {
            return WorkflowsListResult::default();
        }
        let environment = params.environment_id.as_deref();
        let project: Option<PathBuf> = environment.and_then(|id| self.state.environment_folder(id));
        let sources = self
            .state
            .harness_sources(project.as_deref(), &settings, environment);
        let workflows = crate::harnesses::list(
            self.state.paths().config_dir(),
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
                _ => return None,
            };
            let (meta, args_schema) = contract(package.path.as_deref());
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

    fn workflow_run(&mut self, params: WorkflowsRunParams) -> Result<String, ErrorObject> {
        if !self.state.settings().ratio.enabled {
            return Err(invalid_params(
                "`ratio.enabled` is off: set `[ratio] enabled = true` in your own config.toml to \
                 run a workflow",
            ));
        }
        if params.resume.is_some() {
            return Err(invalid_params(
                "this daemon cannot resume a workflow run yet",
            ));
        }
        // Allowing hosted models is the user's own choice, never an agent's.
        if params.hosted_strong {
            self.user_only("allow hosted models in a workflow run")?;
        }
        let parent = match params.session_id.as_deref() {
            Some(id) => {
                self.steering_gate(id, "start a workflow run from this session")?;
                let parent = self
                    .state
                    .session(id)
                    .ok_or_else(|| invalid_params("the starting session is not running"))?;
                let summary = self.state.summary(&parent);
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
        let create = SessionCreateParams {
            project_dir: parent
                .as_ref()
                .map(|(session, _)| session.project_dir().to_owned()),
            environment_id,
            harness: Some(params.workflow.clone()),
            ..SessionCreateParams::default()
        };
        let read_only = params.read_only
            || parent
                .as_ref()
                .is_some_and(|(session, _)| session.workspace().is_read_only());
        let options = SessionOptions {
            harness: create.harness.clone(),
            kind: Some(WORKFLOW_SESSION_KIND.to_owned()),
            read_only,
            ..SessionOptions::default()
        };
        let (session, events) = self.launch_session(&create, options)?;
        let id = session.id().to_string();
        if let Some((parent, summary)) = &parent {
            // Never wider than the starter: its folders and its mode.
            let folders = self.state.summary(&session).folders;
            if folders.iter().any(|f| !summary.folders.contains(f)) {
                let _ = self.state.archive(&id);
                return Err(invalid_params(
                    "the run would reach folders the starting session does not",
                ));
            }
            session.set_permission_mode(parent.permission_mode());
        }
        let limits = limits(params.limits);
        // Weak: the session holds the guard, and the state holds the session.
        let state = Arc::downgrade(&self.state);
        let note_id = id.clone();
        let guard = Arc::new(WorkflowGuard::new(
            params.workflow.clone(),
            params.hosted_strong,
            limits.limit.unwrap_or(WORKFLOW_DEFAULT_LIMIT),
            limits.max_agents.unwrap_or(WORKFLOW_DEFAULT_MAX_AGENTS),
            limits
                .budget_tokens
                .unwrap_or(WORKFLOW_DEFAULT_BUDGET_TOKENS),
            Instant::now()
                + Duration::from_secs(limits.wall_seconds.unwrap_or(WORKFLOW_DEFAULT_WALL_SECONDS)),
            Box::new(move |note| {
                if let Some(state) = state.upgrade() {
                    state.workflow_note(&note_id, note);
                }
            }),
        ));
        session.set_workflow_guard(Arc::clone(&guard));
        // The caps live in memory only, so no turn of a run goes on after a restart.
        session.keep_turns(false);
        self.state.workflow_runs.add(Record::new(
            &id,
            &params.workflow,
            limits,
            params.hosted_strong,
        ));
        self.state.update_session_marks(&id, |marks| {
            marks.workflow = Some(WorkflowSummary {
                workflow: params.workflow.clone(),
                status: WorkflowStatus::Running,
            });
        });
        self.state.workflow_report(
            &id,
            WorkflowEvent::RunStarted {
                workflow: params.workflow.clone(),
            },
        );
        runtime.spawn(watch(
            Arc::clone(&self.state),
            Arc::clone(&session),
            events,
            guard,
        ));
        self.created_sessions.insert(id.clone());
        let args = params.args.unwrap_or(Value::Null).to_string();
        if session.send(args).is_err() {
            self.state.end_workflow(&session, WorkflowStatus::Failed);
            return Err(invalid_params("the run's session ended before it started"));
        }
        Ok(id)
    }
}
