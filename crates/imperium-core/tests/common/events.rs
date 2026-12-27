use std::sync::Arc;
use std::time::Duration;

use imperium_core::DaemonState;
use imperium_engine::Session;
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use tokio::sync::broadcast;

/// Send a prompt and collect every tool result until the turn finishes.
pub(crate) async fn tool_results(session: &Session, prompt: &str) -> Vec<(bool, String)> {
    let mut events = session.subscribe();
    session.send(prompt.into()).unwrap();
    collect_tool_results(&mut events).await
}

/// Collect tool results from a subscribed turn without taking ownership of the subscription.
pub(crate) async fn collect_tool_results(
    events: &mut broadcast::Receiver<AgentEvent>,
) -> Vec<(bool, String)> {
    let mut results = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::ToolFinished { ok, output, .. } => results.push((ok, output)),
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends within 30 s");
    results
}

/// Send a prompt and wait at most 60 seconds for the turn to finish.
pub(crate) async fn finish_turn(session: &Session, prompt: &str) {
    let mut events = session.subscribe();
    session.send(prompt.into()).unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends");
    // The end of the turn is announced before the turn is saved and lets go of its message;
    // until then the session is not one that may be moved.
    tokio::time::timeout(Duration::from_secs(60), async {
        while session.turn_message().is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the turn is over");
}

/// Read the session’s event history once the root has finished the requested number of turns.
pub(crate) async fn after_turns(
    state: &Arc<DaemonState>,
    id: &str,
    turns: usize,
) -> Vec<AgentEvent> {
    for _ in 0..600 {
        if let Some(session) = state.session(id) {
            let (history, _) = session.subscribe_with_history();
            let done = history
                .iter()
                .filter(|event| {
                    event.agent_id == ROOT_AGENT
                        && matches!(
                            event.event,
                            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
                        )
                })
                .count();
            if done >= turns {
                return history;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("session {id} did not finish {turns} turns");
}

/// Read what the root said, grouped by turn.
pub(crate) fn replies(history: &[AgentEvent]) -> Vec<String> {
    let mut said = Vec::new();
    for event in history.iter().filter(|event| event.agent_id == ROOT_AGENT) {
        match &event.event {
            SessionEvent::TurnStarted { .. } => said.push(String::new()),
            SessionEvent::TextDelta { text } => {
                if let Some(last) = said.last_mut() {
                    last.push_str(text);
                }
            }
            _ => {}
        }
    }
    said
}
