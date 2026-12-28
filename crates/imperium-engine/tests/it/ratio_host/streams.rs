use super::*;

/// A model server that streams `deltas` deltas of `size` bytes, then (when `hang`) never ends.
#[derive(Debug)]
struct Flood {
    deltas: usize,
    size: usize,
    hang: bool,
}

impl ChatClient for Flood {
    fn stream<'a>(
        &'a self,
        _request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let delta = "x".repeat(self.size);
            for _ in 0..self.deltas {
                on_text(&delta);
            }
            if self.hang {
                std::future::pending::<()>().await;
            }
            Ok(Completion::default())
        })
    }
}

fn request(model: &str) -> ModelRequest {
    let part = |text: &str, trusted: bool| Part {
        section: if trusted { "system" } else { "data" },
        text: text.to_owned(),
        trusted,
        labels: Labels::NONE,
        image: None,
    };
    ModelRequest {
        builtin: Arc::from("model.stream"),
        model: ModelRef(Arc::from(model)),
        rendered: Arc::new(Rendered {
            system: vec![part("Answer.", true)],
            messages: vec![Message {
                role: Role::User,
                parts: vec![part("The question.", false)],
            }],
        }),
        max_tokens: None,
        options: Vec::new(),
        schema: None,
        attempt: 0,
        temperature: None,
        logprobs: false,
        raw: false,
        secret: false,
        thinking_cap: None,
        require_schema: false,
        loop_watch: None,
    }
}

fn next(stream: &mut Box<dyn ratio::host::ModelStream>) -> StreamItem {
    ratio::block_on(std::future::poll_fn(|cx| stream.poll_next(cx)))
}

/// Reads the stream to its end: the deltas it delivered and how it ended.
fn drain(stream: &mut Box<dyn ratio::host::ModelStream>) -> (usize, StreamItem) {
    let mut deltas = 0;
    loop {
        match next(stream) {
            StreamItem::Delta(_) => deltas += 1,
            end => return (deltas, end),
        }
    }
}

fn flood_host(rt: &tokio::runtime::Runtime, flood: Flood) -> (Arc<RatioHost>, Arc<LastUsage>) {
    let usage = Arc::new(LastUsage::default());
    let mut config = HostConfig::new(rt.handle().clone(), session_scope());
    config.models = vec![entry("m", Arc::new(flood), Location::Local, local_card())];
    config.usage = Some(usage.clone() as Arc<dyn UsageSink>);
    (RatioHost::new(config), usage)
}

#[test]
fn a_stream_past_the_delta_bound_fails_with_its_usage() {
    let rt = runtime();
    let (host, usage) = flood_host(
        &rt,
        Flood {
            deltas: MAX_STREAM_DELTAS + 1,
            size: 1,
            hang: false,
        },
    );
    let cancel = CancelToken::new();
    let mut stream =
        Arc::clone(&host).stream(root_frame(&session_scope()), effect(&cancel), request("m"));
    let (deltas, end) = drain(&mut stream);
    assert!(deltas <= MAX_STREAM_DELTAS);
    let StreamItem::Failed(HostError::ModelFailed { .. }, Some(spent)) = end else {
        panic!("a stream past the bound fails: {end:?}");
    };
    assert_eq!(usage.charges().last().map(|(_, u)| *u), Some(spent));
}

#[test]
fn a_stream_past_the_byte_bound_fails_with_its_usage() {
    let rt = runtime();
    let (host, usage) = flood_host(
        &rt,
        Flood {
            deltas: MAX_STREAM_BYTES / (1 << 20) + 1,
            size: 1 << 20,
            hang: false,
        },
    );
    let cancel = CancelToken::new();
    let mut stream =
        Arc::clone(&host).stream(root_frame(&session_scope()), effect(&cancel), request("m"));
    let (_, end) = drain(&mut stream);
    let StreamItem::Failed(HostError::ModelFailed { .. }, Some(spent)) = end else {
        panic!("a stream past 16 MiB fails: {end:?}");
    };
    assert_eq!(usage.charges().last().map(|(_, u)| *u), Some(spent));
}

#[test]
fn a_stream_cancelled_after_its_third_delta_ends_with_the_usage_it_spent() {
    let rt = runtime();
    let (host, usage) = flood_host(
        &rt,
        Flood {
            deltas: 3,
            size: 8,
            hang: true,
        },
    );
    let cancel = CancelToken::new();
    let mut stream =
        Arc::clone(&host).stream(root_frame(&session_scope()), effect(&cancel), request("m"));
    for _ in 0..3 {
        assert!(matches!(next(&mut stream), StreamItem::Delta(_)));
    }
    cancel.cancel();
    let StreamItem::End(end) = next(&mut stream) else {
        panic!("a cancelled stream ends");
    };
    assert_eq!(end.finish, Finish::Cancelled);
    // The input's estimate and the 24 characters received.
    assert_eq!(end.usage.output_tokens, 6);
    assert!(end.usage.input_tokens > 0);
    // The session's budgets are charged exactly that usage.
    assert_eq!(
        usage.charges(),
        vec![("eval:m-model".to_owned(), end.usage)]
    );
}

/// A stream dropped mid-reply (its future dropped, its task aborted) still charges the usage
/// it spent: the input's estimate and the text received.
#[test]
fn a_dropped_stream_still_charges_its_usage() {
    let rt = runtime();
    let (host, usage) = flood_host(
        &rt,
        Flood {
            deltas: 2,
            size: 8,
            hang: true,
        },
    );
    let cancel = CancelToken::new();
    let mut stream =
        Arc::clone(&host).stream(root_frame(&session_scope()), effect(&cancel), request("m"));
    for _ in 0..2 {
        assert!(matches!(next(&mut stream), StreamItem::Delta(_)));
    }
    drop(stream);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while usage.charges().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let charges = usage.charges();
    assert_eq!(charges.len(), 1, "charged once: {charges:?}");
    assert_eq!(charges[0].1.output_tokens, 4, "16 characters received");
}
