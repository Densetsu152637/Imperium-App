use super::*;

/// A model endpoint with a tokenizer that counts words.
struct Counting;

impl std::fmt::Debug for Counting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Counting")
    }
}

impl ChatClient for Counting {
    fn stream<'a>(
        &'a self,
        _request: ChatRequest<'a>,
        _on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async { Ok(Completion::default()) })
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        Some(self)
    }
}

impl Tokenizer for Counting {
    fn server(&self) -> &str {
        "counting"
    }

    fn count_tokens<'a>(&'a self, text: &'a str) -> TokenFuture<'a, u64> {
        Box::pin(async move { Ok(text.split_whitespace().count() as u64) })
    }

    fn template_tokens<'a>(
        &'a self,
        _messages: &'a serde_json::Value,
        _tools: &'a [serde_json::Value],
    ) -> TokenFuture<'a, u64> {
        Box::pin(async { Ok(7) })
    }

    fn context_window(&self) -> TokenFuture<'_, Option<u64>> {
        Box::pin(async { Ok(None) })
    }
}

fn counted(rt: &tokio::runtime::Runtime, model: &str, what: Countable) -> ratio::host::TokenCount {
    let scope = session_scope();
    let host = host_with(
        rt,
        scope.clone(),
        vec![
            entry("probe", Arc::new(Counting), Location::Local, local_card()),
            entry("other", Arc::new(Counting), Location::Local, local_card()),
        ],
    );
    ratio::block_on(host.count_tokens(root_frame(&scope), None, ModelRef(Arc::from(model)), what))
        .expect("a count")
}

fn text(t: &str) -> Countable {
    Countable::Text(ratio::host::Labelled::new(t.to_owned(), Labels::NONE))
}

#[test]
fn text_for_the_frames_own_model_is_counted_exactly() {
    let rt = runtime();
    let count = counted(&rt, "probe", text("one two three"));
    assert_eq!((count.tokens, count.method), (3, CountMethod::Exact));
}

#[test]
fn a_rendered_request_is_exact_through_the_chat_template() {
    let rt = runtime();
    let rendered = Countable::Rendered(Arc::new(Rendered {
        system: vec![Part {
            section: "system",
            text: "one two three".to_owned(),
            trusted: true,
            labels: Labels::NONE,
            image: None,
        }],
        messages: Vec::new(),
    }));
    let count = counted(&rt, "probe", rendered);
    assert_eq!((count.tokens, count.method), (7, CountMethod::Exact));
}

#[test]
fn a_count_is_the_named_models_own_and_an_unknown_model_is_estimated() {
    let rt = runtime();
    let count = counted(&rt, "other", text("one two three"));
    assert_eq!((count.tokens, count.method), (3, CountMethod::Exact));
    let again = counted(&rt, "other", text("one two three"));
    assert_eq!((again.tokens, again.method), (count.tokens, count.method));
    let unknown = counted(&rt, "nobody", text("one two three"));
    assert_eq!(unknown.method, CountMethod::Estimated);
}

/// Ratio reads tape versions 8, 9 and 10. A version 3 tape is refused, with the versions named.
#[test]
fn a_tape_of_an_older_version_is_refused() {
    let rt = runtime();
    let host = host_with(
        &rt,
        session_scope(),
        vec![entry(
            "probe",
            Arc::new(Counting),
            Location::Local,
            local_card(),
        )],
    );
    let input = TurnInput {
        message: "Is it on?".to_owned(),
        index: 0,
        resumed: false,
    };
    let old = r#"{"tape":3,"ratio":"0.5.2","ir":2,"mode":"default","headless":true}"#;
    let refused = ratio::block_on(run_turn_with(
        &host,
        &probe("probe", PROBE),
        &input,
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            store: None,
            tape: Some(TapeMode::Replay {
                tape: old.to_owned(),
                key: Keys::derive(&[7; 32]).tape(),
            }),
        },
    ))
    .expect_err("the old tape is refused");
    assert!(refused.contains("the tape was refused"), "{refused}");
    assert!(refused.contains("reads versions [8, 9, 10]"), "{refused}");
}

/// RatioHost stage 4: a labelled value the host shows (an event's argument) leaves it only as
/// `[secret: <digest>]` under the session's `k_redact`, the same digest for the same value
/// and another under another session's key; an unlabelled one is shown as it is.
#[test]
fn a_labelled_event_argument_is_shown_by_its_k_redact_digest() {
    let rt = runtime();
    let shown = |key: [u8; 32]| {
        let mut config = HostConfig::new(rt.handle().clone(), Scope::session());
        config.redact_key = Some(key);
        let host = RatioHost::new(config);
        let secret = Value::text("hunter2").with_labels(Labels::source(0));
        let event = ratio::host::RatioEvent {
            builtin: Arc::from("log.info"),
            key: effect(&CancelToken::new()).key,
            args: vec![
                (Arc::from("plain"), Value::text("visible")),
                (Arc::from("pw"), secret),
            ],
            secret: true,
        };
        host.emit(&root_frame(&Scope::session()), event)
            .expect("a log takes a labelled value, redacted");
        host.events().join("\n")
    };
    let key = Keys::derive(&[3; 32]).redact();
    let first = shown(key);
    assert!(!first.contains("hunter2"), "{first}");
    assert!(first.contains("plain=visible"), "{first}");
    let digest = imperium_engine::ratio::redacted(&key, "hunter2");
    assert!(digest.starts_with("[secret: ") && digest.len() == "[secret: ]".len() + 64);
    assert!(first.contains(&format!("pw={digest}")), "{first}");
    assert_eq!(shown(key), first, "the same value, the same digest");
    let other = shown(Keys::derive(&[4; 32]).redact());
    assert_ne!(other, first, "another session's key, another digest");
}

/// One reply on the main conversation, whose text is the turn's.
const TALK: &str = r#"meta { name: "talk", version: "0.1.0", description: "RatioHost test probe: one reply on the main conversation" }

const TALK_MODEL: ModelRef = "probe"

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, model: TALK_MODEL }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  let reply = model.chat(conv)
  { text: reply.text, status: ReplyStatus.done }
}
"#;

/// Every text a watch was told is secret.
#[derive(Debug, Default)]
struct Told(Mutex<Vec<String>>);

impl imperium_engine::ratio::HarnessWatch for Told {
    fn turn(&self, _: &imperium_engine::ratio::HarnessTurn) {}

    fn labelled(&self, text: &str) {
        lock(&self.0).push(text.to_owned());
    }
}

const KEY: [u8; 32] = [7; 32];

/// One turn of [`TALK`] with `message` on a local model that answers `answer`, after `history`.
fn talk(
    history: Vec<imperium_engine::ratio::ConvMessage>,
    message: &str,
    answer: &'static str,
    tape: TapeMode,
) -> (TurnOutcome, Vec<String>, Vec<String>) {
    talk_in(TALK, history, message, answer, tape)
}

/// [`talk`] with the harness `source`.
fn talk_in(
    source: &str,
    history: Vec<imperium_engine::ratio::ConvMessage>,
    message: &str,
    answer: &'static str,
    tape: TapeMode,
) -> (TurnOutcome, Vec<String>, Vec<String>) {
    let rt = runtime();
    let (client, seen) = scripted(move |_| answer.to_owned());
    let told = Arc::new(Told::default());
    let mut config = HostConfig::new(rt.handle().clone(), session_scope());
    config.models = vec![entry("probe", client, Location::Local, local_card())];
    config.history = history;
    config.watch = Some(told.clone());
    let host = RatioHost::new(config);
    let outcome = ratio::block_on(run_turn_with(
        &host,
        &probe("talk", source),
        &TurnInput {
            message: message.to_owned(),
            index: 0,
            resumed: false,
        },
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            store: None,
            tape: Some(tape),
        },
    ))
    .expect("the turn starts");
    let (seen, told) = (lock(&seen).clone(), lock(&told.0).clone());
    (outcome, seen, told)
}

fn text_of(outcome: &TurnOutcome) -> &str {
    &outcome.reply.as_ref().expect("a reply").text
}

/// RatioHost stage 5: a conversation that holds a secret makes the reply to it one, and a
/// headless tape names it by its digest only; the watch hears which text of the request it is.
#[test]
fn a_labelled_value_is_on_the_tape_by_its_digest_only() {
    let secret = || {
        vec![imperium_engine::ratio::ConvMessage::new(
            "user",
            "the key is hunter2",
            Labels::source(0),
        )]
    };
    let (recorded, seen, told) = talk(
        secret(),
        "Is it on?",
        "hunter2, yes",
        TapeMode::Record { key: KEY },
    );
    assert!(seen[0].contains("hunter2"), "the local model reads it");
    assert_eq!(told, ["the key is hunter2"]);
    assert!(!recorded.reply.as_ref().unwrap().labels.is_empty());
    let tape = recorded.tape.expect("a tape");
    assert!(!tape.contains("hunter2"), "{tape}");
    assert!(tape.contains("{\"blob\":\"r:"), "{tape}");
    let report = recorded.tape_report.expect("a report");
    assert_eq!(report.mode, "record");
    assert!(report.redacted >= 1 && report.entries >= 2, "{report:?}");

    // What the tape does not hold is asked again, on a conversation that has the turn.
    let lenient = TapeMode::Lenient { tape, key: KEY };
    let (again, seen, _) = talk(secret(), "Is it on?", "hunter2, still", lenient);
    assert_eq!(text_of(&again), "hunter2, still");
    let report = again.tape_report.expect("a report");
    assert_eq!(report.diverged.len(), 1, "{report:?}");
    assert_eq!(seen.len(), 1);
    assert!(
        seen[0].contains("hunter2") && seen[0].contains("Is it on?"),
        "{}",
        seen[0]
    );
}

/// The digest of a `model.chat` request names its conversation, not what it holds: a lenient
/// replay still asks the model when the conversation, or the one it was forked from, has another
/// message than on the tape, and answers from the tape when it has the same.
#[test]
fn a_lenient_replay_never_answers_another_conversation_from_the_tape() {
    let forked = TALK.replace("model.chat(conv)", "model.chat(context.fork(conv))");
    for source in [TALK, &forked] {
        let record = TapeMode::Record { key: KEY };
        let (recorded, _, _) = talk_in(source, Vec::new(), "Is it on?", "yes, on", record);
        assert_eq!(text_of(&recorded), "yes, on");
        let tape = recorded.tape.expect("a tape");
        let chat: serde_json::Value = tape
            .lines()
            .find(|line| line.starts_with("{\"e\":") && line.contains("yes, on"))
            .and_then(|line| serde_json::from_str(line).ok())
            .expect("the entry of the reply");
        let lenient = |message: &str| {
            let mode = TapeMode::Lenient {
                tape: tape.clone(),
                key: KEY,
            };
            let (outcome, seen, _) = talk_in(source, Vec::new(), message, "no, off", mode);
            let report = outcome.tape_report.clone().expect("a report");
            (text_of(&outcome).to_owned(), seen, report)
        };

        let (reply, seen, report) = lenient("Is it off?");
        assert_eq!(reply, "no, off");
        assert_eq!(seen.len(), 1, "one live call");
        assert!(seen[0].contains("Is it off?"), "{}", seen[0]);
        let key = chat["e"].as_str().expect("its key").to_owned();
        assert!(report.diverged.contains(&key), "{key}: {report:?}");

        let (reply, seen, report) = lenient("Is it on?");
        assert_eq!(reply, "yes, on");
        assert!(seen.is_empty(), "nothing differs, so nothing is asked");
        assert_eq!(report.diverged, Vec::<String>::new());
    }
}

/// A turn recorded with every output replays with no model behind it, from its setup alone; one
/// with another message stops at the first effect that differs and says which.
#[test]
fn a_recorded_turn_replays_without_its_session() {
    let (recorded, _, _) = talk(
        Vec::new(),
        "Is it on?",
        "yes",
        TapeMode::RecordFull { key: KEY },
    );
    assert_eq!(recorded.tape_report.as_ref().unwrap().mode, "full");
    let tape = recorded.tape.clone().expect("a tape");
    let model = SetupModel {
        alias: "probe".into(),
        name: "probe".into(),
        location: "local".into(),
        max_output: Some(4000),
        window: Some(32_768),
        prices: None,
        local: true,
        structured: "none".into(),
        logprobs: false,
    };
    let setup = |message: &str| TurnSetup {
        message: message.to_owned(),
        index: 0,
        may_replace: true,
        mode: "default".into(),
        tools: None,
        changes: false,
        attended: false,
        cost_cap: None,
        token_cap: None,
        models: vec![model.clone()],
        steps: Limits::default().steps,
        heap: Limits::default().heap,
        call_depth: Limits::default().call_depth,
    };
    let keys = Keys::derive(&[3; 32]);
    let rt = runtime();
    let replay = |message: &str| {
        rt.block_on(replay_turn(
            &probe("talk", TALK),
            &setup(message),
            &tape,
            &keys,
            CancelToken::new(),
        ))
        .expect("the replay starts")
    };
    let same = replay("Is it on?");
    assert_eq!(same.reply.expect("a reply").text, text_of(&recorded));
    assert_eq!(same.report.diverged, Vec::<String>::new());
    assert_eq!(same.report.replayed, same.report.entries);
    assert!(!same.events.is_empty());
    let other = replay("Is it off?");
    let (kind, _) = other.reply.expect_err("it differs from the tape");
    assert_eq!(kind, "Replay");
    assert_eq!(other.report.diverged.len(), 1, "{:?}", other.report);
}

#[test]
fn embed_with_no_configured_model_is_unsupported() {
    let rt = runtime();
    let scope = session_scope();
    let host = host_with(&rt, scope.clone(), Vec::new());
    let refused = ratio::block_on(host.embed(
        root_frame(&scope),
        effect(&CancelToken::new()),
        Vec::new(),
        None,
    ))
    .expect_err("no model");
    assert!(
        matches!(refused, ratio::host::HostError::Unsupported { .. }),
        "{refused:?}"
    );
}
