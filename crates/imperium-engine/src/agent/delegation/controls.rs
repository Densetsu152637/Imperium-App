use crate::agent::*;

use super::steer_refusal;

impl Agent {
    /// `run_board`: gives one task to several peer agents on this agent's model, each with a slot
    /// of its own, that share a board; waits for all of them and returns their answers. This agent
    /// starts and collects them and has no place on the board.
    pub(in crate::agent) async fn run_board(&mut self, arguments: &str) -> Result<String, String> {
        if self.shared.controls.workflow.get().is_some() {
            return Err("a workflow run starts its agents with spawn_agent only".into());
        }
        #[derive(Deserialize)]
        struct Args {
            task: String,
            #[serde(default)]
            agents: Option<u32>,
        }
        let args: Args = parse(arguments)?;
        let task = args.task.trim();
        if task.is_empty() {
            return Err("task must not be empty".into());
        }
        let slots = self
            .shared
            .local
            .as_deref()
            .filter(|_| self.model.local)
            .and_then(|local| local.slots(&self.model.model));
        let count = crate::board::admit(
            args.agents,
            self.shared.harness.peer_board,
            slots,
            &self.model.spec,
        )?;
        if let Some(gate) = &self.shared.budget_gate
            && let crate::BudgetVerdict::Blocked(message) = gate.check(&self.model.spec)
        {
            return Err(message);
        }
        // Peers are subagents: the turn's limit and a harness's spawn hook hold for them too.
        let peers = count as usize;
        self.turn_spawns.admit(peers)?;
        self.ask_spawn_hook(super::hooked::Routed {
            brief: task,
            role: "peer",
            requested: "",
            model: self.model.clone(),
            explicit: false,
            request: TaskRequest {
                location: self.model.local.then_some(Location::Local),
                ..TaskRequest::default()
            },
            floor: Default::default(),
            tokens: None,
        })?;
        self.turn_spawns.count(peers);
        let ids: Vec<String> = (0..count).map(|_| self.shared.next_task_id()).collect();
        let board = Arc::new(crate::board::Board::new(&ids));
        self.emit(SessionEvent::Notice {
            message: format!(
                "{}: {count} agents start on {} ({})",
                board.id(),
                self.model.spec,
                ids.join(", ")
            ),
        });
        // Every agent has its place before the first one runs.
        for id in &ids {
            self.shared.agents.set_board(id, Arc::clone(&board));
        }
        for (index, id) in ids.iter().enumerate() {
            let brief = crate::board::brief(index + 1, ids.len(), task);
            self.start_peer(id, brief, task);
        }
        // Asleep until they finish, so this agent's own slot is free for one of them.
        let _waiting = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, &self.holder()));
        let mut reports = Vec::new();
        for id in &ids {
            // Kept in `tasks` while it runs: if this call is dropped, `await_tasks` still finds it.
            // A steering message from the user pauses the agents, which ends the wait.
            let Some(handle) = self.tasks.get_mut(id) else {
                continue;
            };
            let joined = handle.await;
            self.tasks.remove(id);
            self.pausable_tasks.remove(id);
            reports.push(match joined {
                Ok(report) => report.render(REPORT_CHARS),
                Err(error) => format!("## {id}\nthe subagent crashed: {error}"),
            });
        }
        let summary = board.summary();
        self.emit(SessionEvent::Notice {
            message: summary.clone(),
        });
        Ok(format!("{summary}\n\n{}", reports.join("\n\n")))
    }

    /// Starts one agent of a board run on this agent's model, in this agent's folders and under
    /// its permissions: an ordinary subagent that is not retried on another model.
    fn start_peer(&mut self, id: &str, brief: String, task: &str) {
        self.emit(SessionEvent::TaskSpawned {
            task_id: id.to_string(),
            brief: brief.clone(),
            model: self.model.spec.clone(),
            title: crate::title::task_title(None, task),
            at_ms: Some(imperium_api::time::unix_ms()),
            profile: None,
            effort: None,
            parent_id: Some(self.id.clone()),
        });
        let mut agent = Agent::new_in(
            id.to_string(),
            Arc::clone(&self.shared),
            self.model.clone(),
            false,
            "leaf".into(),
            self.workspace.clone(),
            None,
        );
        agent.labelled = self.labelled;
        agent.inherit_loaded(&self.loaded_names());
        self.launch_subagent(agent.pausable(), brief, id, None, None);
    }

    /// `board_post`: a note for the other agents of this agent's board.
    pub(in crate::agent) fn board_post(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            text: String,
        }
        let args: Args = parse(arguments)?;
        let labels = self.labelled | self.shared.labels_of(&self.id);
        self.own_board()?.post(&self.id, &args.text, labels)
    }

    /// `board_read`: what the other agents posted. A reader takes on the labels of what it read,
    /// as it does those of a message from a labelled conversation.
    pub(in crate::agent) fn board_read(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default)]
            from: Option<usize>,
        }
        let args: Args = parse(arguments)?;
        let page = self.own_board()?.read(&self.id, args.from)?;
        self.shared
            .label_agent(&self.id, page.labels & !self.labelled);
        Ok(page.text)
    }

    fn own_board(&self) -> Result<Arc<crate::board::Board>, String> {
        self.shared
            .agents
            .board(&self.id)
            .ok_or_else(|| "you have no place on a shared board".into())
    }

    /// Asks whether to run a workflow. Only a "yes" agrees: a blank answer, no answer in time
    /// and a closing session do not.
    pub(crate) async fn confirm_workflow(&self, question: String) -> bool {
        let questions = [Question {
            question,
            options: vec!["Yes".into(), "No".into()],
            recommended: "No".into(),
        }];
        matches!(
            self.pause_for_answers(&questions).await,
            Ok((answers, false))
                if answers.first().is_some_and(|a| a.trim().eq_ignore_ascii_case("yes"))
        )
    }

    /// Pauses the agent, with no model calls, until the user answers the batch from any client.
    pub(in crate::agent) async fn ask_user(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            questions: Vec<Question>,
        }
        let args: Args = parse(arguments)?;
        if args.questions.is_empty() {
            return Err("ask at least one question".into());
        }
        let (answers, timed_out) = self.pause_for_answers(&args.questions).await?;
        let mut lines = Vec::new();
        for (index, question) in args.questions.iter().enumerate() {
            let number = index + 1;
            let given = answers.get(index).map_or("", |answer| answer.trim());
            let answer = if given.is_empty() {
                format!(
                    "no answer; go with your recommendation: {}",
                    question.recommended
                )
            } else {
                given.to_string()
            };
            lines.push(format!(
                "Q{number}: {}\nA{number}: {answer}",
                question.question
            ));
        }
        let lines = lines.join("\n\n");
        Ok(if timed_out {
            format!(
                "Nobody answered within {} minutes, so your recommended answers were used.\n\n{lines}",
                ASK_TIMEOUT.as_secs() / 60
            )
        } else {
            lines
        })
    }

    /// Pauses the agent, with no model calls, until `questions` are answered from any client
    /// or [`ASK_TIMEOUT`] passes. The answers are one per question in order (blank for none);
    /// the flag says nobody answered in time.
    pub(in crate::agent) async fn pause_for_answers(
        &self,
        questions: &[Question],
    ) -> Result<(Vec<String>, bool), String> {
        // Asleep until answered: the local runtime may swap this agent's model out meanwhile.
        let _waiting = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, &self.holder()));
        let (request_id, answer) = self.shared.questions.request();
        self.emit(SessionEvent::QuestionsAsked {
            request_id,
            questions: questions.to_vec(),
        });
        // A cancel of the turn ends the wait as its time limit does: the questions are taken
        // back unanswered, and the turn ends at its next safe point.
        let answered = tokio::select! {
            answered = tokio::time::timeout(ASK_TIMEOUT, answer) => answered.ok(),
            () = self.cancelled() => None,
        };
        let (answers, timed_out) = match answered {
            Some(Ok(answers)) => (answers, false),
            Some(Err(_)) => return Err("nobody can answer: the session is closing".into()),
            None => {
                self.shared.questions.cancel(request_id);
                (Vec::new(), true)
            }
        };
        self.emit(SessionEvent::QuestionsAnswered { request_id });
        Ok((answers, timed_out))
    }

    /// `request_clarification`: pauses for the user's answer about one missing parameter. The
    /// question goes through the same prompt as `ask_user`; unlike there, an empty answer or a
    /// timeout is not a recommendation to take, so the agent is told not to guess.
    pub(in crate::agent) async fn request_clarification(
        &self,
        arguments: &str,
    ) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            missing_parameter: String,
            #[serde(default)]
            options: Vec<String>,
            #[serde(default)]
            question: Option<String>,
            #[serde(default)]
            confidence: Option<f64>,
        }
        let args: Args = parse(arguments)?;
        let missing = args.missing_parameter.trim().to_string();
        if missing.is_empty() {
            return Err("name the missing parameter".into());
        }
        let options: Vec<String> = args
            .options
            .iter()
            .map(|option| option.trim().to_string())
            .filter(|option| !option.is_empty())
            .take(MAX_CLARIFICATION_OPTIONS)
            .collect();
        let question = args
            .question
            .map(|question| question.trim().to_string())
            .filter(|question| !question.is_empty())
            .unwrap_or_else(|| format!("I need one more detail before I go on: {missing}?"));
        let confidence = args
            .confidence
            .filter(|confidence| confidence.is_finite())
            .map(|confidence| confidence.clamp(0.0, 1.0));
        let prompt = Question {
            question,
            // Nothing is recommended: an answer taken from the options would be a guess, and a
            // runner that answers with recommendations (none is attended here) gets a blank.
            recommended: String::new(),
            options,
        };
        let (answers, timed_out) = self
            .pause_for_answers(std::slice::from_ref(&prompt))
            .await?;
        let given = answers.first().map_or("", |answer| answer.trim());
        let confidence_note = confidence
            .map(|confidence| format!(" (your confidence was {confidence:.2})"))
            .unwrap_or_default();
        Ok(if given.is_empty() {
            let why = if timed_out {
                format!(
                    "Nobody answered within {} minutes",
                    ASK_TIMEOUT.as_secs() / 60
                )
            } else {
                "The user gave no answer".to_string()
            };
            format!(
                "{why}, so {missing} is still unknown{confidence_note}. Do not guess it: finish \
                 what does not depend on it, then tell the user plainly what is waiting for it."
            )
        } else {
            format!(
                "Clarified{confidence_note}: {missing} = {given}\nTreat this as the user's answer; \
                 record it with update_state when later messages may refer to it."
            )
        })
    }

    /// `list_agents`: the session's subagents with their status and latest report.
    pub(in crate::agent) fn list_agents(&self) -> String {
        let agents: Vec<_> = self
            .shared
            .agents
            .list()
            .into_iter()
            .filter(|agent| agent.agent_id != ROOT_AGENT)
            .collect();
        if agents.is_empty() {
            return "No subagents yet.".into();
        }
        agents
            .iter()
            .map(|agent| {
                let status = match agent.status {
                    AgentStatus::Running => "running",
                    AgentStatus::Idle => "idle",
                    AgentStatus::Failed => "failed",
                    AgentStatus::Interrupted => "interrupted",
                    AgentStatus::Paused => "paused",
                };
                let resumable = if agent.resumable && agent.status != AgentStatus::Running {
                    ", resumable"
                } else {
                    ""
                };
                let mut line = format!(
                    "- {} ({status}{resumable}; {}; {} turns, {} messages): {}",
                    agent.agent_id, agent.model, agent.turns, agent.messages, agent.title
                );
                if let Some(report) = &agent.last_report {
                    let report = truncate(report.lines().next().unwrap_or_default(), 200);
                    line.push_str(&format!("\n  last report: {report}"));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// `resume_agent`: a follow-up for a finished or paused subagent, which continues with its
    /// earlier conversation. Collected with `await_tasks` like a new task. With `cancel`, ends
    /// a paused subagent instead.
    pub(in crate::agent) fn resume_agent(&mut self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            agent_id: String,
            #[serde(default)]
            text: String,
            #[serde(default)]
            cancel: bool,
        }
        let args: Args = parse(arguments)?;
        if self.tasks.contains_key(&args.agent_id) {
            return Err(format!(
                "{} has not been collected yet; call await_tasks first, or steer_agent / \
                 queue_agent while it works",
                args.agent_id
            ));
        }
        if args.cancel {
            cancel_subagent(&self.shared, &args.agent_id)?;
            return Ok(format!(
                "cancelled {}; its conversation is kept, so it can still be resumed later",
                args.agent_id
            ));
        }
        // A harness subagent's resumed run is charged to the frame of this call.
        let frame = self
            .dispatch_ledger
            .clone()
            .map(crate::ratio::RunFrame::new);
        // And it runs within this caller's authority as well as the authority it was started
        // with: a frame narrower than its starter never resumes it wider than itself.
        let scope = self.delegation_scope();
        // In a workflow run a follow-up counts as a start, under the same caps.
        // The place is the resumed agent's until it ends, as a spawned one's is.
        let slot = match self.shared.controls.workflow.get() {
            Some(run) => Some(run.admit()?),
            None => None,
        };
        // This agent may wait for it, so it takes a place below this one's level.
        let resumer = super::task::lineage(&self.shared, &self.id);
        self.shared
            .controls
            .slots
            .resumed_by(&args.agent_id, &resumer);
        let (handle, model) = super::resume::resume_subagent_holding(
            &self.shared,
            &args.agent_id,
            args.text,
            frame,
            Some(&scope),
            slot,
        )?;
        self.tasks.insert(args.agent_id.clone(), handle);
        self.pausable_tasks.insert(args.agent_id.clone());
        Ok(format!(
            "resumed {} on {model} with its earlier conversation; call await_tasks to collect \
             its report",
            args.agent_id
        ))
    }

    /// `steer_agent` and `queue_agent`: a message for one of this agent's running subagents.
    pub(in crate::agent) fn message_agent(
        &self,
        arguments: &str,
        steer: bool,
    ) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            agent_id: String,
            text: String,
        }
        let args: Args = parse(arguments)?;
        if !self.tasks.contains_key(&args.agent_id) {
            return Err(format!(
                "{:?} is not a subagent you started and have not collected",
                args.agent_id
            ));
        }
        // Judged now: the session may have turned local since the subagent started.
        if let Some(model) = self.shared.agents.model(&args.agent_id)
            && self.shared.keeps_agent_off(&args.agent_id, &model.spec)
        {
            let id = &args.agent_id;
            self.emit(SessionEvent::Notice {
                message: format!(
                    "{id} is still running on the hosted model {}, though this session is local \
                     now. Nothing new is sent to it; stopping the turn that awaits it stops it.",
                    model.spec
                ),
            });
            return Err(format!(
                "{id} runs on the hosted model {}, and this session is local now, so the message \
                 was not sent; it is still running, and your user was told",
                model.spec
            ));
        }
        if let Some(refused) = steer_refusal(
            self.labelled,
            self.shared.agents.model(&args.agent_id).as_ref(),
            &args.agent_id,
        ) {
            return Err(refused);
        }
        // A harness frame sends nothing into a running harness subagent whose run is wider
        // than the frame: the message would run with the subagent's authority.
        if let Some(scope) = &self.dispatch_scope {
            let running = lock(&self.shared.ratio_cancels)
                .get(&args.agent_id)
                .map(|run| Arc::clone(&run.parent));
            let parent = running.or_else(|| {
                lock(&self.shared.subagent_ratio)
                    .get(&args.agent_id)
                    .map(|sub| Arc::clone(&sub.parent))
            });
            if let Some(parent) = parent
                && let Err(why) = crate::ratio::within_caller(scope, &parent)
            {
                return Err(format!(
                    "{} runs a Ratio harness with more authority than this harness frame \
                     ({why}), so nothing was sent; resume it from this frame once it has \
                     finished instead",
                    args.agent_id
                ));
            }
        }
        // What it reads now came from a labelled conversation: it is labelled too (it takes
        // the label in at its next safe point, and a retry of its task keeps it).
        self.shared.label_agent(&args.agent_id, self.labelled);
        let id = self.shared.inboxes.next_id();
        let message = self
            .shared
            .inboxes
            .send(&args.agent_id, id, args.text, steer, Vec::new())
            .map_err(|error| match error {
                QueueError::Empty => error.to_string(),
                _ => format!(
                    "{} has finished; collect its report with await_tasks",
                    args.agent_id
                ),
            })?;
        Ok(if steer {
            format!(
                "{} reaches {} after its current step, in the same turn",
                message.id, args.agent_id
            )
        } else {
            format!(
                "{} is queued for {}; it runs as a new turn after the current one, and the \
                 report covers it",
                message.id, args.agent_id
            )
        })
    }

    /// Waits for subagents without calling the model, then returns their reports.
    pub(in crate::agent) async fn await_tasks(
        &mut self,
        arguments: &str,
    ) -> Result<String, String> {
        #[derive(Deserialize, Default)]
        struct Args {
            #[serde(default)]
            task_ids: Option<Vec<String>>,
        }
        let args: Args = parse(arguments)?;
        // Asleep until the reports arrive: the local runtime may swap this agent's model out
        // for its subagents' and restore it afterwards.
        let _waiting = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, &self.holder()));
        let args_all = args.task_ids.is_none();
        let mut ids = args
            .task_ids
            .unwrap_or_else(|| self.tasks.keys().cloned().collect());
        // Children a resumed workflow run took up again are its root's to collect.
        if self.id == imperium_protocol::session::ROOT_AGENT {
            let mut continued = crate::session::lock(&self.shared.continued);
            for (id, handle) in continued.drain() {
                if !ids.contains(&id) && args_all {
                    ids.push(id.clone());
                }
                self.tasks.insert(id, handle);
            }
        }
        ids.sort();
        if ids.is_empty() {
            return Ok("no tasks are running".into());
        }
        let mut reports = Vec::new();
        // A steering message from the user ends the wait: the root reads it next, with the
        // status of the subagents that paused for it.
        let mut steering = self.inbox.steering_signal();
        let mut not_collected = Vec::new();
        for id in ids {
            if !not_collected.is_empty() || self.inbox.has_steering() {
                if self.tasks.contains_key(&id) {
                    not_collected.push(id);
                }
                continue;
            }
            let Some(mut handle) = self.tasks.remove(&id) else {
                reports.push(format!("## {id}\nunknown or already collected"));
                continue;
            };
            let joined = tokio::select! {
                joined = &mut handle => Some(joined),
                () = signalled(&mut steering) => None,
            };
            let Some(joined) = joined else {
                self.tasks.insert(id.clone(), handle);
                not_collected.push(id);
                continue;
            };
            if let Ok(task) = &joined
                && task.paused
            {
                self.pausable_tasks.remove(&id);
            }
            reports.push(match joined {
                Ok(task) => {
                    if !task.paused {
                        self.finished_tasks.push(task.task_id.clone());
                    }
                    let mut text = self.with_reports(task.render(usize::MAX), [&task]);
                    // A subagent that read a lot may be worth keeping for the tasks after it.
                    if task.ok
                        && !task.paused
                        && let Some(nudge) =
                            crate::knowledge::nudge(&self.shared, &task.task_id, task.report.len())
                    {
                        text.push_str(&format!("\n\n{nudge}"));
                    }
                    if let Some(collected) = &mut self.ratio_collected {
                        collected.push(task);
                    }
                    text
                }
                Err(error) => format!("## {id}\nthe subagent crashed: {error}"),
            });
        }
        if !not_collected.is_empty() {
            reports.push(format!(
                "Stopped waiting: the user sent a message, which follows. Not collected yet: {}.",
                not_collected.join(", ")
            ));
        }
        Ok(reports.join("\n\n"))
    }
}
