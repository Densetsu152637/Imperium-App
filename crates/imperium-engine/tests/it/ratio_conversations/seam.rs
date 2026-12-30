use super::*;

fn model_request(schema: Option<&str>) -> ModelRequest {
    let part = |text: &str, trusted: bool| Part {
        section: if trusted { "system" } else { "data" },
        text: text.to_owned(),
        trusted,
        labels: Labels::NONE,
        image: None,
    };
    ModelRequest {
        builtin: Arc::from("model.generate_as"),
        model: ModelRef(Arc::from("default")),
        rendered: Arc::new(Rendered {
            system: vec![part("Answer.", true)],
            messages: vec![Message {
                role: Role::User,
                parts: vec![part("The question.", false)],
            }],
        }),
        max_tokens: None,
        options: Vec::new(),
        schema: schema.map(Arc::from),
        attempt: 0,
        temperature: Some(0.8),
        logprobs: false,
        raw: false,
        secret: false,
        thinking_cap: None,
        require_schema: false,
        loop_watch: None,
    }
}

fn generate(
    host: &Arc<RatioHost>,
    req: ModelRequest,
    deadline: Option<Instant>,
) -> Result<ratio::host::ModelResponse, HostError> {
    ratio::block_on(Arc::clone(host).generate(frame("turn", None), effect(deadline), req))
}

/// A schema call is sent with its schema and reported enforced where the card says the backend
/// enforces one; an `cursus:` row is sent none and a call that requires enforcement on it fails
/// before any request.
#[test]
fn a_schema_goes_to_a_backend_that_enforces_it_and_never_to_a_cursus_row() {
    let rt = runtime();
    let schema = r#"{"type":"object"}"#;
    let support = SeamSupport {
        schema: Some(Enforced::Native),
        logprobs: true,
        raw: false,
        temperature: true,
        sampling: SamplingFields::default(),
        thinking_switch: false,
    };
    let client = endpoint(support);
    let host = new_host(
        &rt,
        vec![entry(
            "openai:m",
            client.clone(),
            Location::Cloud,
            card(Structured::JsonSchema, true, false),
        )],
    );
    let reply = generate(&host, model_request(Some(schema)), None).expect("replies");
    assert_eq!(reply.constrained, Some(ratio::host::Mechanism::Native));
    let call = &client.calls()[0];
    assert_eq!(call.seam.schema.as_deref(), Some(schema));
    assert_eq!(call.seam.temperature, Some(0.8));
    // A plain call has no schema and claims none.
    let reply = generate(&host, model_request(None), None).expect("replies");
    assert_eq!(reply.constrained, None);
    assert_eq!(client.calls()[1].seam.schema, None);

    let cursus = endpoint(support);
    let host = new_host(
        &rt,
        vec![entry(
            "cursus:princeps-lite-250m",
            cursus.clone(),
            Location::Local,
            card(Structured::JsonSchema, true, true),
        )],
    );
    let reply = generate(&host, model_request(Some(schema)), None).expect("replies");
    assert_eq!(reply.constrained, None);
    assert_eq!(
        cursus.calls()[0].seam.schema,
        None,
        "an `cursus:` row is sent no schema"
    );
    let mut required = model_request(Some(schema));
    required.require_schema = true;
    let err = generate(&host, required, None).expect_err("unsupported");
    assert!(matches!(err, HostError::Unsupported { .. }), "{err:?}");
    assert_eq!(
        cursus.calls().len(),
        1,
        "nothing was sent for the required call"
    );
}

#[test]
fn log_probabilities_come_back_only_from_a_backend_that_gives_them() {
    let rt = runtime();
    let tokens = vec![TokenLogprob {
        token: "a".to_owned(),
        logprob: -0.5,
        top: vec![("a".to_owned(), -0.5)],
    }];
    let support = SeamSupport {
        schema: None,
        logprobs: true,
        raw: false,
        temperature: true,
        sampling: SamplingFields::default(),
        thinking_switch: false,
    };
    let with = Arc::new(Endpoint {
        calls: Mutex::new(Vec::new()),
        reply: "a".to_owned(),
        support,
        logprobs: Some(tokens),
        hang: false,
    });
    let host_with = new_host(
        &rt,
        vec![entry(
            "eval:m",
            with.clone(),
            Location::Local,
            card(Structured::None, true, true),
        )],
    );
    let mut req = model_request(None);
    req.logprobs = true;
    let reply = generate(&host_with, req, None).expect("replies");
    assert_eq!(reply.tokens.map(|t| t[0].logprob), Some(-0.5));
    assert_eq!(with.calls()[0].seam.logprobs, Some(0));

    let without = endpoint(SeamSupport::default());
    let host_without = new_host(
        &rt,
        vec![entry(
            "eval:m",
            without.clone(),
            Location::Local,
            card(Structured::None, false, true),
        )],
    );
    let mut req = model_request(None);
    req.logprobs = true;
    let reply = generate(&host_without, req, None).expect("replies");
    assert!(reply.tokens.is_none());
    assert_eq!(
        without.calls()[0].seam.logprobs,
        None,
        "none was asked of it"
    );
    // The program is told the call went without them (and without the temperature, which
    // this client does not send).
    let notices = host_without.notices();
    assert!(
        notices.iter().any(|n| n.contains("log probabilities")),
        "{notices:?}"
    );
    assert!(
        notices.iter().any(|n| n.contains("a temperature")),
        "{notices:?}"
    );
}

/// A temperature goes only to a model that takes one: a reasoning model (by its id) and a
/// client that sends none are sent none, and the program is told; any other is sent it, with
/// no notice.
#[test]
fn a_temperature_goes_only_where_it_is_applied() {
    let rt = runtime();
    let support = SeamSupport {
        temperature: true,
        ..SeamSupport::default()
    };
    let client = endpoint(support);
    let host = new_host(
        &rt,
        vec![entry(
            "openai:gpt-4.1",
            client.clone(),
            Location::Cloud,
            card(Structured::None, false, false),
        )],
    );
    generate(&host, model_request(None), None).expect("replies");
    assert_eq!(client.calls()[0].seam.temperature, Some(0.8));
    assert!(host.notices().is_empty(), "{:?}", host.notices());

    let reasoning = endpoint(support);
    let mut o3 = entry(
        "openai:o3-mini",
        reasoning.clone(),
        Location::Cloud,
        card(Structured::None, false, false),
    );
    o3.model_id = "o3-mini".to_owned();
    let host = new_host(&rt, vec![o3]);
    generate(&host, model_request(None), None).expect("replies");
    assert_eq!(reasoning.calls()[0].seam.temperature, None);
    assert!(
        host.notices().iter().any(|n| n.contains("a temperature")),
        "{:?}",
        host.notices()
    );
}

/// A call's `opts` carrying `fields` as its sampling.
fn sampling(fields: Vec<(&str, Value)>) -> Vec<(Arc<str>, Value)> {
    vec![(
        Arc::from("opts"),
        Value::record(vec![("sampling", Value::record(fields).unwrap())]).unwrap(),
    )]
}

/// Every sampling field a call may set.
fn all_sampling() -> Vec<(Arc<str>, Value)> {
    sampling(vec![
        ("top_p", Value::float(0.9)),
        ("top_k", Value::int(40)),
        ("seed", Value::int(7)),
        ("min_p", Value::float(0.05)),
        ("frequency_penalty", Value::float(0.5)),
    ])
}

/// A client that sends the temperature and every sampling field.
fn sampling_support() -> SeamSupport {
    SeamSupport {
        temperature: true,
        sampling: SamplingFields::ALL,
        ..SeamSupport::default()
    }
}

/// The sampling fields beyond the temperature (`top_p`, `top_k`, `seed`, `min_p`,
/// `frequency_penalty`) a call sets in `opts.sampling` go to a client that sends them and a model
/// that takes them; a reasoning model and a client that sends none are sent none, and the program
/// is told once; a value out of its range fails the call before anything is sent.
#[test]
fn per_call_sampling_goes_only_where_it_is_applied() {
    let rt = runtime();
    let all = all_sampling;
    let support = sampling_support();
    let client = endpoint(support);
    let host = new_host(
        &rt,
        vec![entry(
            "llama:qwen",
            client.clone(),
            Location::Local,
            card(Structured::None, false, false),
        )],
    );
    let mut req = model_request(None);
    req.options = all();
    generate(&host, req, None).expect("replies");
    let seam = client.calls()[0].seam.clone();
    assert_eq!(seam.top_p, Some(0.9));
    assert_eq!(seam.top_k, Some(40));
    assert_eq!(seam.seed, Some(7));
    assert_eq!(seam.min_p, Some(0.05));
    assert_eq!(seam.frequency_penalty, Some(0.5));
    assert!(host.notices().is_empty(), "{:?}", host.notices());

    // A client that sends only the standard fields drops `top_k` and `min_p`, and says so.
    let standard = endpoint(SeamSupport {
        sampling: SamplingFields {
            top_k: false,
            min_p: false,
            ..SamplingFields::ALL
        },
        ..support
    });
    let host = new_host(
        &rt,
        vec![entry(
            "openai:gpt-4.1",
            standard.clone(),
            Location::Cloud,
            card(Structured::None, false, false),
        )],
    );
    let mut req = model_request(None);
    req.options = all();
    generate(&host, req, None).expect("replies");
    let seam = standard.calls()[0].seam.clone();
    assert_eq!((seam.top_p, seam.seed), (Some(0.9), Some(7)));
    assert_eq!((seam.top_k, seam.min_p), (None, None));
    let notices = host.notices();
    assert!(notices.iter().any(|n| n.contains("a top-k")), "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("a min-p")), "{notices:?}");
    assert!(
        !notices.iter().any(|n| n.contains("a top-p")),
        "{notices:?}"
    );

    // A reasoning model takes none of them.
    let reasoning = endpoint(support);
    let mut o3 = entry(
        "openai:o3-mini",
        reasoning.clone(),
        Location::Cloud,
        card(Structured::None, false, false),
    );
    o3.model_id = "o3-mini".to_owned();
    let host = new_host(&rt, vec![o3]);
    let mut req = model_request(None);
    req.options = all();
    generate(&host, req, None).expect("replies");
    let seam = reasoning.calls()[0].seam.clone();
    assert_eq!(
        (
            seam.top_p,
            seam.top_k,
            seam.seed,
            seam.min_p,
            seam.frequency_penalty
        ),
        (None, None, None, None, None)
    );
    assert!(
        host.notices().iter().any(|n| n.contains("a top-p")),
        "{:?}",
        host.notices()
    );
}

/// A sampling value out of its range fails the call before anything is sent.
#[test]
fn a_sampling_value_out_of_range_fails_the_call_and_sends_nothing() {
    let rt = runtime();
    let client = endpoint(sampling_support());
    let host = new_host(
        &rt,
        vec![entry(
            "llama:qwen",
            client.clone(),
            Location::Local,
            card(Structured::None, false, false),
        )],
    );
    let sent = client.calls().len();
    for bad in [
        sampling(vec![("top_p", Value::float(1.5))]),
        sampling(vec![("min_p", Value::float(-0.1))]),
        sampling(vec![("frequency_penalty", Value::float(3.0))]),
        sampling(vec![("top_k", Value::int(-1))]),
    ] {
        let mut req = model_request(None);
        req.options = bad;
        let err = generate(&host, req, None).expect_err("invalid");
        assert!(matches!(err, HostError::Invalid { .. }), "{err:?}");
    }
    assert_eq!(client.calls().len(), sent, "nothing was sent");
}

/// `enforced` is claimed only when the client wrote the schema: a call that requires it fails
/// rather than taking an unconstrained reply, and a required schema that is not JSON is
/// refused before anything is sent.
#[test]
fn a_required_schema_the_client_did_not_write_fails_the_call() {
    let rt = runtime();
    let schema = r#"{"type":"object"}"#;
    // The card claims enforcement, the client writes none.
    let client = endpoint(SeamSupport::default());
    let host = new_host(
        &rt,
        vec![entry(
            "openai:m",
            client.clone(),
            Location::Cloud,
            card(Structured::JsonSchema, false, false),
        )],
    );
    let reply = generate(&host, model_request(Some(schema)), None).expect("replies");
    assert_eq!(reply.constrained, None, "not claimed");
    let mut required = model_request(Some(schema));
    required.require_schema = true;
    let err = generate(&host, required, None).expect_err("not enforced");
    assert!(matches!(err, HostError::Unsupported { .. }), "{err:?}");

    let mut broken = model_request(Some("{not json"));
    broken.require_schema = true;
    let sent = client.calls().len();
    let err = generate(&host, broken, None).expect_err("refused");
    assert!(matches!(err, HostError::Invalid { .. }), "{err:?}");
    assert_eq!(client.calls().len(), sent, "nothing was sent");
}

#[test]
fn a_raw_completion_is_unsupported_where_the_endpoint_has_no_completions_route() {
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
    let mut req = model_request(None);
    req.raw = true;
    let err = generate(&host, req, None).expect_err("unsupported");
    assert!(matches!(err, HostError::Unsupported { .. }), "{err:?}");
    assert!(client.calls().is_empty());
}

/// A request past its deadline is cut at the deadline (a request timeout), on `generate` and on
/// `chat`.
#[test]
fn a_request_past_its_deadline_is_cut_at_the_deadline() {
    let rt = runtime();
    let hung = Arc::new(Endpoint {
        calls: Mutex::new(Vec::new()),
        reply: String::new(),
        support: SeamSupport::default(),
        logprobs: None,
        hang: true,
    });
    let host = new_host(
        &rt,
        vec![entry(
            "eval:m",
            hung.clone(),
            Location::Local,
            card(Structured::None, false, true),
        )],
    );
    let started = Instant::now();
    let err = generate(
        &host,
        model_request(None),
        Some(started + Duration::from_millis(150)),
    )
    .expect_err("timed out");
    assert!(matches!(err, HostError::Timeout { .. }), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(5));

    append_turn(&host, "Hi");
    let started = Instant::now();
    let err = ratio::block_on(Arc::clone(&host).chat(
        frame("turn", None),
        effect(Some(started + Duration::from_millis(150))),
        ConvId(1),
        chat_request(),
    ))
    .expect_err("timed out");
    assert!(matches!(err, HostError::Timeout { .. }), "{err:?}");
    // A failed call adds no reply.
    assert_eq!(
        host.main_conversation().last().map(|m| m.role),
        Some("user")
    );
}
