//! The hidden-reasoning loop watch (`model.generate_watched`, Host API 12): a local model whose
//! scripted reasoning goes round in circles.

use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels, LocalRequest};
use imperium_models::{RequestSeam, SeamCompletion, SeamFuture, SeamSupport, StreamDelta};
use ratio::host::{LoopAction, LoopWatch, ModelResponse, Resample};

use super::*;

/// The block the scripted reasoning repeats: five words.
const BLOCK: &str = "let me check this again ";

/// A local runtime that leases at once.
#[derive(Debug)]
struct Ready;

impl LocalModels for Ready {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn planned_context(&self, _model: &str) -> Option<u64> {
        Some(32_768)
    }

    fn reply_cap(&self, _model: &str) -> Option<u64> {
        Some(4000)
    }

    fn thinking_allowance(&self, _model: &str) -> Option<u32> {
        Some(20_000)
    }

    fn acquire<'a>(&'a self, model: &'a str, holder: &'a str) -> AcquireFuture<'a> {
        self.acquire_with(model, holder, LocalRequest::default())
    }

    fn acquire_with<'a>(
        &'a self,
        _model: &'a str,
        _holder: &'a str,
        _request: LocalRequest,
    ) -> AcquireFuture<'a> {
        Box::pin(async move {
            Ok(LocalLease::new(
                "http://unreachable.invalid/v1".to_owned(),
                Some(0),
                Some(4000),
                (),
            ))
        })
    }
}

/// Thinks `thought` unless asked not to, then answers `reply`; with `hang`, a thinking request
/// never ends of itself.
#[derive(Debug)]
struct Thinker {
    thought: String,
    reply: &'static str,
    hang: bool,
    /// Each request's seam and messages.
    sent: Arc<Mutex<Vec<(RequestSeam, String)>>>,
}

impl ChatClient for Thinker {
    fn stream<'a>(
        &'a self,
        _request: ChatRequest<'a>,
        _on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async { Ok(Completion::default()) })
    }

    fn seam_support(&self) -> SeamSupport {
        let mut support = SeamSupport {
            temperature: true,
            ..SeamSupport::default()
        };
        support.sampling.seed = true;
        support
    }

    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        let messages: Vec<String> = request
            .messages
            .iter()
            .map(|m| m.to_wire().to_string())
            .collect();
        lock(&self.sent).push((seam.clone(), messages.join("\n")));
        Box::pin(async move {
            let mut text = self.reply;
            if !seam.thinking_off {
                for word in self.thought.split_inclusive(' ') {
                    on_delta(StreamDelta::Thinking(word));
                }
                if self.hang {
                    std::future::pending::<()>().await;
                }
                text = "";
            }
            if !text.is_empty() {
                on_delta(StreamDelta::Text(text));
            }
            Ok(SeamCompletion {
                completion: Completion {
                    text: text.to_owned(),
                    ..Completion::default()
                },
                ..SeamCompletion::default()
            })
        })
    }
}

fn host_of(rt: &tokio::runtime::Runtime, client: Arc<Thinker>, local: bool) -> Arc<RatioHost> {
    let mut clients = imperium_engine::ChatClients::default();
    let served: Arc<dyn imperium_engine::ChatClient> = client;
    clients.register("scripted", move |_http, _endpoint| Arc::clone(&served));
    let runtime = Arc::new(imperium_engine::ModelRuntime::new(
        clients,
        reqwest::Client::new(),
        Some(Arc::new(Ready)),
    ));
    let model = imperium_engine::ResolvedModel {
        spec: "eval:m-model".to_owned(),
        endpoint: imperium_engine::Endpoint {
            base_url: "http://unreachable.invalid/v1".into(),
            api_key: None,
        },
        model: "m-model".to_owned(),
        pricing: None,
        local,
        context_window: None,
        kind: "scripted".into(),
        reasoning: None,
    };
    let mut entry = ModelEntry::new("m", model, runtime, local_card());
    entry.location = if local {
        Location::Local
    } else {
        Location::Cloud
    };
    host_with(rt, session_scope(), vec![entry])
}

fn watched(action: LoopAction, resample: Option<Resample>) -> ModelRequest {
    ModelRequest {
        builtin: Arc::from("model.generate_watched"),
        model: ModelRef(Arc::from("m")),
        rendered: Arc::new(Rendered {
            system: Vec::new(),
            messages: vec![Message {
                role: Role::User,
                parts: vec![Part {
                    section: "data",
                    text: "The question.".to_owned(),
                    trusted: false,
                    labels: Labels::NONE,
                    image: None,
                }],
            }],
        }),
        max_tokens: None,
        options: Vec::new(),
        schema: None,
        attempt: 0,
        temperature: Some(0.4),
        logprobs: false,
        raw: false,
        secret: false,
        thinking_cap: None,
        require_schema: false,
        loop_watch: Some(LoopWatch { action, resample }),
    }
}

type Sent = Arc<Mutex<Vec<(RequestSeam, String)>>>;

/// Makes `request` of a local model that thinks `thought`, and gives the reply and what was sent.
fn ask(thought: String, hang: bool, request: ModelRequest) -> (ModelResponse, Sent) {
    let rt = runtime();
    let sent = Sent::default();
    let client = Arc::new(Thinker {
        thought,
        reply: "the answer",
        hang,
        sent: Arc::clone(&sent),
    });
    let host = host_of(&rt, client, true);
    let cancel = CancelToken::new();
    let reply =
        ratio::block_on(host.generate(root_frame(&session_scope()), effect(&cancel), request))
            .expect("a reply");
    (reply, sent)
}

#[test]
fn a_loop_under_the_force_policy_is_answered_with_thinking_off() {
    for hang in [false, true] {
        let (reply, sent) = ask(
            BLOCK.repeat(30),
            hang,
            watched(LoopAction::ForceAnswer, None),
        );
        assert_eq!(reply.text.value, "the answer");
        let signal = reply.loop_signal.expect("the loop is reported");
        assert_eq!(signal.n, 5);
        assert!(signal.repeats >= 4);
        let sent = lock(&sent);
        assert_eq!(sent.len(), 2);
        assert!(sent[1].0.thinking_off);
        assert!(!sent[1].1.contains("check this again"), "{}", sent[1].1);
        assert!(!format!("{reply:?}").contains("check this again"));
    }
}

#[test]
fn a_loop_under_the_stop_policy_ends_with_the_signal_and_the_usage() {
    for hang in [false, true] {
        let (reply, sent) = ask(BLOCK.repeat(30), hang, watched(LoopAction::Stop, None));
        assert_eq!(reply.loop_signal.expect("the loop is reported").n, 5);
        assert_eq!(reply.finish, Finish::Done);
        assert!(reply.usage.output_tokens > 0);
        assert_eq!(lock(&sent).len(), 1);
    }
}

#[test]
fn a_resample_changes_the_seed_and_the_temperature_sent() {
    let resample = Resample {
        seed_offset: 3,
        temperature_delta: 0.5,
    };
    let request = watched(LoopAction::Stop, Some(resample));
    let (_, sent) = ask(String::new(), false, request);
    let seam = lock(&sent)[0].0.clone();
    assert_eq!(seam.seed, Some(3));
    assert!((seam.temperature.expect("a temperature") - 0.9).abs() < 1e-9);
}

/// A block of 70 words repeats too slowly for the watch (it looks for up to 64) and soon enough
/// for the native check, which a watched call leaves out.
#[test]
fn the_native_repeat_check_ends_only_unwatched_calls() {
    let block: String = (0..70).map(|i| format!("w{i} ")).collect();
    let (reply, sent) = ask(
        block.repeat(20),
        false,
        watched(LoopAction::ForceAnswer, None),
    );
    assert_eq!(reply.loop_signal, None);
    assert_eq!(lock(&sent).len(), 1, "not ended for repeating");

    let mut unwatched = watched(LoopAction::ForceAnswer, None);
    unwatched.loop_watch = None;
    // The request hangs, so only ending it for repeating gets the call further.
    let (reply, sent) = ask(block.repeat(20), true, unwatched);
    assert_eq!(reply.text.value, "the answer");
    assert_eq!(lock(&sent).len(), 2, "ended and sent again");
}

#[test]
fn only_a_local_models_reasoning_is_said_to_stream() {
    let rt = runtime();
    for local in [true, false] {
        let client = Arc::new(Thinker {
            thought: String::new(),
            reply: "",
            hang: false,
            sent: Sent::default(),
        });
        let host = host_of(&rt, client, local);
        let card = host
            .resolve_model(&root_frame(&session_scope()), &ModelRef(Arc::from("m")))
            .expect("the model");
        assert_eq!(card.card.reasoning_stream, local);
    }
}
