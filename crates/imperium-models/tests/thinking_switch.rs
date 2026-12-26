//! A request whose thinking is switched off carries no effort beside the switch: some chat
//! templates (Qwen4's) raise an exception on the pair, and llama.cpp answers HTTP 500.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use imperium_api::{ChatMessage, Effort};
use imperium_models::{ChatClient, ChatRequest, Endpoint, LlamaCpp, OpenAiCompatible, RequestSeam};
use serde_json::{Value, json};

/// The template's own rule, cut down to its thinking settings.
const REFUSES_THE_PAIR: &str = "{%- if enable_thinking is false and reasoning_effort != 'off' -%}{{- raise_exception('Conflicting thinking settings') -}}";
const EFFORT_ONLY: &str = "Reasoning: {{ reasoning_effort }}";

/// A llama.cpp stand-in that keeps the bodies it is sent. One whose `template` reads the switch,
/// or that has no `/props` to show one, refuses an effort beside switched-off thinking.
async fn serve(template: Option<&'static str>) -> (Endpoint, Arc<Mutex<Vec<Value>>>) {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let kept = Arc::clone(&bodies);
    let strict = template != Some(EFFORT_ONLY);
    let mut app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let kept = Arc::clone(&kept);
            async move {
                let off = body["chat_template_kwargs"]["enable_thinking"] == json!(false);
                let effort = body["reasoning_effort"].is_string();
                kept.lock().unwrap().push(body);
                if strict && off && effort {
                    let refusal = "Jinja Exception: Conflicting thinking settings";
                    return (StatusCode::INTERNAL_SERVER_ERROR, refusal).into_response();
                }
                let reply =
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
                ([("content-type", "text/event-stream")], reply).into_response()
            }
        }),
    );
    if let Some(template) = template {
        let props = move || async move { axum::Json(json!({ "chat_template": template })) };
        app = app.route("/props", get(props));
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let endpoint = Endpoint {
        base_url,
        api_key: None,
    };
    (endpoint, bodies)
}

/// Sends one request at `effort` and returns its reply's text.
async fn ask(client: &dyn ChatClient, effort: Effort, thinking_off: bool) -> String {
    let messages = [ChatMessage::user("hi")];
    let request = ChatRequest {
        model: "m",
        messages: &messages,
        tools: &[],
        slot: None,
        max_tokens: None,
        effort: Some(effort),
    };
    let seam = RequestSeam {
        thinking_off,
        ..RequestSeam::default()
    };
    let sent = client.stream_seam(request, &seam, &mut |_| {}).await;
    sent.unwrap().completion.text
}

#[tokio::test]
async fn switched_off_thinking_is_sent_without_an_effort_whatever_was_asked() {
    // The second server is one that does not show its template.
    for template in [Some(REFUSES_THE_PAIR), None] {
        let (endpoint, bodies) = serve(template).await;
        let client = LlamaCpp::new(reqwest::Client::new(), endpoint);
        for effort in Effort::ALL {
            assert_eq!(ask(&client, effort, true).await, "ok", "{effort}");
        }
        for body in bodies.lock().unwrap().iter() {
            assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
            assert!(body.get("reasoning_effort").is_none(), "{body}");
        }
    }
}

#[tokio::test]
async fn thinking_left_on_keeps_its_effort() {
    let (endpoint, bodies) = serve(Some(REFUSES_THE_PAIR)).await;
    let client = LlamaCpp::new(reqwest::Client::new(), endpoint);
    assert_eq!(ask(&client, Effort::High, false).await, "ok");
    let body = bodies.lock().unwrap()[0].clone();
    assert_eq!(body["reasoning_effort"], "high", "{body}");
    assert!(body.get("chat_template_kwargs").is_none(), "{body}");
}

#[tokio::test]
async fn a_template_that_reads_only_the_effort_still_gets_it() {
    let (endpoint, bodies) = serve(Some(EFFORT_ONLY)).await;
    let client = LlamaCpp::new(reqwest::Client::new(), endpoint);
    assert_eq!(ask(&client, Effort::Low, true).await, "ok");
    let body = bodies.lock().unwrap()[0].clone();
    assert_eq!(body["reasoning_effort"], "low", "{body}");
}

#[tokio::test]
async fn a_configured_switch_is_settled_too_and_other_endpoints_keep_the_effort() {
    let (endpoint, bodies) = serve(None).await;
    let plain = OpenAiCompatible::new(reqwest::Client::new(), endpoint);
    // Such an endpoint has no switch: `thinking_off` is not sent and the effort stays.
    assert_eq!(ask(&plain, Effort::Low, true).await, "ok");
    // An evaluation's `--thinking off` with an effort.
    let configured = |on: bool| {
        plain
            .clone()
            .with_extra_body(json!({"chat_template_kwargs": {"enable_thinking": on}}))
    };
    assert_eq!(ask(&configured(false), Effort::Low, false).await, "ok");
    assert_eq!(ask(&configured(true), Effort::Low, false).await, "ok");
    let bodies = bodies.lock().unwrap();
    let efforts: Vec<_> = bodies.iter().map(|b| b.get("reasoning_effort")).collect();
    assert_eq!(efforts, [Some(&json!("low")), None, Some(&json!("low"))]);
}
