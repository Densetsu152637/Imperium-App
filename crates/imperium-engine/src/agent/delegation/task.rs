use crate::agent::*;

use crate::agent_slots::{Seat, WAITING};

use super::retry::transcript_digest;
use super::{LOW_CONFIDENCE, report};

/// The engine's fact at the head of a report whose task ran nothing that could write a file.
const NO_FILE_CHANGED_IN_TASK: &str = "[engine: nothing that could write a file ran in this task]";

/// Ends a subagent's task that waits for the resume of a stopped session that is over: nobody can
/// resume it, and the wait would keep the session's state until the daemon stops.
pub(super) struct Abandonment {
    shared: Arc<Shared>,
    id: String,
    model: String,
}

impl Abandonment {
    pub(super) fn of(agent: &Agent) -> Self {
        Abandonment {
            shared: Arc::clone(&agent.shared),
            id: agent.id.clone(),
            model: agent.model.spec.clone(),
        }
    }

    /// Runs `work`, or drops it once the subagent is abandoned. Nothing is emitted then: the
    /// journal shows the subagent as working, so it can be resumed when the session is.
    ///
    /// `work` is boxed before the future is built: held by value it would be there twice, on a
    /// stack that is small in a spawned task (see `Agent::run_turn`).
    pub(super) fn or(
        self,
        work: impl Future<Output = TaskReport>,
    ) -> impl Future<Output = TaskReport> {
        let work = Box::pin(work);
        async move {
            tokio::select! {
                biased;
                () = self.shared.controls.abandoned(&self.id) => TaskReport {
                    task_id: self.id.clone(),
                    model: self.model.clone(),
                    ok: false,
                    paused: true,
                    report: "The session ended while this subagent was stopped.".into(),
                    unfinished: false,
                    transcript: String::new(),
                    budget_stopped: false,
                },
                report = work => report,
            }
        }
    }
}

/// `report` with the engine's fact at its head, after the line [`needs_escalation`] reads there.
fn with_no_file_changed(report: &str) -> String {
    match report.split_once('\n') {
        Some((first, rest)) if first.trim() == LOW_CONFIDENCE => {
            format!("{first}\n{NO_FILE_CHANGED_IN_TASK}\n\n{rest}")
        }
        None if report.trim() == LOW_CONFIDENCE => format!("{report}\n{NO_FILE_CHANGED_IN_TASK}"),
        _ => format!("{NO_FILE_CHANGED_IN_TASK}\n\n{report}"),
    }
}

/// Runs a subagent's turn on `text`, then any messages queued for it, and reports. A new task
/// runs `agent.spawn` hooks first (`spawned` is their payload); a resumed one is fitted to its
/// model's context window first, compacting a long conversation.
pub(super) async fn run_subagent(
    mut agent: Agent,
    text: String,
    spawned: Option<serde_json::Value>,
    resumed: bool,
) -> TaskReport {
    let shared = Arc::clone(&agent.shared);
    let id = agent.id.clone();
    let spec = agent.model.spec.clone();
    // An evaluation harness answers subagents from recordings: no model call, no tools.
    if let Some(replay) = shared.replay.clone() {
        let (brief, role) = agent
            .replay_key
            .clone()
            .unwrap_or_else(|| (text.clone(), crate::ReplayRole::Task));
        let answer = replay.answer(&crate::ReplayRequest {
            task_id: &id,
            brief: &brief,
            role,
        });
        shared.inboxes.close(&id);
        shared.emitter.emit(
            &id,
            SessionEvent::TaskFinished {
                task_id: id.clone(),
                ok: answer.ok,
                report: truncate(&answer.report, EVENT_OUTPUT_CHARS),
                usage: TokenUsage::default(),
                cost_usd: None,
                result: result::parsed(&answer.report).map(Box::new),
                at_ms: Some(imperium_api::time::unix_ms()),
            },
        );
        return TaskReport {
            task_id: id,
            model: spec,
            ok: answer.ok,
            paused: false,
            report: truncate(&answer.report, REPORT_CHARS),
            unfinished: false,
            transcript: String::new(),
            budget_stopped: false,
        };
    }
    // What had been written when the task began, to tell the parent when nothing was.
    let noted = shared.activity.noted();
    // A harness subagent can be cancelled from now until it reports: before its first turn,
    // during any, and between its queued turns. The entry goes when the run does, however.
    let cancel = agent.ratio.is_some().then(::ratio::CancelToken::new);
    let _cancel_entry = agent
        .ratio
        .as_ref()
        .zip(cancel.clone())
        .map(|(sub, token)| {
            crate::ratio::CancelEntry::register(
                &shared.ratio_cancels,
                &id,
                token,
                Arc::clone(&sub.parent),
            )
        });
    agent.ratio_cancel = cancel;
    // `agents.max_concurrent`: a subagent over the cap waits here, before its hooks and its
    // first model call. Time waiting is not its own: its budgets start with its turn.
    let seat = match agent.kind {
        AgentKind::Chunk => Seat::Run(None),
        _ => {
            let lineage = lineage(&shared, &id);
            let steered = steered(agent.pause.clone());
            let notice = || {
                shared.emitter.emit(
                    &id,
                    SessionEvent::Notice {
                        message: WAITING.into(),
                    },
                );
            };
            shared
                .controls
                .slots
                .acquire(&lineage, notice, steered)
                .await
        }
    };
    let _place = match seat {
        Seat::Run(place) => place,
        Seat::Cancelled => return cancelled_while_queued(&shared, id, spec),
    };
    // A workflow run's agent on a local model waits its turn for the model and the hardware.
    // An agent's own subagent runs on its parent's place: waiting for one while holding one
    // could never end.
    let admit = shared.controls.workflow.get().is_some()
        && shared
            .agents
            .summary(&id)
            .is_some_and(|summary| summary.parent.as_deref() == Some(ROOT_AGENT));
    let _seat = match (
        admit,
        agent.local_slots(),
        shared.controls.unattended_turns(),
    ) {
        (true, Some((model, slots)), Some(host)) => {
            host.admit_agent(&id, imperium_api::Lane::local(model), slots)
                .await
        }
        _ => None,
    };
    if let Some(payload) = spawned {
        shared
            .hook_in(
                &agent.workspace,
                HookEvent::AgentSpawn,
                None,
                agent.hook_payload(payload),
            )
            .await;
    }
    // Fit the conversation only on a model allowed to read it. The turn reports the refusal.
    if resumed
        && !agent.pause_requested()
        && (agent.model.local || (agent.labelled | shared.labels_of(&id)) == 0)
    {
        match agent.fit_current().await {
            Ok(fit) if fit.compaction.is_some() => agent.checkpoint(),
            Ok(_) => {}
            Err(error) => agent.emit(SessionEvent::Notice {
                message: format!("{id}'s conversation could not be compacted: {error}"),
            }),
        }
    }
    let wants_result = result::requested(&text);
    let _hand_back = rejections::HandBackOnDrop {
        shared: Arc::clone(&shared),
        task: id.clone(),
    };
    let mut text = text;
    if wants_result && let Some(guidance) = result::inbox_guidance(&agent) {
        text.push_str("\n\n");
        text.push_str(&guidance);
    }
    if let Some(guidance) = report::begin(&agent) {
        text.push_str("\n\n");
        text.push_str(&guidance);
    }
    let outcome = agent.run_turn(text, None).await;
    let outcome = run_followups(&mut agent, outcome).await;
    Box::pin(finish_subagent(agent, outcome, wants_result, noted, spec)).await
}

/// `id` and the agents above it, nearest first, without the root.
pub(super) fn lineage(shared: &Shared, id: &str) -> Vec<String> {
    let mut lineage = Vec::new();
    let mut next = Some(id.to_string());
    while let Some(id) = next.filter(|id| id != ROOT_AGENT && !lineage.contains(id)) {
        next = shared
            .agents
            .summary(&id)
            .and_then(|summary| summary.parent);
        lineage.push(id);
    }
    lineage
}

/// Resolves when the user steers the root agent, for a subagent that pauses on it.
async fn steered<T>(pause: Option<tokio::sync::watch::Receiver<T>>) {
    if let Some(mut pause) = pause
        && pause.changed().await.is_ok()
    {
        return;
    }
    std::future::pending().await
}

/// The end of a subagent cancelled before it got a place: no model was called.
fn cancelled_while_queued(shared: &Arc<Shared>, id: String, spec: String) -> TaskReport {
    let report = "Cancelled while it waited for an agent slot; it did not run.";
    shared.inboxes.close(&id);
    shared.emitter.emit(
        &id,
        SessionEvent::TaskFinished {
            task_id: id.clone(),
            ok: false,
            report: report.into(),
            usage: TokenUsage::default(),
            cost_usd: None,
            result: None,
            at_ms: Some(imperium_api::time::unix_ms()),
        },
    );
    TaskReport {
        task_id: id,
        model: spec,
        ok: false,
        paused: false,
        report: report.into(),
        unfinished: false,
        transcript: String::new(),
        budget_stopped: false,
    }
}

/// Runs work queued for the subagent before it reports.
async fn run_followups(agent: &mut Agent, mut outcome: TurnOutcome) -> TurnOutcome {
    // Messages queued for the subagent run as further turns before it reports; the
    // report is the last turn's reply, with every turn's usage.
    while !outcome.paused
        && !agent.cancelled
        && !agent
            .ratio_cancel
            .as_ref()
            .is_some_and(::ratio::CancelToken::is_cancelled)
        && let Some(message) = agent.inbox().pop_or_close()
    {
        let next = agent
            .run_turn_with(message.text, message.attachments, None)
            .await;
        outcome = TurnOutcome {
            text: next.text,
            ok: next.ok,
            paused: next.paused,
            unfinished: next.unfinished,
            usage: add_usage(&outcome.usage, &next.usage),
            cost_usd: add_cost(outcome.cost_usd, next.cost_usd),
        };
    }
    // A takeover (escalation) queued for this task continues it as the next turn, under the
    // profile the user bound: same conversation, model, mode and budget, tools never widened.
    while !outcome.paused
        && let Some((takeover, profile)) = agent.shared.escalation.take_pending(&agent.id)
    {
        if agent.apply_takeover(&profile)
            && let Err(error) = agent.fit_current().await
        {
            agent.emit(SessionEvent::Notice {
                message: format!("the conversation could not be compacted: {error}"),
            });
        }
        let next = agent
            .run_turn(rejections::takeover_text(&takeover, &profile), None)
            .await;
        if let Some(run) = &mut agent.takeover {
            run.cost_usd = next.cost_usd;
        }
        outcome = TurnOutcome {
            text: next.text,
            ok: next.ok,
            paused: next.paused,
            unfinished: next.unfinished,
            usage: add_usage(&outcome.usage, &next.usage),
            cost_usd: add_cost(outcome.cost_usd, next.cost_usd),
        };
    }
    // A harness subagent cancelled with messages still queued reports the cancellation, not
    // the reply of the last turn it took.
    let cancelled = agent
        .ratio_cancel
        .as_ref()
        .is_some_and(::ratio::CancelToken::is_cancelled);
    let queued = cancelled && !agent.inbox().list().is_empty();
    let harness = agent
        .ratio
        .as_ref()
        .map(|sub| sub.harness.program.name.clone());
    outcome = stopped_on_cancel(outcome, harness.as_deref(), cancelled, queued);
    outcome
}

/// Collects the final result and records how the task ended.
async fn finish_subagent(
    mut agent: Agent,
    mut outcome: TurnOutcome,
    wants_result: bool,
    noted: u64,
    spec: String,
) -> TaskReport {
    let shared = Arc::clone(&agent.shared);
    let id = agent.id.clone();
    // A report the task owes is asked for until it is accepted or its repairs are used up.
    report::collect(&mut agent, &mut outcome).await;
    // A structured result the final message ends with is read, and asked for again while broken.
    let result = result::settle(&mut agent, &mut outcome, wants_result).await;
    report::conclude(&agent, &mut outcome);
    Box::pin(agent.end_takeover(&mut outcome)).await;
    if outcome.paused {
        return pause_task(&agent, outcome, spec);
    }
    shared.inboxes.close(&id);
    agent.checkpoint();
    if agent.writer
        && let Some(trees) = shared.workspace.writer_trees()
    {
        // Whatever the writer changed is committed on its branch, and the report says how it
        // integrates; this runs git, so off the async threads.
        // A rule denying `git_commit`, or plan mode, keeps the changes in the worktree.
        let permissions = agent.workspace.permissions();
        let commit = permissions.mode() != PermissionMode::Plan
            && permissions.evaluate("git_commit", &Target::Other) != Some(RuleAction::Deny);
        let task = id.clone();
        let note = tokio::task::spawn_blocking(move || trees.finish(&task, commit))
            .await
            .unwrap_or_default();
        if !note.is_empty() {
            let room = REPORT_CHARS.saturating_sub(note.chars().count() + 2);
            outcome.text = format!("{note}\n\n{}", truncate(&outcome.text, room));
        }
    }
    // A local model can report an edit it never made. Another agent reads this report, so it
    // gets the engine's fact beside it (a helper with no tools has nothing to say it about).
    if agent.model.local && !agent.single_call && shared.activity.noted() == noted {
        outcome.text = with_no_file_changed(&outcome.text);
    }
    // A finished subagent can no longer read or stop its background commands, so the ones still
    // running are stopped and all its entries leave the session's table.
    agent.workspace.processes().release_owner(&id);
    shared
        .hook_in(
            &agent.workspace,
            HookEvent::AgentComplete,
            None,
            agent.subagent_stop_payload(outcome.ok, &truncate(&outcome.text, REPORT_CHARS)),
        )
        .await;
    // Finishing makes the subagent idle (or failed): its state stays, so it can be resumed.
    shared.emitter.emit(
        &id,
        SessionEvent::TaskFinished {
            task_id: id.clone(),
            ok: outcome.ok,
            report: truncate(&outcome.text, EVENT_OUTPUT_CHARS),
            usage: token_usage(&outcome.usage),
            cost_usd: outcome.cost_usd,
            result: result.clone().map(Box::new),
            at_ms: Some(imperium_api::time::unix_ms()),
        },
    );
    // A critic the engine started for another task: its verdict counts against that task.
    agent.note_critic_result(result.as_ref());
    // Lessons the result reports are proposed for memory in a task of their own (the report
    // does not wait for the user), saved only if the user approves.
    if let Some(result) = &result {
        agent.propose_lessons(&result.lessons);
    }
    // A knowledge agent resumed for more work takes its new prefix, or is retired; a subagent
    // spawned with `knowledge` is kept now that its first turn succeeded.
    crate::knowledge::finished(&shared, &id, outcome.ok);
    if outcome.ok {
        crate::knowledge::promote_pending(&shared, &id);
    }
    TaskReport {
        task_id: id,
        model: spec,
        ok: outcome.ok,
        paused: false,
        report: result::with_result(truncate(&outcome.text, REPORT_CHARS), result.as_ref()),
        unfinished: outcome.unfinished && !outcome.ok,
        transcript: transcript_digest(agent.messages()),
        budget_stopped: agent.budget_stopped,
    }
}

/// Checkpoints a paused task and reports the messages still waiting for it.
fn pause_task(agent: &Agent, mut outcome: TurnOutcome, spec: String) -> TaskReport {
    let shared = &agent.shared;
    let id = agent.id.clone();
    // Paused for the user's steering message to the root: what still waited for it goes
    // back to the root in its status, and its state is kept to resume from.
    let waiting = agent.inbox().close_and_drain();
    if !waiting.is_empty() {
        outcome
            .text
            .push_str("\nMessages for it that were not delivered:");
        for message in waiting {
            outcome
                .text
                .push_str(&format!("\n- {}", truncate(&message.text, 300)));
        }
    }
    shared.inboxes.close(&id);
    agent.checkpoint();
    shared.emitter.emit(
        &id,
        SessionEvent::TaskPaused {
            task_id: id.clone(),
            progress: truncate(&outcome.text, EVENT_OUTPUT_CHARS),
            at_ms: Some(imperium_api::time::unix_ms()),
        },
    );
    TaskReport {
        task_id: id,
        model: spec,
        ok: false,
        paused: true,
        report: truncate(&outcome.text, REPORT_CHARS),
        unfinished: false,
        transcript: String::new(),
        budget_stopped: false,
    }
}

/// How a harness subagent's run ends when its loop stopped: a cancellation that left messages
/// queued for it is the report (`Cancelled before the harness <name> ran.`), not the last
/// turn's reply; otherwise the outcome stands.
pub(super) fn stopped_on_cancel(
    outcome: TurnOutcome,
    harness: Option<&str>,
    cancelled: bool,
    queued: bool,
) -> TurnOutcome {
    match harness {
        Some(harness) if cancelled && queued => TurnOutcome {
            text: format!("Cancelled before the harness {harness} ran."),
            ok: false,
            paused: false,
            ..outcome
        },
        _ => outcome,
    }
}
