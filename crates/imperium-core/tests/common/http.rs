use std::sync::{Arc, Mutex};

use axum::Router;
use axum::handler::Handler;
use axum::routing::post;
use serde_json::{Value, json};

/// Serve a loopback model router for this test's Tokio runtime and return its OpenAI base URL.
pub(crate) async fn serve_chat(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// Encode one streaming completion chunk followed by the end marker.
pub(crate) fn sse(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// Serve a single chat completions handler at the common loopback endpoint.
pub(crate) async fn serve_completions<T: 'static>(handler: impl Handler<T, ()>) -> String {
    serve_chat(Router::new().route("/v1/chat/completions", post(handler))).await
}

/// Serve one scripted tool call per request, then answer.
pub(crate) async fn tool_script(calls: Vec<(&'static str, String)>) -> String {
    let calls = Arc::new(calls);
    serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let calls = Arc::clone(&calls);
        async move {
            let messages = body["messages"].as_array().cloned().unwrap_or_default();
            let done = messages.iter().filter(|m| m["role"] == "tool").count();
            let body = match calls.get(done) {
                Some((name, arguments)) => sse(json!({"choices":[{"delta":{"tool_calls":[{
                    "index": 0, "id": format!("c{done}"),
                    "function": {"name": name, "arguments": arguments}
                }]}}]})),
                None => sse(json!({"choices":[{"delta":{"content":"Done."}}]})),
            };
            ([("content-type", "text/event-stream")], body)
        }
    })
    .await
}

/// Serve a fake answer and record the system prompt on each request.
pub(crate) async fn record_system_prompt(prompts: Arc<Mutex<Vec<String>>>) -> String {
    serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let prompts = Arc::clone(&prompts);
        async move {
            let system = body["messages"][0]["content"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            prompts.lock().unwrap().push(system);
            (
                [("content-type", "text/event-stream")],
                sse(json!({"choices":[{"delta":{"content":"ok"}}]})),
            )
        }
    })
    .await
}
