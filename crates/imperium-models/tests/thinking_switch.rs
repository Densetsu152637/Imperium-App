//! The effort of a request fits the model's chat template: none beside switched-off thinking,
//! and only a level the template knows. Some templates (Qwen4's) raise an exception on anything
//! else, and llama.cpp answers HTTP 500.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use imperium_api::{ChatMessage, Effort};
use imperium_models::{
    ChatClient, ChatRequest, Endpoint, LlamaCpp, ModelError, OpenAiCompatible, RequestSeam,
    SeamCompletion,
};
use serde_json::{Value, json};

/// The template's own rule, cut down to its thinking settings.
const REFUSES_THE_PAIR: &str = "{%- if enable_thinking is false and reasoning_effort != 'off' -%}{{- raise_exception('Conflicting thinking settings') -}}";
/// The levels it knows, as Qwen4's template tests them.
const LISTS_ITS_EFFORTS: &str = "{%- if reasoning_effort is not none and reasoning_effort not in ('xhigh', 'high', 'low', 'off') -%}{{- raise_exception('Unexpected reasoning effort') -}}{%- endif -%}{%- if enable_thinking is false and reasoning_effort != 'off' -%}{{- raise_exception('Conflicting thinking settings') -}}{%- endif -%}";
const EFFORT_ONLY: &str = "Reasoning: {{ reasoning_effort }}";

/// A llama.cpp stand-in that keeps the bodies it is sent. One whose `template` reads the switch,
/// or that has no `/props` to show one, refuses an effort beside switched-off thinking.
async fn serve(template: Option<&'static str>) -> (Endpoint, Arc<Mutex<Vec<Value>>>) {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let kept = Arc::clone(&bodies);
    let strict = template != Some(EFFORT_ONLY);
    let lists = template == Some(LISTS_ITS_EFFORTS);
    let mut app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let kept = Arc::clone(&kept);
            async move {
                let off = body["chat_template_kwargs"]["enable_thinking"] == json!(false);
                let options = &body["chat_template_kwargs"];
                let unknown = lists
                    && [&body, &body["chat_template_kwargs"]]
                        .into_iter()
                        .filter_map(|place| place["reasoning_effort"].as_str())
                        .any(|level| !["xhigh", "high", "low", "off"].contains(&level));
                let effort =
                    body["reasoning_effort"].is_string() || options["reasoning_effort"].is_string();
                kept.lock().unwrap().push(body);
                if strict && off && effort {
                    let refusal = "Jinja Exception: Conflicting thinking settings";
                    return (StatusCode::INTERNAL_SERVER_ERROR, refusal).into_response();
                }
                if unknown {
                    let refusal = "Jinja Exception: Unexpected reasoning effort";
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

async fn send(
    client: &dyn ChatClient,
    effort: Effort,
    thinking_off: bool,
) -> Result<SeamCompletion, ModelError> {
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
    client.stream_seam(request, &seam, &mut |_| {}).await
}

/// Sends one request at `effort` and returns its reply's text.
async fn ask(client: &dyn ChatClient, effort: Effort, thinking_off: bool) -> String {
    let sent = send(client, effort, thinking_off).await;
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

/// An evaluation's client: `--thinking off` and other template options as configured fields.
fn configured(endpoint: Endpoint, kwargs: &Value) -> OpenAiCompatible {
    OpenAiCompatible::new(reqwest::Client::new(), endpoint)
        .with_extra_body(json!({ "chat_template_kwargs": kwargs }))
}

#[tokio::test]
async fn a_configured_switch_is_settled_on_this_machine_too() {
    let (endpoint, bodies) = serve(Some(REFUSES_THE_PAIR)).await;
    // An endpoint without the switch is not sent `thinking_off`, and the effort stays.
    let plain = OpenAiCompatible::new(reqwest::Client::new(), endpoint.clone());
    assert_eq!(ask(&plain, Effort::Low, true).await, "ok");
    let off = configured(
        endpoint.clone(),
        &json!({"enable_thinking": false, "reasoning_effort": "high", "keep": 1}),
    );
    assert_eq!(ask(&off, Effort::Low, false).await, "ok");
    let on = configured(endpoint, &json!({"enable_thinking": true}));
    assert_eq!(ask(&on, Effort::Low, false).await, "ok");
    let bodies = bodies.lock().unwrap();
    let efforts: Vec<_> = bodies.iter().map(|b| b.get("reasoning_effort")).collect();
    assert_eq!(efforts, [Some(&json!("low")), None, Some(&json!("low"))]);
    assert_eq!(
        bodies[1]["chat_template_kwargs"],
        json!({"enable_thinking": false, "keep": 1}),
        "the effort among the template's options goes too"
    );
}

#[tokio::test]
async fn a_configured_switch_an_effort_only_template_does_not_read_keeps_the_effort() {
    let (endpoint, bodies) = serve(Some(EFFORT_ONLY)).await;
    let client = configured(endpoint, &json!({"enable_thinking": false}));
    assert_eq!(ask(&client, Effort::Low, false).await, "ok");
    assert_eq!(bodies.lock().unwrap()[0]["reasoning_effort"], "low");
}

#[tokio::test]
async fn the_result_says_which_effort_was_sent() {
    let (endpoint, _bodies) = serve(Some(REFUSES_THE_PAIR)).await;
    let client = LlamaCpp::new(reqwest::Client::new(), endpoint);
    let sent = send(&client, Effort::Max, false).await.unwrap();
    assert_eq!(sent.effort.as_deref(), Some("high"), "max is sent as high");
    let sent = send(&client, Effort::Max, true).await.unwrap();
    assert_eq!(sent.effort, None);
}

#[tokio::test]
async fn an_effort_the_template_does_not_know_is_sent_as_the_nearest_it_does() {
    let (endpoint, bodies) = serve(Some(LISTS_ITS_EFFORTS)).await;
    let client = LlamaCpp::new(reqwest::Client::new(), endpoint.clone());
    for (asked, level) in [
        (Effort::Low, "low"),
        (Effort::Medium, "high"),
        (Effort::High, "high"),
        (Effort::Max, "high"),
    ] {
        let sent = send(&client, asked, false).await.unwrap();
        assert_eq!(sent.effort.as_deref(), Some(level), "{asked}");
        assert_eq!(sent.effort_fitted, asked == Effort::Medium, "{asked}");
    }
    // Every way to call the client, and an evaluation's client, does the same.
    let messages = [ChatMessage::user("hi")];
    let request = ChatRequest {
        model: "m",
        messages: &messages,
        tools: &[],
        slot: None,
        max_tokens: None,
        effort: Some(Effort::Medium),
    };
    client.stream(request, &mut |_| {}).await.unwrap();
    client.stream_deltas(request, &mut |_| {}).await.unwrap();
    let plain = OpenAiCompatible::new(reqwest::Client::new(), endpoint);
    plain.stream(request, &mut |_| {}).await.unwrap();
    for body in &bodies.lock().unwrap()[4..] {
        assert_eq!(body["reasoning_effort"], "high", "{body}");
    }
    // Switched-off thinking still carries none.
    let sent = send(&client, Effort::Medium, true).await.unwrap();
    assert_eq!(sent.effort, None);
}

#[tokio::test]
async fn a_template_that_lists_no_efforts_is_sent_the_one_asked_for() {
    for template in [Some(REFUSES_THE_PAIR), Some(EFFORT_ONLY), None] {
        let (endpoint, _bodies) = serve(template).await;
        let client = LlamaCpp::new(reqwest::Client::new(), endpoint);
        let sent = send(&client, Effort::Medium, false).await.unwrap();
        assert_eq!(sent.effort.as_deref(), Some("medium"), "{template:?}");
    }
}

#[tokio::test]
async fn an_effort_among_the_template_options_is_fitted_too() {
    let (endpoint, bodies) = serve(Some(LISTS_ITS_EFFORTS)).await;
    let nested = configured(endpoint.clone(), &json!({"reasoning_effort": "medium"}));
    let sent = send(&nested, Effort::Low, false).await.unwrap();
    assert!(sent.effort_fitted);
    let known = configured(endpoint, &json!({"reasoning_effort": "low"}));
    let sent = send(&known, Effort::High, false).await.unwrap();
    assert!(!sent.effort_fitted);
    let bodies = bodies.lock().unwrap();
    let options = |at: usize| bodies[at]["chat_template_kwargs"]["reasoning_effort"].clone();
    assert_eq!((options(0), options(1)), (json!("high"), json!("low")));
}
