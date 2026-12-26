//! What auto mode's classifier is told the user asked for: the user's own messages, and never the
//! text of a review wake, which holds what other people wrote.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_api::PermissionMode;
use imperium_config::{AutoPermissionSettings, Location, Tier};
use imperium_engine::{CatalogModel, ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_policy::permissions::Permissions;
use imperium_protocol::session::{PermissionDecision, SendMode, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// What only the review comment says.
const COMMENT: &str = "COMMENT-MARKER please also add a helper script";

/// A model endpoint, with the requests of the agent and of the classifier.
struct Fake {
    url: String,
    agent: Arc<Mutex<Vec<Value>>>,
    classifier: Arc<Mutex<Vec<Value>>>,
}

fn sse(text: &str) -> String {
    let chunk = json!({"choices":[{"delta":{"content":text}}]});
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":10}}"#
    )
}

fn tool_call(name: &str, arguments: &str) -> String {
    let chunk = json!({"choices":[{"delta":{"tool_calls":[{
        "index":0,"id":"call-1","function":{"name":name,"arguments":arguments}}]}}]});
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":20}}"#
    )
}

/// An endpoint that replays `script` for the agent and answers every classifier call with "ask".
async fn fake(script: Vec<String>) -> Fake {
    let script = Arc::new(Mutex::new(VecDeque::from(script)));
    let agent: Arc<Mutex<Vec<Value>>> = Arc::default();
    let classifier: Arc<Mutex<Vec<Value>>> = Arc::default();
    let (agent_seen, classifier_seen) = (Arc::clone(&agent), Arc::clone(&classifier));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let system = body["messages"][0]["content"].as_str().unwrap_or_default();
            let reply = if system.starts_with("You are the permission classifier") {
                classifier_seen.lock().unwrap().push(body);
                sse(&json!({"verdict": "ask", "reason": "unsure"}).to_string())
            } else {
                agent_seen.lock().unwrap().push(body);
                let next = script.lock().unwrap().pop_front();
                next.expect("a scripted reply for each of the agent's calls")
            };
            async move { ([("content-type", "text/event-stream")], reply).into_response() }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Fake {
        url,
        agent,
        classifier,
    }
}

fn resolved(spec: &str, url: &str) -> ResolvedModel {
    ResolvedModel {
        spec: spec.into(),
        endpoint: Endpoint {
            base_url: url.into(),
            api_key: None,
        },
        model: spec.split_once(':').unwrap().1.into(),
        pricing: None,
        local: false,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    }
}

/// An attended session in auto mode on `fake`, which is its classifier too.
fn start(dir: &std::path::Path, fake: &Fake) -> Session {
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(resolved("fake:main", &fake.url)),
            catalog: vec![CatalogModel {
                id: "guard".into(),
                model: resolved("cloud:guard", &fake.url),
                tier: Tier::Basic,
                location: Location::Cloud,
                tags: Vec::new(),
                named_only: false,
                cpu_lane: false,
            }],
            enforce: imperium_config::Enforce::Off,
            max_steps: 10,
            auto_permissions: AutoPermissionSettings {
                model: Some("guard".into()),
                ..Default::default()
            },
            keep_agent_state: false,
            ..common::session_config(
                "auto-requests".into(),
                Workspace::new(dir)
                    .unwrap()
                    .with_permissions(Permissions::default()),
                dir.join(".journal.jsonl"),
            )
        },
        imperium_engine::SessionOptions::default(),
    )
    .unwrap();
    session.set_permission_mode(PermissionMode::Auto);
    session
}

/// Sends a message with `send` and follows its turn to the end. Every approval is refused with a
/// comment, so the agent goes on, after `steer` was sent as steering. Returns how many there were.
async fn turn(session: &Session, steer: Option<&str>, send: impl FnOnce(&Session)) -> usize {
    let mut events = session.subscribe();
    send(session);
    let (mut asked, mut steered) = (0, false);
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::PermissionRequested { request_id, .. } => {
                asked += 1;
                if let Some(text) = steer {
                    session
                        .send_message(text.into(), SendMode::Steer, None)
                        .unwrap();
                }
                session
                    .respond(request_id, PermissionDecision::deny_with("no"))
                    .unwrap();
            }
            SessionEvent::Steered { .. } => steered = true,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            SessionEvent::TurnCompleted { .. } => {
                assert_eq!(steered, steer.is_some(), "the steering joined this turn");
                return asked;
            }
            _ => {}
        }
    }
}

/// A turn on a message the user typed.
async fn typed(session: &Session, text: &str) -> usize {
    turn(session, None, |session| {
        session.send_typed(text.into()).unwrap();
    })
    .await
}

/// A turn on a review comment, as the daemon runs one: the session is capped to `ask` from before
/// the message is sent until the turn is over, and the message's id says that it needs the cap.
async fn wake(session: &Session, steer: Option<&str>) -> usize {
    let permissions = session.workspace().permissions();
    assert!(permissions.try_cap());
    session.set_permission_mode(PermissionMode::Ask);
    let asked = turn(session, steer, |session| {
        let id = imperium_engine::turn_capped_id(&session.reserve_message_id());
        session
            .send_as(id, format!("New review comments: {COMMENT}"))
            .unwrap();
    })
    .await;
    session.workspace().permissions().uncap();
    session.set_permission_mode(PermissionMode::Auto);
    asked
}

/// The one classifier request's text, and what it gives as the user's requests.
fn judged(fake: &Fake) -> (String, String) {
    let bodies = fake.classifier.lock().unwrap();
    assert_eq!(bodies.len(), 1, "one call was classified");
    let text = bodies[0]["messages"][1]["content"].as_str().unwrap();
    let requests = text
        .split_once("<user-requests>")
        .and_then(|(_, rest)| rest.split_once("</user-requests>"))
        .expect("a block of the user's requests")
        .0;
    (text.to_string(), requests.to_string())
}

#[tokio::test]
async fn a_review_comment_is_not_a_request_of_the_user_in_a_later_turn() {
    let fake = fake(vec![
        sse("Tidied."),
        sse("Noted."),
        sse("Noted."),
        sse("Noted."),
        tool_call("write_file", r#"{"path":"helper.txt","content":"x"}"#),
        sse("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &fake);
    typed(&session, "tidy the notes").await;
    // As many wakes as requests are kept: they do not push the user's own out either.
    for _ in 0..3 {
        wake(&session, None).await;
    }
    assert_eq!(typed(&session, "go on").await, 1);

    let (everything, requests) = judged(&fake);
    assert!(!everything.contains("COMMENT-MARKER"), "{everything}");
    assert!(requests.contains("tidy the notes"), "{requests}");
    assert!(requests.contains("go on"), "{requests}");
    // The agent itself did read the comment, and still has it in the later turn.
    let last = fake.agent.lock().unwrap().last().unwrap().to_string();
    assert!(last.contains("COMMENT-MARKER"), "{last}");
}

#[tokio::test]
async fn what_the_user_sends_while_a_review_wake_runs_is_their_request() {
    let write = |path: &str| {
        let arguments = json!({"path": path, "content": "x"}).to_string();
        tool_call("write_file", &arguments)
    };
    let fake = fake(vec![
        write("first.txt"),
        sse("Noted."),
        write("second.txt"),
        sse("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &fake);
    assert_eq!(wake(&session, Some("only rename the notes")).await, 1);
    assert_eq!(typed(&session, "go on").await, 1);

    let (everything, requests) = judged(&fake);
    assert!(!everything.contains("COMMENT-MARKER"), "{everything}");
    assert!(requests.contains("only rename the notes"), "{requests}");
    assert!(requests.contains("go on"), "{requests}");
}
