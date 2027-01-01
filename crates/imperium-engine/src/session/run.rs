//! The session's loop: its commands, the turns they start, and the bridged tool calls.

use super::*;
use crate::breakdown::{Category, join_parts};
use imperium_media::attachments;
use imperium_protocol::session::AgentEvent;

/// Why a declassification is refused while the conversation is in use.
const BUSY_DECLASSIFY: &str = "a turn is running: declassify when it ends";

/// How a turn that was running when the daemon stopped is failed.
pub(super) const CUT_OFF_RUNNING: &str = "the daemon stopped during this turn";

/// How a stopped turn that was not kept is failed.
const CUT_OFF_STOPPED: &str =
    "this stopped turn could not be kept across the restart; send the message again";

/// How a turn is failed that restarts cut off more often than it is taken up again.
const CUT_OFF_AGAIN: &str = "the daemon stopped during this turn again, after the turn had gone \
     on from an earlier restart; it is not taken up another time. What it had finished is in the \
     conversation: send a message to go on";

const CUT_OFF_PROGRAM: &str = "the daemon stopped during a turn that had run a program an agent \
     wrote; such a turn is not taken up by itself. What it had finished is in the conversation: \
     send a message to go on";

/// Whether a turn's failure `message` says that a restart cut the turn off, rather than that the
/// turn ran and failed.
pub fn cut_off_by_restart(message: &str) -> bool {
    [
        CUT_OFF_RUNNING,
        CUT_OFF_STOPPED,
        CUT_OFF_AGAIN,
        CUT_OFF_PROGRAM,
    ]
    .contains(&message)
}

/// What a session's task starts with besides its configuration.
pub(super) struct Started {
    pub(super) bridge: Arc<BridgeResults>,
    pub(super) emitter: Arc<Emitter>,
    pub(super) inboxes: Arc<Inboxes>,
    pub(super) agents: Arc<AgentStore>,
    pub(super) slot: SharedSlot,
    /// See [`Session::asked_before_start`].
    pub(super) requests_before: u64,
    pub(super) effort: SessionEffort,
    pub(super) replay: Option<Arc<dyn crate::SubagentReplay>>,
    pub(super) report_inbox: Option<Arc<dyn crate::ReportInbox>>,
    pub(super) permission_envelope: Option<crate::permission_envelope::BoundEnvelope>,
    pub(super) root_agent: Option<imperium_extensions::AgentDef>,
    pub(super) tool_edits: imperium_protocol::methods::ToolEdits,
    pub(super) tool_watch: Option<Arc<dyn crate::ToolWatch>>,
    pub(super) headless: bool,
    pub(super) ratio_harness: Option<Arc<crate::ratio::Harness>>,
    pub(super) escalation: Option<crate::escalation::EscalationConfig>,
    pub(super) subagent_harnesses: Option<Arc<dyn crate::ratio::SubagentHarnesses>>,
    pub(super) authored: Option<crate::ratio::AuthoredConfig>,
    pub(super) candidate_dir: Option<PathBuf>,
    pub(super) script: Option<Arc<dyn imperium_script::ScriptRunner>>,
    pub(super) script_confined: bool,
    #[cfg(feature = "testing")]
    pub(super) read_gate: Option<Arc<dyn crate::ReadGate>>,
}

/// The root agent's task: one turn at a time, in message order, while
/// permission answers are routed to whichever agent asked.
pub(super) async fn run(
    config: SessionConfig,
    mut commands: mpsc::UnboundedReceiver<Command>,
    started: Started,
    model: Arc<Mutex<Option<String>>>,
    restart: Restart,
) {
    let loaded_skills = announce_start(&config, &started.emitter).await;
    let settings = LoopSettings {
        id: config.id.clone(),
        model: config.model.clone(),
        journal_path: config.journal_path.clone(),
        resume: config.resume,
        auto_compact: config.auto_compact,
        checkpoints: config.checkpoints.clone(),
    };
    let (shared, bridge, root_agent) = build_shared(config, started, loaded_skills);
    shared.inboxes.announce_dropped();
    shared
        .hook(
            HookEvent::SessionStart,
            None,
            json!({"session_id": settings.id, "project_dir": shared.workspace.root_display(), "harness": harness_name(&shared)}),
        )
        .await;
    let first = settings.model.clone();
    let Some(mut root) =
        open_root(&shared, first, &root_agent, &mut commands, &model, &bridge).await
    else {
        return session_ended(&shared, &settings.id, "closed");
    };
    let messages_path = crate::journal::messages_path(&settings.journal_path);
    let end_cut_off = restart.end_cut_off;
    // A turn a stop halted before the restart goes on once the session is resumed, and one the
    // restart cut off as it ran goes on at once, from the last round it kept.
    let (mut held, untold) = if settings.resume {
        restore_root(
            &shared,
            &mut root,
            (settings.journal_path.as_path(), messages_path.as_path()),
            restart,
        )
        .await
    } else {
        (false, false)
    };
    // Everything read once from the whole history has been: hold the recent part from here on.
    shared.emitter.bound_history();
    shared.controls.set_ready();
    let queue = shared.inboxes.open(ROOT_AGENT);
    let mut stop = shared.controls.stop_signal();
    let mut idle = Loop {
        shared: &shared,
        bridge: &bridge,
        commands: &mut commands,
        model: &model,
        settings: &settings,
        messages_path,
        latch: Latch::load(&shared),
        resumed: settings.resume,
    };
    // A blocked turn is continued once its latch clears, also after a restart.
    held |= idle.latch.as_ref().is_some_and(|latch| latch.held);
    if settings.resume && !held && !end_cut_off {
        if let Err(reason) = idle.resume_ratio_turn(&mut root, untold).await {
            return session_ended(&shared, &settings.id, reason);
        }
    } else if untold {
        fail_cut_off(&shared, CUT_OFF_RUNNING);
    }
    loop {
        let message = match idle.next_message(&mut root, &queue, &mut stop, held).await {
            Next::Message(message) => message,
            Next::Held => {
                if let Err(reason) = idle.finish_held_turn(&mut root).await {
                    return session_ended(&shared, &settings.id, reason);
                }
                held = idle.latch.as_ref().is_some_and(|latch| latch.held);
                continue;
            }
            // Between turns only a turn that a stop holds across a restart is there to cancel.
            Next::Cancel(cause, reply) => {
                let cancelled = std::mem::take(&mut held);
                if cancelled {
                    idle.cancel_held_turn(&root, cause);
                    idle.set_latch(None);
                }
                let _ = reply.send(cancelled);
                continue;
            }
            Next::Again => continue,
            Next::End(reason) => return session_ended(&shared, &settings.id, reason),
        };
        // A turn that ended the session before it began leaves its message queued.
        if let Err(reason) = idle.take_turn(&mut root, message).await {
            return session_ended(&shared, &settings.id, reason);
        }
        // Dropped without a turn (a hook refused it): it does not wait any more.
        if queue.taken() {
            shared.controls.end_cancel(true);
        }
        held |= idle.latch.as_ref().is_some_and(|latch| latch.held);
    }
}

/// Tells the session's start before its first turn: the notices it was given, the providers
/// (MCP servers connect) and the plugins that start now. Returns the skills a resumed session
/// had loaded. Messages sent meanwhile wait in the command queue.
async fn announce_start(config: &SessionConfig, emitter: &Emitter) -> HashSet<(String, String)> {
    for message in &config.notices {
        emitter.emit(
            ROOT_AGENT,
            SessionEvent::Notice {
                message: message.clone(),
            },
        );
    }
    for provider in &config.tools {
        for message in provider.start().await {
            emitter.emit(ROOT_AGENT, SessionEvent::Notice { message });
        }
    }
    // A plan review left waiting by the last run has nobody waiting for its answer: close it.
    // The session starts with writes refused until a new plan is approved.
    for request_id in unanswered_reviews(&emitter.history.lock()) {
        emitter.emit(ROOT_AGENT, SessionEvent::PlanReviewResolved { request_id });
    }
    // Plugins start on first use, except eager ones and those a resumed session had activated.
    let (loaded_skills, activated) = replay_extensions(&emitter.history.lock());
    for message in config.extensions.plugins.start(&activated).await {
        emitter.emit(ROOT_AGENT, SessionEvent::Notice { message });
    }
    loaded_skills
}

/// The plan reviews the history asked for and never ended.
fn unanswered_reviews(history: &[AgentEvent]) -> Vec<u64> {
    let mut open = Vec::new();
    for event in history {
        match event.event {
            SessionEvent::PlanReviewRequested { request_id, .. } => open.push(request_id),
            SessionEvent::PlanReviewResolved { request_id } => open.retain(|id| *id != request_id),
            _ => {}
        }
    }
    open
}

/// The state every agent of the session shares, made from its configuration and what its task
/// starts with. Also the bridge's results and the root agent's definition, which the loop uses.
fn build_shared(
    config: SessionConfig,
    started: Started,
    loaded_skills: HashSet<(String, String)>,
) -> (
    Arc<Shared>,
    Arc<BridgeResults>,
    Option<imperium_extensions::AgentDef>,
) {
    // The folder the session made at its start, when large results are saved in it.
    let spill_dir = (config.harness.result_spill && config.workspace.runtime().is_none())
        .then(|| crate::spill::results_dir(&config.journal_path))
        .filter(|dir| !crate::spill::is_link(dir) && dir.is_dir());
    let emitter = started.emitter;
    // The rejections and takeovers an earlier run (or the session this one branched from) left.
    let escalation = emitter.with_history(|history| {
        crate::escalation::Escalation::new(started.escalation, Arc::clone(&started.agents), history)
    });
    // A takeover the session stopped on is handed back as an error.
    for (task_id, lineage) in escalation.take_orphans() {
        emitter.emit(
            &task_id.clone(),
            imperium_protocol::session::SessionEvent::EscalationHandback(
                imperium_protocol::escalation::EscalationHandback {
                    task_id,
                    lineage,
                    status: imperium_protocol::escalation::HandbackStatus::Error,
                    cost_usd: None,
                },
            ),
        );
    }
    let hosted = Arc::clone(&emitter.controls.hosted);
    let _ = hosted.journal.set(config.journal_path.clone());
    if let Some(memory) = &config.memory {
        let _ = hosted.memory.set(memory.clone());
    }
    // Weakly: the emitter holds what holds this.
    let told = Arc::downgrade(&emitter);
    let _ = hosted
        .notices
        .set(crate::hosted::Notices(Box::new(move |message: String| {
            if let Some(emitter) = told.upgrade() {
                emitter.emit(ROOT_AGENT, SessionEvent::Notice { message });
            }
        })));
    let shared = Arc::new(Shared {
        session_id: config.id.clone(),
        controls: Arc::clone(&emitter.controls),
        emitter,
        broker: PermissionBroker::starting_after(started.requests_before),
        runtime: Arc::new(
            crate::runtime::ModelRuntime::new(
                config.clients,
                reqwest::Client::new(),
                config.local.clone(),
            )
            .gated(config.budget_gate.clone())
            .hosted(Arc::clone(&hosted)),
        ),
        workspace: config.workspace,
        spill_dir,
        scopes_dir: crate::scope_store::scopes_dir(&config.journal_path),
        catalog: config.catalog,
        routing: config.routing,
        local: config.local,
        root_model: Mutex::new(config.model.clone()),
        max_steps: config.max_steps,
        loop_guard: config.loop_guard,
        auto_compact_at: config.auto_compact_at,
        long_lived: config.auto_compact,
        harness: config.harness,
        attachments: config.attachments,
        auto_permissions: config.auto_permissions,
        auto_guard: Mutex::default(),
        flagged_models: Default::default(),
        user_requests: Mutex::default(),
        descriptions: Mutex::new(std::collections::HashMap::new()),
        labels: Mutex::default(),
        attended: config.attended,
        site_answers: Default::default(),
        // A pre-approved `run_command` is honoured through `pre_approved` (never for a floored
        // call); it is not a session allowance, which no command has.
        allowed_tools: Mutex::new(
            config
                .pre_approved
                .iter()
                .filter(|tool| tool.as_str() != imperium_policy::permissions::COMMAND_TOOL)
                .cloned()
                .collect(),
        ),
        ignored_command_allowance: AtomicBool::new(false),
        pre_approved: config.pre_approved.into_iter().collect(),
        tools: config.tools,
        extensions: config.extensions,
        loaded_skills: Mutex::new(loaded_skills),
        skill_limits: Default::default(),
        memory: config.memory,
        lesson_proposals: Default::default(),
        context: config.context,
        enforce: config.enforce,
        launcher: config.launcher,
        budget_gate: config.budget_gate,
        continued: Default::default(),
        budget_ask: tokio::sync::Mutex::new(()),
        instructions: config.instructions,
        personality: config.personality,
        background: config.background,
        tokens: TokenCounter::default(),
        artefacts: Artefacts::default(),
        questions: QuestionBroker::starting_after(started.requests_before),
        plan_reviews: Default::default(),
        chunk_gate: Arc::new(Semaphore::new(MAX_PARALLEL_CHUNKS)),
        chunk_agents: AtomicUsize::new(0),
        snapshot_ready: tokio::sync::watch::channel(true).0,
        checkpoints: config.checkpoints,
        activity: crate::turn_changes::TurnActivity::default(),
        effort: started.effort,
        knowledge: crate::knowledge::Knowledge::new(config.knowledge),
        replay: started.replay,
        report_inbox: started.report_inbox,
        permission_envelope: started.permission_envelope,
        headless: started.headless,
        ratio_harness: Mutex::new(started.ratio_harness),
        escalation,
        subagent_harnesses: started.subagent_harnesses,
        subagent_ratio: Mutex::new(HashMap::new()),
        ratio_cancels: Mutex::new(HashMap::new()),
        authored: started
            .authored
            .map(|authored| crate::ratio::AuthoredStore::new(authored, &config.journal_path)),
        candidates: started.candidate_dir.and_then(|dir| {
            let session = config.journal_path.file_stem()?.to_string_lossy();
            let key = config.journal_path.with_extension("candidates.key");
            crate::ratio::Candidates::open(dir, &key, &session)
                .inspect_err(|error| tracing::warn!(%error, "no candidate tools"))
                .ok()
        }),
        script: started.script,
        script_confined: started.script_confined,
        #[cfg(feature = "testing")]
        read_gate: started.read_gate,
        tool_edits: (started.tool_watch.is_some()
            || started.tool_edits != imperium_protocol::methods::ToolEdits::default())
        .then(|| crate::tool_edits::ToolEditing::new(started.tool_edits, started.tool_watch)),
        inboxes: started.inboxes,
        // Task ids continue after those of earlier runs, whose state is kept.
        next_task: AtomicU32::new(started.agents.last_task_number()),
        agents: started.agents,
        turn_keeping: Mutex::default(),
    });
    let _ = started.slot.0.set(Arc::clone(&shared));
    (shared, started.bridge, started.root_agent)
}

/// The root agent: on the session's first model, or on the one a person picks (the session
/// waits for it), named for the definition it was started as. `None` when the session closed
/// while it waited.
async fn open_root(
    shared: &Arc<Shared>,
    first: Option<ResolvedModel>,
    root_agent: &Option<imperium_extensions::AgentDef>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    model: &Mutex<Option<String>>,
    bridge: &BridgeResults,
) -> Option<Agent> {
    let mut root = match first {
        Some(first) => Agent::new(
            ROOT_AGENT.into(),
            Arc::clone(shared),
            first,
            true,
            "root".into(),
        ),
        None => wait_for_model(shared, commands, model, bridge).await?,
    };
    if let Some(def) = root_agent {
        let (named, notes) = root.into_named_root(def);
        root = named;
        for message in notes {
            shared
                .emitter
                .emit(ROOT_AGENT, SessionEvent::Notice { message });
        }
    }
    Some(root)
}

/// Closes what was asked before the restart and never answered: the waits were held in memory,
/// so nothing can answer them any more. A request an agent moved on from counts as answered
/// (records from before `permission_resolved`).
fn close_unanswered(shared: &Shared) {
    let (permissions, questions) = shared.emitter.with_history(unanswered);
    for (agent, request_id) in permissions {
        shared.emitter.emit(
            &agent,
            SessionEvent::PermissionWithdrawn {
                request_id,
                reason: "the daemon restarted before it was answered".into(),
            },
        );
    }
    for (agent, request_id) in questions {
        shared
            .emitter
            .emit(&agent, SessionEvent::QuestionsAnswered { request_id });
    }
}

/// An agent and the id of what it asked.
type Ask = (String, u64);

/// The permission requests and the question batches of `history` that nothing closed.
fn unanswered(history: &[AgentEvent]) -> (Vec<Ask>, Vec<Ask>) {
    let mut permissions: Vec<Ask> = Vec::new();
    let mut questions: Vec<Ask> = Vec::new();
    for event in history {
        match &event.event {
            SessionEvent::PermissionRequested { request_id, .. } => {
                permissions.push((event.agent_id.clone(), *request_id));
            }
            SessionEvent::QuestionsAsked { request_id, .. } => {
                questions.push((event.agent_id.clone(), *request_id));
            }
            SessionEvent::PermissionWithdrawn { request_id, .. }
            | SessionEvent::PermissionResolved { request_id } => {
                permissions.retain(|(_, id)| id != request_id);
            }
            SessionEvent::QuestionsAnswered { request_id } => {
                questions.retain(|(_, id)| id != request_id);
            }
            SessionEvent::ToolStarted { .. }
            | SessionEvent::ToolFinished { .. }
            | SessionEvent::TurnCompleted { .. } => {
                permissions.retain(|(agent, _)| *agent != event.agent_id);
            }
            _ => {}
        }
    }
    (permissions, questions)
}

/// Whether a harness turn's tape waits to be taken up (`ratio.resume`).
fn has_resume_tape(shared: &Shared) -> bool {
    let harness = shared
        .ratio_harness
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    harness
        .as_ref()
        .and_then(|harness| harness.watch.as_ref()?.resume_tape())
        .is_some_and(|tape| tape.exists())
}

/// Tells that the turn a restart cut off failed.
pub(super) fn fail_cut_off(shared: &Shared, message: &str) {
    shared.emitter.emit(
        ROOT_AGENT,
        SessionEvent::TurnFailed {
            message: message.into(),
            stopped: None,
            reason: None,
        },
    );
}

/// Brings a resumed session's root agent back to where the restart cut it off. Returns whether
/// a turn goes on: one the user had stopped, once the session is resumed, or one the restart cut
/// off as it ran, at once. Then whether the cut-off turn has not been reported as failed yet,
/// because a harness turn's tape may still finish it. `paths` are the journal and the saved conversation.
async fn restore_root(
    shared: &Shared,
    root: &mut Agent,
    paths: (&std::path::Path, &std::path::Path),
    restart: Restart,
) -> (bool, bool) {
    let Restart {
        cut_off,
        held,
        running,
        conversation,
        fallback,
        end_cut_off,
    } = restart;
    if let Some(message) = fallback {
        shared
            .emitter
            .emit(ROOT_AGENT, SessionEvent::Notice { message });
    }
    let is_held = held.is_some();
    close_unanswered(shared);
    // Whether the turn the restart cut off as it ran goes on, and whether the conversation a
    // kept turn was restored from has to be saved as the turn boundary it never reached.
    let (mut continued, mut again, mut unsaved) = (false, false, false);
    let mut program = false;
    if let Some(held) = held {
        let (mut messages, parts) = crate::stored::load(held.messages);
        // The copy a stop held has no open call. The rounds a turn kept as it ran may have one,
        // when a tool was still running as the daemon went down: it gets a result that says
        // what is known of it, and is not run again.
        let unknown = close_kept_turn(shared, &mut messages, held.events);
        if unknown > 0 {
            shared.emitter.emit(
                ROOT_AGENT,
                SessionEvent::Notice {
                    message: super::recover::unknown_notice(unknown),
                },
            );
        }
        root.restore_recorded(messages, parts);
        // The turn goes on without a new manifest, so what it had loaded is told here.
        shared
            .emitter
            .with_history(|history| root.restore_gate(held.gate, history));
    } else if let Some(kept) = running {
        shared.drop_held_turn();
        let (mut messages, mut parts) = crate::stored::load(kept.messages);
        // A call the kept round had not finished gets a result that says what is known of it:
        // the session runs none of them again.
        let unknown = close_kept_turn(shared, &mut messages, kept.events);
        let steers = shared.emitter.with_history(|history| {
            super::recover::steered_events_after(history, kept.events)
        });
        for event in steers {
            let SessionEvent::Steered {
                text,
                attachments: files,
                user_typed,
                paused,
                ..
            } = event
            else {
                continue;
            };
            let rendered = tokio::task::spawn_blocking(move || attachments::render(&files))
                .await
                .unwrap_or_default();
            let mut message_parts = Vec::new();
            if !rendered.text.is_empty() {
                message_parts.push((
                    Category::Attachments,
                    replay_safe_text(&rendered.text),
                ));
            }
            let steered = crate::queue::steering_text(&text);
            message_parts.push((
                if user_typed == Some(true) {
                    Category::User
                } else {
                    Category::App
                },
                replay_safe_text(&steered),
            ));
            let reports = shared
                .agents
                .list()
                .into_iter()
                .map(|agent| super::recover::PausedTaskReplay {
                    id: agent.agent_id,
                    title: agent.title,
                    model: agent.model,
                    report: agent.last_report,
                })
                .collect::<Vec<_>>();
            if let Some(status) = super::recover::paused_status(&paused, &reports) {
                message_parts.push((Category::Notice, replay_safe_text(&status)));
            }
            let (content, spans) = join_parts(message_parts);
            parts.insert(messages.len(), spans);
            messages.push(imperium_api::ChatMessage::User {
                content,
                images: rendered.images,
            });
        }
        let interrupted_model = shared.emitter.with_history(|history| {
            super::recover::pending_interrupted_model(
                kept.interrupted_model,
                kept.events,
                history,
            )
        });
        let answered = super::recover::answered(&messages) && !interrupted_model;
        root.restore_recorded(messages, parts);
        let before = shared
            .emitter
            .with_history(super::recover::continued_so_far);
        program = shared.emitter.with_history(super::recover::ran_program);
        if cut_off == CutOff::Running
            && !end_cut_off
            && !answered
            && !program
            && before < super::recover::MAX_CONTINUES
        {
            continued = true;
            if interrupted_model {
                root.restore_interrupted_model();
            }
            shared
                .emitter
                .with_history(|history| root.restore_gate(kept.gate, history));
            // Told on its own: the times a turn went on are counted by this notice
            // (`recover::continued_so_far`).
            shared.emitter.emit(
                ROOT_AGENT,
                SessionEvent::Notice {
                    message: super::recover::CONTINUED.to_owned(),
                },
            );
            if unknown > 0 {
                shared.emitter.emit(
                    ROOT_AGENT,
                    SessionEvent::Notice {
                        message: super::recover::unknown_notice(unknown),
                    },
                );
            }
        } else {
            // The turn ended (or is not taken up again): its rounds are the conversation now.
            again = cut_off == CutOff::Running && !answered && !end_cut_off;
            unsaved = true;
            shared.controls.set_turn_message(None);
        }
    } else {
        shared.drop_held_turn();
        shared.drop_running_turn();
        if let Some(messages) = conversation {
            let (messages, parts) = crate::stored::load(messages);
            root.restore_recorded(messages, parts);
        }
    }
    shared
        .emitter
        .with_history(|history| root.rebuild_loaded(history, root.messages()));
    shared
        .emitter
        .with_history(|history| root.restore_labels(history));
    shared
        .emitter
        .with_history(|history| root.restore_scope_fingerprints(history));
    // A switch the restart came between and no turn followed is fitted by the next turn.
    if shared.emitter.switched_since_last_turn() {
        root.mark_unfitted();
    }
    // A turn the restart cut off never finished; say so, so clients stop waiting for it. A
    // stopped turn whose conversation was kept has not ended: it goes on.
    let failure = match cut_off {
        CutOff::Running if continued => None,
        CutOff::Running if again && program => Some(CUT_OFF_PROGRAM),
        CutOff::Running if again => Some(CUT_OFF_AGAIN),
        CutOff::Running => Some(CUT_OFF_RUNNING),
        CutOff::Stopped if !is_held => Some(CUT_OFF_STOPPED),
        CutOff::Stopped | CutOff::No => None,
    };
    // A turn with no kept rounds may have a harness tape: it has not failed until that is
    // known to be unusable.
    let untold = failure == Some(CUT_OFF_RUNNING) && !unsaved && has_resume_tape(shared);
    if let Some(message) = failure
        && !untold
    {
        fail_cut_off(shared, message);
    }
    // After the turn's end is told, as a turn that ends by itself is saved.
    if unsaved {
        let (journal, messages_path) = paths;
        let saved = save_messages(
            shared,
            journal,
            messages_path,
            root.messages(),
            root.spans(),
            false,
        );
        if saved {
            shared.drop_running_turn();
        }
    }
    // A resume that no turn followed leaves no status behind.
    if cut_off == CutOff::No
        && let Some(event) = shared.controls.turn_dropped()
    {
        shared.emitter.emit_raw(ROOT_AGENT, event);
    }
    // Subagents the restart cut off end their task, and can be resumed from where they
    // last saved their conversation.
    let interrupted = shared.agents.running_subagents();
    for id in &interrupted {
        shared.emitter.emit(
            id,
            SessionEvent::TaskFinished {
                task_id: id.clone(),
                ok: false,
                report: "The daemon stopped while this subagent was working. Resume it with \
                         a follow-up to continue from where it was."
                    .into(),
                usage: Default::default(),
                cost_usd: None,
                result: None,
                at_ms: Some(imperium_api::time::unix_ms()),
            },
        );
    }
    shared.agents.mark_interrupted(&interrupted);
    (is_held || continued, untold)
}

/// Replayed input gets the same guard against forged scope and harness markers as live input.
fn replay_safe_text(text: &str) -> String {
    let scoped = crate::scope_eject::defang(text);
    imperium_api::framing::defuse_harness_tags(&scoped)
}

/// Brings a kept turn's conversation in line with the journal before it is restored: every call
/// its last round left open gets a result that says what is known of it, and calls the journal
/// shows after the copy was written (`events`; a later keep failed) are told in a message at the
/// end. Returns how many calls have an unknown outcome. The session runs none of them again.
fn close_kept_turn(
    shared: &Shared,
    messages: &mut Vec<imperium_api::ChatMessage>,
    events: Option<usize>,
) -> usize {
    let since = events.unwrap_or_default();
    shared.emitter.with_history_since(since, |history, since| {
        let mut unknown = super::recover::close_open_calls(messages, history);
        if events.is_some() {
            let later = super::recover::unrecorded_calls(history, since, messages);
            if !later.is_empty() {
                unknown += later.len();
                messages.push(super::recover::unrecorded_message(&later));
            }
        }
        unknown
    })
}

/// Passes the user's answer to a permission request on. An answer to a request that was taken
/// back (a program waited too long for it) is ignored, and a notice says so: the call was
/// already denied.
pub(super) fn respond(shared: &Shared, request_id: u64, decision: PermissionDecision) {
    let resolved = shared.broker.resolve(request_id, decision);
    // Every client closes the request, whoever answered it.
    if resolved == Resolved::Answered {
        shared
            .emitter
            .emit(ROOT_AGENT, SessionEvent::PermissionResolved { request_id });
    }
    if resolved == Resolved::Late {
        shared.emitter.emit(
            ROOT_AGENT,
            SessionEvent::Notice {
                message: format!(
                    "Permission request {request_id} was answered after it was withdrawn; the \
                     answer was ignored and the call stays denied."
                ),
            },
        );
    }
}

/// Answers one command that arrives while the session is busy (before a turn or during one).
/// Returns whether the session must end (every handle is gone and it is stopped).
pub(super) fn serve_busy(
    command: Option<Command>,
    shared: &Shared,
    bridge: &BridgeResults,
    handles_open: &mut bool,
) -> bool {
    match command {
        Some(Command::Respond {
            request_id,
            decision,
        }) => respond(shared, request_id, decision),
        Some(Command::Answer {
            request_id,
            answers,
        }) => shared.questions.resolve(request_id, answers),
        // Busy: the message waits, or (steering) joins the turn at its next safe point.
        Some(Command::Message(message)) => shared.inboxes.queue_for_root(message),
        // The model waits in the controls for the turn boundary.
        Some(Command::ApplyNextModel) => {}
        // Never while busy: the conversation is in use. Answered at once, so a picker never
        // waits on a turn (or the model call before it) that is stuck.
        Some(Command::SetModel { reply, .. } | Command::Compact { reply }) => {
            let _ = reply.send(Err(SwitchError::Busy));
        }
        Some(Command::Declassify { reply }) => {
            let _ = reply.send(Err(BUSY_DECLASSIFY.into()));
        }
        Some(Command::SetHarness { reply, .. }) => {
            let _ = reply.send(Err(SwitchError::Busy));
        }
        Some(Command::RunTool(run)) => bridge.finish(
            &run.id,
            false,
            "error: the session is running a turn; call the tool again when it ends".into(),
        ),
        // The turn (or what runs before it) sees the request and ends; `reply` hears of it then.
        Some(Command::CancelTurn { cause, reply }) => shared.controls.ask_cancel(cause, reply),
        // Every handle is gone and the session is stopped: its agents would wait forever, so
        // the turn is dropped (a restart reports it as cut off).
        None if shared.controls.is_stopped() || shared.controls.is_replaced() => return true,
        // Every handle is gone: nobody can answer, so deny what is pending.
        None => {
            *handles_open = false;
            shared.broker.deny_all();
            shared.questions.close();
        }
    }
    false
}

/// Runs `work` while answering the session's commands as [`serve_busy`] does. `Err` when the
/// session must end.
pub(super) async fn busy_wait<T>(
    work: impl std::future::Future<Output = T>,
    shared: &Shared,
    bridge: &BridgeResults,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    handles_open: &mut bool,
) -> Result<T, ()> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            output = &mut work => return Ok(output),
            command = commands.recv(), if *handles_open => {
                if serve_busy(command, shared, bridge, handles_open) {
                    return Err(());
                }
            }
        }
    }
}

/// Runs bridged tool calls one after another, starting with `first`, answering the commands
/// that arrive meanwhile (a permission answer reaches the call that asked). Returns whether a
/// handle to the session is still open.
pub(super) async fn run_bridged_calls(
    root: &mut Agent,
    shared: &Arc<Shared>,
    bridge: &BridgeResults,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    first: BridgedRun,
) -> bool {
    let mut waiting = std::collections::VecDeque::from([first]);
    let mut open = true;
    let mut stop = shared.controls.stop_signal();
    while let Some(run) = waiting.pop_front() {
        if shared.controls.is_stopped() {
            bridge.finish(
                &run.id,
                false,
                "error: the session is stopped; resume it before calling tools".into(),
            );
            continue;
        }
        let (ok, output) = {
            let work = root.run_bridged(&run.id, &run.name, &run.arguments);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    done = &mut work => break done,
                    // The user stopped the session: a call waiting for an answer is refused and
                    // the call ends here.
                    _ = stop.changed() => {
                        if *stop.borrow_and_update() {
                            shared.broker.deny_all();
                            break (
                                false,
                                "error: the session was stopped while this call ran".to_string(),
                            );
                        }
                    }
                    command = commands.recv(), if open => match command {
                        Some(Command::Respond { request_id, decision }) => {
                            respond(shared, request_id, decision);
                        }
                        Some(Command::Answer { request_id, answers }) => {
                            shared.questions.resolve(request_id, answers);
                        }
                        Some(Command::Message(message)) => shared.inboxes.queue_for_root(message),
                        Some(Command::RunTool(next)) => {
                            if waiting.len() < crate::bridge::MAX_PENDING {
                                waiting.push_back(next);
                            } else {
                                bridge.finish(
                                    &next.id,
                                    false,
                                    "error: too many bridged calls are waiting".into(),
                                );
                            }
                        }
                        Some(Command::SetModel { reply, .. } | Command::Compact { reply }) => {
                            let _ = reply.send(Err(SwitchError::Busy));
                        }
                        Some(Command::Declassify { reply }) => {
                            let _ = reply.send(Err(BUSY_DECLASSIFY.into()));
                        }
                        Some(Command::ApplyNextModel) => {}
                        Some(Command::SetHarness { reply, .. }) => {
                            let _ = reply.send(Err(SwitchError::Busy));
                        }
                        // A bridged call is no turn: there is none to cancel.
                        Some(Command::CancelTurn { reply, .. }) => {
                            let _ = reply.send(false);
                        }
                        // Every handle is gone: nobody can answer, so deny what is pending.
                        None => {
                            open = false;
                            shared.broker.deny_all();
                            shared.questions.close();
                        }
                    },
                }
            }
        };
        bridge.finish(&run.id, ok, output);
    }
    open
}

/// What the root agent runs, for hooks' `harness` field: `native` or the pinned package's
/// qualified name.
pub(super) fn harness_name(shared: &Shared) -> String {
    lock(&shared.ratio_harness)
        .as_ref()
        .map_or_else(|| "native".to_owned(), |h| h.program.name.clone())
}

/// Starts the `session.end` hooks as the session's task finishes: `reason` is `closed` (every
/// handle was dropped) or `stopped`. They run detached, so ending never waits for them.
pub(super) fn session_ended(shared: &Shared, session_id: &str, reason: &str) {
    crate::knowledge::session_closed(shared);
    shared.controls.set_over();
    shared.runtime.drop_saved_pools();
    shared.observe_in(
        &shared.workspace,
        HookEvent::SessionEnd,
        None,
        json!({"session_id": session_id, "reason": reason, "harness": harness_name(shared)}),
    );
}

/// The longest observer-only hooks (see [`Shared::observe_in`]) may run in all.
pub(super) const OBSERVER_CAP: std::time::Duration = std::time::Duration::from_secs(5);

/// The root agent of a session that had no model, on the one it is given. Nothing is loaded
/// now: the first turn loads the model and fits the conversation to it.
fn first_model(
    shared: &Arc<Shared>,
    model: &Mutex<Option<String>>,
    target: ResolvedModel,
) -> (Agent, ContextFit) {
    let spec = target.spec.clone();
    *lock(&shared.root_model) = Some(target.clone());
    let mut root = Agent::new(
        ROOT_AGENT.into(),
        Arc::clone(shared),
        target,
        true,
        "root".into(),
    );
    let fit = root.adopt_first_model();
    *lock(model) = Some(spec);
    (root, fit)
}

/// Holds a session that has no model until one is set: messages wait in the root's queue and
/// the status says a model is needed. Returns the root agent on the model it was given, or
/// `None` when every handle is gone.
pub(super) async fn wait_for_model(
    shared: &Arc<Shared>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    model: &Mutex<Option<String>>,
    bridge: &BridgeResults,
) -> Option<Agent> {
    let needs_model = |needs: bool| {
        if let Some(event) = shared.controls.set_needs_model(needs) {
            shared.emitter.emit_raw(ROOT_AGENT, event);
        }
    };
    // Messages a resumed session queued before the daemon stopped still wait.
    if !shared.inboxes.open(ROOT_AGENT).list().is_empty() {
        needs_model(true);
    }
    loop {
        match commands.recv().await? {
            Command::Message(message) => {
                shared.inboxes.queue_for_root(message);
                needs_model(true);
            }
            Command::Respond {
                request_id,
                decision,
            } => respond(shared, request_id, decision),
            Command::Answer {
                request_id,
                answers,
            } => shared.questions.resolve(request_id, answers),
            Command::SetHarness { harness, reply } => {
                *lock(&shared.ratio_harness) = harness;
                let _ = reply.send(Ok(()));
            }
            Command::SetModel {
                model: target,
                reply,
                ..
            } => {
                let (root, fit) = first_model(shared, model, *target);
                needs_model(false);
                let _ = reply.send(Ok(fit));
                return Some(root);
            }
            Command::ApplyNextModel => {
                if let Some((target, applied)) = shared.controls.take_next_model() {
                    let (root, _) = first_model(shared, model, target);
                    needs_model(false);
                    let _ = applied.send(());
                    return Some(root);
                }
            }
            Command::Compact { reply } => {
                let _ = reply.send(Err(SwitchError::NoModel));
            }
            Command::Declassify { reply } => {
                let _ = reply.send(Err("this session has no model yet".into()));
            }
            Command::RunTool(run) => bridge.finish(
                &run.id,
                false,
                "error: this session has no model yet, so it cannot run tools".into(),
            ),
            Command::CancelTurn { reply, .. } => {
                let _ = reply.send(false);
            }
        }
    }
}

#[cfg(test)]
mod unanswered_tests {
    use super::*;

    #[test]
    fn only_what_nothing_closed_is_left_after_a_restart() {
        let event = |event| AgentEvent {
            agent_id: ROOT_AGENT.into(),
            event,
        };
        let asked = |request_id| {
            event(SessionEvent::QuestionsAsked {
                request_id,
                questions: Vec::new(),
            })
        };
        let history = vec![
            asked(1),
            event(SessionEvent::QuestionsAnswered { request_id: 1 }),
            asked(2),
        ];
        let (permissions, questions) = unanswered(&history);
        assert!(permissions.is_empty());
        assert_eq!(questions, [(ROOT_AGENT.to_string(), 2)]);
    }
}
