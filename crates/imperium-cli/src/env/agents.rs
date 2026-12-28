//! `imperium env agent`: status, send, pause, resume, restart, fresh, restore and notes. The daemon
//! decides who may call what; agent text is made safe for the terminal before it is printed.

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;

use anyhow::{Context, bail};
use imperium_cli::client::{Client, ClientError};
use imperium_protocol::agents::{
    AgentActivityParams, AgentFreshConversationParams, AgentNoteWriteParams, EnvironmentAgent,
    EnvironmentAgentActivity, EnvironmentAgentFreshConversation, EnvironmentAgentList,
    EnvironmentAgentListParams, EnvironmentAgentNoteWrite, EnvironmentAgentNotes,
    EnvironmentAgentNotesClear, EnvironmentAgentPause, EnvironmentAgentRef,
    EnvironmentAgentRestart, EnvironmentAgentRestore, EnvironmentAgentResume, PersistentAgentState,
    PersistentAgentStatus,
};
use imperium_protocol::jsonrpc::codes;
use imperium_protocol::methods::{
    Method, SessionSend, SessionSendParams, SessionSubscribe, SessionSubscribeParams,
};
use imperium_protocol::session::{ROOT_AGENT, SESSION_EVENT, SessionEvent, SessionEventParams};

use super::{resolve, resolve_agent};
use crate::initiative::plain;
use crate::rpc::{block_on, connect};

/// A call, with a daemon that does not know the method named as one to restart.
async fn call<M: Method>(client: &mut Client, params: M::Params) -> anyhow::Result<M::Result> {
    client.call::<M>(params).await.map_err(explain)
}

fn explain(error: ClientError) -> anyhow::Error {
    match error {
        ClientError::Rpc(error) if error.code == codes::METHOD_NOT_FOUND => anyhow::anyhow!(
            "the running daemon is older than this command; restart the daemon and try again"
        ),
        other => other.into(),
    }
}

/// The environment and the live agent a command names.
async fn target(
    client: &mut Client,
    env: &str,
    agent: &str,
) -> anyhow::Result<(String, EnvironmentAgent)> {
    let environment_id = resolve(client, env).await?.id;
    let agent = resolve_agent(client, &environment_id, agent).await?;
    Ok((environment_id, agent))
}

fn reference(environment_id: &str, agent_id: &str) -> EnvironmentAgentRef {
    EnvironmentAgentRef {
        environment_id: environment_id.to_string(),
        agent_id: agent_id.to_string(),
    }
}

fn state_name(state: PersistentAgentState) -> &'static str {
    match state {
        PersistentAgentState::NotRunning => "not_started",
        PersistentAgentState::Idle => "idle",
        PersistentAgentState::Working => "working",
        PersistentAgentState::Queued => "waiting",
        PersistentAgentState::WaitingForYou => "waiting_for_you",
        PersistentAgentState::Paused => "paused",
        PersistentAgentState::Blocked => "blocked",
        PersistentAgentState::ContextBlocked => "context_blocked",
        PersistentAgentState::BudgetStopped => "budget_stopped",
    }
}

/// Whether `status` exits non-zero: the agent cannot work until something is changed.
fn is_stuck(state: PersistentAgentState) -> bool {
    matches!(
        state,
        PersistentAgentState::NotRunning
            | PersistentAgentState::Blocked
            | PersistentAgentState::ContextBlocked
            | PersistentAgentState::BudgetStopped
    )
}

/// Whether a message sent now waits instead of running.
fn is_held(state: PersistentAgentState) -> bool {
    matches!(
        state,
        PersistentAgentState::Paused
            | PersistentAgentState::Queued
            | PersistentAgentState::BudgetStopped
            | PersistentAgentState::ContextBlocked
    )
}

/// "idle", or "blocked: why".
fn status_line(status: Option<&PersistentAgentStatus>) -> String {
    let Some(status) = status else {
        return "unknown".to_string();
    };
    match &status.reason {
        Some(reason) => format!("{}: {}", state_name(status.state), plain(reason)),
        None => state_name(status.state).to_string(),
    }
}

fn ago(at_ms: u64, now_ms: u64) -> String {
    let seconds = now_ms.saturating_sub(at_ms) / 1000;
    match seconds {
        0..60 => "just now".to_string(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} days ago", seconds / 86400),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// When the agent's newest activity entry was; none when it has none or it cannot be read.
pub(super) async fn last_activity(
    client: &mut Client,
    environment_id: &str,
    agent_id: &str,
) -> Option<u64> {
    let params = AgentActivityParams {
        environment_id: environment_id.to_string(),
        agent_id: agent_id.to_string(),
        after_ms: None,
        limit: None,
    };
    let result = client.call::<EnvironmentAgentActivity>(params).await.ok()?;
    result.entries.iter().map(|entry| entry.at_ms).max()
}

/// The status, model and last-activity lines under an agent in `list`.
pub(super) fn describe_state(agent: &EnvironmentAgent, last: Option<u64>) -> String {
    format!(
        "    status: {}\n    model: {}\n    last activity: {}\n",
        status_line(agent.status.as_ref()),
        agent.model.as_deref().map_or("default".to_string(), plain),
        last.map_or("none".to_string(), |at| ago(at, now_ms())),
    )
}

/// Asks before deleting; without a terminal to ask on, only `--yes` deletes.
pub(super) fn confirm_delete(name: &str, yes: bool) -> anyhow::Result<()> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        bail!("deleting an agent needs --yes when there is no terminal to ask on");
    }
    print!("Delete the agent {}? [y/N] ", plain(name));
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !said_yes(&answer) {
        bail!("kept");
    }
    Ok(())
}

fn said_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

pub(crate) fn status(env: String, agent: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let (_, agent) = target(&mut client, &env, &agent).await?;
        let line = status_line(agent.status.as_ref());
        println!("{}  {line}", plain(&agent.name));
        match agent.status {
            Some(status) if is_stuck(status.state) => bail!("the agent is {line}"),
            Some(_) => Ok(()),
            None => bail!("the daemon reports no status; restart the daemon"),
        }
    })
}

/// The status after a change.
async fn print_status(client: &mut Client, environment_id: &str, id: &str) -> anyhow::Result<()> {
    let agent = resolve_agent(client, environment_id, id).await?;
    println!(
        "{}  {}",
        plain(&agent.name),
        status_line(agent.status.as_ref())
    );
    Ok(())
}

pub(crate) fn pause(env: String, agent: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let (environment_id, agent) = target(&mut client, &env, &agent).await?;
        let params = reference(&environment_id, &agent.id);
        let result = call::<EnvironmentAgentPause>(&mut client, params).await?;
        for line in &result.stopped {
            println!("stopped: {}", plain(line));
        }
        print_status(&mut client, &environment_id, &agent.id).await
    })
}

/// Resume, restart: one call on the agent, then its status.
fn change<M>(env: String, agent: String) -> anyhow::Result<()>
where
    M: Method<Params = EnvironmentAgentRef>,
{
    block_on(async {
        let (mut client, _) = connect().await?;
        let (environment_id, agent) = target(&mut client, &env, &agent).await?;
        let params = reference(&environment_id, &agent.id);
        call::<M>(&mut client, params).await?;
        print_status(&mut client, &environment_id, &agent.id).await
    })
}

pub(crate) fn resume(env: String, agent: String) -> anyhow::Result<()> {
    change::<EnvironmentAgentResume>(env, agent)
}

pub(crate) fn restart(env: String, agent: String) -> anyhow::Result<()> {
    change::<EnvironmentAgentRestart>(env, agent)
}

pub(crate) fn fresh(env: String, agent: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let (environment_id, agent) = target(&mut client, &env, &agent).await?;
        let params = AgentFreshConversationParams {
            environment_id: environment_id.clone(),
            agent_id: agent.id.clone(),
            clear_notes: false,
        };
        call::<EnvironmentAgentFreshConversation>(&mut client, params).await?;
        println!("Started a fresh conversation. The notes are kept.");
        print_status(&mut client, &environment_id, &agent.id).await
    })
}

/// The deleted agent `name_or_id` names; a live agent of the same name is not one.
fn pick_deleted<'a>(
    agents: &'a [EnvironmentAgent],
    name_or_id: &str,
) -> Option<&'a EnvironmentAgent> {
    let mut deleted = agents.iter().filter(|agent| agent.deleted_at.is_some());
    deleted.find(|agent| agent.id == name_or_id || agent.name.eq_ignore_ascii_case(name_or_id))
}

pub(crate) fn restore(env: String, agent: Option<String>) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let environment_id = resolve(&mut client, &env).await?.id;
        let params = EnvironmentAgentListParams {
            environment_id: environment_id.clone(),
            include_deleted: true,
        };
        let listed = call::<EnvironmentAgentList>(&mut client, params)
            .await?
            .agents;
        let Some(wanted) = agent else {
            for agent in listed.iter().filter(|agent| agent.deleted_at.is_some()) {
                println!("{}  {}", plain(&agent.id), plain(&agent.name));
            }
            return Ok(());
        };
        let found = pick_deleted(&listed, &wanted).with_context(|| {
            format!("no deleted agent {wanted:?}; see imperium env agent restore <env>")
        })?;
        let params = reference(&environment_id, &found.id);
        call::<EnvironmentAgentRestore>(&mut client, params).await?;
        print_status(&mut client, &environment_id, &found.id).await
    })
}

pub(crate) fn notes_show(env: String, agent: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let (environment_id, agent) = target(&mut client, &env, &agent).await?;
        let params = reference(&environment_id, &agent.id);
        let notes = call::<EnvironmentAgentNotes>(&mut client, params).await?;
        if notes.entries.is_empty() {
            println!("No notes.");
        }
        for note in notes.entries {
            let by = note
                .turn
                .map_or("you".to_string(), |turn| format!("turn {}", plain(&turn)));
            println!(
                "{}  changed {} by {by}",
                plain(&note.id),
                ago(note.written_at, now_ms())
            );
            for line in note.text.lines() {
                println!("    {}", plain(line));
            }
        }
        Ok(())
    })
}

pub(crate) fn notes_edit(
    env: String,
    agent: String,
    text: Option<String>,
    file: Option<PathBuf>,
    entry: Option<String>,
) -> anyhow::Result<()> {
    let text = match (text, file) {
        (Some(text), _) => text,
        (None, Some(file)) => std::fs::read_to_string(&file)
            .with_context(|| format!("could not read {}", file.display()))?,
        (None, None) => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            text
        }
    };
    // Empty text removes an entry, which is not what an empty file or pipe means.
    if text.trim().is_empty() {
        bail!("the note is empty");
    }
    block_on(async {
        let (mut client, _) = connect().await?;
        let (environment_id, agent) = target(&mut client, &env, &agent).await?;
        let params = AgentNoteWriteParams {
            environment_id,
            agent_id: agent.id,
            entry_id: entry,
            text: text.trim_end().to_string(),
        };
        call::<EnvironmentAgentNoteWrite>(&mut client, params).await?;
        println!("Saved.");
        Ok(())
    })
}

pub(crate) fn notes_clear(env: String, agent: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let (environment_id, agent) = target(&mut client, &env, &agent).await?;
        let params = reference(&environment_id, &agent.id);
        call::<EnvironmentAgentNotesClear>(&mut client, params).await?;
        println!("Notes cleared.");
        Ok(())
    })
}

/// How following a sent message ends.
#[derive(Debug, PartialEq)]
enum Followed {
    Answer(String),
    Held(String),
    /// Waits for the user, or failed.
    Stopped(String),
}

/// The turn of one sent message, event by event.
struct Follow<'a> {
    sent: &'a str,
    started: bool,
    answer: String,
}

impl Follow<'_> {
    fn event(&mut self, event: SessionEvent) -> Option<Followed> {
        match event {
            SessionEvent::TurnStarted { text, .. } if text == self.sent => self.started = true,
            // A waiting request holds the sent message too, whichever turn asked.
            SessionEvent::PermissionRequested { tool, .. } => {
                return Some(Followed::Stopped(format!(
                    "the turn waits for your permission ({}); answer it in the app or with imperium approvals",
                    plain(&tool)
                )));
            }
            SessionEvent::QuestionsAsked { .. } => {
                return Some(Followed::Stopped(
                    "the turn waits for your answer; answer it in the app".to_string(),
                ));
            }
            SessionEvent::Paused { reason, .. } => return Some(Followed::Held(plain(&reason))),
            SessionEvent::TextDelta { text, .. } if self.started => self.answer.push_str(&text),
            // What came before a tool call is not the final answer.
            SessionEvent::ToolStarted { .. } if self.started => self.answer.clear(),
            SessionEvent::TurnCompleted { .. } if self.started => {
                return Some(Followed::Answer(std::mem::take(&mut self.answer)));
            }
            SessionEvent::TurnFailed { message, .. } if self.started => {
                return Some(Followed::Stopped(plain(&message)));
            }
            _ => {}
        }
        None
    }
}

pub(crate) fn send(env: String, agent: String, text: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let (_, agent) = target(&mut client, &env, &agent).await?;
        let Some(session_id) = agent.session_id.clone() else {
            bail!(
                "the agent has no session: {}",
                status_line(agent.status.as_ref())
            );
        };
        let held = agent.status.as_ref().filter(|status| is_held(status.state));
        let subscribe = SessionSubscribeParams {
            session_id: session_id.clone(),
            after: Some(u64::MAX),
        };
        if held.is_none() {
            call::<SessionSubscribe>(&mut client, subscribe).await?;
        }
        let params = SessionSendParams {
            session_id: session_id.clone(),
            text: text.clone(),
            mode: None,
            agent_id: None,
            confirm_budget: None,
            attachments: Vec::new(),
            typed: true,
        };
        call::<SessionSend>(&mut client, params).await?;
        if held.is_some() {
            println!("held: {}", status_line(held));
            return Ok(());
        }
        let mut follow = Follow {
            sent: &text,
            started: false,
            answer: String::new(),
        };
        loop {
            let notification = client.next_notification().await?;
            if notification.method != SESSION_EVENT {
                continue;
            }
            // A newer daemon may send an event this client does not know.
            let Ok(params) = serde_json::from_value::<SessionEventParams>(notification.params)
            else {
                continue;
            };
            if params.session_id != session_id || params.agent_event.agent_id != ROOT_AGENT {
                continue;
            }
            match follow.event(params.agent_event.event) {
                Some(Followed::Answer(answer)) => {
                    for line in answer.lines() {
                        println!("{}", plain(line));
                    }
                    return Ok(());
                }
                Some(Followed::Held(state)) => {
                    println!("held: {state}");
                    return Ok(());
                }
                Some(Followed::Stopped(why)) => bail!(why),
                None => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(value: serde_json::Value) -> SessionEvent {
        serde_json::from_value(value).expect("an event")
    }

    #[test]
    fn status_exits_nonzero_only_for_a_stuck_agent() {
        use PersistentAgentState as S;
        for state in [S::Idle, S::Working, S::Queued, S::WaitingForYou, S::Paused] {
            assert!(!is_stuck(state), "{state:?}");
        }
        assert!(is_stuck(S::Blocked) && is_stuck(S::NotRunning));
    }

    #[test]
    fn send_prints_the_final_answer_of_its_own_turn() {
        let mut follow = Follow {
            sent: "hi",
            started: false,
            answer: String::new(),
        };
        let other = json!({"type": "text_delta", "text": "earlier"});
        assert_eq!(follow.event(event(other)), None);
        follow.event(event(json!({"type": "turn_started", "text": "hi"})));
        follow.event(event(json!({"type": "text_delta", "text": "done"})));
        assert_eq!(follow.answer, "done");
    }

    #[test]
    fn send_stops_on_a_permission_request() {
        let mut follow = Follow {
            sent: "hi",
            started: true,
            answer: String::new(),
        };
        let asked = json!({"type": "permission_requested", "request_id": 1, "tool": "run_command", "summary": "x"});
        assert!(matches!(
            follow.event(event(asked)),
            Some(Followed::Stopped(_))
        ));
    }

    #[test]
    fn a_daemon_without_the_method_is_named_as_one_to_restart() {
        let error = imperium_protocol::jsonrpc::ErrorObject::new(codes::METHOD_NOT_FOUND, "no");
        assert!(
            explain(ClientError::Rpc(error))
                .to_string()
                .contains("restart the daemon")
        );
    }

    #[test]
    fn restore_finds_only_deleted_agents_by_name_or_id() {
        let agent = |id: &str, deleted: Option<u64>| -> EnvironmentAgent {
            serde_json::from_value(
                json!({"id": id, "name": "Helper", "role": "", "session_id": null,
                "initiative": "off", "permissions": {}, "deleted_at": deleted}),
            )
            .expect("an agent")
        };
        let agents = [agent("live", None), agent("gone", Some(1))];
        assert_eq!(
            pick_deleted(&agents, "helper").map(|a| a.id.as_str()),
            Some("gone")
        );
        assert!(pick_deleted(&agents, "live").is_none());
    }

    #[test]
    fn list_shows_status_reason_model_and_last_activity() {
        let agent: EnvironmentAgent =
            serde_json::from_value(json!({"id": "a", "name": "n", "role": "",
            "session_id": null, "initiative": "off", "permissions": {}, "model": "fast",
            "status": {"state": "blocked", "reason": "no key"}}))
            .expect("an agent");
        let lines = describe_state(&agent, Some(now_ms()));
        for part in ["blocked: no key", "model: fast", "last activity: just now"] {
            assert!(lines.contains(part), "{lines}");
        }
        assert!(said_yes("y\n") && !said_yes("\n"));
    }
}
