use crate::ResolvedModel;
use crate::agent::*;
use crate::agents::PoolTask;

use imperium_protocol::escalation::HandbackStatus;

use super::task::{Abandonment, run_subagent};
use crate::agent::rejections;

/// Ends a paused (or otherwise finished) subagent without resuming it: it reports as cancelled
/// and is no longer listed as paused. Its conversation stays, so it can still be resumed (by the
/// rules of [`AgentStore::claim`](crate::agents::AgentStore::claim)).
///
/// A harness subagent whose turn runs now is cancelled where it is: its evaluation stops (a
/// tool call in flight finishes first), it takes no further turn, and it reports as cancelled
/// when it ends.
pub(crate) fn cancel_subagent(shared: &Arc<Shared>, agent_id: &str) -> Result<(), String> {
    // A takeover is cancelled whether it runs or waits: it is handed back `cancelled`, and
    // neither it nor the task goes on by itself.
    // One still waiting for a place ends without running.
    let queued = shared.controls.slots.cancel(agent_id);
    if shared.escalation.cancel(agent_id) {
        if let Some(running) = lock(&shared.ratio_cancels).get(agent_id) {
            running.token.cancel();
        }
        let running = shared
            .agents
            .summary(agent_id)
            .is_some_and(|summary| summary.status == AgentStatus::Running);
        if !running {
            rejections::hand_back(shared, agent_id, HandbackStatus::Cancelled, None);
            shared.escalation.clear_cancel(agent_id);
        }
        return Ok(());
    }
    if let Some(running) = lock(&shared.ratio_cancels).get(agent_id) {
        running.token.cancel();
        shared.controls.slots.cancel_below(agent_id);
        return Ok(());
    }
    if queued {
        return Ok(());
    }
    shared.agents.cancel(agent_id)?;
    // One on a lost pool worker ends here, and the worker is told when it comes back.
    if let Some(mut task) = shared
        .agents
        .pool_task(agent_id)
        .filter(|task| !task.peer.is_empty())
    {
        if let Some(placer) = shared.runtime.placer() {
            placer.drop_task(&task.lost());
        }
        task.peer.clear();
        shared.agents.set_pool_task(agent_id, task);
    }
    shared.emitter.emit(
        agent_id,
        SessionEvent::TaskFinished {
            task_id: agent_id.to_string(),
            ok: false,
            report: "Cancelled before it finished.".into(),
            usage: TokenUsage::default(),
            cost_usd: None,
            result: None,
            at_ms: Some(imperium_api::time::unix_ms()),
        },
    );
    Ok(())
}

/// Resumes a finished subagent with `text` as a new turn after its kept conversation, on the
/// model it last ran on (found by spec after a restart; the session's model when it is gone).
/// A harness subagent's run is charged to `frame`, the harness frame of the call resuming it
/// (none for a native caller or the user), and runs within `caller`'s authority (the resuming
/// agent's or frame's) as well as the authority it was started with. Returns its task and the
/// model's spec.
pub(crate) fn resume_subagent(
    shared: &Arc<Shared>,
    agent_id: &str,
    text: String,
    frame: Option<crate::ratio::RunFrame>,
    caller: Option<&::ratio::frame::Scope>,
) -> Result<(JoinHandle<TaskReport>, String), String> {
    resume_subagent_as(shared, agent_id, text, frame, caller, None)
}

/// [`resume_subagent`] for a workflow run's agent, which keeps `slot` of the run's `limit`
/// while it works.
pub(crate) fn resume_subagent_held(
    shared: &Arc<Shared>,
    agent_id: &str,
    text: String,
    frame: Option<crate::ratio::RunFrame>,
    caller: Option<&::ratio::frame::Scope>,
    slot: Option<crate::workflow_run::WorkflowSlot>,
) -> Result<(JoinHandle<TaskReport>, String), String> {
    resume_held(shared, agent_id, text, frame, caller, None, slot)
}

/// [`resume_subagent`], with `held` kept until the resumed run ends.
pub(super) fn resume_subagent_holding(
    shared: &Arc<Shared>,
    agent_id: &str,
    text: String,
    frame: Option<crate::ratio::RunFrame>,
    caller: Option<&::ratio::frame::Scope>,
    held: impl Send + 'static,
) -> Result<(JoinHandle<TaskReport>, String), String> {
    resume_held(shared, agent_id, text, frame, caller, None, held)
}

/// [`resume_subagent`], as an escalation takeover when `takeover` names the profile that takes
/// the task over: its tools are narrowed to the profile's list (never widened) first.
pub(crate) fn resume_subagent_as(
    shared: &Arc<Shared>,
    agent_id: &str,
    text: String,
    frame: Option<crate::ratio::RunFrame>,
    caller: Option<&::ratio::frame::Scope>,
    takeover: Option<&imperium_extensions::AgentDef>,
) -> Result<(JoinHandle<TaskReport>, String), String> {
    resume_held(shared, agent_id, text, frame, caller, takeover, ())
}

fn resume_held(
    shared: &Arc<Shared>,
    agent_id: &str,
    text: String,
    frame: Option<crate::ratio::RunFrame>,
    caller: Option<&::ratio::frame::Scope>,
    takeover: Option<&imperium_extensions::AgentDef>,
    held: impl Send + 'static,
) -> Result<(JoinHandle<TaskReport>, String), String> {
    if text.trim().is_empty() {
        return Err("the follow-up must not be empty".into());
    }
    // One that worked under a review wake's permission limit is not continued without it.
    let capped = shared.workspace.permissions().is_capped();
    let before = shared.agents.claim(agent_id, capped)?;
    // A stop that left it behind no longer holds for the work it takes up now.
    shared.controls.reclaim(agent_id);
    // A writer goes back to its worktrees (kept for the session, and recorded for a restart);
    // one whose worktrees are gone is not resumed in the delegator's folders instead.
    let mut tree = None;
    // One whose pool worker was lost is taken back: it runs here from its kept conversation, a
    // writer from the work imported from that worker, never in the delegator's folders.
    let lost = shared
        .agents
        .pool_task(agent_id)
        .filter(|task| !task.peer.is_empty());
    if let Some(task) = &lost
        && let Err(error) = take_back(shared, agent_id, task)
    {
        shared.agents.release(agent_id, before.status);
        return Err(error);
    }
    if let Some(trees) = shared.workspace.writer_trees()
        && trees.is_writer(agent_id)
    {
        let found = trees.resume(agent_id).ok_or_else(|| {
            format!(
                "{agent_id} is a writer whose worktrees are gone, so it cannot be resumed (its \
                 branch keeps its committed work); start a new writer instead"
            )
        });
        let made = found.and_then(|start| {
            shared
                .workspace
                .with_writer_folders(&start)
                .map(|workspace| (workspace, start))
                .map_err(|error| format!("{agent_id}'s worktree: {error}"))
        });
        match made {
            Ok(made) => tree = Some(made),
            Err(error) => {
                shared.agents.release(agent_id, before.status);
                return Err(error);
            }
        }
    }
    let model = shared
        .agents
        .model(agent_id)
        .or_else(|| {
            shared
                .catalog
                .iter()
                .find(|entry| entry.model.spec == before.model)
                .map(|entry| entry.model.clone())
        })
        .or_else(|| shared.agents.model(ROOT_AGENT));
    // A task taken back runs a model of this computer, never the lost worker's.
    let model = match model {
        Some(model) if lost.is_some() && model.kind.starts_with("pool") => {
            here(shared, &model.model)
        }
        model => model,
    };
    let Some(model) = model else {
        shared.agents.release(agent_id, before.status);
        return Err("this computer has no model to run the subagent on".into());
    };
    // A harness subagent resumes on its harness, kept for the session; after a restart it is
    // gone, and the subagent is not resumed on the native loop instead.
    let ratio = lock(&shared.subagent_ratio).get(agent_id).cloned();
    if ratio.is_none()
        && let Some(harness) = shared.agents.harness(agent_id)
    {
        shared.agents.release(agent_id, before.status);
        return Err(format!(
            "{agent_id} ran the Ratio harness {harness}, which is not kept across a restart, so \
             it cannot be resumed; start a new subagent instead"
        ));
    }
    // A subagent on a hosted model is not continued on it once the session is local, unless
    // the user chose that model for its task.
    let kept_off = shared.keeps_agent_off(agent_id, &model.spec);
    let model = if kept_off
        && matches!(
            before.status,
            AgentStatus::Paused | AgentStatus::Interrupted
        ) {
        // A paused one goes on with the session's own local model instead.
        match shared.agents.model(ROOT_AGENT) {
            Some(local) if local.local => local,
            _ => {
                shared.agents.release(agent_id, before.status);
                return Err(format!(
                    "{agent_id} ran on the hosted model {}, and this session is local now, but \
                     has no local model to continue it on: start a new subagent",
                    model.spec
                ));
            }
        }
    } else if kept_off {
        shared.agents.release(agent_id, before.status);
        return Err(format!(
            "{agent_id} ran on the hosted model {}, and this session is local now, so it is not \
             continued: start a new subagent, or ask the user to switch the session's model",
            model.spec
        ));
    } else {
        model
    };
    // Only now that nothing else can refuse: the old worker's frames count no more.
    if let Some(mut task) = lost.clone() {
        task.peer.clear();
        task.epoch += 1;
        shared.agents.set_pool_task(agent_id, task);
    }
    let note = tree.as_ref().map(|(_, start)| writer_prompt(start));
    let mut agent = Agent::new_in(
        agent_id.to_string(),
        Arc::clone(shared),
        model,
        false,
        before.role.clone(),
        tree.as_ref().map_or_else(
            || shared.workspace.clone(),
            |(workspace, _)| workspace.clone(),
        ),
        note.as_deref(),
    );
    // A named agent resumes as itself: its instructions and its narrowed tools.
    if let Some(named) = shared.agents.named(agent_id) {
        agent = agent.with_named(named);
    }
    if tree.is_some() {
        agent = agent.writing();
    }
    if let Some(mut task) = lost.clone() {
        task.peer.clear();
        shared.agents.set_pool_task(agent_id, task);
    }
    if let Some(profile) = takeover {
        agent.apply_takeover(profile);
    }
    agent.ratio = ratio.map(|mut sub| {
        if let Some(caller) = caller {
            sub.parent = Arc::new(crate::ratio::scope_meet(&sub.parent, caller));
        }
        sub
    });
    agent.run_frame = frame;
    agent.restore(shared.agents.conversation(agent_id));
    // Labelled as its own journalled events and its delegator's say.
    agent.labelled = shared
        .emitter
        .with_history(|history| journalled_labels(history, &[agent_id, ROOT_AGENT]));
    shared
        .emitter
        .with_history(|history| agent.rebuild_loaded(history, agent.messages()));
    shared
        .emitter
        .with_history(|history| agent.restore_scope_fingerprints(history));
    agent.kind = shared.agents.kind(agent_id);
    // A message to a takeover that asked a question is its answer: it goes on as that takeover.
    // The text is a message like any other and changes no permission.
    let answered = takeover
        .is_none()
        .then(|| shared.escalation.answer(agent_id))
        .flatten();
    // After the labels are known: they decide which model a takeover may run on.
    if let Some(profile) = takeover.or(answered.as_ref()) {
        agent.apply_takeover(profile);
    }
    let spec = agent.model.spec.clone();
    if before.knowledge.is_some() {
        agent.can_ask = false;
        crate::knowledge::resumed(shared, agent_id);
    }
    let agent = agent.pausable();
    shared.emitter.emit(
        ROOT_AGENT,
        SessionEvent::TaskResumed {
            task_id: agent_id.to_string(),
            text: text.clone(),
            model: spec.clone(),
            at_ms: Some(imperium_api::time::unix_ms()),
        },
    );
    let text = match before.status {
        AgentStatus::Interrupted if lost.is_some() => worker_lost(&text),
        AgentStatus::Interrupted => format!(
            "<note>The daemon stopped while you were working on the previous message, so that \
             turn did not finish. Check what was already done, finish it, and then handle this \
             message.</note>\n\n{text}"
        ),
        AgentStatus::Paused => format!(
            "<note>You were paused while working on the previous message because the user \
             redirected the work. Check what was already done, then carry on as this message \
             says.</note>\n\n{text}"
        ),
        _ => text,
    };
    let end = Abandonment::of(&agent);
    let run = end.or(run_subagent(agent, text, None, true));
    let work = async move {
        let _held = held;
        run.await
    };
    Ok((tokio::spawn(work), spec))
}

/// Ends the lost worker's hold on the task: refused while it may still be running it. A
/// writer also gets its worktrees here.
fn take_back(shared: &Arc<Shared>, agent_id: &str, task: &PoolTask) -> Result<(), String> {
    let placer = shared
        .runtime
        .placer()
        .ok_or_else(|| format!("{agent_id} ran on a pool worker and this daemon has no pool"))?;
    let wait = placer.free_in(&task.lost());
    if !wait.is_zero() {
        return Err(format!(
            "the pool worker may still be running {agent_id}; resume it in {} s",
            wait.as_secs() + 1
        ));
    }
    if task.writer {
        adopt(shared, agent_id, &task.task_id)?;
    }
    placer.take_back(&task.lost())
}

/// The local model that takes over from a lost worker's: the same one if this computer has it,
/// else the session's when that is local.
fn here(shared: &Arc<Shared>, name: &str) -> Option<ResolvedModel> {
    shared
        .catalog
        .iter()
        .find(|entry| entry.model.local && entry.model.model == name)
        .map(|entry| entry.model.clone())
        .or_else(|| shared.agents.model(ROOT_AGENT).filter(|model| model.local))
}

/// Makes the worktrees of a writer whose pool worker was lost.
fn adopt(shared: &Arc<Shared>, agent_id: &str, task_id: &str) -> Result<(), String> {
    let none =
        || format!("nothing {agent_id} wrote on its worker was imported; start a new writer");
    let trees = shared.workspace.writer_trees().ok_or_else(none)?;
    if trees.is_writer(agent_id) {
        return Ok(());
    }
    // The import's ref is named by the task, which is the agent's own id.
    if task_id != agent_id {
        return Err(none());
    }
    let folders: Vec<std::path::PathBuf> = shared
        .workspace
        .roots()
        .into_iter()
        .map(std::path::Path::to_path_buf)
        .collect();
    trees
        .adopt_pool(agent_id, &folders)?
        .map(drop)
        .ok_or_else(none)
}

/// The message to a subagent whose pool worker was lost mid-turn.
fn worker_lost(text: &str) -> String {
    format!(
        "<note>The worker computer running you was lost, so that turn did not finish. You now \
         run on this computer. Check what was already done, finish it, and then handle this \
         message.</note>\n\n{text}"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_lost_worker_is_not_called_a_stopped_daemon() {
        let note = super::worker_lost("go on");
        assert!(note.contains("was lost") && !note.contains("daemon"));
        assert!(note.ends_with("go on"));
    }
}
