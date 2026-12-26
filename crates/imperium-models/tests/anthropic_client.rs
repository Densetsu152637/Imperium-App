//! The `anthropic` endpoint kind against a local server that answers with replies written from
//! Anthropic's documentation (`tests/fixtures/anthropic/`): platform.claude.com/docs/en,
//! build-with-claude/streaming and api/errors.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use imperium_api::{ChatMessage, Effort, ToolCall, ToolSpec, Usage};
use imperium_models::{
    ChatClient, ChatClients, ChatRequest, Completion, Endpoint, ModelError, RequestSeam,
    SeamCompletion, StreamDelta, ToolChoice,
};
use serde_json::{Value, json};

/// A made-up key.
const KEY: &str = "sk-ant-api03-test-0000000000000000000000000000";

/// What the server was sent.
#[derive(Debug, Default)]
struct Received {
    headers: Vec<HeaderMap>,
    bodies: Vec<Value>,
}

type Kept = Arc<Mutex<Received>>;
type Answer = Arc<dyn Fn(&Value) -> Response + Send + Sync>;

async fn serve(answer: Answer) -> (String, Kept) {
    let kept: Kept = Arc::default();
    let seen = Arc::clone(&kept);
    let app = Router::new().route(
        "/v1/messages",
        post(
            move |headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
                let seen = Arc::clone(&seen);
                let answer = Arc::clone(&answer);
                async move {
                    let response = answer(&body);
                    let mut seen = seen.lock().unwrap();
                    seen.headers.push(headers);
                    seen.bodies.push(body);
                    response
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (base_url, kept)
}

fn events(reply: &'static str) -> Response {
    ([("content-type", "text/event-stream")], reply).into_response()
}

fn client(base_url: String) -> Arc<dyn ChatClient> {
    let endpoint = Endpoint {
        base_url,
        api_key: Some(KEY.into()),
    };
    ChatClients::default()
        .build("anthropic", &reqwest::Client::new(), endpoint)
        .unwrap()
}

async fn replying(reply: &'static str) -> (Arc<dyn ChatClient>, Kept) {
    let (base_url, kept) = serve(Arc::new(move |_: &Value| events(reply))).await;
    (client(base_url), kept)
}

fn request<'a>(
    model: &'a str,
    messages: &'a [ChatMessage],
    tools: &'a [ToolSpec],
    effort: Option<Effort>,
) -> ChatRequest<'a> {
    ChatRequest {
        model,
        messages,
        tools,
        slot: None,
        max_tokens: None,
        effort,
    }
}

/// A reply, with its reasoning and text as they streamed.
struct Reply {
    completion: Completion,
    text: String,
    thinking: String,
}

async fn ask(client: &dyn ChatClient) -> Result<Reply, ModelError> {
    let messages = [ChatMessage::user("hi")];
    let (mut text, mut thinking) = (String::new(), String::new());
    let completion = client
        .stream_deltas(
            request("claude-opus-5-6", &messages, &[], Some(Effort::Low)),
            &mut |delta| match delta {
                StreamDelta::Text(part) => text.push_str(part),
                StreamDelta::Thinking(part) => thinking.push_str(part),
            },
        )
        .await?;
    Ok(Reply {
        completion,
        text,
        thinking,
    })
}

async fn decoded(reply: &'static str) -> Reply {
    let (client, _) = replying(reply).await;
    ask(client.as_ref()).await.unwrap()
}

async fn refused(reply: &'static str) -> ModelError {
    let (client, _) = replying(reply).await;
    ask(client.as_ref()).await.err().unwrap()
}

fn usage(prompt_tokens: u64, completion_tokens: u64, cached_tokens: u64) -> Option<Usage> {
    Some(Usage {
        prompt_tokens,
        completion_tokens,
        cached_tokens,
        charged: None,
        cost_unknown: false,
    })
}

fn calls(completion: &Completion) -> Vec<(&str, &str, &str)> {
    completion
        .tool_calls
        .iter()
        .map(|call: &ToolCall| {
            (
                call.id.as_str(),
                call.function.name.as_str(),
                call.function.arguments.as_str(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_text_reply() {
    let reply = decoded(include_str!("fixtures/anthropic/text.sse")).await;
    let completion = reply.completion;
    assert_eq!(
        (completion.text.as_str(), reply.text.as_str()),
        ("Hello!", "Hello!")
    );
    assert_eq!(completion.finish_reason.as_deref(), Some("stop"));
    assert_eq!(completion.usage, usage(25, 15, 0));
    assert!(completion.first_token.is_some() && completion.tool_calls.is_empty());
}

#[tokio::test]
async fn thinking_streams_apart_from_the_text() {
    let reply = decoded(include_str!("fixtures/anthropic/thinking.sse")).await;
    assert_eq!(reply.thinking, "Compare both orders, then add tax.");
    assert_eq!(reply.completion.text, "The first is cheaper.");
    assert_eq!(reply.completion.usage, usage(25, 40, 0));
}

#[tokio::test]
async fn redacted_thinking_shows_nothing() {
    let reply = decoded(include_str!("fixtures/anthropic/redacted_thinking.sse")).await;
    assert_eq!(
        (reply.thinking.as_str(), reply.completion.text.as_str()),
        ("", "Done.")
    );
}

#[tokio::test]
async fn parallel_tool_calls_keep_their_own_input() {
    let reply = decoded(include_str!("fixtures/anthropic/parallel_tools.sse")).await;
    assert_eq!(
        reply.completion.finish_reason.as_deref(),
        Some("tool_calls")
    );
    assert_eq!(reply.completion.text, "Let's check.");
    assert_eq!(
        calls(&reply.completion),
        [
            (
                "toolu_01T1x1fJ34qAmk2tNTrN7Up6",
                "get_weather",
                r#"{"location": "San Francisco, CA"}"#,
            ),
            ("toolu_01A09q90qw90lq917835lq9", "get_time", "{}"),
        ]
    );
    assert_eq!(reply.completion.usage, usage(472, 89, 0));
}

#[tokio::test]
async fn pings_and_kinds_not_known_are_ignored() {
    let reply = decoded(include_str!("fixtures/anthropic/ping_unknown.sse")).await;
    assert_eq!(reply.completion.text, "ok");
    assert!(reply.completion.tool_calls.is_empty());
}

#[tokio::test]
async fn an_error_in_the_stream_fails_the_call() {
    let error = refused(include_str!("fixtures/anthropic/stream_error.sse")).await;
    let ModelError::Stream(failure) = &error else {
        panic!("{error:?}");
    };
    assert!(failure.diagnostic().contains("Overloaded"));
}

#[tokio::test]
async fn a_stream_without_message_stop_is_truncated() {
    let error = refused(include_str!("fixtures/anthropic/truncated.sse")).await;
    assert!(matches!(error, ModelError::Decode(_)), "{error:?}");
}

#[tokio::test]
async fn a_cut_off_reply_ends_for_length_with_the_call_as_far_as_it_got() {
    let reply = decoded(include_str!("fixtures/anthropic/max_tokens.sse")).await;
    assert_eq!(reply.completion.finish_reason.as_deref(), Some("length"));
    assert_eq!(
        calls(&reply.completion),
        [("toolu_cut", "write_file", r#"{"path": "a"#)]
    );
}

#[tokio::test]
async fn a_refusal_says_so_and_runs_no_tool() {
    let reply = decoded(include_str!("fixtures/anthropic/refusal.sse")).await;
    assert_eq!(
        reply.completion.finish_reason.as_deref(),
        Some("content_filter")
    );
    assert!(reply.completion.tool_calls.is_empty());
    assert_eq!(
        reply.completion.text,
        "I can't\n\n[Claude declined to answer this request.]"
    );
    assert_eq!(reply.text, reply.completion.text);
}

#[tokio::test]
async fn cached_tokens_count_in_the_prompt() {
    let reply = decoded(include_str!("fixtures/anthropic/cached_usage.sse")).await;
    assert_eq!(reply.completion.usage, usage(1_150, 42, 1_000));
}

#[tokio::test]
async fn the_request_goes_to_messages_with_its_headers_and_no_key_elsewhere() {
    let (client, kept) = replying(include_str!("fixtures/anthropic/text.sse")).await;
    ask(client.as_ref()).await.unwrap();
    let kept = kept.lock().unwrap();
    let headers = &kept.headers[0];
    assert_eq!(headers["anthropic-version"], "2026-10-21");
    assert_eq!(headers["authorization"], format!("Bearer {KEY}").as_str());
    assert!(!headers.contains_key("x-api-key") && !headers.contains_key("anthropic-beta"));
    let body = &kept.bodies[0];
    assert_eq!(body["stream"], true);
    assert_eq!(body["output_config"], json!({ "effort": "low" }));
    assert!(!body.to_string().contains(KEY));
}

#[tokio::test]
async fn the_seam_sends_its_tool_choice_and_reports_the_effort() {
    let (client, kept) = replying(include_str!("fixtures/anthropic/text.sse")).await;
    let messages = [ChatMessage::user("hi")];
    let tools = [ToolSpec {
        name: "a".into(),
        description: "A.".into(),
        parameters: json!({ "type": "object" }),
    }];
    let seam = RequestSeam {
        tool_choice: Some(ToolChoice::Required),
        temperature: Some(0.2),
        schema: Some(r#"{"type":"object"}"#.into()),
        logprobs: Some(2),
        ..RequestSeam::default()
    };
    let sent: SeamCompletion = client
        .stream_seam(
            request("claude-opus-4-8", &messages, &tools, Some(Effort::Max)),
            &seam,
            &mut |_| {},
        )
        .await
        .unwrap();
    assert_eq!(sent.effort.as_deref(), Some("max"));
    assert!(!sent.effort_fitted && sent.enforced.is_none() && sent.logprobs.is_none());
    let support = client.seam_support();
    assert!(!support.temperature && support.schema.is_none() && !support.logprobs);
    let body = &kept.lock().unwrap().bodies[0];
    assert_eq!(body["tool_choice"], json!({ "type": "any" }));
    assert!(body.get("temperature").is_none() && body.get("response_format").is_none());
}

/// An error reply that repeats the key, as a proxy might.
fn failing(status: u16, kind: &str) -> Answer {
    let body = json!({
        "type": "error",
        "error": { "type": kind, "message": format!("no: Bearer {KEY}") },
        "request_id": "req_011CSHoEeqs5C35K2UUqR7Fy",
    })
    .to_string();
    Arc::new(move |_: &Value| {
        (
            StatusCode::from_u16(status).unwrap(),
            [("retry-after", "7")],
            body.clone(),
        )
            .into_response()
    })
}

#[tokio::test]
async fn rate_limit_and_overload_are_usage_limits_and_no_error_holds_the_key() {
    for (status, kind, usage_limit) in [
        (429, "rate_limit_error", true),
        (529, "overloaded_error", true),
        (401, "authentication_error", false),
        (413, "request_too_large", false),
        (500, "api_error", false),
    ] {
        let (base_url, _) = serve(failing(status, kind)).await;
        let client = client(base_url);
        assert!(!format!("{client:?}").contains(KEY));
        let error = ask(client.as_ref()).await.err().unwrap();
        assert!(
            matches!(&error, ModelError::Status { status: got, .. } if *got == status),
            "{error:?}"
        );
        // The engine waits and retries what is a usage limit.
        assert_eq!(error.is_usage_limit(), usage_limit, "{status}");
        assert_eq!(error.retry_after_s(), Some(7));
        let said = format!("{error} {error:?}");
        assert!(said.contains(kind) && !said.contains(KEY), "{said}");
    }
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = format!("http://{}/v1/messages", other.local_addr().unwrap());
    let hit = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&hit);
    tokio::spawn(async move {
        if other.accept().await.is_ok() {
            seen.store(true, Ordering::SeqCst);
        }
    });
    let (base_url, _) = serve(Arc::new(move |_: &Value| {
        (
            StatusCode::TEMPORARY_REDIRECT,
            [("location", target.clone())],
        )
            .into_response()
    }))
    .await;
    let error = ask(client(base_url).as_ref()).await.err().unwrap();
    assert!(
        matches!(error, ModelError::Status { status: 307, .. }),
        "{error:?}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!hit.load(Ordering::SeqCst), "the redirect was followed");
}

fn bad_request(message: &str) -> Response {
    let body = json!({
        "type": "error",
        "error": { "type": "invalid_request_error", "message": message },
    });
    (StatusCode::BAD_REQUEST, body.to_string()).into_response()
}

#[tokio::test]
async fn a_refused_effort_is_left_out_and_not_sent_to_that_model_again() {
    let (base_url, kept) = serve(Arc::new(|body: &Value| {
        if body.get("output_config").is_some() {
            bad_request("output_config.effort: this model does not support it")
        } else {
            events(include_str!("fixtures/anthropic/text.sse"))
        }
    }))
    .await;
    let client = client(base_url);
    let messages = [ChatMessage::user("hi")];
    for _ in 0..2 {
        let sent = client
            .stream_seam(
                request("claude-opus-9", &messages, &[], Some(Effort::High)),
                &RequestSeam::default(),
                &mut |_| {},
            )
            .await
            .unwrap();
        assert_eq!(sent.effort, None);
        assert!(sent.effort_fitted);
    }
    let kept = kept.lock().unwrap();
    let sent: Vec<_> = kept
        .bodies
        .iter()
        .map(|body| {
            (
                body.get("output_config").is_some(),
                body.get("thinking").is_some(),
            )
        })
        .collect();
    assert_eq!(sent, [(true, true), (false, false), (false, false)]);
}

#[tokio::test]
async fn a_refused_reply_limit_is_lowered() {
    let (base_url, kept) = serve(Arc::new(|body: &Value| {
        if body["max_tokens"].as_u64() > Some(10_000) {
            bad_request("max_tokens: too large for this model")
        } else {
            events(include_str!("fixtures/anthropic/text.sse"))
        }
    }))
    .await;
    let client = client(base_url);
    let messages = [ChatMessage::user("hi")];
    for _ in 0..2 {
        client
            .stream(
                request("claude-opus-4-8", &messages, &[], None),
                &mut |_| {},
            )
            .await
            .unwrap();
    }
    let kept = kept.lock().unwrap();
    let limits: Vec<_> = kept
        .bodies
        .iter()
        .map(|body| body["max_tokens"].clone())
        .collect();
    assert_eq!(limits, [json!(128_000), json!(8_000), json!(8_000)]);
}

#[test]
fn only_the_anthropic_kind_uses_it() {
    let built = |kind: &str| {
        let endpoint = Endpoint {
            base_url: "https://api.anthropic.com/v1".into(),
            api_key: Some(KEY.into()),
        };
        let client = ChatClients::default()
            .build(kind, &reqwest::Client::new(), endpoint)
            .unwrap();
        format!("{client:?}")
    };
    assert!(built("openai").starts_with("OpenAiCompatible"));
    assert!(built("anthropic").starts_with("AnthropicMessages"));
    assert!(!built("anthropic").contains(KEY));
}
