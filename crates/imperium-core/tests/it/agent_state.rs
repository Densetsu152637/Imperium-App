//! `session.agents` and `session.agent_resume`: a finished subagent is listed as idle and
//! resumable, takes a follow-up from the user, keeps its state in the session's folder, and that
//! state is deleted with the session.

use crate::common::config::fake_daemon as daemon;
use crate::common::rpc::error_code;

use std::sync::Arc;
use std::time::Duration;

use imperium_core::Connection;
use imperium_protocol::jsonrpc::{Outcome, Response, codes};
use imperium_protocol::methods::{
    SessionAgentKnowledgeResult, SessionAgentResumeResult, SessionAgentsResult,
};
use imperium_protocol::session::{AgentEvent, AgentStatus, SessionEvent};
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// Root: `delegate` spawns a subagent, a spawn result awaits it, its report ends the turn.
/// Subagent: answers `sub: <message>`.
async fn serve() -> String {
    crate::common::http::serve_completions(|axum::Json(body): axum::Json<Value>| async move {
        let messages = body["messages"].as_array().cloned().unwrap_or_default();
        let subagent = messages[0]["content"]
            .as_str()
            .is_some_and(|system| system.starts_with("You are an Imperium subagent"));
        let last = messages.last().cloned().unwrap_or_default();
        let said = last["content"].as_str().unwrap_or_default().to_string();
        let tool = |id: &str, name: &str, arguments: Value| {
            json!({"tool_calls": [{"index": 0, "id": id,
                    "function": {"name": name, "arguments": arguments.to_string()}}]})
        };
        let delta = if subagent {
            json!({"content": format!("sub: {said}")})
        } else if said == "delegate" {
            tool("spawn", "spawn_agent", json!({"brief": "look around"}))
        } else if said.starts_with("started ") {
            tool("await", "await_tasks", json!({}))
        } else {
            json!({"content": "ok"})
        };
        let chunk = json!({"choices": [{"delta": delta}]});
        (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
    })
    .await
}

fn call(connection: &mut Connection, method: &str, params: Value) -> Response {
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    connection
        .handle_text(&frame.to_string())
        .response
        .expect("an immediate reply")
}

fn result<T: serde::de::DeserializeOwned>(response: Response) -> T {
    match response.outcome {
        Outcome::Result(value) => serde_json::from_value(value).unwrap(),
        Outcome::Error(error) => panic!("{error:?}"),
    }
}

async fn until(
    events: &mut broadcast::Receiver<AgentEvent>,
    agent: &str,
    wanted: impl Fn(&SessionEvent) -> bool,
) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .expect("an event within 15 s")
            .unwrap();
        if event.agent_id == agent && wanted(&event.event) {
            return;
        }
    }
}

#[tokio::test]
async fn subagents_are_listed_resumed_and_deleted_with_the_session() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let session_id = session.id().to_string();
    let mut events = session.subscribe();
    let mut connection = Connection::new(Arc::clone(&state)).as_desktop_app_for_tests();
    let handshake = json!({"client": {"name": "test", "version": "0"},
                           "protocol": {"major": 0, "minor": 2}});
    let _: Value = result(call(&mut connection, "system.handshake", handshake));

    session.send("delegate".into()).unwrap();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::TurnCompleted { .. })
    })
    .await;

    let listed: SessionAgentsResult = result(call(
        &mut connection,
        "session.agents",
        json!({"session_id": session_id}),
    ));
    let ids: Vec<&str> = listed
        .agents
        .iter()
        .map(|agent| agent.agent_id.as_str())
        .collect();
    assert_eq!(ids, ["root", "t1"]);
    assert_eq!(listed.agents[1].status, AgentStatus::Idle);
    assert!(listed.agents[1].resumable);

    let resume = |agent: &str, text: &str| json!({"session_id": session_id, "agent_id": agent, "text": text});
    let resumed: SessionAgentResumeResult = result(call(
        &mut connection,
        "session.agent_resume",
        resume("t1", "and the tests?"),
    ));
    assert_eq!(
        (resumed.agent_id.as_str(), resumed.model.as_str()),
        ("t1", "fake:m")
    );
    until(&mut events, "t1", |event| {
        matches!(event, SessionEvent::TaskFinished { ok: true, report, .. } if report == "sub: and the tests?")
    })
    .await;

    for (agent, text) in [("root", "hi"), ("t7", "hi"), ("t1", "")] {
        let refused = call(&mut connection, "session.agent_resume", resume(agent, text));
        assert_eq!(error_code(refused), codes::INVALID_PARAMS, "{agent}");
    }

    // The user keeps the finished subagent as a knowledge agent, and retires it again.
    let knowledge = |agent: &str, extra: Value| {
        let mut params = json!({"session_id": session_id, "agent_id": agent});
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        params
    };
    let card: SessionAgentKnowledgeResult = result(call(
        &mut connection,
        "session.agent_knowledge",
        knowledge("t1", json!({"topic": "the surroundings"})),
    ));
    assert_eq!(
        card.card.as_ref().map(|card| card.topic.as_str()),
        Some("the surroundings")
    );
    let listed: SessionAgentsResult = result(call(
        &mut connection,
        "session.agents",
        json!({"session_id": session_id}),
    ));
    assert!(listed.agents[1].knowledge.is_some());
    let retired: SessionAgentKnowledgeResult = result(call(
        &mut connection,
        "session.agent_knowledge",
        knowledge("t1", json!({"retire": true})),
    ));
    assert!(retired.card.is_none());
    for (agent, extra) in [
        ("root", json!({"topic": "x"})),
        ("t7", json!({"topic": "x"})),
        ("t1", json!({})),
        ("t1", json!({"retire": true})),
    ] {
        let refused = call(
            &mut connection,
            "session.agent_knowledge",
            knowledge(agent, extra),
        );
        assert_eq!(error_code(refused), codes::INVALID_PARAMS, "{agent}");
    }

    let kept = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions")
        .join(format!("{session_id}.agents"));
    assert!(kept.join("t1.json").is_file());
    let _: Value = result(call(
        &mut connection,
        "session.delete",
        json!({"session_id": session_id}),
    ));
    assert!(!kept.exists());
}
