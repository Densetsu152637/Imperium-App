use super::*;

/// Goal 1's engine half: Consul's `@turn` entry reviews the H2 plan on RatioHost, every method in
/// its own frame, against a scripted model, and replies with its critique.
#[test]
fn consul_reviews_the_h2_plan_on_ratio_host() {
    let rt = runtime();
    let (client, seen) = scripted(consul_reply);
    let host = host_with(
        &rt,
        session_scope(),
        vec![entry("princeps", client, Location::Local, local_card())],
    );
    let program = consul();
    assert_eq!(program.name, "user:consul");
    assert_eq!(program.version.as_deref(), Some("0.2.0"));
    assert_eq!(program.hash.len(), 64);
    let outcome = run(&host, &program, &h2_plan_message());
    // What Consul asked for and the call went without is said, and nothing else is: its
    // temperature, which this scripted client does not apply (it implements none of the request
    // seam). Consul sets no effort or thinking.
    assert!(
        outcome
            .notices
            .iter()
            .any(|n| n.contains("a temperature") && n.contains("does not apply it")),
        "{:?}",
        outcome.notices
    );
    assert!(
        outcome
            .notices
            .iter()
            .all(|n| n.contains("a temperature") && n.contains("does not apply it")),
        "{:?}",
        outcome.notices
    );
    let reply = outcome.reply.expect("Consul replies");
    assert_eq!(reply.status, "done");
    let critique: serde_json::Value = serde_json::from_str(&reply.text).expect("a JSON critique");
    assert_eq!(critique["failed"], serde_json::json!([]), "{critique}");
    let methods = critique["methods"].as_array().expect("methods");
    assert_eq!(
        methods.len(),
        7,
        "precedent is skipped headless: {critique}"
    );
    assert!(
        !methods.iter().any(|m| m == "precedent"),
        "no web search runs headless"
    );
    assert!(matches!(
        critique["verdict"].as_str(),
        Some("accept" | "revise")
    ));
    assert_eq!(
        lock(&seen).len(),
        6,
        "one model call per method, but none for grounding: the plan cites no URL"
    );
    // The main conversation: the user's message, then the critique.
    let main = host.main_conversation();
    assert_eq!(main.len(), 2);
    assert_eq!((main[0].role, main[1].role), ("user", "assistant"));
    assert_eq!(main[1].text, reply.text);
    // Consul's `permissions: { mode: plan }` frame opens with plan mode met against the
    // session's `default`.
    let opened = host.opened_frames();
    assert!(
        opened
            .iter()
            .any(|(path, mode)| path.contains("consul@") && *mode == Mode::Plan),
        "{opened:?}"
    );
    assert!(
        opened.iter().all(|(_, mode)| mode.within(Mode::Default)),
        "no frame is wider than the session: {opened:?}"
    );
    let record = host.run_record();
    assert_eq!(
        record.labels.get("consul_persona").map(String::as_str),
        Some("on")
    );
    assert!(
        record
            .metrics
            .iter()
            .any(|(name, _, _)| name == "consul_methods")
    );
}

/// How Ratio's bridge reaches the host for a built-in (`ratio_eval::host::bridge`): the engine
/// operations are what is left after events, approvals, model calls and tool calls.
fn is_operation(rule: &ratio::checker::BuiltinRules) -> bool {
    let b = rule.name.as_str();
    // A built-in outside a module (`trust`, `par_map_settled`) is the interpreter's own.
    if !b.contains('.') {
        return false;
    }
    let event = b.starts_with("log.")
        || matches!(
            b,
            "trace.event" | "session.emit" | "session.stream" | "session.notify"
        );
    let approval = matches!(b, "declassify" | "session.request_approval");
    let model = rule.effects.iter().any(|e| e == "model");
    let engine_read = matches!(
        b.strip_prefix("tools."),
        Some("mcp_servers" | "offered" | "spec" | "has" | "skills" | "plugins" | "refuse")
    );
    let tool = b.starts_with("tools.") && !engine_read;
    !(event || approval || model || tool)
}

fn turn_value() -> Value {
    Value::record(vec![
        ("message", Value::text("Artifact type: plan")),
        ("payloads", Value::list(Vec::new()).unwrap()),
        ("attachments", Value::list(Vec::new()).unwrap()),
        ("index", Value::int(0)),
        ("resumed", Value::bool(false)),
    ])
    .unwrap()
}

/// Arguments that exercise an operation once.
fn arguments(builtin: &str) -> Vec<(&'static str, Value)> {
    match builtin {
        "context.append_turn" => vec![("conv", Value::int(1)), ("turn", turn_value())],
        "context.append_assistant" => vec![("conv", Value::int(1)), ("text", Value::text("ok"))],
        "eval.label" => vec![("key", Value::text("k")), ("value", Value::text("v"))],
        "eval.metric" => vec![("name", Value::text("m")), ("value", Value::float(1.0))],
        "tools.has" => vec![("name", Value::text("web_search"))],
        "model.window" => vec![("model", Value::text("princeps"))],
        "model.resolve" => vec![("m", Value::text("princeps"))],
        "meta.setting" => vec![
            ("key", Value::text("calculator")),
            ("package", Value::text("user:consul")),
        ],
        _ => Vec::new(),
    }
}

/// The built-ins only a harness test answers (Ratio's scripted host, `imperium harness test` in
/// stage 4): Consul's test helpers name them. A live run refuses them, so no run reads fixtures.
const TEST_ONLY: [&str; 3] = ["eval.fixture", "eval.script_model", "eval.script_tool"];

/// Every engine operation in Consul's prepared program (derived from the program, not a hand
/// list) is answered once through RatioHost; none is `Unsupported`, apart from the test-only
/// built-ins of [`TEST_ONLY`], which are refused.
#[test]
fn every_engine_operation_of_consuls_program_is_answered() {
    let rt = runtime();
    let (client, _) = scripted(consul_reply);
    let host = host_with(
        &rt,
        session_scope(),
        vec![entry("princeps", client, Location::Local, local_card())],
    );
    let program = consul();
    let rules = ratio::checker::builtin_rules();
    let operations: Vec<String> = program
        .effects
        .iter()
        .filter(|b| {
            rules
                .iter()
                .find(|r| &r.name == *b)
                .is_some_and(is_operation)
        })
        .cloned()
        .collect();
    println!("Consul's engine operations: {operations:?}");
    for expected in [
        "context.main",
        "context.append_turn",
        "context.append_assistant",
        "eval.task",
        "eval.label",
        "eval.metric",
        "eval.is_headless",
        "tools.has",
        "model.current",
        "model.window",
        "model.resolve",
        "meta.setting",
    ] {
        assert!(
            operations.iter().any(|o| o == expected),
            "`{expected}` is in Consul's program: {operations:?}"
        );
    }
    let frame = root_frame(&session_scope());
    let cancel = CancelToken::new();
    for builtin in &operations {
        if TEST_ONLY.contains(&builtin.as_str()) {
            let refused = ratio::block_on(Arc::clone(&host).operate(
                frame.clone(),
                effect(&cancel),
                op(builtin, Vec::new()),
            ));
            // Ratio's contract: only its testing host answers the script operations.
            assert!(
                matches!(refused, Err(HostError::Invalid { .. })),
                "{builtin}"
            );
            continue;
        }
        let answered = ratio::block_on(Arc::clone(&host).operate(
            frame.clone(),
            effect(&cancel),
            op(builtin, arguments(builtin)),
        ));
        assert!(
            !matches!(answered, Err(HostError::Unsupported { .. })),
            "`{builtin}` is answered: {answered:?}"
        );
    }
    // Tool calls are not operations: `call_tool` answers `Unsupported` (stage 3 dispatches).
    assert!(!operations.iter().any(|o| o == "tools.web_search"));
    let call = ToolInvocation {
        tool: Arc::from("web_search"),
        builtin: Arc::from("tools.web_search"),
        args: vec![(Arc::from("query"), Value::text("x"))],
        secret: false,
        in_defer: false,
    };
    let refused = ratio::block_on(Arc::clone(&host).call_tool(frame, effect(&cancel), call));
    assert!(matches!(refused, Err(HostError::Unsupported { .. })));
}

/// `model.current` is the card of the frame's model. Consul runs its methods side by side only
/// when that card gives a window.
#[test]
fn model_current_is_the_card_of_the_frames_model() {
    let rt = runtime();
    let (client, _) = scripted(consul_reply);
    let unknown = Card {
        window: None,
        ..local_card()
    };
    let host = host_with(
        &rt,
        session_scope(),
        vec![
            entry("princeps", client.clone(), Location::Local, local_card()),
            entry("critic", client, Location::Local, unknown),
        ],
    );
    let cancel = CancelToken::new();
    let current = |named: Option<&str>| {
        let mut frame = root_frame(&session_scope());
        if let Some(named) = named {
            let settings = ratio::frame::Settings {
                model: Some(Value::text(named)),
                ..Default::default()
            };
            frame.settings = Arc::new(settings);
        }
        ratio::block_on(Arc::clone(&host).operate(
            frame,
            effect(&cancel),
            op("model.current", Vec::new()),
        ))
        .expect("`model.current` is answered")
    };
    let id = |card: &Value| {
        card.field("id")
            .and_then(|v| v.as_text().map(str::to_owned))
    };
    let window = |card: &Value| card.field("window").expect("a card has `window`");

    let known = current(None);
    assert_eq!(id(&known).as_deref(), Some("princeps-model"));
    // `Option<Int>`: the window itself when known.
    assert_eq!(window(&known).as_int(), Some(32_768));

    let other = current(Some("critic"));
    assert_eq!(id(&other).as_deref(), Some("critic-model"));
    assert!(window(&other).is_none(), "an unknown window is `none`");
}
