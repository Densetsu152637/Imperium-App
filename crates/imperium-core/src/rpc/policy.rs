use super::sessions::queue_full_error;
use super::*;
use crate::agent_store::status_list::AgentsStatusList;
use crate::approvals::RespondError;

impl Connection {
    /// The `policy` methods: `None` for a method of another group.
    pub(super) fn dispatch_policy(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            BudgetsGet::NAME => call::<BudgetsGet>(c.params.take(), |_: BudgetsGetParams| {
                crate::budgets::get(&self.state)
            }),
            // Budgets cap what agents spend: raising one is the user's own call.
            BudgetsSet::NAME => call::<BudgetsSet>(c.params.take(), |params| {
                self.user_only_widening(false, "change the budgets")?;
                crate::budgets::set(&self.state, params)
            }),
            BudgetsUsage::NAME => call::<BudgetsUsage>(c.params.take(), |params| {
                crate::budgets::usage(&self.state, params)
            }),
            PermissionsGet::NAME => {
                call::<PermissionsGet>(c.params.take(), |_: PermissionsGetParams| {
                    crate::permissions::get(&self.state)
                })
            }
            PermissionsScopedGet::NAME => call::<PermissionsScopedGet>(c.params.take(), |params| {
                crate::permissions::scoped_get(&self.state, params)
            }),
            PermissionsScopedSet::NAME => call::<PermissionsScopedSet>(c.params.take(), |params| {
                self.user_only_widening(false, "change the permission rules")?;
                crate::permissions::scoped_set(&self.state, params)
            }),
            PermissionsBlocks::NAME => call::<PermissionsBlocks>(c.params.take(), |params| {
                let session = self.state.session(&params.session_id).ok_or_else(|| {
                    ErrorObject::new(codes::INVALID_PARAMS, "no such session".to_string())
                })?;
                Ok(PermissionsBlocksResult {
                    blocks: session.blocked_calls(),
                })
            }),
            // A yes to a blocked call is an approval: the user's own.
            PermissionsApproveBlock::NAME => {
                call::<PermissionsApproveBlock>(c.params.take(), |params| {
                    self.user_only_widening(false, "approve a blocked call")?;
                    let session = self.state.session(&params.session_id).ok_or_else(|| {
                        ErrorObject::new(codes::INVALID_PARAMS, "no such session".to_string())
                    })?;
                    Ok(PermissionsApproveBlockResult {
                        approved: session.approve_block(&params.block_id),
                    })
                })
            }
            // The permission rules say what agents may do without asking: changing them is the
            // user's own call, never an agent's command that holds the token.
            PermissionsSet::NAME => call::<PermissionsSet>(c.params.take(), |params| {
                self.user_only_widening(false, "change the permission rules")?;
                crate::permissions::set(&self.state, params)
            }),
            PermissionsAddRule::NAME => call::<PermissionsAddRule>(c.params.take(), |params| {
                // Deny wins over ask and ask over allow, so a deny or ask rule only narrows and
                // anyone may add one. An allow rule is the user's own, and so is an ask rule that
                // would replace a saved deny for the same tool and pattern.
                if params.rule.action == imperium_protocol::permissions::RuleAction::Allow
                    || crate::permissions::replaces_a_deny(&self.state, &params)?
                {
                    self.user_only_widening(false, "add a permission rule")?;
                }
                crate::permissions::add_rule(&self.state, params)
            }),
            InitiativeGet::NAME => call::<InitiativeGet>(c.params.take(), |params| {
                crate::initiative::get(&self.state, params)
            }),
            // Starting an agent's suggested work runs that persistent agent: the user's own call.
            InitiativeStart::NAME => call::<InitiativeStart>(c.params.take(), |params| {
                // A phone reaches this only with the `resume` scope: the method list is the limit.
                self.user_only_widening(true, "start an agent's suggested work")?;
                crate::initiative::start_suggestion(&self.state, params)
            }),
            InitiativeDismiss::NAME => call::<InitiativeDismiss>(c.params.take(), |params| {
                crate::initiative::dismiss(&self.state, params).map(|()| Accepted {})
            }),
            // A review now runs the agent (and spends its model) outside its schedule.
            InitiativeReview::NAME => call::<InitiativeReview>(c.params.take(), |params| {
                self.user_only_widening(false, "start an agent's review")?;
                crate::initiative::review_now(&self.state, params).map(|()| Accepted {})
            }),
            // What a paired phone lists: no role text, permissions or folder paths.
            AgentsStatusList::NAME => call::<AgentsStatusList>(c.params.take(), |_| {
                Ok(crate::agent_store::status_list::list(&self.state))
            }),
            // As `initiative.notice`: the user's own business, not a phone's.
            NoticesList::NAME => call::<NoticesList>(c.params.take(), |p: NoticesListParams| {
                let agents: Vec<String> = (self.state.environments().list().into_iter())
                    .flat_map(|env| env.agents.into_iter().map(|agent| agent.id))
                    .collect();
                Ok(NoticesListResult {
                    notices: crate::agent_store::notices::list(
                        self.state.data_dir(),
                        &agents,
                        p.unread_only,
                    ),
                })
            }),
            // Marking a notice read takes it out of the user's sight.
            NoticesMarkRead::NAME => {
                call::<NoticesMarkRead>(c.params.take(), |p: NoticesMarkReadParams| {
                    self.user_only_widening(false, "mark notices read")?;
                    crate::agent_store::notices::mark_read(self.state.data_dir(), &p.ids)
                        .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))?;
                    Ok(Accepted {})
                })
            }
            ProjectList::NAME => call::<ProjectList>(c.params.take(), |_: ProjectListParams| {
                Ok(ProjectListResult {
                    agents: self
                        .state
                        .project_agents()
                        .list()
                        .into_iter()
                        .map(|(project, session_id)| ProjectAgentRow {
                            project: project.display().to_string(),
                            session_id,
                        })
                        .collect(),
                })
            }),
            ProjectMessage::NAME => {
                call::<ProjectMessage>(c.params.take(), |params: ProjectMessageParams| {
                    // A project agent runs on its own: telling it what to do is the user's call.
                    self.user_only_widening(false, "message a project agent")?;
                    if self
                        .state
                        .project_agents()
                        .get(std::path::Path::new(&params.project))
                        .is_some_and(|agent| crate::state::queue_full(&agent, None))
                    {
                        return Err(queue_full_error());
                    }
                    Ok(ProjectMessageResult {
                        delivered: self
                            .state
                            .tell_project_agent(std::path::Path::new(&params.project), params.text),
                    })
                })
            }
            ApprovalList::NAME => call::<ApprovalList>(c.params.take(), |_: ApprovalListParams| {
                let mut approvals = self.state.approvals().list();
                for card in &mut approvals {
                    // What `approvals.respond` below refuses a phone whatever it answers.
                    card.computer_only = card.kind == crate::cas_setup::APPROVAL_KIND
                        || card.kind == crate::media_sidecar::APPROVAL_KIND
                        || card
                            .session_id
                            .as_deref()
                            .is_some_and(|id| self.state.is_scheduled_session(id));
                }
                Ok(ApprovalListResult { approvals })
            }),
            ApprovalRespond::NAME => {
                call::<ApprovalRespond>(c.params.take(), |params: ApprovalRespondParams| {
                    // Approving is the user's own call, or a paired phone's (its `approve`
                    // scope); declining narrows, so anyone may.
                    let scheduled = self.state.approvals().list().iter().any(|card| {
                        card.id == params.id
                            && card
                                .session_id
                                .as_deref()
                                .is_some_and(|id| self.state.is_scheduled_session(id))
                    });
                    if scheduled {
                        self.user_only_widening(false, "answer a scheduled run's request")?;
                    }
                    if params.approve {
                        self.user_only_widening(true, "approve a request")?;
                        // A schedule is approved by the user, never by a paired phone.
                        let schedule = self.state.approvals().list().iter().any(|card| {
                            card.id == params.id && card.kind == crate::scheduler::APPROVAL_KIND
                        });
                        if schedule {
                            self.user_only_widening(false, "approve a schedule")?;
                        }
                    }
                    // A download the user consents to is answered by the user, not a phone.
                    if self.state.approvals().list().iter().any(|approval| {
                        approval.id == params.id && approval.kind == crate::cas_setup::APPROVAL_KIND
                    }) {
                        self.user_only("answer the maths tool's setup")?;
                    }
                    // Only the yes starts the download: a phone may still decline it.
                    if params.approve
                        && self.state.approvals().list().iter().any(|approval| {
                            approval.id == params.id
                                && approval.kind == crate::media_sidecar::APPROVAL_KIND
                        })
                    {
                        self.user_only("answer the media sidecar's setup")?;
                    }
                    if params.approve
                        && self
                            .state
                            .approvals()
                            .list()
                            .iter()
                            .any(|approval| approval.id == params.id && approval.kind == "question")
                    {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "a question cannot be approved here; answer it in its session, or \
                             decline it",
                        ));
                    }
                    // What is said with a decline reaches the model: the user's own words.
                    if let Some(comment) = params
                        .comment
                        .filter(|comment| !params.approve && !comment.trim().is_empty())
                    {
                        self.user_only_widening(true, "comment on a declined request")?;
                        self.state.approvals().set_comment(params.id, comment);
                    }
                    // A paired phone may approve or decline a reply, not write its text.
                    if params.text.is_some() && self.allowed.is_some() {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "a paired phone cannot edit an approval's text; answer it without text",
                        ));
                    }
                    let found = self
                        .state
                        .approvals()
                        .respond_with(params.id, params.approve, params.text)
                        .map_err(|error| not_taken(params.id, error))?;
                    Ok(ApprovalRespondResult { found })
                })
            }
            ScheduleList::NAME => call::<ScheduleList>(c.params.take(), |_: ScheduleListParams| {
                Ok(self
                    .state
                    .scheduler()
                    .map(|scheduler| scheduler.list())
                    .unwrap_or(ScheduleListResult {
                        schedules: Vec::new(),
                        paused: None,
                    }))
            }),
            ScheduleRun::NAME => {
                call::<ScheduleRun>(c.params.take(), |params: ScheduleRunParams| {
                    // A schedule runs unattended, with what it was set up to do: running one now
                    // is the user's own call.
                    self.user_only_widening(false, "run a schedule now")?;
                    let scheduler = self.state.scheduler().ok_or_else(|| {
                        ErrorObject::new(codes::INTERNAL_ERROR, "the scheduler is not running")
                    })?;
                    let started = scheduler
                        .run_now(&self.state, &params.id)
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
                    Ok(ScheduleRunResult { started })
                })
            }
            _ => return None,
        })
    }
}

/// The error for an answer to approval `id` that was not taken.
fn not_taken(id: u64, error: RespondError) -> ErrorObject {
    let message = match error {
        RespondError::NoText => {
            "this request's text cannot be edited; answer it without text".to_string()
        }
        RespondError::EarlierRun => format!(
            "request {id} no longer waits for an answer: it was asked before the background \
             service was last started; list the approvals again and answer by the new number"
        ),
    };
    ErrorObject::new(codes::INVALID_PARAMS, message)
}
