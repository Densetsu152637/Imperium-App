//! Tests of the wire requests and the assembly of replies.

#[test]
fn llama_cpp_context_overflow_is_told_from_other_refusals() {
    let status = |status: u16, body: &str| ModelError::Status {
        status,
        body: body.into(),
        retry_after_s: None,
    };
    assert!(status(400, "Context size has been exceeded.").is_context_overflow());
    assert!(status(500, "{\"error\":\"Context size has been exceeded\"}").is_context_overflow());
    let prompt = r#"{"error":{"code":400,"message":"request (25491 tokens) exceeds the available context size (20736 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":25491,"n_ctx":20736}}"#;
    assert!(status(400, prompt).is_context_overflow());
    assert_eq!(status(400, prompt).context_limit(), Some(20_736));
    assert!(
        status(
            400,
            "request (24065 tokens) exceeds the available context size (13056 tokens)"
        )
        .is_context_overflow()
    );
    assert_eq!(
        status(
            400,
            "request (24065 tokens) exceeds the available context size (13056 tokens)"
        )
        .context_limit(),
        Some(13_056)
    );
    assert!(status(400, prompt).is_prompt_too_large());
    assert_eq!(status(400, prompt).refused_prompt_tokens(), Some(25_491));
    assert_eq!(
        status(
            400,
            "request (24065 tokens) exceeds the available context size (13056 tokens)"
        )
        .refused_prompt_tokens(),
        Some(24_065)
    );
    assert_eq!(
        status(400, "Context size has been exceeded.").refused_prompt_tokens(),
        None
    );
    assert_eq!(status(400, "invalid request").refused_prompt_tokens(), None);
    assert!(!status(400, "Context size has been exceeded.").is_prompt_too_large());
    assert_eq!(
        status(400, "Context size has been exceeded.").context_limit(),
        None
    );
    assert_eq!(status(400, "invalid request").context_limit(), None);
    assert!(!status(400, "invalid request").is_context_overflow());
    // A mention of the window that is not a refusal over it is not an overflow.
    assert!(!status(400, "invalid n_ctx value").is_context_overflow());
    assert_eq!(status(400, "invalid n_ctx value").context_limit(), None);
    assert!(!status(429, "slow down").is_context_overflow());
    assert!(!ModelError::Decode("bad frame".into()).is_context_overflow());
}

use super::*;
use crate::seam::SamplingFields;
use axum::Router;
use axum::routing::post;

async fn fake_endpoint(body: &'static str) -> Endpoint {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || async move { ([("content-type", "text/event-stream")], body) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Endpoint {
        base_url,
        api_key: Some("k".into()),
    }
}

/// An endpoint that keeps the last request body it was sent and answers `reply`.
async fn recording_endpoint(
    route: &'static str,
    reply: &'static str,
) -> (
    Endpoint,
    std::sync::Arc<std::sync::Mutex<Option<serde_json::Value>>>,
) {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
    let kept = std::sync::Arc::clone(&seen);
    let app = Router::new().route(
        route,
        post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let kept = std::sync::Arc::clone(&kept);
            async move {
                *kept.lock().unwrap() = Some(body);
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (
        Endpoint {
            base_url,
            api_key: None,
        },
        seen,
    )
}

fn plain_request<'a>(messages: &'a [ChatMessage]) -> ChatRequest<'a> {
    ChatRequest {
        model: "m",
        messages,
        tools: &[],
        slot: None,
        max_tokens: None,
        effort: None,
    }
}

#[tokio::test]
async fn the_seam_is_sent_in_the_form_the_endpoint_takes_and_its_results_come_back() {
    let (endpoint, seen) = recording_endpoint(
            "/v1/chat/completions",
            concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"\\\"a\\\"\"},\"logprobs\":{\"content\":[{\"token\":\"a\",\"logprob\":-0.5,\"top_logprobs\":[{\"token\":\"a\",\"logprob\":-0.5},{\"token\":\"b\",\"logprob\":-1.5}]}]}}]}

",
                "data: [DONE]

",
            ),
        )
        .await;
    let seam = RequestSeam {
        schema: Some(r#"{"type":"string"}"#.into()),
        logprobs: Some(2),
        temperature: Some(0.25),
        top_p: Some(0.8),
        top_k: Some(20),
        thinking_cap: Some(999),
        ..RequestSeam::default()
    };
    let messages = [ChatMessage::user("hi")];
    let sent = stream_chat_seam(
        &reqwest::Client::new(),
        &endpoint,
        plain_request(&messages),
        None,
        Some(SeamWire {
            seam: Some(&seam),
            support: SeamSupport {
                schema: Some(Enforced::Native),
                logprobs: true,
                raw: false,
                temperature: true,
                sampling: SamplingFields {
                    top_k: false,
                    ..SamplingFields::ALL
                },
                thinking_switch: false,
            },
        }),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(sent.enforced, Some(Enforced::Native));
    let tokens = sent.logprobs.expect("log probabilities came back");
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].top, vec![("a".into(), -0.5), ("b".into(), -1.5)]);
    let body = seen.lock().unwrap().clone().unwrap();
    assert_eq!(body["response_format"]["json_schema"]["strict"], true);
    assert_eq!(body["logprobs"], true);
    assert_eq!(body["top_logprobs"], 2);
    assert_eq!(body["temperature"], 0.25);
    assert_eq!(body["top_p"], 0.8);
    assert!(body.get("top_k").is_none(), "this endpoint sends no top_k");
    assert!(
        !body.to_string().contains("999"),
        "the thinking cap is reserved"
    );

    // A request with no seam is sent as it always was.
    stream_chat_seam(
        &reqwest::Client::new(),
        &endpoint,
        plain_request(&messages),
        None,
        None,
        |_| {},
    )
    .await
    .unwrap();
    let body = seen.lock().unwrap().clone().unwrap();
    for field in [
        "response_format",
        "json_schema",
        "logprobs",
        "temperature",
        "tool_choice",
    ] {
        assert!(body.get(field).is_none(), "{field}");
    }
}

#[test]
fn openrouter_is_told_to_require_the_parameters_sent() {
    let mut body = json!({ "provider": { "order": ["a"], "require_parameters": false } });
    require_parameters(&mut body, "https://openrouter.ai/api/v1");
    assert_eq!(body["provider"]["require_parameters"], true);
    assert_eq!(
        body["provider"]["order"][0], "a",
        "the configured routing is kept"
    );
    let mut body = json!({});
    require_parameters(&mut body, "https://api.openai.com/v1");
    assert!(body.get("provider").is_none());
    assert!(on_host("https://eu.openrouter.ai/api/v1", "openrouter.ai"));
    assert!(!on_host("https://notopenrouter.ai/v1", "openrouter.ai"));
}

#[tokio::test]
async fn a_raw_completion_goes_to_the_completions_route_without_a_template() {
    let (endpoint, seen) = recording_endpoint(
            "/v1/completions",
            concat!(
                "data: {\"choices\":[{\"text\":\"4\",\"logprobs\":{\"tokens\":[\"4\"],\"token_logprobs\":[-0.1],\"top_logprobs\":[{\"4\":-0.1}]}}]}

",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}

",
                "data: [DONE]

",
            ),
        )
        .await;
    let mut streamed = String::new();
    let sent = stream_completion(
        &reqwest::Client::new(),
        &endpoint,
        RawRequest {
            model: "m",
            prompt: "2+2=",
            max_tokens: Some(4),
            slot: Some(2),
        },
        &RequestSeam {
            logprobs: Some(1),
            temperature: Some(0.0),
            top_k: Some(5),
            schema: Some("{}".into()),
            ..RequestSeam::default()
        },
        SeamSupport {
            schema: None,
            logprobs: true,
            raw: true,
            temperature: true,
            sampling: SamplingFields::ALL,
            thinking_switch: true,
        },
        |t| streamed.push_str(t),
    )
    .await
    .unwrap();
    assert_eq!(streamed, "4");
    assert_eq!(sent.completion.text, "4");
    assert_eq!(sent.completion.usage.map(|u| u.prompt_tokens), Some(3));
    assert_eq!(sent.logprobs.map(|t| t[0].logprob), Some(-0.1));
    let body = seen.lock().unwrap().clone().unwrap();
    assert_eq!(body["prompt"], "2+2=");
    assert!(body.get("messages").is_none() && body.get("response_format").is_none());
    assert_eq!(body["max_tokens"], 4);
    assert_eq!(body["top_k"], 5);
    assert_eq!(body["id_slot"], 2, "a raw completion pins its slot too");
}

#[tokio::test]
async fn text_tool_calls_and_usage_are_assembled_from_the_stream() {
    let endpoint = fake_endpoint(concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"pa\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"th\\\":\\\"a\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":5,\"prompt_tokens_details\":{\"cached_tokens\":4}}}\n\n",
            "data: [DONE]\n\n",
        ))
        .await;

    let mut streamed = String::new();
    let completion = stream_chat(
        &reqwest::Client::new(),
        &endpoint,
        ChatRequest {
            model: "m",
            messages: &[ChatMessage::user("hi")],
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: None,
        },
        |text| streamed.push_str(text),
    )
    .await
    .unwrap();

    assert_eq!(streamed, "Hello");
    assert_eq!(completion.text, "Hello");
    assert_eq!(completion.tool_calls.len(), 1);
    assert_eq!(completion.tool_calls[0].id, "c1");
    assert_eq!(completion.tool_calls[0].function.name, "read_file");
    assert_eq!(
        completion.tool_calls[0].function.arguments,
        r#"{"path":"a"}"#
    );
    assert_eq!(
        completion.usage,
        Some(Usage {
            prompt_tokens: 12,
            completion_tokens: 5,
            cached_tokens: 4,
            cache_write_tokens: 0,
            charged: None,
            cost_unknown: false,
        })
    );
}

#[tokio::test]
async fn reasoning_marks_the_first_token_without_becoming_reply_text() {
    let endpoint = fake_endpoint(concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Let me think\"}}]}

",
        "data: {\"choices\":[{\"delta\":{\"reasoning\":\" more\"}}]}

",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":40}}

",
        "data: [DONE]

",
    ))
    .await;

    let mut streamed = String::new();
    let before = Instant::now();
    let completion = stream_chat(
        &reqwest::Client::new(),
        &endpoint,
        ChatRequest {
            model: "m",
            messages: &[],
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: None,
        },
        |text| streamed.push_str(text),
    )
    .await
    .unwrap();

    assert!(streamed.is_empty() && completion.text.is_empty());
    assert!(completion.first_token.is_some_and(|first| first >= before));
}

#[tokio::test]
async fn reasoning_streams_as_thinking_deltas_in_order_with_the_reply() {
    let endpoint = fake_endpoint(concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Let me\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"reasoning\":\" think\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Done\"}}]}\n\n",
        "data: [DONE]\n\n",
    ))
    .await;
    let mut seen: Vec<(bool, String)> = Vec::new();
    let completion = stream_chat_deltas(
        &reqwest::Client::new(),
        &endpoint,
        ChatRequest {
            model: "m",
            messages: &[],
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: None,
        },
        None,
        |delta| match delta {
            StreamDelta::Thinking(text) => seen.push((true, text.into())),
            StreamDelta::Text(text) => seen.push((false, text.into())),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        seen,
        vec![
            (true, "Let me".to_string()),
            (true, " think".to_string()),
            (false, "Done".to_string())
        ]
    );
    // The reasoning is display-only: the assembled reply holds none of it.
    assert_eq!(completion.text, "Done");
}

#[tokio::test]
async fn a_chunk_carrying_both_reasoning_fields_shows_it_once() {
    let endpoint = fake_endpoint(concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Same\",\"reasoning\":\"Same\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"\",\"reasoning\":\" next\"}}]}\n\n",
            "data: [DONE]\n\n",
        ))
        .await;
    let mut thought = String::new();
    stream_chat_deltas(
        &reqwest::Client::new(),
        &endpoint,
        ChatRequest {
            model: "m",
            messages: &[],
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: None,
        },
        None,
        |delta| {
            if let StreamDelta::Thinking(text) = delta {
                thought.push_str(text);
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(thought, "Same next");
}

#[tokio::test]
async fn http_errors_carry_the_status_and_body() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async { (axum::http::StatusCode::UNAUTHORIZED, "bad key") }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let error = stream_chat(
        &reqwest::Client::new(),
        &Endpoint {
            base_url,
            api_key: None,
        },
        ChatRequest {
            model: "m",
            messages: &[],
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: None,
        },
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, ModelError::Status { status: 401, ref body, .. } if body == "bad key"),
        "{error}"
    );
}

#[test]
fn a_reply_cap_is_sent_only_when_set() {
    let request = |max_tokens| ChatRequest {
        model: "m",
        messages: &[],
        tools: &[],
        slot: None,
        max_tokens,
        effort: None,
    };
    let plain = ReasoningStyle::ReasoningEffort;
    assert!(
        request_body(request(None), plain, ReplyLimit::Most)
            .get("max_tokens")
            .is_none()
    );
    assert_eq!(
        request_body(request(Some(512)), plain, ReplyLimit::Most)["max_tokens"],
        512
    );
}

#[test]
fn llama_cpp_slots_are_requested_only_when_the_call_has_one() {
    let request = |slot| ChatRequest {
        model: "m",
        messages: &[],
        tools: &[],
        slot,
        max_tokens: None,
        effort: None,
    };
    let style = ReasoningStyle::ReasoningEffort;
    let plain = request_body(request(None), style, ReplyLimit::Most);
    assert!(plain.get("id_slot").is_none() && plain.get("cache_prompt").is_none());
    let pinned = request_body(request(Some(1)), style, ReplyLimit::Most);
    assert_eq!(pinned["id_slot"], 1);
    assert_eq!(pinned["cache_prompt"], true);
}

#[test]
fn endpoints_get_the_reasoning_style_their_host_speaks() {
    let style = ReasoningStyle::for_base_url;
    assert_eq!(
        style("https://api.anthropic.com/v1/"),
        ReasoningStyle::AnthropicThinking
    );
    assert_eq!(
        style("https://openrouter.ai/api/v1"),
        ReasoningStyle::OpenRouter
    );
    assert_eq!(
        style("https://api.openai.com/v1"),
        ReasoningStyle::ReasoningEffort
    );
    assert_eq!(
        style("http://127.0.0.1:8080/v1"),
        ReasoningStyle::ReasoningEffort
    );
    assert_eq!(
        style("https://api.deepseek.com"),
        ReasoningStyle::Unsupported
    );
    assert_eq!(
        style("https://api.mistral.ai/v1"),
        ReasoningStyle::Unsupported
    );
    // A look-alike host is not the provider.
    assert_eq!(
        style("https://anthropic.com.example/v1"),
        ReasoningStyle::ReasoningEffort
    );
}

fn body_with(effort: Option<Effort>, max_tokens: Option<u32>, url: &str) -> serde_json::Value {
    request_body(
        ChatRequest {
            model: "m",
            messages: &[],
            tools: &[],
            slot: None,
            max_tokens,
            effort,
        },
        ReasoningStyle::for_base_url(url),
        ReplyLimit::Most,
    )
}

#[test]
fn models_that_cannot_reason_are_sent_no_reasoning_control() {
    for url in [
        "https://api.openai.com/v1",
        "https://openrouter.ai/api/v1",
        "https://api.anthropic.com/v1",
    ] {
        let body = body_with(None, None, url);
        for key in ["reasoning_effort", "reasoning", "thinking", "max_tokens"] {
            assert!(body.get(key).is_none(), "{url}: {key}");
        }
    }
    let body = body_with(Some(Effort::High), None, "https://api.deepseek.com");
    assert!(body.get("reasoning_effort").is_none() && body.get("thinking").is_none());
}

#[test]
fn openai_style_servers_get_reasoning_effort_with_max_as_high() {
    for (effort, sent) in [
        (Effort::Low, "low"),
        (Effort::Medium, "medium"),
        (Effort::High, "high"),
        (Effort::Max, "high"),
    ] {
        for url in ["https://api.openai.com/v1", "http://127.0.0.1:8080/v1"] {
            let body = body_with(Some(effort), None, url);
            assert_eq!(body["reasoning_effort"], sent);
            assert!(body.get("reasoning").is_none() && body.get("thinking").is_none());
        }
    }
}

#[test]
fn openrouter_gets_a_reasoning_object_with_every_level() {
    for effort in Effort::ALL {
        let body = body_with(Some(effort), None, "https://openrouter.ai/api/v1");
        assert_eq!(body["reasoning"], json!({ "effort": effort.as_str() }));
        assert!(body.get("reasoning_effort").is_none());
    }
}

#[test]
fn anthropic_gets_a_thinking_budget_below_max_tokens() {
    let anthropic = "https://api.anthropic.com/v1/";
    let mut last = 0;
    for effort in Effort::ALL {
        let body = body_with(Some(effort), None, anthropic);
        let budget = body["thinking"]["budget_tokens"].as_u64().unwrap();
        let cap = body["max_tokens"].as_u64().unwrap();
        assert_eq!(body["thinking"]["type"], "enabled");
        assert!(budget >= 1024 && budget > last, "{effort}");
        assert_eq!(cap, budget + 32_000, "{effort}: room for a long answer");
        assert!(body.get("reasoning_effort").is_none());
        last = budget;
    }
    // A caller's cap is kept and the budget fits under it.
    let capped = body_with(Some(Effort::Max), Some(5000), anthropic);
    assert_eq!(capped["max_tokens"], 5000);
    assert_eq!(capped["thinking"]["budget_tokens"], 4999);
    // Too small a cap for any budget leaves thinking off.
    let tiny = body_with(Some(Effort::Low), Some(600), anthropic);
    assert!(tiny.get("thinking").is_none());
}

fn slot_body(effort: Option<Effort>, slot: Option<u32>, url: &str) -> serde_json::Value {
    request_body(
        ChatRequest {
            model: "m",
            messages: &[],
            tools: &[],
            slot,
            max_tokens: None,
            effort,
        },
        ReasoningStyle::for_base_url(url),
        ReplyLimit::Most,
    )
}

#[test]
fn no_effort_switches_thinking_off_by_itself() {
    let local = "http://127.0.0.1:8080/v1";
    for effort in Effort::ALL {
        let body = slot_body(Some(effort), Some(0), local);
        assert!(body.get("chat_template_kwargs").is_none(), "{effort}");
        assert!(body.get("reasoning_effort").is_some(), "{effort}");
    }
}

#[test]
fn explicit_template_kwargs_merge_with_the_engines_switch() {
    let local = "http://127.0.0.1:8080/v1";
    let mut body = slot_body(Some(Effort::Low), Some(0), local);
    // As the seam's `thinking_off` writes it.
    body["chat_template_kwargs"] = json!({ "enable_thinking": false });
    merge_extra(
        &mut body,
        &json!({"chat_template_kwargs": {"preserve_thinking": true}}),
    );
    assert_eq!(
        body["chat_template_kwargs"],
        json!({ "enable_thinking": false, "preserve_thinking": true })
    );
    // An explicit key wins over the engine's.
    merge_extra(
        &mut body,
        &json!({"chat_template_kwargs": {"enable_thinking": true}}),
    );
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true);
    // Other fields are replaced, and a body without kwargs just takes them.
    let mut plain = slot_body(Some(Effort::High), Some(0), local);
    merge_extra(
        &mut plain,
        &json!({"chat_template_kwargs": {"enable_thinking": false}, "stream": false}),
    );
    assert_eq!(
        plain["chat_template_kwargs"],
        json!({ "enable_thinking": false })
    );
    assert_eq!(plain["stream"], false);
}

/// Nothing is asked of such an endpoint either: these names do not resolve.
#[tokio::test]
async fn a_configured_switch_for_another_machine_is_sent_as_written() {
    for base_url in [
        "https://models.invalid/v1",
        "http://localhost.models.invalid:8080/v1",
        "http://192.0.2.7:8080/v1",
    ] {
        let mut body = slot_body(Some(Effort::Low), None, base_url);
        merge_extra(
            &mut body,
            &json!({"chat_template_kwargs": {"enable_thinking": false, "reasoning_effort": "low"}}),
        );
        let written = body.clone();
        let endpoint = Endpoint {
            base_url: base_url.into(),
            api_key: None,
        };
        let http = reqwest::Client::new();
        settle_thinking(&http, &endpoint, SeamSupport::default(), &mut body).await;
        assert_eq!(body, written, "{base_url}");
        assert_eq!(effort_sent(&body).as_deref(), Some("low"));
    }
}

#[test]
fn thinking_is_sent_only_to_a_slot_and_only_to_a_model_that_reasons() {
    let local = "http://127.0.0.1:8080/v1";
    // A model that cannot reason is sent no effort and no thinking switch.
    assert!(
        slot_body(None, Some(0), local)
            .get("chat_template_kwargs")
            .is_none()
    );
    // Hosted providers have no slot, and none gets the llama.cpp field.
    for url in [
        "https://api.openai.com/v1",
        "https://openrouter.ai/api/v1",
        "https://api.anthropic.com/v1",
    ] {
        let body = slot_body(Some(Effort::Low), None, url);
        assert!(body.get("chat_template_kwargs").is_none(), "{url}");
    }
}

#[test]
fn reset_hints_are_read_in_their_common_forms() {
    assert_eq!(parse_wait("120"), Some(120));
    assert_eq!(parse_wait("1.2"), Some(2));
    assert_eq!(parse_wait("6m0s"), Some(360));
    assert_eq!(parse_wait("1h2m3s"), Some(3723));
    assert_eq!(parse_wait("Wed, 21 Oct 2026 07:28:00 GMT"), None);
    let limited = ModelError::Status {
        status: 429,
        body: String::new(),
        retry_after_s: Some(30),
    };
    assert!(limited.is_usage_limit());
    assert_eq!(limited.retry_after_s(), Some(30));
}

/// What `prepare` sends for a call of `model` at `effort` to `base_url`, and what it reports.
async fn prepared(model: &str, effort: Option<Effort>, base_url: &str) -> Prepared {
    let request = ChatRequest {
        model,
        messages: &[],
        tools: &[],
        slot: None,
        max_tokens: None,
        effort,
    };
    let endpoint = Endpoint {
        base_url: base_url.into(),
        api_key: None,
    };
    prepare(
        &reqwest::Client::new(),
        &endpoint,
        request,
        ReplyLimit::Most,
        None,
        None,
    )
    .await
}

#[tokio::test]
async fn an_effort_anthropic_ignores_is_reported_as_not_carried() {
    let anthropic = "https://api.anthropic.com/v1";
    for model in [
        "claude-opus-4-8",
        "claude-opus-4-7",
        "claude-opus-5-6",
        "claude-sonnet-5-6",
        "claude-haiku-5-5",
        "claude-fable-5-1",
    ] {
        for effort in Effort::ALL {
            let sent = prepared(model, Some(effort), anthropic).await;
            assert_eq!(sent.effort, None, "{model} at {effort}");
            assert!(sent.effort_fitted, "{model} at {effort}: not carried");
        }
    }
}

#[tokio::test]
async fn an_effort_carried_or_not_asked_is_not_reported_as_not_carried() {
    // Claude 4.6 and older take the budget, and a call with no effort has none to report.
    for model in [
        "claude-sonnet-4-6",
        "claude-opus-4-6",
        "claude-opus-4-5",
        "claude-haiku-4-5",
        "claude-opus-4-20250514",
    ] {
        let sent = prepared(model, Some(Effort::High), "https://api.anthropic.com/v1").await;
        assert!(!sent.effort_fitted, "{model}: carried by the budget");
    }
    let none = prepared("claude-opus-4-8", None, "https://api.anthropic.com/v1").await;
    assert!(!none.effort_fitted && none.effort.is_none());
}

#[tokio::test]
async fn other_providers_are_not_reported_as_not_carried() {
    for base_url in [
        "https://openrouter.ai/api/v1",
        "https://api.openai.com/v1",
        "https://api.deepseek.com",
    ] {
        for model in [
            "anthropic/claude-opus-4-8",
            "claude-opus-4-8",
            "claude-sonnet-5-6",
        ] {
            let sent = prepared(model, Some(Effort::Medium), base_url).await;
            assert!(!sent.effort_fitted, "{base_url} {model}");
        }
    }
}

#[tokio::test]
async fn the_request_body_is_the_same_whether_or_not_the_effort_is_reported() {
    let sent = prepared(
        "claude-opus-4-8",
        Some(Effort::Medium),
        "https://api.anthropic.com/v1",
    )
    .await;
    // The body of a call at medium: a 4,096 budget under the model's largest output of 128,000.
    assert_eq!(
        sent.body,
        json!({
            "model": "claude-opus-4-8",
            "messages": [],
            "stream": true,
            "stream_options": { "include_usage": true },
            "max_tokens": 128_000,
            "thinking": { "type": "enabled", "budget_tokens": 4096 },
        })
    );
    let plain = request_body(
        ChatRequest {
            model: "claude-opus-4-8",
            messages: &[],
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: Some(Effort::Medium),
        },
        ReasoningStyle::AnthropicThinking,
        ReplyLimit::Most,
    );
    assert_eq!(sent.body, plain);
}

#[test]
fn ignored_efforts_are_named_by_claude_version() {
    use super::anthropic::ignores_effort;
    for model in [
        "claude-opus-4-7",
        "claude-opus-4-8",
        "claude-opus-5",
        "claude-haiku-5-5",
        "claude-fable-5-1",
        "claude-mythos-preview",
    ] {
        assert!(ignores_effort(model), "{model}");
    }
    for model in [
        "claude-sonnet-4-6",
        "claude-opus-4-5",
        "claude-opus-4-20250514",
        "claude-haiku-4-5-20251001",
        "m",
        "gpt-5",
    ] {
        assert!(!ignores_effort(model), "{model}");
    }
}

#[test]
fn hosted_overflow_wordings_are_recognised_with_their_limits() {
    let status = |body: &str| ModelError::Status {
        status: 400,
        body: body.into(),
        retry_after_s: None,
    };
    let openai = r#"{"error":{"message":"This model's maximum context length is 128000 tokens. However, your messages resulted in 130000 tokens.","code":"context_length_exceeded"}}"#;
    let anthropic = r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 215000 tokens > 200000 maximum"}}"#;
    let bare = r#"{"error":{"code":"context_length_exceeded"}}"#;
    for (body, limit, prompt) in [
        (openai, Some(128_000), None),
        (anthropic, Some(200_000), Some(215_000)),
        (bare, None, None),
    ] {
        let error = status(body);
        assert!(error.is_context_overflow() && error.is_prompt_too_large());
        assert_eq!(error.context_limit(), limit);
        assert_eq!(error.refused_prompt_tokens(), prompt);
    }
}
