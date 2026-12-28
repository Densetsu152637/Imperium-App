use super::*;

fn harness_origin(name: &str) -> FrameOrigin {
    FrameOrigin::Harness {
        package: Arc::from("app"),
        entry_hash: [0x11; 32],
        key: Arc::from(format!("main.ratio::{name}").as_str()),
    }
}

const BLOCK_SITE: ([u8; 32], u32) = ([0x11; 32], 7);

/// A frame opened under `parent`, `context` its own setting.
fn child_frame(
    path: &str,
    parent: &str,
    origin: FrameOrigin,
    context: Context,
    depth: u32,
) -> FrameCtx {
    let mut scope = scope();
    scope.context = context;
    scope.depth = depth;
    let (ledgers, node) = Ledgers::new(scope.budget, scope.width.max(1));
    let (kind, harness) = match &origin {
        FrameOrigin::Block { .. } => (FrameKind::Block, "with".to_owned()),
        FrameOrigin::Harness { key, .. } => (
            FrameKind::Harness,
            key.rsplit("::").next().unwrap_or_default().to_owned(),
        ),
        _ => (FrameKind::Entry, "turn".to_owned()),
    };
    FrameCtx {
        path: Arc::from(path),
        parent: Some(Arc::from(parent)),
        kind,
        harness: Arc::from(harness.as_str()),
        scope: Arc::new(scope),
        ledgers,
        node,
        settings: Arc::new(ratio::frame::Settings::default()),
        origin,
        main_system: None,
    }
}

fn operate_in(host: &Arc<RatioHost>, frame: &FrameCtx, op: Operation) -> Result<Value, HostError> {
    ratio::block_on(Arc::clone(host).operate(frame.clone(), effect(None), op))
}

fn current(host: &Arc<RatioHost>, frame: &FrameCtx) -> Result<i64, HostError> {
    operate_in(host, frame, op("context.current", Vec::new()))
        .map(|v| v.as_int().expect("a handle"))
}

fn frames_host(rt: &tokio::runtime::Runtime) -> Arc<RatioHost> {
    let host = new_host(rt, Vec::new());
    host.load_packages(
        [(Arc::from("app"), [0x11; 32])],
        [
            harness_origin("h"),
            harness_origin("g"),
            harness_origin("n"),
        ],
        [BLOCK_SITE],
    );
    host
}

/// A `fork` child copies its parent's conversation, never the main one: a fresh harness that
/// has not called `context.current()` yet gives its child an empty conversation (its own, made
/// now), and so does a harness with `context: none`, which itself has none.
#[test]
fn a_fork_child_never_gets_the_main_conversation_by_default() {
    let rt = runtime();
    let host = frames_host(&rt);
    append_turn(&host, "the user's message, which no fresh harness may read");
    let session = frame("turn", None);

    let h = child_frame(
        "turn/h@s1#0",
        "turn",
        harness_origin("h"),
        Context::Fresh,
        1,
    );
    host.open_frame(&session, &h).expect("opens");
    let g = child_frame(
        "turn/h@s1#0/g@s2#0",
        "turn/h@s1#0",
        harness_origin("g"),
        Context::Fork,
        2,
    );
    host.open_frame(&h, &g).expect("opens");
    let forked = current(&host, &g).expect("a fork frame has a conversation");
    assert_ne!(forked, 1, "never the main conversation");
    assert!(
        host.conversations()
            .peek(forked)
            .unwrap()
            .messages
            .is_empty(),
        "a copy of the parent's (empty) conversation"
    );
    // The parent's own conversation is the one the fork copied, and it is not the child's.
    let parent = current(&host, &h).expect("a fresh frame has a conversation");
    assert_ne!(parent, 1);
    assert_ne!(parent, forked);

    let n = child_frame("turn/n@s3#0", "turn", harness_origin("n"), Context::None, 1);
    host.open_frame(&session, &n).expect("opens");
    assert!(matches!(current(&host, &n), Err(HostError::Invalid { .. })));
    let under_none = child_frame(
        "turn/n@s3#0/g@s2#0",
        "turn/n@s3#0",
        harness_origin("g"),
        Context::Fork,
        2,
    );
    host.open_frame(&n, &under_none).expect("opens");
    let empty = current(&host, &under_none).expect("its own conversation");
    assert_ne!(empty, 1);
    assert!(
        host.conversations()
            .peek(empty)
            .unwrap()
            .messages
            .is_empty()
    );
}

/// A `with` block is its harness's for its conversation: `context.current()` is the
/// harness's, and the block may write to it (it owns what its harness owns).
#[test]
fn a_block_shares_its_harness_conversation() {
    let rt = runtime();
    let host = frames_host(&rt);
    let session = frame("turn", None);
    let h = child_frame(
        "turn/h@s1#0",
        "turn",
        harness_origin("h"),
        Context::Fresh,
        1,
    );
    host.open_frame(&session, &h).expect("opens");
    let block = child_frame(
        "turn/h@s1#0/with@s7#0",
        "turn/h@s1#0",
        FrameOrigin::Block { site: BLOCK_SITE },
        Context::Fresh,
        1,
    );
    host.open_frame(&h, &block).expect("opens");
    // Asked first from the block: the harness's conversation, made now.
    let from_block = current(&host, &block).expect("the harness's conversation");
    assert_eq!(from_block, current(&host, &h).unwrap());
    assert_ne!(from_block, 1);
    operate_in(
        &host,
        &block,
        op(
            "context.notice",
            vec![
                ("conv", Value::int(from_block)),
                ("text", Value::text("from the block")),
            ],
        ),
    )
    .expect("a block writes to its harness's conversation");
    assert_eq!(
        host.conversations()
            .peek(from_block)
            .unwrap()
            .messages
            .len(),
        1
    );
    // A conversation the block makes is its harness's too, and outlives the block.
    let made = operate_in(&host, &block, op("context.new", Vec::new()))
        .unwrap()
        .as_int()
        .unwrap();
    host.close_frame(&block, ratio::host::FrameOutcome::Returned);
    operate_in(
        &host,
        &h,
        op(
            "context.notice",
            vec![
                ("conv", Value::int(made)),
                ("text", Value::text("still mine")),
            ],
        ),
    )
    .expect("the harness owns what its block made");
}

/// A turn whose main conversation held a secret ends with a labelled reply; the next turn,
/// seeded with the conversation as stored, never sends it to a hosted model.
#[test]
fn a_labelled_turn_keeps_the_next_turns_conversation_from_a_hosted_model() {
    let rt = runtime();
    let local = endpoint(SeamSupport::default());
    let host = new_host(
        &rt,
        vec![entry(
            "eval:m",
            local.clone(),
            Location::Local,
            card(Structured::None, false, true),
        )],
    );
    // A secret reached the main conversation (as a tool result would).
    host.conversations()
        .append(
            "",
            1,
            ConvMessage::new("user", "the key", Labels::source(0)),
        )
        .unwrap();
    let first = ratio::block_on(run_turn(
        &host,
        &probe(CHAT_APPEND),
        &TurnInput {
            message: "Hi".to_owned(),
            index: 0,
            resumed: false,
        },
        Limits::default(),
        CancelToken::new(),
    ))
    .expect("the turn starts");
    let reply = first.reply.expect("replies");
    assert!(!reply.labels.is_empty(), "the stored reply is labelled");

    // The next turn, on a hosted model, starts from the conversation as stored.
    let hosted = endpoint(SeamSupport::default());
    let host = host_config(
        &rt,
        vec![entry(
            "openai:big",
            hosted.clone(),
            Location::Cloud,
            card(Structured::None, false, false),
        )],
        |c| {
            c.history = vec![
                ConvMessage::new("user", "Hi", reply.labels),
                ConvMessage::new("assistant", reply.text.clone(), reply.labels),
            ];
        },
    );
    let second = ratio::block_on(run_turn(
        &host,
        &probe(CHAT_APPEND),
        &TurnInput {
            message: "And now?".to_owned(),
            index: 1,
            resumed: false,
        },
        Limits::default(),
        CancelToken::new(),
    ))
    .expect("the turn starts");
    assert!(second.reply.is_ok(), "{second:?}");
    let err = chat(&host, "turn", 1, chat_request()).expect_err("refused");
    assert!(
        matches!(
            err,
            HostError::Denied {
                by: ratio::host::DeniedBy::Secrecy,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(
        hosted.calls().is_empty(),
        "the hosted model received nothing"
    );
}

/// A reply joins the conversation only when it is handed to the program: a chat whose call is
/// dropped (cancelled) after the model answered adds nothing.
#[test]
fn a_dropped_chat_adds_nothing_to_the_conversation() {
    let rt = runtime();
    let client = endpoint(SeamSupport::default());
    let host = new_host(
        &rt,
        vec![entry(
            "eval:m",
            client.clone(),
            Location::Local,
            card(Structured::None, false, true),
        )],
    );
    append_turn(&host, "Hi");
    let before = host.conversations().peek(1).unwrap().messages.len();
    let pending =
        Arc::clone(&host).chat(frame("turn", None), effect(None), ConvId(1), chat_request());
    // The model answers on the runtime while the call is not polled.
    let started = Instant::now();
    while client.calls().is_empty() && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(100));
    drop(pending);
    assert_eq!(client.calls().len(), 1);
    assert_eq!(
        host.conversations().peek(1).unwrap().messages.len(),
        before,
        "the undelivered reply was not appended"
    );
    // Delivered, it is.
    chat(&host, "turn", 1, chat_request()).expect("replies");
    assert_eq!(
        host.conversations().peek(1).unwrap().messages.len(),
        before + 1
    );
}
