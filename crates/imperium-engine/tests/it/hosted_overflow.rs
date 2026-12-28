//! A hosted provider's context-length refusal: the window it names is learned, the conversation
//! is shrunk and the call is sent exactly once more.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use serde_json::{Value, json};

#[tokio::test]
async fn a_hosted_refusal_shrinks_the_conversation_and_sends_the_call_once_more() {
    let requests: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                let sent = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(body);
                    seen.len()
                };
                if sent == 2 {
                    let refusal = json!({"type": "error", "error": {"message":
                        "prompt is too long: 20100 tokens > 22000 maximum"}});
                    return (StatusCode::BAD_REQUEST, refusal.to_string()).into_response();
                }
                let delta = if sent == 1 {
                    json!({"tool_calls": [{"index": 0, "id": "call-1", "function":
                        {"name": "read_file", "arguments": "{\"path\":\"a.txt\"}"}}]})
                } else {
                    json!({"content": "finished"})
                };
                (
                    [("content-type", "text/event-stream")],
                    format!(
                        "data: {}\n\ndata: [DONE]\n\n",
                        json!({"choices": [{"delta": delta}]})
                    ),
                )
                    .into_response()
            }
        }),
    );
    let url = crate::common::serve_chat(app).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(2_000)).unwrap();
    let session = Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "a:model".into(),
            endpoint: Endpoint {
                base_url: url,
                api_key: None,
            },
            model: "model".into(),
            pricing: None,
            local: false,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
        }),
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join(".sessions/s.jsonl"),
        )
    })
    .unwrap();

    let events = crate::common::turn(&session, "read a.txt").await;

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3, "{events:?}");
    let size = |body: &Value| body["messages"].to_string().len();
    assert!(size(&requests[2]) < size(&requests[1]));
    let named = events
        .iter()
        .filter(|event| {
            matches!(event, SessionEvent::Notice { message } if message.contains("holds 22000 tokens"))
        })
        .count();
    assert_eq!(named, 1, "{events:?}");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::TurnCompleted { .. }))
    );
}
