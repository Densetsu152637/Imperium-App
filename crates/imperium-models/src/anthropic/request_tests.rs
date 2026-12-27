use imperium_api::FunctionCall;

use super::*;

const PNG: &str = "data:image/png;base64,iVBORw0KGgo=";

fn call(id: &str, name: &str, arguments: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        kind: "function".into(),
        function: FunctionCall {
            name: name.into(),
            arguments: arguments.into(),
        },
    }
}

fn tools() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "read_file".into(),
        description: "Reads a file.".into(),
        parameters: json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"],
        }),
    }]
}

/// A conversation with a picture, a tool loop that is over and a new question.
fn history() -> Vec<ChatMessage> {
    vec![
        ChatMessage::System {
            content: "You are terse.".into(),
        },
        ChatMessage::User {
            content: "Look at this".into(),
            images: vec![PNG.into()],
        },
        ChatMessage::Assistant {
            content: Some("Reading.".into()),
            tool_calls: vec![call("call.1/x", "read_file", r#"{"path":"a.txt"}"#)],
        },
        ChatMessage::Tool {
            tool_call_id: "call.1/x".into(),
            content: "hello".into(),
        },
        ChatMessage::Assistant {
            content: Some("It says hello.".into()),
            tool_calls: Vec::new(),
        },
        ChatMessage::System {
            content: "Be brief.".into(),
        },
        ChatMessage::user("Thanks"),
    ]
}

fn expected_common(model: &str, max_tokens: u32, choice: &str) -> Value {
    json!({
        "model": model,
        "max_tokens": max_tokens,
        "stream": true,
        "system": [
            { "type": "text", "text": "You are terse." },
            { "type": "text", "text": "Be brief.", "cache_control": { "type": "ephemeral" } },
        ],
        "cache_control": { "type": "ephemeral" },
        "messages": [
            { "role": "user", "content": [
                { "type": "image", "source": {
                    "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo=" } },
                { "type": "text", "text": "Look at this" },
            ] },
            { "role": "assistant", "content": [
                { "type": "text", "text": "Reading." },
                { "type": "tool_use", "id": "call_1_x", "name": "read_file",
                  "input": { "path": "a.txt" } },
            ] },
            { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "call_1_x", "content": "hello" },
            ] },
            { "role": "assistant", "content": [
                { "type": "text", "text": "It says hello." },
            ] },
            { "role": "user", "content": [ { "type": "text", "text": "Thanks" } ] },
        ],
        "tools": [ {
            "name": "read_file",
            "description": "Reads a file.",
            "input_schema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"],
            },
        } ],
        "tool_choice": { "type": choice },
    })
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
        slot: Some(3),
        max_tokens: None,
        effort,
    }
}

fn built(model: &str, effort: Option<Effort>, choice: ToolChoice) -> Built {
    let (messages, tools) = (history(), tools());
    build(
        request(model, &messages, &tools, effort),
        Some(&choice),
        ReplyLimit::Most,
        None,
    )
    .unwrap()
}

/// The golden body of `model` at effort max with a required tool call.
fn golden(model: &str, max_tokens: u32, choice: &str, extra: Value) -> Value {
    let mut body = expected_common(model, max_tokens, choice);
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

fn adaptive() -> Value {
    json!({ "type": "adaptive", "display": "summarized" })
}

#[test]
fn opus_5_6_body() {
    let sent = built("claude-opus-5-6", Some(Effort::Max), ToolChoice::Required);
    let extra = json!({ "thinking": adaptive(), "output_config": { "effort": "max" } });
    assert_eq!(sent.body, golden("claude-opus-5-6", 128_000, "auto", extra));
    assert_eq!(
        (sent.effort.as_deref(), sent.effort_fitted),
        (Some("max"), false)
    );
}

#[test]
fn opus_4_8_body() {
    let sent = built("claude-opus-4-8", Some(Effort::Max), ToolChoice::Required);
    let extra = json!({ "thinking": adaptive(), "output_config": { "effort": "max" } });
    assert_eq!(sent.body, golden("claude-opus-4-8", 128_000, "any", extra));
}

#[test]
fn sonnet_4_6_body() {
    let sent = built("claude-sonnet-4-6", Some(Effort::Max), ToolChoice::Required);
    let extra = json!({ "thinking": adaptive(), "output_config": { "effort": "max" } });
    assert_eq!(
        sent.body,
        golden("claude-sonnet-4-6", 128_000, "any", extra)
    );
}

#[test]
fn opus_4_5_body() {
    let model = "claude-opus-4-5-20251101";
    // A forced call leaves budget thinking out: the two together are refused.
    let sent = built(model, Some(Effort::Max), ToolChoice::Required);
    let extra = json!({ "output_config": { "effort": "high" } });
    assert_eq!(sent.body, golden(model, 64_000, "any", extra));
    assert_eq!(
        (sent.effort.as_deref(), sent.effort_fitted),
        (Some("high"), true)
    );

    let sent = built(model, Some(Effort::Max), ToolChoice::Auto);
    let extra = json!({
        "thinking": { "type": "enabled", "budget_tokens": 24_000 },
        "output_config": { "effort": "high" },
    });
    assert_eq!(sent.body, golden(model, 64_000, "auto", extra));
}

#[test]
fn haiku_4_5_body() {
    let model = "claude-haiku-4-5-20251001";
    let sent = built(model, Some(Effort::Max), ToolChoice::Required);
    assert_eq!(sent.body, golden(model, 64_000, "any", json!({})));
    assert_eq!((sent.effort, sent.effort_fitted), (None, true));

    let sent = built(model, Some(Effort::Medium), ToolChoice::Auto);
    let extra = json!({ "thinking": { "type": "enabled", "budget_tokens": 4_096 } });
    assert_eq!(sent.body, golden(model, 64_000, "auto", extra));
    assert_eq!((sent.effort, sent.effort_fitted), (None, false));
}

#[test]
fn an_unknown_model_body() {
    let sent = built("claude-opus-9", Some(Effort::Max), ToolChoice::Required);
    let extra = json!({ "thinking": adaptive(), "output_config": { "effort": "max" } });
    assert_eq!(sent.body, golden("claude-opus-9", 32_000, "auto", extra));
}

#[test]
fn no_effort_sends_neither_thinking_nor_output_config() {
    for model in [
        "claude-opus-5-6",
        "claude-opus-4-8",
        "claude-haiku-4-5-20251001",
    ] {
        let body = built(model, None, ToolChoice::Auto).body;
        assert!(body.get("thinking").is_none(), "{model}");
        assert!(body.get("output_config").is_none(), "{model}");
    }
}

#[test]
fn no_body_has_a_sampling_field_or_a_field_of_chat_completions() {
    for model in [
        "claude-opus-5-6",
        "claude-opus-4-8",
        "claude-sonnet-4-6",
        "claude-opus-4-5-20251101",
        "claude-haiku-4-5-20251001",
        "claude-opus-9",
    ] {
        for effort in [None, Some(Effort::Low), Some(Effort::Max)] {
            let body = built(model, effort, ToolChoice::Required).body;
            for key in [
                "temperature",
                "top_p",
                "top_k",
                "seed",
                "stream_options",
                "reasoning_effort",
                "id_slot",
                "cache_prompt",
            ] {
                assert!(body.get(key).is_none(), "{model} {key}");
            }
        }
    }
}

#[test]
fn a_named_tool_is_forced_only_where_the_model_takes_it() {
    let choice = || ToolChoice::Named("read_file".into());
    assert_eq!(
        built("claude-sonnet-4-6", None, choice()).body["tool_choice"],
        json!({ "type": "tool", "name": "read_file" })
    );
    assert_eq!(
        built("claude-sonnet-5-6", None, choice()).body["tool_choice"],
        json!({ "type": "auto" })
    );
    assert_eq!(
        built("claude-sonnet-5-6", None, ToolChoice::None).body["tool_choice"],
        json!({ "type": "none" })
    );
}

#[test]
fn a_tool_choice_without_tools_is_not_sent() {
    let messages = [ChatMessage::user("hi")];
    let sent = build(
        request("claude-opus-4-8", &messages, &[], None),
        Some(&ToolChoice::Required),
        ReplyLimit::Most,
        None,
    )
    .unwrap();
    assert!(sent.body.get("tool_choice").is_none() && sent.body.get("tools").is_none());
    assert!(sent.body.get("system").is_none());
}

#[test]
fn the_requests_own_limit_holds_and_the_least_one_is_small() {
    let messages = [ChatMessage::user("hi")];
    let of = |model, max_tokens, effort, limit| {
        let mut request = request(model, &messages, &[], effort);
        request.max_tokens = max_tokens;
        build(request, None, limit, None).unwrap().body
    };
    let max = Some(Effort::Max);
    assert_eq!(
        of("claude-opus-5-6", Some(500), max, ReplyLimit::Most)["max_tokens"],
        500
    );
    assert_eq!(
        of("claude-opus-5-6", None, max, ReplyLimit::Least)["max_tokens"],
        32_000
    );
    assert_eq!(
        of("claude-opus-5-6", None, None, ReplyLimit::Least)["max_tokens"],
        8_000
    );
    // A limit too small for the least budget leaves thinking off.
    let small = of("claude-haiku-4-5", Some(600), max, ReplyLimit::Most);
    assert!(small.get("thinking").is_none());
}

/// Two parallel calls with empty or repeated ids in a loop still in progress.
#[test]
fn results_follow_their_calls_in_one_message_before_any_text() {
    let messages = [
        ChatMessage::user("go"),
        ChatMessage::Assistant {
            content: None,
            tool_calls: vec![call("", "a", ""), call("", "b", "not json")],
        },
        ChatMessage::Tool {
            tool_call_id: String::new(),
            content: "one".into(),
        },
        ChatMessage::Tool {
            tool_call_id: String::new(),
            content: String::new(),
        },
        ChatMessage::user("and this"),
    ];
    let body = build(
        request("claude-sonnet-4-6", &messages, &[], None),
        None,
        ReplyLimit::Most,
        None,
    )
    .unwrap()
    .body;
    assert_eq!(
        body["messages"][1]["content"],
        json!([
            { "type": "tool_use", "id": "call", "name": "a", "input": {} },
            { "type": "tool_use", "id": "call_2", "name": "b",
              "input": { "arguments": "not json" } },
        ])
    );
    assert_eq!(
        body["messages"][2],
        json!({ "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "call", "content": "one" },
            { "type": "tool_result", "tool_use_id": "call_2" },
            { "type": "text", "text": "and this" },
        ] })
    );
    assert_eq!(body["messages"].as_array().unwrap().len(), 3);
}

#[test]
fn an_id_repeated_across_turns_stays_unique_and_paired() {
    let turn = || {
        [
            ChatMessage::Assistant {
                content: None,
                tool_calls: vec![call("call_0", "a", "{}")],
            },
            ChatMessage::Tool {
                tool_call_id: "call_0".into(),
                content: "ok".into(),
            },
        ]
    };
    let messages: Vec<_> = turn().into_iter().chain(turn()).collect();
    let body = build(
        request("claude-sonnet-4-6", &messages, &[], None),
        None,
        ReplyLimit::Most,
        None,
    )
    .unwrap()
    .body;
    assert_eq!(body["messages"][2]["content"][0]["id"], "call_0_2");
    assert_eq!(body["messages"][3]["content"][0]["tool_use_id"], "call_0_2");
}

#[test]
fn budget_thinking_is_left_out_while_a_tool_loop_goes_on() {
    let messages = &history()[..4];
    let sent = build(
        request("claude-haiku-4-5", messages, &[], Some(Effort::High)),
        None,
        ReplyLimit::Most,
        None,
    )
    .unwrap();
    assert!(sent.body.get("thinking").is_none());
    assert!(sent.effort_fitted);
    // Adaptive thinking takes a turn without its blocks.
    let sent = build(
        request("claude-opus-5-6", messages, &[], Some(Effort::High)),
        None,
        ReplyLimit::Most,
        None,
    )
    .unwrap();
    assert_eq!(sent.body["thinking"], adaptive());
}

#[test]
fn only_a_request_with_tools_is_cached() {
    let messages = history();
    let body = build(
        request("claude-opus-5-6", &messages, &[], None),
        None,
        ReplyLimit::Most,
        None,
    )
    .unwrap()
    .body;
    assert!(!body.to_string().contains("cache_control"), "{body}");
}

#[test]
fn an_empty_answer_and_empty_user_message_are_given_text() {
    let messages = [
        ChatMessage::user(""),
        ChatMessage::Assistant {
            content: Some("  ".into()),
            tool_calls: Vec::new(),
        },
        ChatMessage::user("hi"),
    ];
    let body = build(
        request("claude-opus-4-8", &messages, &[], None),
        None,
        ReplyLimit::Most,
        None,
    )
    .unwrap()
    .body;
    assert_eq!(body["messages"][0]["content"][0]["text"], "(empty message)");
    assert_eq!(body["messages"][1]["content"][0]["text"], "(no answer)");
}

#[test]
fn an_image_that_cannot_be_sent_is_a_clear_error_without_its_data() {
    for url in [
        "https://example.com/a.png",
        "data:image/png,plain",
        "data:image/tiff;base64,SECRETDATA",
    ] {
        let messages = [ChatMessage::User {
            content: "see".into(),
            images: vec![url.into()],
        }];
        let error = build(
            request("claude-opus-4-8", &messages, &[], None),
            None,
            ReplyLimit::Most,
            None,
        )
        .unwrap_err();
        assert!(
            matches!(&error, ModelError::Status { status: 400, .. }),
            "{error}"
        );
        assert!(!error.to_string().contains("SECRETDATA"), "{error}");
    }
}

#[test]
fn an_imperium_key_in_any_text_is_masked() {
    let key = format!("imk_live_{}", "a".repeat(32));
    let messages = [
        ChatMessage::System {
            content: format!("system {key}"),
        },
        ChatMessage::user(format!("user {key}")),
        ChatMessage::Assistant {
            content: Some(format!("answer {key}")),
            tool_calls: vec![call("c", "a", &format!(r#"{{"key":"{key}"}}"#))],
        },
        ChatMessage::Tool {
            tool_call_id: "c".into(),
            content: format!("result {key}"),
        },
    ];
    let body = build(
        request("claude-opus-4-8", &messages, &[], None),
        None,
        ReplyLimit::Most,
        None,
    )
    .unwrap()
    .body;
    assert!(!body.to_string().contains(&key));
}

#[test]
fn an_image_a_tool_returned_follows_its_result_in_the_same_message() {
    let messages = [
        ChatMessage::user("look"),
        ChatMessage::Assistant {
            content: None,
            tool_calls: vec![call("a", "screenshot", "{}")],
        },
        ChatMessage::Tool {
            tool_call_id: "a".into(),
            content: "taken".into(),
        },
        ChatMessage::User {
            content: "the screenshot".into(),
            images: vec!["data:image/png;base64,aGk=".into()],
        },
    ];
    let body = build(
        request("claude-opus-5", &messages, &[], None),
        None,
        ReplyLimit::Most,
        None,
    )
    .unwrap()
    .body;
    let content = body["messages"][2]["content"].as_array().unwrap();
    assert_eq!(content[0]["type"], "tool_result");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["source"]["media_type"], "image/png");
    assert!(body.get("thinking").is_none() && body.get("output_config").is_none());
}
