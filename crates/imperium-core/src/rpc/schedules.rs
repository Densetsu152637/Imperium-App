//! Changes to stored tasks (`schedules.create`, `update`, `enable`, `delete`) and their
//! approval. A stored task is work agents will do with nobody watching, so only the user's own
//! task is approved when made. A caller that is not the user (an agent's command, an MCP caller,
//! a mod's page), or one that says `as_agent`, only proposes: what it stores waits for the user.
//! A paired phone changes nothing.
//!
//! On a server no caller can be told from the user ([`Connection::user_only_widening`]), so these
//! stay open to its token holders, what they store is marked as an agent's, and they approve it.

use super::*;
use crate::Scheduler;
use crate::scheduler::TaskError;
use imperium_protocol::methods::{
    ScheduleCreate, ScheduleCreateParams, ScheduleDelete, ScheduleDeleteParams, ScheduleEnable,
    ScheduleEnableParams, ScheduleOrigin, ScheduleRow, ScheduleTaskFields, ScheduleTaskResult,
    ScheduleUpdate, ScheduleUpdateParams, SchedulesApprove, SchedulesApproveParams,
    SchedulesHistory, SchedulesHistoryParams, SchedulesHistoryResult, SchedulesKillSwitch,
    SchedulesKillSwitchParams, SchedulesKillSwitchResult, SchedulesStop, SchedulesStopParams,
    SchedulesStopResult,
};

/// Most runs `schedules.history` answers with when no limit is given.
const HISTORY_LIMIT: u32 = 100;

impl Connection {
    /// Scheduled work for a persistent agent is the user's alone: no proposals.
    fn for_an_agent(&self, proposal: bool) -> Result<(), ErrorObject> {
        if proposal {
            return Err(ErrorObject::new(
                codes::INVALID_PARAMS,
                "only the user gives an agent scheduled work",
            ));
        }
        self.user_only_widening(false, "give an agent scheduled work")
    }

    /// The methods on stored tasks, and `schedules.list` for a paired phone: `None` for any
    /// other method.
    pub(super) fn dispatch_schedules(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        let params = &mut c.params;
        // Not a field of the protocol's params. Anything but `false` counts, to be safe.
        let as_agent = params
            .as_ref()
            .and_then(|params| params.get("as_agent"))
            .is_some_and(|value| value != &Value::Bool(false));
        Some(match c.method {
            // A scheduled run is not to read or make schedules, and its process cannot be told
            // from another agent's, so while one runs only the user is answered.
            ScheduleList::NAME
                if self.allowed.is_none() && !self.is_the_user() && self.a_run_is_going() =>
            {
                Err(while_running())
            }
            // A phone sees that a task is there and when it is due, not what it is told or
            // allowed.
            ScheduleList::NAME if self.allowed.is_some() => {
                call::<ScheduleList>(params.take(), |_: ScheduleListParams| {
                    let rows = self.state.scheduler().map(|scheduler| scheduler.list());
                    Ok(ScheduleListResult {
                        schedules: rows
                            .into_iter()
                            .flat_map(|listing| listing.schedules)
                            .map(|row| ScheduleRow {
                                task: None,
                                hash: None,
                                ..row
                            })
                            .collect(),
                        paused: self.state.scheduler().map(|scheduler| scheduler.paused()),
                    })
                })
            }
            SchedulesKillSwitch::NAME => {
                call::<SchedulesKillSwitch>(params.take(), |params: SchedulesKillSwitchParams| {
                    if params.engaged.is_some() {
                        self.user_only_widening(false, "pause or resume the schedules")?;
                    }
                    let scheduler = self.running_scheduler()?;
                    let stopped = match params.engaged {
                        Some(engaged) => scheduler.pause(engaged).map_err(|error| {
                            ErrorObject::new(codes::INTERNAL_ERROR, error.to_string())
                        })?,
                        None => 0,
                    };
                    if params.engaged == Some(true) {
                        scheduler.withdraw_messages(&self.state, |_| true);
                    }
                    Ok(SchedulesKillSwitchResult {
                        engaged: scheduler.paused(),
                        stopped,
                    })
                })
            }
            SchedulesHistory::NAME => {
                call::<SchedulesHistory>(params.take(), |params: SchedulesHistoryParams| {
                    // As with the list: not to be read by a run that is going.
                    if self.allowed.is_none() && !self.is_the_user() && self.a_run_is_going() {
                        return Err(while_running());
                    }
                    let limit = params.limit.unwrap_or(HISTORY_LIMIT) as usize;
                    let runs = self
                        .running_scheduler()?
                        .history(params.id.as_deref(), limit);
                    Ok(SchedulesHistoryResult { runs })
                })
            }
            SchedulesStop::NAME => {
                call::<SchedulesStop>(params.take(), |params: SchedulesStopParams| {
                    // As with running one: the user's own call.
                    self.user_only_widening(false, "stop a scheduled run")?;
                    let stopped = self.running_scheduler()?.stop_run(&params.run_id);
                    Ok(SchedulesStopResult { stopped })
                })
            }
            ScheduleCreate::NAME => {
                call::<ScheduleCreate>(params.take(), |params: ScheduleCreateParams| {
                    let proposal = self.proposal(as_agent, "create a scheduled task")?;
                    if params.task.to_agent.is_some() {
                        self.for_an_agent(proposal)?;
                    }
                    refuse_hosted_proposal(&params.task, proposal)?;
                    let task = self
                        .running_scheduler()?
                        .create_task(
                            &self.state,
                            params.task,
                            self.task_origin(proposal),
                            self.cost_cap(proposal),
                        )
                        .map_err(task_error)?;
                    tracing::info!(schedule = %task.id, "a client created a scheduled task");
                    Ok(ScheduleTaskResult { task })
                })
            }
            ScheduleUpdate::NAME => {
                call::<ScheduleUpdate>(params.take(), |params: ScheduleUpdateParams| {
                    let proposal = self.proposal(as_agent, "change a scheduled task")?;
                    if params.task.to_agent.is_some()
                        || self.running_scheduler()?.task_agent(&params.id).is_some()
                    {
                        self.for_an_agent(proposal)?;
                    }
                    refuse_hosted_proposal(&params.task, proposal)?;
                    let task = self
                        .running_scheduler()?
                        .update_task(
                            &self.state,
                            &params.id,
                            params.task,
                            self.task_origin(proposal),
                            proposal,
                            self.cost_cap(proposal),
                        )
                        .map_err(task_error)?;
                    tracing::info!(schedule = %task.id, "a client changed a scheduled task");
                    Ok(ScheduleTaskResult { task })
                })
            }
            // The gate by name (`WIDENING_METHODS`) has refused everyone but the user.
            SchedulesApprove::NAME => {
                call::<SchedulesApprove>(params.take(), |params: SchedulesApproveParams| {
                    self.user_only_widening(false, "approve a scheduled task")?;
                    let hash = params.hash.ok_or_else(|| {
                        ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "send the hash of the schedule you were shown",
                        )
                    })?;
                    let task = self
                        .running_scheduler()?
                        .approve(&self.state, &params.id, &hash)
                        .map_err(task_error)?;
                    tracing::info!(schedule = %task.id, "a schedule was approved");
                    Ok(ScheduleTaskResult { task })
                })
            }
            ScheduleEnable::NAME => {
                call::<ScheduleEnable>(params.take(), |params: ScheduleEnableParams| {
                    self.user_only_widening(false, "switch a scheduled task on or off")?;
                    let task = self
                        .running_scheduler()?
                        .enable_task(&self.state, &params.id, params.enabled)
                        .map_err(task_error)?;
                    tracing::info!(schedule = %task.id, enabled = task.enabled, "a client switched a scheduled task");
                    Ok(ScheduleTaskResult { task })
                })
            }
            ScheduleDelete::NAME => {
                call::<ScheduleDelete>(params.take(), |params: ScheduleDeleteParams| {
                    let proposal = self.proposal(as_agent, "delete a scheduled task")?;
                    if self.running_scheduler()?.task_agent(&params.id).is_some() {
                        self.for_an_agent(proposal)?;
                    }
                    self.running_scheduler()?
                        .delete_task(&self.state, &params.id, proposal)
                        .map_err(task_error)?;
                    tracing::info!(schedule = %params.id, "a client deleted a scheduled task");
                    Ok(Accepted {})
                })
            }
            _ => return None,
        })
    }

    fn running_scheduler(&self) -> Result<&Arc<Scheduler>, ErrorObject> {
        self.state
            .scheduler()
            .ok_or_else(|| ErrorObject::new(codes::INTERNAL_ERROR, "the scheduler is not running"))
    }

    /// Whether this call only proposes. Refused to a paired phone, and to anyone but the user
    /// while a scheduled run is going.
    fn proposal(&self, as_agent: bool, what: &str) -> Result<bool, ErrorObject> {
        let person = self.user_only_widening(false, what);
        if self.allowed.is_some() {
            person?;
            return Ok(as_agent);
        }
        if !self.is_the_user() && self.a_run_is_going() {
            return Err(while_running());
        }
        Ok(as_agent || person.is_err())
    }

    /// The most a run of a proposed task may cost; no limit of this kind on the user's own.
    fn cost_cap(&self, proposal: bool) -> Option<f64> {
        proposal.then(|| self.state.settings().scheduler.agent_max_budget_usd)
    }

    fn a_run_is_going(&self) -> bool {
        self.state
            .scheduler()
            .is_some_and(|scheduler| scheduler.run_going())
    }

    /// Whose task this connection makes: the user's only when it is known to be the user and it
    /// does not only propose.
    fn task_origin(&self, proposal: bool) -> ScheduleOrigin {
        if !proposal && self.is_the_user() {
            ScheduleOrigin::User
        } else {
            ScheduleOrigin::Agent
        }
    }
}

/// Sending work to hosted models is the user's own choice, as on a workflow run.
fn refuse_hosted_proposal(task: &ScheduleTaskFields, proposal: bool) -> Result<(), ErrorObject> {
    let hosted = task.workflow.as_ref().is_some_and(|w| w.hosted_strong);
    if proposal && hosted {
        return Err(task_error(TaskError::Proposal(
            "let a scheduled workflow send work to hosted models",
        )));
    }
    Ok(())
}

fn while_running() -> ErrorObject {
    ErrorObject::new(
        codes::FORBIDDEN,
        "a scheduled run is going: until it ends only you can read or change schedules",
    )
}

fn task_error(error: TaskError) -> ErrorObject {
    let code = match error {
        TaskError::ReadOnly(_) | TaskError::Save(_) => codes::INTERNAL_ERROR,
        TaskError::Proposal(_) => codes::FORBIDDEN,
        TaskError::NotFound(_) | TaskError::Config { .. } | TaskError::Invalid(_) => {
            codes::INVALID_PARAMS
        }
    };
    ErrorObject::new(code, error.to_string())
}
