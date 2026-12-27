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
    ChatClient, ChatClients, ChatRequest, Completion, Endpoint, Enforced, ModelError, RequestSeam,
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
        cache_write_tokens: 0,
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
    assert_eq!(
        reply.completion.usage,
        usage(1_150, 42, 1_000).map(|usage| Usage {
            cache_write_tokens: 100,
            ..usage
        })
    );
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
    assert!(!sent.effort_fitted && sent.logprobs.is_none());
    assert_eq!(sent.enforced, Some(Enforced::Native));
    let support = client.seam_support();
    assert!(!support.temperature && !support.logprobs);
    assert_eq!(support.schema, Some(Enforced::Native));
    let body = &kept.lock().unwrap().bodies[0];
    assert_eq!(body["tool_choice"], json!({ "type": "any" }));
    assert!(body.get("temperature").is_none() && body.get("response_format").is_none());
    assert_eq!(
        body["output_config"],
        json!({ "effort": "max", "format": { "type": "json_schema", "schema": { "type": "object" } } })
    );
}

#[tokio::test]
async fn a_refused_schema_is_left_out_and_the_reply_is_not_claimed_as_enforced() {
    let (base_url, kept) = serve(Arc::new(|body: &Value| {
        if body["output_config"].get("format").is_some() {
            bad_request("output_config.format: not supported for this model")
        } else {
            events(include_str!("fixtures/anthropic/text.sse"))
        }
    }))
    .await;
    let messages = [ChatMessage::user("hi")];
    let seam = RequestSeam {
        schema: Some(r#"{"type":"object"}"#.into()),
        ..RequestSeam::default()
    };
    let sent = client(base_url)
        .stream_seam(
            request("claude-opus-4-1", &messages, &[], None),
            &seam,
            &mut |_| {},
        )
        .await
        .unwrap();
    assert_eq!(sent.enforced, None);
    assert_eq!(kept.lock().unwrap().bodies.len(), 2);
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
fn the_anthropic_kind_and_anthropics_own_host_use_it() {
    let built = |kind: &str, base_url: &str| {
        let endpoint = Endpoint {
            base_url: base_url.into(),
            api_key: Some(KEY.into()),
        };
        let client = ChatClients::default()
            .build(kind, &reqwest::Client::new(), endpoint)
            .unwrap();
        format!("{client:?}")
    };
    let own = "https://api.anthropic.com/v1";
    for (kind, url) in [
        ("openai", own),
        ("anthropic", own),
        ("anthropic", "https://example.com/v1"),
    ] {
        let client = built(kind, url);
        assert!(client.starts_with("AnthropicMessages"), "{kind} {url}");
        assert!(!client.contains(KEY), "{kind} {url}");
    }
    // Another host under `openai` keeps the OpenAI-compatible client, whatever it is called.
    for url in [
        "https://example.com/v1",
        "https://api.anthropic.com.example.com/v1",
        "https://example.com/anthropic.com/v1",
    ] {
        let client = built("openai", url);
        assert!(client.starts_with("OpenAiCompatible"), "{url}: {client}");
    }
}

const LOOP: &str = include_str!("fixtures/anthropic/thinking_tool.sse");
const TEXT: &str = include_str!("fixtures/anthropic/text.sse");
const BETA: &str = "thinking-binding-controls-2026-08-01";

fn thought() -> Value {
    json!({
        "type": "thinking",
        "thinking": "I need the file.",
        "signature": "EqQBCgIYAhIMtoolloopsignature",
    })
}

/// Answers the first request with a thought and a tool call, later ones with text.
async fn looping() -> (String, Kept) {
    let first = AtomicBool::new(true);
    serve(Arc::new(move |_: &Value| {
        events(if first.swap(false, Ordering::SeqCst) {
            LOOP
        } else {
            TEXT
        })
    }))
    .await
}

async fn send(
    client: &dyn ChatClient,
    model: &str,
    messages: &[ChatMessage],
    effort: Option<Effort>,
) -> Completion {
    let tools = [ToolSpec {
        name: "read_file".into(),
        description: "Reads a file.".into(),
        parameters: json!({ "type": "object" }),
    }];
    client
        .stream(request(model, messages, &tools, effort), &mut |_| {})
        .await
        .unwrap()
}

/// The history after the reply to `asked` and the result of its call.
fn after_call(asked: &[ChatMessage], reply: &Completion) -> Vec<ChatMessage> {
    let mut messages = asked.to_vec();
    messages.push(ChatMessage::Assistant {
        content: (!reply.text.is_empty()).then(|| reply.text.clone()),
        tool_calls: reply.tool_calls.clone(),
    });
    messages.push(ChatMessage::Tool {
        tool_call_id: reply.tool_calls[0].id.clone(),
        content: "hello".into(),
    });
    messages
}

fn holds_blocks(body: &Value) -> bool {
    let body = body.to_string();
    body.contains("\"thinking\":\"I need") || body.contains("toolloopsignature")
}

fn beta(headers: &HeaderMap) -> Option<&str> {
    headers.get("anthropic-beta").and_then(|v| v.to_str().ok())
}

#[tokio::test]
async fn a_tool_loop_sends_its_thinking_back_unchanged() {
    let (base_url, kept) = looping().await;
    let client = client(base_url);
    let asked = [ChatMessage::user("read a.txt")];
    let reply = send(
        client.as_ref(),
        "claude-opus-5-6",
        &asked,
        Some(Effort::High),
    )
    .await;
    let messages = after_call(&asked, &reply);
    send(
        client.as_ref(),
        "claude-opus-5-6",
        &messages,
        Some(Effort::High),
    )
    .await;
    let kept = kept.lock().unwrap();
    let (first, second) = (&kept.bodies[0], &kept.bodies[1]);
    assert!(first["thinking"].get("block_binding").is_none());
    assert_eq!(beta(&kept.headers[0]), None);
    assert_eq!(second["messages"][1]["content"][0], thought());
    assert_eq!(second["messages"][1]["content"][1]["type"], "tool_use");
    assert_eq!(
        second["thinking"]["block_binding"],
        json!({ "prefix_mismatch_behavior": "drop_block" })
    );
    assert_eq!(beta(&kept.headers[1]), Some(BETA));
}

#[tokio::test]
async fn an_edited_history_still_asks_for_blocks_to_be_dropped() {
    let (base_url, kept) = looping().await;
    let client = client(base_url);
    let asked = [ChatMessage::user("read a.txt")];
    let reply = send(client.as_ref(), "claude-sonnet-5-6", &asked, None).await;
    let mut messages = after_call(&asked, &reply);
    messages[0] = ChatMessage::user("[summarised]");
    messages.insert(
        0,
        ChatMessage::System {
            content: "New instructions.".into(),
        },
    );
    send(client.as_ref(), "claude-sonnet-5-6", &messages, None).await;
    let kept = kept.lock().unwrap();
    let body = &kept.bodies[1];
    assert!(holds_blocks(body));
    // Adaptive by default: the field is there only to carry the setting.
    assert_eq!(
        body["thinking"],
        json!({ "type": "adaptive",
                "block_binding": { "prefix_mismatch_behavior": "drop_block" } })
    );
    assert_eq!(beta(&kept.headers[1]), Some(BETA));
}

#[tokio::test]
async fn no_binding_goes_where_nothing_thinks_or_checks() {
    for (model, effort, replayed) in [
        ("claude-opus-4-8", None, false),
        ("claude-opus-4-8", Some(Effort::High), true),
        ("claude-haiku-4-5", Some(Effort::High), true),
        ("claude-haiku-4-5", None, false),
    ] {
        let (base_url, kept) = looping().await;
        let client = client(base_url);
        let asked = [ChatMessage::user("read a.txt")];
        let reply = send(client.as_ref(), model, &asked, effort).await;
        send(client.as_ref(), model, &after_call(&asked, &reply), effort).await;
        let kept = kept.lock().unwrap();
        let body = &kept.bodies[1];
        assert_eq!(holds_blocks(body), replayed, "{model} {effort:?}");
        assert!(body["thinking"].get("block_binding").is_none(), "{model}");
        assert_eq!(beta(&kept.headers[1]), None, "{model}");
        if model == "claude-haiku-4-5" && replayed {
            // Budget thinking stays on through a loop whose blocks are at hand.
            assert_eq!(body["thinking"]["type"], "enabled");
        }
    }
}

#[tokio::test]
async fn a_refused_signature_is_retried_once_without_blocks() {
    let first = AtomicBool::new(true);
    let (base_url, kept) = serve(Arc::new(move |body: &Value| {
        if first.swap(false, Ordering::SeqCst) {
            events(LOOP)
        } else if holds_blocks(body) {
            bad_request(
                "messages.1.content.0: Invalid `signature` in `thinking` block. The block is \
                 bound to a different conversation.",
            )
        } else {
            events(TEXT)
        }
    }))
    .await;
    let client = client(base_url);
    let asked = [ChatMessage::user("read a.txt")];
    let effort = Some(Effort::High);
    let reply = send(client.as_ref(), "claude-opus-5-6", &asked, effort).await;
    let messages = after_call(&asked, &reply);
    send(client.as_ref(), "claude-opus-5-6", &messages, effort).await;
    send(client.as_ref(), "claude-opus-5-6", &messages, effort).await;
    let kept = kept.lock().unwrap();
    assert_eq!(kept.bodies.len(), 4);
    assert!(holds_blocks(&kept.bodies[1]));
    for at in [2, 3] {
        assert!(!holds_blocks(&kept.bodies[at]));
        assert!(kept.bodies[at]["thinking"].get("block_binding").is_none());
        assert_eq!(beta(&kept.headers[at]), None);
        // The refusal was of the blocks, not of the effort.
        assert_eq!(kept.bodies[at]["output_config"]["effort"], "high");
    }
}

#[tokio::test]
async fn another_provider_is_sent_no_claude_blocks() {
    let (base_url, _) = looping().await;
    let asked = [ChatMessage::user("read a.txt")];
    let effort = Some(Effort::High);
    let reply = send(client(base_url).as_ref(), "claude-opus-5-6", &asked, effort).await;
    let (other, kept) = replying(TEXT).await;
    send(
        other.as_ref(),
        "claude-opus-5-6",
        &after_call(&asked, &reply),
        effort,
    )
    .await;
    assert!(!holds_blocks(&kept.lock().unwrap().bodies[0]));
}

#[tokio::test]
async fn a_text_reply_gets_its_thinking_back_only_after_the_same_history() {
    let first = AtomicBool::new(true);
    let (base_url, kept) = serve(Arc::new(move |_: &Value| {
        events(if first.swap(false, Ordering::SeqCst) {
            include_str!("fixtures/anthropic/thinking.sse")
        } else {
            TEXT
        })
    }))
    .await;
    let client = client(base_url);
    let asked = [ChatMessage::user("which is cheaper?")];
    let reply = send(client.as_ref(), "claude-opus-5-6", &asked, None).await;
    for question in ["which is cheaper?", "something else"] {
        let messages = [
            ChatMessage::user(question),
            ChatMessage::Assistant {
                content: Some(reply.text.clone()),
                tool_calls: Vec::new(),
            },
            ChatMessage::user("thanks"),
        ];
        send(client.as_ref(), "claude-opus-5-6", &messages, None).await;
    }
    let kept = kept.lock().unwrap();
    assert_eq!(
        kept.bodies[1]["messages"][1]["content"][0]["type"],
        "thinking"
    );
    assert_eq!(kept.bodies[2]["messages"][1]["content"][0]["type"], "text");
}

#[tokio::test]
async fn every_family_gets_its_body_fields_and_headers_for_every_level() {
    let (client, kept) = replying(include_str!("fixtures/anthropic/text.sse")).await;
    let messages = [ChatMessage::user("hi")];
    // Model, whether it takes `output_config.effort`, whether `max` stays `max`.
    let families = [
        ("claude-opus-4-5", true, false),
        ("claude-sonnet-4-6", true, true),
        ("claude-opus-4-7", true, true),
        ("claude-opus-4-8", true, true),
        ("claude-sonnet-5", true, true),
        ("claude-opus-5-6", true, true),
        ("claude-haiku-4-5", false, false),
    ];
    for (model, takes, max) in families {
        for effort in Effort::ALL {
            client
                .stream(request(model, &messages, &[], Some(effort)), &mut |_| {})
                .await
                .unwrap();
            let seen = kept.lock().unwrap();
            let body = seen.bodies.last().unwrap();
            let headers = seen.headers.last().unwrap();
            assert_eq!(headers["anthropic-version"], "2026-10-21");
            assert_eq!(headers["authorization"], format!("Bearer {KEY}").as_str());
            let level = match effort {
                Effort::Max if !max => Effort::High,
                level => level,
            };
            let expected = takes.then(|| level.as_str());
            assert_eq!(
                body["output_config"]["effort"].as_str(),
                expected,
                "{model} {effort:?}"
            );
            assert!(body.get("temperature").is_none());
        }
    }
}
