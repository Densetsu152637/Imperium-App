//! Running one review: sending it, waiting for its turn to end, and concluding it.

use crate::DaemonState;
use chrono::Local;
use imperium_api::time::unix_ms;
use imperium_protocol::agents::EnvironmentAgent;
use imperium_protocol::initiative::{Initiative, NoticeKind, SuggestionStatus};
use imperium_protocol::methods::EnvironmentInfo;
use imperium_protocol::session::{AgentStatus, ROOT_AGENT, StopCause};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

use super::limits::{ActiveTime, TICK, waiting};
use super::schedule::{Trigger, announce, due, effective_mode, gate, notice, user_active};
use super::{Outcome, Review, forge, prompt};

/// Runs one review with an agent now, if it may. The agent gets the review message in **plan
/// mode**, and for the length of the turn the launcher refuses every tool but [`REVIEW_TOOLS`]
/// (`start_session` only in `act` and within the limits). The restrictions, and the mode the
/// agent had, are undone by the watcher when the review's own turn ends ([`conclude`]), not when
/// this function stops waiting. At its deadline the turn is cancelled ([`watch_deadline`]).
///
/// An `Err` says why nothing ran (nothing is recorded then), how the turn failed, or why the
/// wait ended early.
pub(crate) async fn run_review(
    daemon: &Arc<DaemonState>,
    agent_id: &str,
    trigger: Trigger,
) -> Result<Outcome, String> {
    let began = unix_ms();
    let (env, agent, session) = admit(daemon, agent_id, trigger)?;
    let settings = daemon.settings();
    let tasks = tasks_for(daemon, &agent.id, trigger)?;
    let mode = effective_mode(daemon, &agent);
    let book = daemon.initiative();
    // Read before the review starts: the review itself runs no command and makes no request.
    let forge = if tasks.review {
        forge::gather(daemon, &env, &book.sources(&agent.id)).await
    } else {
        None
    };
    // The facts took a while: look again, right before the review begins.
    let session = gate(daemon, &env, &agent, trigger)?;
    let waiting = session.queue(None).is_ok_and(|queued| !queued.is_empty());
    let since = unix_ms().saturating_sub(began).saturating_add(1);
    if waiting || book.chatted_within(&agent.id, since) {
        return Err("you are talking to the agent; the review waits".into());
    }
    let (done, finished) = oneshot::channel();
    let message_id = imperium_engine::daemon_turn_id(&session.reserve_message_id());
    let review = Review {
        mode,
        max_suggestions: settings.initiative.max_suggestions,
        added: 0,
        digest_given: false,
        digest_attempted: tasks.digest,
        before: session.permission_mode(),
        session_id: session.id().to_string(),
        started: false,
        message: message_id.clone(),
        closing: false,
        reply: String::new(),
        done: Some(done),
    };
    if !book.begin_review(&agent.id, review) {
        return Err("a review is running".into());
    }
    // Written down, so a restart in the middle of the review cannot lift its restrictions.
    book.set_review_marker(&agent.id, Some(session.id()));
    let mut review_facts = facts(daemon, &env, &agent, &settings);
    if let Some(forge) = forge {
        book.set_forge_refs(&agent.id, forge.refs);
        review_facts.forge = forge.block;
    }
    announce(daemon, &agent.id);

    let message = prompt::render(&review_facts, mode, tasks);
    // Subagents that exist now are not the review's to cancel.
    let before: HashSet<String> = session
        .agents()
        .into_iter()
        .map(|agent| agent.agent_id)
        .collect();
    send_review(daemon, &session, &agent.id, message_id.clone(), message)?;
    let timeout = Duration::from_secs(settings.initiative.review_timeout_s.max(1));
    // The deadline is the review's own: it holds whether or not anyone still waits.
    tokio::spawn(watch_deadline(
        Arc::clone(daemon),
        Arc::clone(&session),
        agent.id.clone(),
        message_id,
        timeout,
        before,
    ));
    wait_for_review(daemon, &session, &env.id, &agent.id, trigger, finished).await
}

/// The agent, its environment and its session when a review may run now: the agent exists, the
/// gate lets it, and its budget allows another turn.
fn admit(
    daemon: &Arc<DaemonState>,
    agent_id: &str,
    trigger: Trigger,
) -> Result<
    (
        EnvironmentInfo,
        EnvironmentAgent,
        Arc<imperium_engine::Session>,
    ),
    String,
> {
    let (env, agent) = daemon
        .environments()
        .find_agent_anywhere(agent_id)
        .ok_or_else(|| "no such agent".to_string())?;
    if crate::agent_store::is_paused(daemon.data_dir(), &agent.id) {
        return Err("the agent is paused".to_string());
    }
    let session = gate(daemon, &env, &agent, trigger)?;
    if let Err(stop) = crate::budgets::check(daemon, session.id(), false) {
        return Err(stop.message);
    }
    Ok((env, agent, session))
}

/// What is due for the agent, and for a review a person asked for the review itself, whatever
/// its timetable says. `Err` when nothing is due.
fn tasks_for(
    daemon: &DaemonState,
    agent_id: &str,
    trigger: Trigger,
) -> Result<prompt::Tasks, String> {
    let now = unix_ms();
    let mut tasks = due(daemon, agent_id, now);
    if trigger == Trigger::User {
        tasks.review = true;
    }
    if !tasks.review && !tasks.digest {
        return Err("nothing is due".into());
    }
    Ok(tasks)
}

/// Sends the review message. Every review is in plan mode: it reads and records, and changes
/// nothing, whatever the user's rules and approvals allow elsewhere. A session that is gone
/// concludes the review with an error.
fn send_review(
    daemon: &Arc<DaemonState>,
    session: &Arc<imperium_engine::Session>,
    agent_id: &str,
    message_id: String,
    message: String,
) -> Result<(), String> {
    // The review's limits live in memory alone, so a restart lifts them: its turn must be cut
    // off by a restart, never kept on disk and continued in the user's mode.
    session.keep_turns(false);
    set_review_mode(daemon, session, imperium_api::PermissionMode::Plan);
    daemon.initiative().set_review_sent(agent_id, &message);
    // A review reads outside text (documents, forge items): later turns only propose notes.
    crate::agent_store::notes::taint(daemon.data_dir(), agent_id, session.id());
    if session.send_unattended_as(message_id, message).is_err() {
        conclude(daemon, agent_id, Err("the agent's session closed".into()));
        return Err("the agent's session closed".into());
    }
    Ok(())
}

/// Sets the session's permission mode for the review (or puts the user's back), in memory only:
/// nothing is written to the session's record, so a restart can never leave the agent in the
/// review's mode. Clients are told.
pub(super) fn set_review_mode(
    daemon: &Arc<DaemonState>,
    session: &Arc<imperium_engine::Session>,
    mode: imperium_api::PermissionMode,
) {
    session.set_permission_mode(mode);
    daemon.announce(
        imperium_protocol::methods::SESSION_UPDATED,
        daemon.summary(session),
    );
}

/// Waits for the review to end, or for the user to become active.
async fn wait_for_review(
    daemon: &Arc<DaemonState>,
    session: &Arc<imperium_engine::Session>,
    environment_id: &str,
    agent_id: &str,
    trigger: Trigger,
    mut finished: oneshot::Receiver<Result<Outcome, String>>,
) -> Result<Outcome, String> {
    let mut look = tokio::time::interval(Duration::from_secs(2));
    loop {
        tokio::select! {
            result = &mut finished => {
                return result.unwrap_or_else(|_| Err("the review ended without a result".into()));
            }
            _ = look.tick() => {
                let book = daemon.initiative();
                if trigger == Trigger::Schedule && book.review_started(agent_id) {
                    let queued = session.queue(None).is_ok_and(|queued| !queued.is_empty());
                    if queued || user_active(daemon, environment_id) {
                        return Err("you became active in the environment; the review finishes in the background and your messages wait behind it".into());
                    }
                }
            }
        }
    }
}

/// Cancels the review once it has been at work for `timeout`, or initiative was turned off.
/// The restrictions are lifted only after its turn and every subagent it started have ended.
async fn watch_deadline(
    daemon: Arc<DaemonState>,
    session: Arc<imperium_engine::Session>,
    agent_id: String,
    message_id: String,
    timeout: Duration,
    before: HashSet<String>,
) {
    let mut active = ActiveTime::default();
    let mut last = Instant::now();
    let cause = loop {
        tokio::time::sleep(TICK).await;
        if !daemon.initiative().is_review_of(&agent_id, &message_id) {
            return;
        }
        let current = daemon.environments().find_agent_anywhere(&agent_id);
        if current.is_none_or(|(_, agent)| agent.initiative == Initiative::Off) {
            break StopCause::Disabled;
        }
        let now = Instant::now();
        if active.tick(now - last, waiting(&session), timeout) {
            break StopCause::Timeout;
        }
        last = now;
    };
    if !daemon.initiative().close_review(&agent_id, &message_id) {
        return;
    }
    if session.turn_message().as_deref() == Some(message_id.as_str()) {
        let _ = session.cancel_turn(cause).await;
        loop {
            let running: Vec<String> = session
                .agents()
                .into_iter()
                .filter(|agent| {
                    agent.agent_id != ROOT_AGENT
                        && !before.contains(&agent.agent_id)
                        && matches!(agent.status, AgentStatus::Running | AgentStatus::Paused)
                })
                .map(|agent| agent.agent_id)
                .collect();
            if running.is_empty() {
                break;
            }
            for id in running {
                let _ = session.cancel_agent(&id);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    } else {
        // Still waiting behind another turn, which goes on untouched.
        let _ = session.remove_queued(None, &message_id);
    }
    if cause == StopCause::Disabled {
        conclude(
            &daemon,
            &agent_id,
            Err("initiative was turned off during the review, so it was cancelled".into()),
        );
        return;
    }
    let seconds = timeout.as_secs();
    let first = daemon.initiative().note_timeout(&agent_id) == 1;
    conclude(
        &daemon,
        &agent_id,
        Err(format!(
            "the review timed out after {seconds} s of work and was cancelled"
        )),
    );
    // One notice for a run of timeouts.
    if first && let Some((env, agent)) = daemon.environments().find_agent_anywhere(&agent_id) {
        notice(
            &daemon,
            &env,
            &agent,
            NoticeKind::ReviewFailed,
            format!("{}'s review failed", agent.name),
            format!(
                "It ran over its limit of {seconds} s. Set a longer limit \
                 (initiative.review_timeout_s) or choose another model for the agent."
            ),
            None,
        );
    }
}

/// Ends the review whose turn ended: puts the agent's permission mode back (on the session the
/// review set it on), records how it went, tells the user, and tells whoever waits.
pub(super) fn conclude(daemon: &Arc<DaemonState>, agent_id: &str, result: Result<(), String>) {
    conclude_review(daemon, agent_id, result, true);
}

/// [`conclude`]; `clear_marker` is false when the session went away rather than the turn ended
/// (the review may have to be picked up again where the session comes back).
pub(super) fn conclude_review(
    daemon: &Arc<DaemonState>,
    agent_id: &str,
    result: Result<(), String>,
    clear_marker: bool,
) {
    let book = daemon.initiative();
    let Some(mut review) = book.take_review(agent_id) else {
        return;
    };
    if clear_marker {
        book.set_review_marker(agent_id, None);
    }
    if let Some(session) = daemon.project_agents().agent(agent_id)
        && session.id() == review.session_id
    {
        if session.permission_mode() == imperium_api::PermissionMode::Plan {
            set_review_mode(daemon, &session, review.before);
        }
        // The review is over: the agent's own turns are kept across a restart again.
        session.keep_turns(true);
    }
    let (reply, error) = match result {
        Ok(()) => (std::mem::take(&mut review.reply).trim().to_string(), None),
        Err(message) => (String::new(), Some(message)),
    };
    // A deleted agent leaves nothing behind.
    if let Some((env, agent)) = daemon.environments().find_agent_anywhere(agent_id) {
        // A failed review waits out the interval like a finished one, so it does not retry in
        // a loop.
        book.finish_review(agent_id, unix_ms(), review.digest_attempted, error.clone());
        announce(daemon, agent_id);
        tell_the_user(daemon, &env, &agent, &review);
    }
    answer_waiter(&mut review, reply, error);
}

/// Tells the user what a review left: its suggestions and its reminder of the work left.
fn tell_the_user(
    daemon: &Arc<DaemonState>,
    env: &EnvironmentInfo,
    agent: &EnvironmentAgent,
    review: &Review,
) {
    let book = daemon.initiative();
    let agent_id = agent.id.as_str();
    if review.added > 0 {
        notice(
            daemon,
            env,
            agent,
            NoticeKind::Suggestions,
            format!("{} has {} suggestion(s)", agent.name, review.added),
            format!("Open {} to start one.", env.name),
            None,
        );
    }
    if review.digest_given {
        let summary = book
            .snapshot(agent_id)
            .digest
            .map(|digest| digest.summary)
            .unwrap_or_default();
        notice(
            daemon,
            env,
            agent,
            NoticeKind::Digest,
            format!("Work left in {}", env.name),
            summary,
            None,
        );
    }
}

/// Tells whoever waits for the review how it ended.
fn answer_waiter(review: &mut Review, reply: String, error: Option<String>) {
    if let Some(done) = review.done.take() {
        let _ = done.send(match error {
            Some(message) => Err(message),
            None => Ok(Outcome {
                suggestions: review.added,
                digest: review.digest_given,
                reply,
            }),
        });
    }
}

/// The environment's latest sessions as one line each, newest first, at most twelve.
fn recent_sessions(
    daemon: &Arc<DaemonState>,
    env: &EnvironmentInfo,
    agent_id: &str,
    now: u64,
) -> Vec<String> {
    let mut sessions: Vec<(u64, String)> = Vec::new();
    for session in daemon.sessions() {
        let summary = daemon.summary(&session);
        if summary.environment_id.as_deref() != Some(env.id.as_str()) || summary.persistent {
            continue;
        }
        let active = daemon
            .session_activity_ms(session.id())
            .unwrap_or_else(|| summary.created_at.unwrap_or(0));
        let by = match &summary.started_by {
            Some(by) if by.agent_id == agent_id => ", started by you",
            Some(_) => ", started by an agent",
            None => "",
        };
        sessions.push((
            active,
            format!(
                "\"{}\" ({:?}, {}{by}; id {})",
                imperium_api::truncate_chars(summary.title.trim(), 80),
                summary.status,
                ago(now, active),
                summary.session_id,
            ),
        ));
    }
    sessions.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    sessions.truncate(12);
    sessions.into_iter().map(|(_, line)| line).collect()
}

/// What the daemon tells the agent about its environment.
pub(super) fn facts(
    daemon: &Arc<DaemonState>,
    env: &EnvironmentInfo,
    agent: &EnvironmentAgent,
    settings: &imperium_config::Settings,
) -> prompt::Facts {
    let book = daemon.initiative();
    let data = book.snapshot(&agent.id);
    let now = unix_ms();
    let sessions = recent_sessions(daemon, env, &agent.id, now);
    let titles = |status: &dyn Fn(SuggestionStatus) -> bool| -> Vec<String> {
        data.suggestions
            .iter()
            .filter(|s| status(s.status))
            .map(|s| s.title.clone())
            .collect()
    };
    let local = Local::now();
    prompt::Facts {
        environment: env.name.clone(),
        agent: agent.name.clone(),
        folders: env.folders.clone(),
        when: local.format("%A %Y-%m-%d %H:%M").to_string(),
        sessions,
        open: titles(&|s| s == SuggestionStatus::Open),
        closed: titles(&|s| s != SuggestionStatus::Open),
        last_digest: data.digest.map(|digest| digest.summary),
        running: book.running(&agent.id),
        max_concurrent: settings.initiative.max_concurrent,
        started_today: book.started_today(&agent.id),
        max_per_day: settings.initiative.max_sessions_per_day,
        max_suggestions: settings.initiative.max_suggestions,
        forge: None,
    }
}

/// How long ago `then` was, in words.
pub(super) fn ago(now: u64, then: u64) -> String {
    let minutes = now.saturating_sub(then) / 60_000;
    match minutes {
        0..=1 => "just now".to_string(),
        2..=119 => format!("{minutes} min ago"),
        120..=2879 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}
