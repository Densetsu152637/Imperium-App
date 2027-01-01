//! Queueing and steering: messages sent while a turn runs wait and run in order afterwards (and
//! can be edited or removed first); a steering message interrupts the root's model request and
//! joins the running turn before its next model call without breaking tool-call pairs; the root
//! agent steers and queues messages for its subagents with tools; a resumed session restores
//! its queue; a queued message can be turned into steering in place; and steering the root pauses
//! its running subagents, which can then be resumed from their saved state or cancelled. The user
//! can also steer and queue for a running subagent directly, as the desktop's agent view does.

use crate::common::until;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::Response;
use axum::routing::post;
use futures_util::stream::{self, StreamExt};
use imperium_engine::{QueueError, ResolvedModel, Session, SessionConfig};
use imperium_protocol::session::{
    AgentEvent, AgentStatus, PermissionDecision, QueuedMessage, SendMode, SessionEvent,
};
use imperium_tools::Workspace;
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// A fake OpenAI-compatible endpoint that records every request and answers by the last
/// message. Root agent: `slow` sleeps then answers; `slow tool` sleeps then reads a.txt;
/// `delegate` spawns a subagent, then steers it, queues a follow-up for it, and awaits it.
/// Subagent: its brief sleeps then reads a.txt; a follow-up answers `follow-up done`. A
/// steering message is answered `steered`; anything else `done`. `delegate long`: the root
/// spawns `long work` and awaits it; that subagent's first call takes far longer than any test
/// waits (a pause cancels it), and when resumed it answers `resumed done`.
#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
    request_started: tokio::sync::Notify,
}

impl Fake {
    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn text(content: &str) -> String {
    stream(json!({"choices": [{"delta": {"content": content}}]}))
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    stream(
        json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
    )
}

fn is_subagent(body: &Value) -> bool {
    body["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.starts_with("You are an Imperium subagent"))
}

async fn answer(body: &Value) -> String {
    let last = body["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .cloned()
        .unwrap_or_default();
    let said = last["content"].as_str().unwrap_or_default();
    let pause = || tokio::time::sleep(Duration::from_millis(700));
    if last["role"] == "user" && said.contains("<steering>") {
        return text("steered");
    }
    let first_user = body["messages"][1]["content"].as_str().unwrap_or_default();
    if !is_subagent(body) && first_user == "blocked tool" && said == "blocked tool" {
        return call(
            "held-write",
            "write_file",
            json!({"path": "controlled.txt", "content": "tool result"}),
        );
    }
    if is_subagent(body) && first_user == "long work" {
        if said.contains("You were paused") {
            return text("resumed done");
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
        return text("too late");
    }
    if !is_subagent(body) && first_user == "delegate long" {
        return match last["role"].as_str() {
            Some("user") => call("spawn", "spawn_agent", json!({"brief": "long work"})),
            Some("tool") if said.starts_with("started t1") => {
                call("await", "await_tasks", json!({}))
            }
            _ => text("done"),
        };
    }
    if !is_subagent(body) && first_user == "delegate quietly" {
        return match last["role"].as_str() {
            Some("user") => call(
                "spawn",
                "spawn_agent",
                json!({"brief": "sub work", "title": "Read the a file"}),
            ),
            Some("tool") if said.starts_with("started t1") => {
                call("await", "await_tasks", json!({}))
            }
            _ => text("done"),
        };
    }
    if is_subagent(body) {
        return match (last["role"].as_str(), said) {
            (Some("user"), "sub work") => {
                pause().await;
                call("sub-read", "read_file", json!({"path": "a.txt"}))
            }
            (Some("user"), "also check c") => text("follow-up done"),
            _ => text("sub done"),
        };
    }
    match (last["role"].as_str(), said) {
        (Some("user"), "slow") => {
            pause().await;
            text("done slowly")
        }
        (Some("user"), "slow tool") => {
            pause().await;
            call("call-1", "read_file", json!({"path": "a.txt"}))
        }
        (Some("user"), "delegate") => call("spawn", "spawn_agent", json!({"brief": "sub work"})),
        (Some("tool"), said) if said.starts_with("started t1") => call(
            "steer",
            "steer_agent",
            json!({"agent_id": "t1", "text": "focus on b"}),
        ),
        (Some("tool"), said) if said.contains("reaches t1") => call(
            "queue",
            "queue_agent",
            json!({"agent_id": "t1", "text": "also check c"}),
        ),
        (Some("tool"), said) if said.contains("is queued for t1") => {
            call("await", "await_tasks", json!({}))
        }
        (Some("tool"), said) if said.contains("## t1") => text("all done"),
        _ => text("done"),
    }
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                fake.requests.lock().unwrap().push(body.clone());
                fake.request_started.notify_one();
                if !is_subagent(&body)
                    && body["messages"][1]["content"] == "partial steer"
                    && body["messages"]
                        .as_array()
                        .is_some_and(|messages| messages.len() == 2)
                {
                    let partial = json!({"choices": [{"delta": {"content": "partial reply"}}]});
                    let chunks = stream::iter([Ok::<_, std::convert::Infallible>(format!(
                        "data: {partial}\n\n"
                    ))])
                    .chain(stream::pending());
                    return Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(chunks))
                        .unwrap();
                }
                Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(Body::from(answer(&body).await))
                    .unwrap()
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn model(url: &str) -> ResolvedModel {
    crate::common::openai_model("m", url.into())
}

fn start(url: &str, dir: &std::path::Path, resume: bool) -> Session {
    Session::spawn(SessionConfig {
        model: Some(model(url)),
        resume,
        max_steps: 8,
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

fn root_turn_ended(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
    )
}

fn started_texts(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|event| event.agent_id == "root")
        .filter_map(|event| match &event.event {
            SessionEvent::TurnStarted { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// The last user message of each request the root agent made.
fn root_prompts(fake: &Fake) -> Vec<String> {
    fake.requests()
        .iter()
        .filter(|body| !is_subagent(body))
        .filter_map(|body| {
            let last = body["messages"].as_array()?.last()?.clone();
            (last["role"] == "user").then(|| last["content"].as_str().unwrap_or_default().into())
        })
        .collect()
}

async fn wait_for_request(fake: &Fake, count: usize) {
    while fake.requests().len() < count {
        fake.request_started.notified().await;
    }
}

#[tokio::test]
async fn messages_sent_during_a_turn_wait_and_run_in_order() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    session.send("slow".into()).unwrap();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    let first = session
        .send_message("first".into(), SendMode::Queue, None)
        .unwrap();
    let second = session
        .send_message("second".into(), SendMode::Queue, None)
        .unwrap();
    let third = session
        .send_message("third".into(), SendMode::Queue, None)
        .unwrap();
    let queued = until(
        &mut events,
        "root",
        |event| matches!(event, SessionEvent::MessageQueued { id, .. } if *id == third),
    )
    .await;
    assert!(queued.iter().any(|event| event.event
        == SessionEvent::MessageQueued {
            id: first.clone(),
            text: "first".into(),
            steer: false,
        }));

    // Before delivery, a queued message can be edited or removed.
    session
        .edit_queued(None, &second, "second, edited".into())
        .unwrap();
    session.remove_queued(None, &third).unwrap();
    assert_eq!(
        session.remove_queued(None, "q99"),
        Err(QueueError::UnknownMessage("q99".into()))
    );
    assert_eq!(
        session.edit_queued(None, &first, " ".into()),
        Err(QueueError::Empty)
    );
    assert_eq!(
        session.queue(None).unwrap(),
        vec![
            QueuedMessage {
                id: first.clone(),
                text: "first".into(),
                steer: false,
                attachments: Vec::new(),
                user_typed: false,
                priority: Default::default(),
                sender: Default::default(),
                count: Default::default(),
            },
            QueuedMessage {
                id: second.clone(),
                text: "second, edited".into(),
                steer: false,
                attachments: Vec::new(),
                user_typed: false,
                priority: Default::default(),
                sender: Default::default(),
                count: Default::default(),
            },
        ]
    );
    assert_eq!(
        session.send_message("x".into(), SendMode::Queue, Some("t7")),
        Err(QueueError::UnknownAgent("t7".into()))
    );

    // The running turn finishes, then the queue runs in order, one turn each.
    let mut seen = Vec::new();
    for _ in 0..3 {
        seen.extend(until(&mut events, "root", root_turn_ended).await);
    }
    assert_eq!(started_texts(&seen), ["first", "second, edited"]);
    assert!(session.queue(None).unwrap().is_empty());
    assert_eq!(root_prompts(&fake), ["slow", "first", "second, edited"]);
    // Delivered messages can no longer be changed.
    assert_eq!(
        session.remove_queued(None, &first),
        Err(QueueError::UnknownMessage(first.clone()))
    );
    // The journal's latest queue_changed is the (now empty) queue.
    let history = session.subscribe_with_history().0;
    let last_queue = history
        .iter()
        .rev()
        .find_map(|event| match &event.event {
            SessionEvent::QueueChanged { messages } => Some(messages.clone()),
            _ => None,
        })
        .unwrap();
    assert!(last_queue.is_empty());
}

#[tokio::test]
async fn steering_interrupts_model_calls_and_delivers_each_message_once() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha").unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    session.send("slow tool".into()).unwrap();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    wait_for_request(&fake, 1).await;
    // Both messages arrive while the first request is still open.
    let id = session
        .send_message("use b.txt instead".into(), SendMode::Steer, None)
        .unwrap();
    let second = session
        .send_message("also check c.txt".into(), SendMode::Steer, None)
        .unwrap();
    let turn = until(&mut events, "root", root_turn_ended).await;
    let kinds: Vec<&SessionEvent> = turn.iter().map(|event| &event.event).collect();
    assert!(kinds.contains(&&SessionEvent::MessageQueued {
        id: id.clone(),
        text: "use b.txt instead".into(),
        steer: true,
    }));
    assert!(kinds.contains(&&SessionEvent::MessageQueued {
        id: second.clone(),
        text: "also check c.txt".into(),
        steer: true,
    }));
    assert_eq!(
        kinds
            .iter()
            .filter(|event| matches!(event, SessionEvent::Steered { .. }))
            .count(),
        2
    );
    assert!(
        !kinds
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolStarted { .. }))
    );
    assert!(
        matches!(
            turn.last().unwrap().event,
            SessionEvent::TurnCompleted { steps: 2, .. }
        ),
        "one turn, two model calls: {:?}",
        turn.last()
    );
    // No new turn started for it.
    assert!(started_texts(&turn).is_empty());

    // The interrupted request's partial answer is not recorded; the next request reads both
    // steering messages in arrival order.
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    let messages = requests[1]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    for (message, expected) in messages[2..]
        .iter()
        .zip(["use b.txt instead", "also check c.txt"])
    {
        let steering = message["content"].as_str().unwrap();
        assert!(steering.starts_with("<steering>"));
        assert!(steering.contains(expected));
    }
    assert!(session.queue(None).unwrap().is_empty());
    let history = session.subscribe_with_history().0;
    assert_eq!(history.iter().filter(|event| matches!(
        &event.event,
        SessionEvent::Steered { id: steered_id, .. } if steered_id == &id || steered_id == &second
    )).count(), 2);

    // Steering that arrives during a final answer keeps the turn going.
    session.send("slow".into()).unwrap();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    wait_for_request(&fake, 3).await;
    session
        .send_message("one more thing".into(), SendMode::Steer, None)
        .unwrap();
    let turn = until(&mut events, "root", root_turn_ended).await;
    assert!(matches!(
        turn.last().unwrap().event,
        SessionEvent::TurnCompleted { steps: 2, .. }
    ));
    let last = fake.requests().last().unwrap().clone();
    let messages = last["messages"].as_array().unwrap();
    assert_eq!(messages[messages.len() - 2]["content"], "done slowly");
    assert!(
        messages[messages.len() - 1]["content"]
            .as_str()
            .unwrap()
            .contains("one more thing")
    );

    // With no turn running, steering is an ordinary message.
    session
        .send_message("hello".into(), SendMode::Steer, None)
        .unwrap();
    let turn = until(&mut events, "root", root_turn_ended).await;
    assert_eq!(started_texts(&turn), ["hello"]);
    assert!(
        !turn
            .iter()
            .any(|event| matches!(event.event, SessionEvent::Steered { .. }))
    );

    drop((session, events));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let resumed = start(&url, dir.path(), true);
    let history = resumed.subscribe_with_history().0;
    assert_eq!(history.iter().filter(|event| matches!(
        &event.event,
        SessionEvent::Steered { id: steered_id, .. } if steered_id == &id || steered_id == &second
    )).count(), 2);
}

#[tokio::test]
async fn steering_does_not_cancel_a_started_tool_waiting_for_approval() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    session.send("blocked tool".into()).unwrap();
    let started = until(&mut events, "root", |event| {
        matches!(event, SessionEvent::PermissionRequested { .. })
    })
    .await;
    let request_id = started
        .iter()
        .find_map(|event| match event.event {
            SessionEvent::PermissionRequested { request_id, .. } => Some(request_id),
            _ => None,
        })
        .unwrap();
    assert!(started.iter().any(|event| matches!(
        &event.event,
        SessionEvent::ToolStarted { call_id, .. } if call_id == "held-write"
    )));
    let id = session
        .send_message(
            "continue with the new direction".into(),
            SendMode::Steer,
            None,
        )
        .unwrap();
    session
        .respond(request_id, PermissionDecision::Allow)
        .unwrap();

    let turn = until(&mut events, "root", root_turn_ended).await;
    assert_eq!(
        turn.iter()
            .filter(|event| matches!(event.event, SessionEvent::ToolFinished { .. }))
            .count(),
        1
    );
    assert!(turn.iter().any(|event| matches!(
        &event.event,
        SessionEvent::ToolFinished { call_id, ok: true, output }
            if call_id == "held-write" && output.contains("controlled.txt")
    )));
    assert_eq!(
        turn.iter()
            .filter(|event| matches!(&event.event, SessionEvent::Steered { id: steered_id, .. } if steered_id == &id))
            .count(),
        1
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("controlled.txt")).unwrap(),
        "tool result"
    );

    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    let messages = requests[1]["messages"].as_array().unwrap();
    assert_eq!(messages[2]["tool_calls"][0]["id"], "held-write");
    assert_eq!(messages[3]["tool_call_id"], "held-write");
    assert!(
        messages[4]["content"]
            .as_str()
            .unwrap()
            .contains("continue with the new direction")
    );
}

#[tokio::test]
async fn the_root_agent_steers_and_queues_for_its_subagent() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha").unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    session.send("delegate".into()).unwrap();
    let seen = until(&mut events, "root", root_turn_ended).await;
    assert!(
        matches!(
            seen.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{:?}",
        seen.last()
    );
    let sub: Vec<&SessionEvent> = seen
        .iter()
        .filter(|event| event.agent_id == "t1")
        .map(|event| &event.event)
        .collect();
    assert!(sub.iter().any(|event| matches!(
        event,
        SessionEvent::MessageQueued { text, steer: true, .. } if text == "focus on b"
    )));
    assert!(sub.iter().any(|event| matches!(
        event,
        SessionEvent::Steered { text, .. } if text == "focus on b"
    )));
    // The follow-up ran as the subagent's second turn, and its report is the follow-up's.
    let turns: Vec<&String> = sub
        .iter()
        .filter_map(|event| match event {
            SessionEvent::TurnStarted { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(turns, ["sub work", "also check c"]);
    assert!(sub.iter().any(|event| matches!(
        event,
        SessionEvent::TaskFinished { ok: true, report, .. } if report == "follow-up done"
    )));

    // The subagent's second request carried the steering after its complete tool pair.
    let sub_requests: Vec<Value> = fake.requests().into_iter().filter(is_subagent).collect();
    let messages = sub_requests[1]["messages"].as_array().unwrap();
    let roles: Vec<&str> = messages
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["system", "user", "assistant", "tool", "user"]);
    assert_eq!(messages[3]["tool_call_id"], "sub-read");
    assert!(
        messages[4]["content"]
            .as_str()
            .unwrap()
            .contains("focus on b")
    );
    // The root collected the follow-up's report.
    let last_root = fake
        .requests()
        .into_iter()
        .rfind(|body| !is_subagent(body))
        .unwrap();
    let await_result = last_root["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(await_result.contains("follow-up done"), "{await_result}");

    // The finished subagent takes no more messages.
    assert_eq!(
        session.send_message("late".into(), SendMode::Steer, Some("t1")),
        Err(QueueError::UnknownAgent("t1".into()))
    );
}

#[tokio::test]
async fn a_resumed_session_restores_and_runs_its_queue() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();
    session.send("slow".into()).unwrap();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    session
        .send_message("after one".into(), SendMode::Queue, None)
        .unwrap();
    let last = session
        .send_message("after two".into(), SendMode::Queue, None)
        .unwrap();
    until(
        &mut events,
        "root",
        |event| matches!(event, SessionEvent::MessageQueued { id, .. } if *id == last),
    )
    .await;
    // The daemon stops: the session ends after its current turn, before the queue runs.
    drop(session);
    until(&mut events, "root", root_turn_ended).await;
    drop(events);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(root_prompts(&fake), ["slow"]);

    let resumed = start(&url, dir.path(), true);
    let queue = resumed.queue(None).unwrap();
    assert_eq!(
        queue
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>(),
        ["after one", "after two"]
    );
    let mut events = resumed.subscribe();
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.extend(until(&mut events, "root", root_turn_ended).await);
    }
    assert_eq!(started_texts(&seen), ["after one", "after two"]);
    assert!(resumed.queue(None).unwrap().is_empty());
    // Ids keep counting after the restored ones.
    let next = resumed
        .send_message("later".into(), SendMode::Queue, None)
        .unwrap();
    assert_eq!(next, "q4");
}

#[tokio::test]
async fn a_queued_message_that_needs_a_cap_is_not_restored_after_a_restart() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();
    // The user stops the session just before a review wake's message arrives, so it waits.
    session.stop();
    let capped = imperium_engine::turn_capped_id(&session.reserve_message_id());
    session
        .send_as(capped.clone(), "from a wake".into())
        .unwrap();
    let ordinary = session
        .send_message("from the user".into(), SendMode::Queue, None)
        .unwrap();
    until(
        &mut events,
        "root",
        |event| matches!(event, SessionEvent::MessageQueued { id, .. } if *id == ordinary),
    )
    .await;
    // While the daemon runs (and holds the cap) both wait.
    let waiting: Vec<String> = session
        .queue(None)
        .unwrap()
        .into_iter()
        .map(|message| message.id)
        .collect();
    assert_eq!(waiting, [capped, ordinary]);
    drop((session, events));
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The cap ended with the daemon: only the ordinary message is restored, and runs.
    let resumed = start(&url, dir.path(), true);
    let queue = resumed.queue(None).unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].text, "from the user");
    let mut events = resumed.subscribe();
    resumed.resume_work();
    let seen = until(&mut events, "root", root_turn_ended).await;
    assert_eq!(started_texts(&seen), ["from the user"]);
    assert_eq!(root_prompts(&fake), ["from the user"]);
    // The user is told once, and the journal's queue no longer holds the message.
    let told = |session: &Session| {
        session
            .subscribe_with_history()
            .0
            .iter()
            .filter(|event| {
                matches!(&event.event,
                    SessionEvent::Notice { message } if message.contains("review wake"))
            })
            .count()
    };
    assert_eq!(told(&resumed), 1);
    drop((resumed, events));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let again = start(&url, dir.path(), true);
    let mut events = again.subscribe();
    again.send("still there".into()).unwrap();
    until(&mut events, "root", root_turn_ended).await;
    assert_eq!(told(&again), 1);
}

#[tokio::test]
async fn a_queued_message_steers_in_place_and_the_rest_keep_their_order() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha").unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    session.send("slow tool".into()).unwrap();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    let a = session
        .send_message("a".into(), SendMode::Queue, None)
        .unwrap();
    let b = session
        .send_message("b".into(), SendMode::Queue, None)
        .unwrap();
    let c = session
        .send_message("c".into(), SendMode::Queue, None)
        .unwrap();
    until(
        &mut events,
        "root",
        |event| matches!(event, SessionEvent::MessageQueued { id, .. } if *id == c),
    )
    .await;
    wait_for_request(&fake, 1).await;

    // Steer the middle one while the first model request is still open.
    session.steer_queued(None, &b).unwrap();
    let steered = |message: &QueuedMessage| (message.text.clone(), message.steer);
    assert_eq!(
        session
            .queue(None)
            .unwrap()
            .iter()
            .map(steered)
            .collect::<Vec<_>>(),
        [("a".into(), false), ("b".into(), true), ("c".into(), false)]
    );
    // A message that is steering can no longer be edited.
    assert_eq!(
        session.edit_queued(None, &b, "b, edited".into()),
        Err(QueueError::Steering(b.clone()))
    );
    assert_eq!(
        session.steer_queued(None, "q99"),
        Err(QueueError::UnknownMessage("q99".into()))
    );

    // It joins the running turn exactly once; the ordinary messages retain their order.
    let turn = until(&mut events, "root", root_turn_ended).await;
    let delivered: Vec<&SessionEvent> = turn
        .iter()
        .map(|event| &event.event)
        .filter(|event| matches!(event, SessionEvent::Steered { .. }))
        .collect();
    assert_eq!(
        delivered,
        [&SessionEvent::Steered {
            id: b.clone(),
            text: "b".into(),
            paused: Vec::new(),
            attachments: Vec::new(),
            interrupted_model: None,
            user_typed: Some(true),
        }]
    );
    assert!(started_texts(&turn).is_empty());
    // The others run afterwards, in their order.
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.extend(until(&mut events, "root", root_turn_ended).await);
    }
    assert_eq!(started_texts(&seen), ["a", "c"]);
    assert!(session.queue(None).unwrap().is_empty());
    assert_eq!(
        session.steer_queued(None, &a),
        Err(QueueError::UnknownMessage(a.clone()))
    );
}

#[tokio::test]
async fn steering_keeps_already_streamed_text_once_before_the_new_instruction() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    session.send("partial steer".into()).unwrap();
    until(
        &mut events,
        "root",
        |event| matches!(event, SessionEvent::TextDelta { text } if text == "partial reply"),
    )
    .await;
    let steer_id = session
        .send_message("change direction".into(), SendMode::Steer, None)
        .unwrap();
    let turn = until(&mut events, "root", root_turn_ended).await;

    assert!(turn.iter().any(|event| matches!(
        event.event,
        SessionEvent::Steered {
            id,
            interrupted_model: Some(true),
            user_typed: Some(true),
            ..
        } if id == steer_id
    )));
    let next_prompt = fake.requests().last().cloned().unwrap();
    let messages = next_prompt["messages"].as_array().unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|message| {
                message["role"] == "assistant" && message["content"] == "partial reply"
            })
            .count(),
        1
    );
    assert!(messages.iter().any(|message| {
        message["role"] == "user"
            && message["content"]
                .as_str()
                .is_some_and(|text| text.contains("change direction"))
    }));
}

#[tokio::test]
async fn the_user_steers_and_queues_for_a_running_subagent() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha").unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    // The root spawns t1 (naming it) and awaits it; the user writes to t1 directly, as the
    // desktop's agent view does with `session.send` and its `agent_id`.
    session.send("delegate quietly".into()).unwrap();
    let spawned = until(&mut events, "t1", |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    assert!(spawned.iter().any(|event| matches!(&event.event,
        SessionEvent::TaskSpawned { task_id, title, at_ms: Some(_), .. }
            if task_id == "t1" && title == "Read the a file")));
    let steer = session
        .send_message("focus on b".into(), SendMode::Steer, Some("t1"))
        .unwrap();
    session
        .send_message("also check c".into(), SendMode::Queue, Some("t1"))
        .unwrap();
    assert_eq!(
        session
            .queue(Some("t1"))
            .unwrap()
            .iter()
            .map(|message| (message.text.as_str(), message.steer))
            .collect::<Vec<_>>(),
        [("focus on b", true), ("also check c", false)]
    );

    let mut seen = spawned;
    seen.extend(until(&mut events, "root", root_turn_ended).await);
    let sub: Vec<&SessionEvent> = seen
        .iter()
        .filter(|event| event.agent_id == "t1")
        .map(|event| &event.event)
        .collect();
    // The steering joined t1's running turn after its tool round; the root was not steered
    // and nothing was paused.
    assert!(sub.iter().any(|event| matches!(event,
        SessionEvent::Steered { id, text, paused, .. }
            if *id == steer && text == "focus on b" && paused.is_empty())));
    assert!(!seen.iter().any(
        |event| event.agent_id == "root" && matches!(event.event, SessionEvent::Steered { .. })
    ));
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event.event, SessionEvent::TaskPaused { .. }))
    );
    // The queued message ran as t1's next turn, and its report is the follow-up's.
    let turns: Vec<&String> = sub
        .iter()
        .filter_map(|event| match event {
            SessionEvent::TurnStarted { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(turns, ["sub work", "also check c"]);
    assert!(sub.iter().any(|event| matches!(event,
        SessionEvent::TaskFinished { ok: true, report, at_ms: Some(_), .. }
            if report == "follow-up done")));
    let sub_requests: Vec<Value> = fake.requests().into_iter().filter(is_subagent).collect();
    let messages = sub_requests[1]["messages"].as_array().unwrap();
    let steering = messages.last().unwrap()["content"].as_str().unwrap();
    assert!(steering.starts_with("<steering>") && steering.contains("focus on b"));
    // The title is kept on its agent record.
    let t1 = session
        .agents()
        .into_iter()
        .find(|agent| agent.agent_id == "t1")
        .unwrap();
    assert_eq!(t1.title, "Read the a file");
}

/// Starts `delegate long`, waits until the root awaits its subagent, then steers the root.
/// Returns the events of the root's turn.
async fn steer_while_awaiting(
    session: &Session,
    events: &mut broadcast::Receiver<AgentEvent>,
) -> Vec<AgentEvent> {
    session.send("delegate long".into()).unwrap();
    let mut seen = until(
        events,
        "root",
        |event| matches!(event, SessionEvent::ToolStarted { tool, .. } if tool == "await_tasks"),
    )
    .await;
    // t1 is mid model call; it cannot be cancelled while it works.
    assert!(session.cancel_agent("t1").is_err());
    session
        .send_message("change of plan".into(), SendMode::Steer, None)
        .unwrap();
    seen.extend(until(events, "root", root_turn_ended).await);
    seen
}

fn agent_status(session: &Session, id: &str) -> AgentStatus {
    session
        .agents()
        .into_iter()
        .find(|agent| agent.agent_id == id)
        .unwrap()
        .status
}

#[tokio::test]
async fn steering_the_root_pauses_its_subagents_and_wakes_it_with_their_status() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    let started = std::time::Instant::now();
    let turn = steer_while_awaiting(&session, &mut events).await;
    // The subagent's long model call was cancelled rather than waited for.
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(
        matches!(
            turn.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{:?}",
        turn.last()
    );
    assert!(turn.iter().any(|event| event.agent_id == "t1"
        && matches!(&event.event, SessionEvent::TaskPaused { task_id, .. } if task_id == "t1")));
    assert!(
        !turn
            .iter()
            .any(|event| matches!(event.event, SessionEvent::TaskFinished { .. }))
    );
    assert!(turn.iter().any(|event| event.agent_id == "root"
        && matches!(&event.event, SessionEvent::Steered { text, paused, .. }
            if text == "change of plan" && paused == &["t1".to_string()])));
    // The root read the message together with the paused subagent's status.
    let last_root = fake
        .requests()
        .into_iter()
        .rfind(|body| !is_subagent(body))
        .unwrap();
    let messages = last_root["messages"].as_array().unwrap();
    let steering = messages.last().unwrap()["content"].as_str().unwrap();
    assert!(steering.contains("change of plan"), "{steering}");
    assert!(steering.contains("- t1 (paused;"), "{steering}");
    // Named by its title, derived from the brief.
    assert!(steering.contains("Long work"), "{steering}");
    // await_tasks stopped waiting for it.
    let waited = messages[messages.len() - 2]["content"].as_str().unwrap();
    assert!(
        waited.contains("Stopped waiting") || waited.contains("(fake:m, paused)"),
        "{waited}"
    );

    // The root decided nothing, so t1 stays paused, its state kept to resume from.
    assert_eq!(agent_status(&session, "t1"), AgentStatus::Paused);
    let saved = std::fs::read_to_string(dir.path().join(".sessions/s.agents/t1.json")).unwrap();
    assert!(saved.contains("long work"));

    // Resuming continues from the saved conversation.
    session.resume_agent("t1", "carry on".into()).unwrap();
    let finished = until(&mut events, "t1", |event| {
        matches!(event, SessionEvent::TaskFinished { .. })
    })
    .await;
    assert!(finished.iter().any(|event| matches!(
        &event.event,
        SessionEvent::TaskFinished { ok: true, report, .. } if report == "resumed done"
    )));
    let resumed = fake.requests().into_iter().rfind(is_subagent).unwrap();
    let contents: Vec<String> = resumed["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_str().map(str::to_string))
        .collect();
    assert_eq!(contents[1], "long work");
    assert!(contents.last().unwrap().contains("carry on"));
    assert_eq!(agent_status(&session, "t1"), AgentStatus::Idle);
}

#[tokio::test]
async fn a_paused_subagent_can_be_cancelled() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    steer_while_awaiting(&session, &mut events).await;
    assert_eq!(agent_status(&session, "t1"), AgentStatus::Paused);
    session.cancel_agent("t1").unwrap();
    let finished = until(&mut events, "t1", |event| {
        matches!(event, SessionEvent::TaskFinished { .. })
    })
    .await;
    assert!(matches!(
        &finished.last().unwrap().event,
        SessionEvent::TaskFinished { ok: false, report, .. } if report.contains("Cancelled")
    ));
    assert_eq!(agent_status(&session, "t1"), AgentStatus::Failed);
    // Its inbox is gone: nothing more reaches it until it is resumed.
    assert_eq!(
        session.send_message("x".into(), SendMode::Queue, Some("t1")),
        Err(QueueError::UnknownAgent("t1".into()))
    );
    assert!(session.cancel_agent("root").is_err());
}

#[derive(Debug, Default)]
struct KeptQueue(Mutex<Vec<QueuedMessage>>);

impl imperium_engine::QueueStore for KeptQueue {
    fn restore(&self, journalled: Vec<QueuedMessage>) -> Vec<QueuedMessage> {
        let kept = self.0.lock().unwrap().clone();
        if kept.is_empty() { journalled } else { kept }
    }

    fn keep(&self, queued: &[QueuedMessage]) {
        *self.0.lock().unwrap() = queued.to_vec();
    }
}

#[tokio::test]
async fn a_queue_store_holds_the_waiting_messages_and_restores_them_once() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let store = Arc::new(KeptQueue::default());
    let kept = |dir: &std::path::Path, resume| {
        Session::spawn_with(
            SessionConfig {
                model: Some(model(&url)),
                resume,
                max_steps: 8,
                ..crate::common::session_config(
                    "s".into(),
                    Workspace::new(dir).unwrap(),
                    dir.join(".sessions/s.jsonl"),
                )
            },
            imperium_engine::SessionOptions {
                queue_store: Some(Arc::clone(&store) as Arc<dyn imperium_engine::QueueStore>),
                ..Default::default()
            },
        )
        .unwrap()
    };

    let first = tempfile::tempdir().unwrap();
    let session = kept(first.path(), false);
    let mut events = session.subscribe();
    session.stop();
    let id = session
        .send_message("waits".into(), SendMode::Queue, None)
        .unwrap();
    until(
        &mut events,
        "root",
        |event| matches!(event, SessionEvent::QueueChanged { messages } if !messages.is_empty()),
    )
    .await;
    session.edit_queued(None, &id, "edited".into()).unwrap();
    assert_eq!(store.0.lock().unwrap()[0].text, "edited");
    drop((session, events));
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Without the journal, the store alone brings the message back, and ids go on after it.
    let second = tempfile::tempdir().unwrap();
    let resumed = kept(second.path(), false);
    let mut events = resumed.subscribe();
    assert_ne!(resumed.reserve_message_id(), id);
    resumed.resume_work();
    let seen = until(&mut events, "root", root_turn_ended).await;
    assert_eq!(started_texts(&seen), ["edited"]);
    assert!(store.0.lock().unwrap().is_empty());
}

/// A durable queue store that records every queue it was given.
#[derive(Debug, Default)]
struct Kept(Mutex<Vec<Vec<String>>>);

impl imperium_engine::QueueStore for Kept {
    fn restore(&self, journalled: Vec<QueuedMessage>) -> Vec<QueuedMessage> {
        journalled
    }

    fn keep(&self, queued: &[QueuedMessage]) {
        let texts = queued.iter().map(|message| message.text.clone()).collect();
        self.0.lock().unwrap().push(texts);
    }
}

/// A message sent to an idle session is stored until its turn is journalled, so a restart
/// while the turn is being made ready does not lose it.
#[tokio::test]
async fn a_message_stays_in_the_durable_queue_until_its_turn_starts() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let kept = Arc::new(Kept::default());
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(model(&url)),
            max_steps: 8,
            ..crate::common::session_config(
                "s".into(),
                Workspace::new(dir.path()).unwrap(),
                dir.path().join(".sessions/s.jsonl"),
            )
        },
        imperium_engine::SessionOptions {
            queue_store: Some(Arc::clone(&kept) as Arc<dyn imperium_engine::QueueStore>),
            ..Default::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("first".into()).unwrap();
    until(&mut events, "root", root_turn_ended).await;
    let kept = kept.0.lock().unwrap().clone();
    assert_eq!(kept.first(), Some(&vec!["first".to_string()]));
    assert_eq!(kept.last(), Some(&Vec::new()));
}
