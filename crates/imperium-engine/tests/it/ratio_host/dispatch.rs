use super::*;

/// The host takes the results of routed Ratio tool calls, so what comes as one is checked: a
/// value that is no typed answer is refused, and nothing runs.
#[test]
fn dispatch_refuses_answers_that_are_not_typed_results() {
    let rt = runtime();
    let scope = session_scope();
    let host = host_with(&rt, scope.clone(), Vec::new());
    let mut invocation = call("dispatch", "tools.dispatch_all");
    let asked = Value::record(vec![
        ("id", Value::text("c1")),
        ("name", Value::text("ratio__probe__look")),
        ("arguments", Value::none()),
    ])
    .unwrap();
    invocation.args = vec![
        (Arc::from("conv"), Value::int(1)),
        (Arc::from("calls"), Value::list(vec![asked]).unwrap()),
        (Arc::from("answered"), Value::unit()),
    ];
    let result = ratio::block_on(host.call_tool(
        root_frame(&scope),
        effect(&CancelToken::new()),
        invocation,
    ));
    assert!(
        matches!(&result, Err(HostError::Invalid { message }) if message.contains("answered")),
        "{result:?}"
    );
}

/// Dispatch reads the frame's `CallScope` from Imperium's own record: a frame forged wider than
/// what was opened (its tool set widened to every tool) is refused at dispatch as at
/// `open_frame`; and a labelled argument is refused at a sink from the value itself, with the
/// per-call flag unset (Ratio's guard bypassed).
#[test]
fn dispatch_refuses_a_forged_frame_and_a_labelled_argument_without_the_guard() {
    let rt = runtime();
    let mut scope = session_scope();
    scope.tools = ratio::frame::ToolSet::of(ratio::frame::ToolPat::parse("read_file"));
    let mut config = HostConfig::new(rt.handle().clone(), scope.clone());
    config.dispatcher = Some(Arc::new(FixtureTools));
    let host = RatioHost::new(config);
    let mut forged = scope.clone();
    forged.tools = ratio::frame::ToolSet::all();
    let frame = root_frame(&forged);
    let cancel = CancelToken::new();
    let refused = ratio::block_on(Arc::clone(&host).call_tool(
        frame.clone(),
        effect(&cancel),
        call("write_file", "tools.call_tool"),
    ));
    assert!(
        matches!(
            refused,
            Err(HostError::Denied {
                by: DeniedBy::Attenuation,
                ..
            })
        ),
        "{refused:?}"
    );
    let ran = ratio::block_on(Arc::clone(&host).call_tool(
        frame.clone(),
        effect(&cancel),
        call("read_file", "tools.call_tool"),
    ));
    assert!(ran.is_ok(), "a call within the record runs: {ran:?}");

    let mut labelled = call("read_file", "tools.call_tool");
    labelled.args = vec![(
        Arc::from("arguments"),
        Value::text("{}").with_labels(Labels::source(0)),
    )];
    assert!(
        !labelled.secret,
        "the flag is unset: the guard was bypassed"
    );
    let refused = ratio::block_on(Arc::clone(&host).call_tool(frame, effect(&cancel), labelled));
    assert!(
        matches!(
            refused,
            Err(HostError::Denied {
                by: DeniedBy::Secrecy,
                ..
            })
        ),
        "{refused:?}"
    );
}

/// A model's calls on a conversation (`tools.dispatch`, `tools.dispatch_all`, `tools.refuse`)
/// answer only calls pending on it: one the conversation does not hold is `Invalid`, and
/// nothing runs.
#[test]
fn dispatch_answers_only_calls_pending_on_the_conversation() {
    let rt = runtime();
    let scope = session_scope();
    let mut config = HostConfig::new(rt.handle().clone(), scope.clone());
    config.dispatcher = Some(Arc::new(FixtureTools));
    let host = RatioHost::new(config);
    let cancel = CancelToken::new();
    let tool_call = || {
        Value::record(vec![
            ("id", Value::text("c1")),
            ("name", Value::text("read_file")),
            ("arguments", Value::none()),
        ])
        .unwrap()
    };
    for (builtin, name, value) in [
        ("tools.dispatch", "call", tool_call()),
        (
            "tools.dispatch_all",
            "calls",
            Value::list(vec![tool_call()]).unwrap(),
        ),
    ] {
        let mut invocation = call("dispatch", builtin);
        invocation.args = vec![(Arc::from("conv"), Value::int(1)), (Arc::from(name), value)];
        let r = ratio::block_on(Arc::clone(&host).call_tool(
            root_frame(&scope),
            effect(&cancel),
            invocation,
        ));
        assert!(
            matches!(r, Err(HostError::Invalid { .. })),
            "{builtin}: {r:?}"
        );
    }
    let r = ratio::block_on(Arc::clone(&host).operate(
        root_frame(&scope),
        effect(&cancel),
        op(
            "tools.refuse",
            vec![
                ("conv", Value::int(1)),
                ("call", tool_call()),
                ("reason", Value::text("no")),
            ],
        ),
    ));
    assert!(matches!(r, Err(HostError::Invalid { .. })), "{r:?}");
}
