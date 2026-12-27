//! The App's physical sends at a scripted OpenAI-compatible endpoint, judged by the reference
//! meter. A `non-conforming` record is a finding about the App, not a passed requirement.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels, LocalRequest};
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_protocol::session::{AgentEvent, SessionEvent, StopCause};
use imperium_tools::Workspace;
use serde_json::{Value, json};

use super::meter::{ANSWER_ROOM, Card, Hold, Meter, State};
use super::records::export;
use super::{common, hex, sha256};

/// What the endpoint answers a turn's request with. A summary request is always answered.
#[derive(Clone, Copy)]
enum Reply {
    Text,
    Empty,
    /// Cut at its length limit.
    Cut,
    /// Not answered within any test's patience.
    Slow,
}

#[derive(Clone)]
struct Sent {
    body: Value,
    bytes: u64,
    digest: String,
    /// The usage the endpoint reported: the measured receipt.
    measured: u64,
}

impl Sent {
    fn is_summary(&self) -> bool {
        self.body["messages"][0]["content"]
            .as_str()
            .is_some_and(|system| system.starts_with("You summarise"))
    }

    fn hold(&self) -> Hold {
        Hold {
            prompt_upper: self.bytes,
            answer: self.body["max_tokens"].as_u64().unwrap_or(ANSWER_ROOM),
        }
    }

    /// Whether the request limits its own thinking or answer in any way.
    fn has_phase_control(&self) -> bool {
        [
            "max_tokens",
            "reasoning_effort",
            "reasoning",
            "thinking",
            "chat_template_kwargs",
        ]
        .iter()
        .any(|field| !self.body[*field].is_null())
    }
}

#[derive(Default)]
struct Wire {
    sent: Mutex<Vec<Sent>>,
    script: Mutex<VecDeque<Reply>>,
}

impl Wire {
    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    async fn reaches(&self, count: usize) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while self.sent.lock().unwrap().len() < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the request within 20 s");
    }

    async fn answer(&self, raw: String) -> String {
        let body: Value = serde_json::from_str(&raw).unwrap();
        let bytes = raw.len() as u64;
        let sent = Sent {
            body,
            bytes,
            digest: hex(&sha256(raw.as_bytes())),
            measured: bytes / 4 + 10,
        };
        let reply = if sent.is_summary() {
            Reply::Text
        } else {
            self.script
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Reply::Text)
        };
        self.sent.lock().unwrap().push(sent);
        let (delta, finish) = match reply {
            Reply::Text => (json!({"content": "done"}), "stop"),
            Reply::Empty => (json!({"reasoning_content": "hm"}), "stop"),
            Reply::Cut => (json!({"content": "partial"}), "length"),
            Reply::Slow => {
                tokio::time::sleep(Duration::from_secs(60)).await;
                (json!({"content": "late"}), "stop")
            }
        };
        let chunk = json!({"choices": [{"delta": delta, "finish_reason": finish}]});
        let usage = json!({"choices": [],
            "usage": {"prompt_tokens": bytes / 4, "completion_tokens": 10}});
        format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n")
    }
}

async fn serve(script: &[Reply]) -> (Arc<Wire>, String) {
    let wire = Arc::new(Wire::default());
    wire.script.lock().unwrap().extend(script);
    let shared = Arc::clone(&wire);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |raw: String| {
            let wire = Arc::clone(&shared);
            async move {
                (
                    [("content-type", "text/event-stream")],
                    wire.answer(raw).await,
                )
            }
        }),
    );
    let url = common::serve_chat(app).await;
    (wire, url)
}

/// A local runtime that leases the scripted endpoint with a reservation, or never leases at all.
#[derive(Debug, Default)]
struct Runtime {
    url: String,
    never: bool,
    asked: AtomicBool,
}

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Fits
    }

    fn has_model(&self, model: &str) -> bool {
        model == "m"
    }

    fn planned_context(&self, model: &str) -> Option<u64> {
        (model == "m").then_some(65_536)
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
        self.asked.store(true, Ordering::SeqCst);
        Box::pin(async move {
            if self.never {
                std::future::pending::<()>().await;
            }
            Ok(LocalLease::new(self.url.clone(), Some(0), Some(512), ()))
        })
    }
}

fn spawn(
    dir: &std::path::Path,
    id: &str,
    model: ResolvedModel,
    local: Option<Arc<Runtime>>,
    max_steps: u32,
) -> Session {
    spawn_compacting(dir, id, model, local, max_steps, None)
}

fn spawn_compacting(
    dir: &std::path::Path,
    id: &str,
    model: ResolvedModel,
    local: Option<Arc<Runtime>>,
    max_steps: u32,
    auto_compact_at: Option<f64>,
) -> Session {
    Session::spawn(SessionConfig {
        auto_compact_at,
        model: Some(model),
        local: local.map(|runtime| runtime as Arc<dyn LocalModels>),
        max_steps,
        harness: imperium_config::HarnessSettings {
            dereference: imperium_config::HarnessMode::Off,
            state: imperium_config::HarnessMode::Off,
            hints: imperium_config::HarnessMode::Off,
            clarify: imperium_config::HarnessMode::Off,
            ..Default::default()
        },
        ..common::session_config(
            id.into(),
            Workspace::new(dir).unwrap(),
            dir.join("journal.jsonl"),
        )
    })
    .unwrap()
}

fn hosted(url: &str, window: u64) -> ResolvedModel {
    ResolvedModel {
        context_window: Some(window),
        ..common::openai_model("m", url.to_owned())
    }
}

fn local_model() -> ResolvedModel {
    ResolvedModel {
        spec: "llamacpp:m".into(),
        local: true,
        ..common::openai_model("m", String::new())
    }
}

/// Sends `text` and waits for the turn to end, completed or failed.
async fn turn(session: &Session, text: String) {
    let mut events = session.subscribe();
    session.send(text).unwrap();
    loop {
        let AgentEvent { event, .. } = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if matches!(
            event,
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
        ) {
            return;
        }
    }
}

const ROOMY: Card = Card {
    calls: 64,
    tokens: 10_000_000,
    window: 1_000_000,
};

/// One record per physical attempt, bound to its root, path, request digest and logical call.
/// `logical` names the logical call of each send.
fn account(root: &str, path: &str, sent: &[Sent], logical: &[usize]) -> Vec<Value> {
    assert_eq!(sent.len(), logical.len());
    let mut meter = Meter::new(ROOMY);
    sent.iter()
        .zip(logical)
        .enumerate()
        .map(|(attempt, (send, &call))| {
            let hold = send.hold();
            let id = meter.admit(&[hold]).expect("within the roomy card")[0];
            meter.send(id);
            meter.settle(id, send.measured).unwrap();
            assert_eq!(meter.state(id), State::Settled);
            assert!(send.measured <= hold.total() && !meter.breached);
            let controlled = send.has_phase_control();
            json!({
                "root": root,
                "path": path,
                "logical_call": call,
                "physical_attempt": attempt,
                "request_sha256": send.digest,
                "estimate_prompt_upper": hold.prompt_upper,
                "hold": hold.total(),
                "measured": send.measured,
                "reference": "admit",
                "observed": "sent",
                "disposition": if controlled { "conforming" } else { "non-conforming" },
                "reason": if controlled {
                    "the request limits its answer or thinking"
                } else {
                    "no phase control on the wire and direct mode is not verified"
                },
            })
        })
        .collect()
}

#[tokio::test]
async fn a_chat_turn_is_one_logical_call_and_one_send() {
    let (wire, url) = serve(&[Reply::Text]).await;
    let dir = tempfile::tempdir().unwrap();
    let session = spawn(dir.path(), "chat", hosted(&url, 1_000_000), None, 8);
    turn(&session, "hello".into()).await;
    let sent = wire.sent();
    assert_eq!(sent.len(), 1);
    export("chat", &account("chat", "chat", &sent, &[0]));
}

#[tokio::test]
async fn an_empty_answer_is_asked_again_as_a_second_physical_attempt() {
    let (wire, url) = serve(&[Reply::Empty, Reply::Text]).await;
    let dir = tempfile::tempdir().unwrap();
    let session = spawn(dir.path(), "empty", hosted(&url, 1_000_000), None, 8);
    turn(&session, "hello".into()).await;
    let sent = wire.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].body["messages"], sent[1].body["messages"]);
    export(
        "empty_retry",
        &account("empty", "empty_retry", &sent, &[0, 0]),
    );
}

#[tokio::test]
async fn a_cut_hosted_answer_is_recorded_with_or_without_a_continuation() {
    let (wire, url) = serve(&[Reply::Cut]).await;
    let dir = tempfile::tempdir().unwrap();
    let session = spawn(dir.path(), "cut", hosted(&url, 1_000_000), None, 8);
    turn(&session, "hello".into()).await;
    let sent = wire.sent();
    assert!(!sent.is_empty());
    let mut records = account("cut", "continuation", &sent, &vec![0; sent.len()]);
    if sent.len() == 1 {
        records.push(json!({"path": "continuation", "disposition": "unsupported",
            "reason": "the App sent no continuation of the cut answer"}));
    }
    export("continuation", &records);
}

#[tokio::test]
async fn a_cut_local_reply_is_resent_with_the_same_context() {
    let (wire, url) = serve(&[Reply::Cut, Reply::Text]).await;
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(Runtime {
        url,
        ..Runtime::default()
    });
    let session = spawn(dir.path(), "resend", local_model(), Some(runtime), 8);
    turn(&session, "hello".into()).await;
    let sent = wire.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].body["messages"], sent[1].body["messages"]);
    export(
        "context_resend",
        &account("resend", "context_resend", &sent, &[0, 0]),
    );
}

#[tokio::test]
async fn a_manual_compaction_sends_its_own_summary_request() {
    let (wire, url) = serve(&[]).await;
    let dir = tempfile::tempdir().unwrap();
    let session = spawn(dir.path(), "compact", hosted(&url, 200_000), None, 8);
    for _ in 0..4 {
        turn(&session, "word ".repeat(3_000)).await;
    }
    let before = wire.sent().len();
    session.compact().await.expect("a compaction");
    let sent = wire.sent().split_off(before);
    assert!(sent.iter().any(Sent::is_summary), "a summary request");
    let logical: Vec<usize> = (0..sent.len()).collect();
    export(
        "compaction",
        &account("compact", "compaction", &sent, &logical),
    );
}

#[tokio::test]
async fn a_preflight_summary_is_sent_under_a_one_call_cap() {
    let (wire, url) = serve(&[]).await;
    let dir = tempfile::tempdir().unwrap();
    // One model call a turn: the App's own cap.
    // The summary before a call is the App's at its default `context.auto_compact_at`; without
    // it the context guarantee gives up old messages and asks no model.
    let model = hosted(&url, 40_000);
    let session = spawn_compacting(dir.path(), "preflight", model, None, 1, Some(0.85));
    let mut in_turn = Vec::new();
    for _ in 0..10 {
        let before = wire.sent().len();
        turn(&session, "word ".repeat(5_000)).await;
        in_turn = wire.sent().split_off(before);
        if in_turn.iter().any(Sent::is_summary) {
            break;
        }
    }
    assert!(in_turn.iter().any(Sent::is_summary), "a preflight summary");
    assert!(in_turn[0].is_summary(), "the summary comes first");

    // The reference declines the required summary plus chat before either send.
    let holds: Vec<Hold> = in_turn.iter().map(Sent::hold).collect();
    let required = [holds[0], *holds.last().unwrap()];
    let mut meter = Meter::new(Card { calls: 1, ..ROOMY });
    assert_eq!(meter.admit(&required), Err("call-cap"));
    assert_eq!(meter.charged(), 0);
    let logical: Vec<usize> = (0..in_turn.len()).collect();
    let mut records = account("preflight", "preflight_summary", &in_turn, &logical);
    records.push(json!({"root": "preflight", "path": "preflight_summary",
        "reference": "deny:call-cap", "observed_sends": in_turn.len(),
        "disposition": "non-conforming",
        "reason": "the App sends the summary without first admitting the chat that needs it"}));
    export("preflight_summary", &records);
}

#[tokio::test]
async fn a_cancel_during_generation_leaves_a_debit_and_the_next_send_is_not_gated() {
    let (wire, url) = serve(&[Reply::Slow, Reply::Text]).await;
    let dir = tempfile::tempdir().unwrap();
    let session = spawn(dir.path(), "cancel", hosted(&url, 1_000_000), None, 8);
    session.send("hello".into()).unwrap();
    wire.reaches(1).await;
    assert!(session.cancel_turn(StopCause::User).await.unwrap());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let first = wire.sent();
    assert_eq!(first.len(), 1, "a cancelled call is not retried");

    let mut meter = Meter::new(ROOMY);
    let id = meter.admit(&[first[0].hold()]).unwrap()[0];
    meter.send(id);
    meter.cancel(id);
    assert_eq!(meter.state(id), State::Uncertain);

    session.send("again".into()).unwrap();
    wire.reaches(2).await;
    let next = wire.sent()[1].hold();
    assert_eq!(meter.admit(&[next]), Err("slot-held"));
    assert_eq!(meter.charged(), first[0].hold().total());
    export(
        "cancel_during_generation",
        &[
            json!({"root": "cancel", "path": "chat", "physical_attempt": 0,
                "request_sha256": first[0].digest, "debit": meter.charged(),
                "disposition": "unsupported",
                "reason": "closing the stream proves no device stop and no receipt follows"}),
            json!({"root": "cancel", "path": "chat", "physical_attempt": 1,
                "reference": "deny:slot-held", "observed": "sent",
                "disposition": "non-conforming",
                "reason": "the App reuses the model without a verified resolution"}),
        ],
    );
}

#[tokio::test]
async fn a_cancel_before_dispatch_sends_nothing_and_is_refunded() {
    let (wire, url) = serve(&[]).await;
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(Runtime {
        url,
        never: true,
        ..Runtime::default()
    });
    let session = spawn(
        dir.path(),
        "unsent",
        local_model(),
        Some(Arc::clone(&runtime)),
        8,
    );
    session.send("hello".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while !runtime.asked.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a lease request within 20 s");
    assert!(session.cancel_turn(StopCause::User).await.unwrap());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(wire.sent().is_empty());

    let mut meter = Meter::new(ROOMY);
    let id = meter
        .admit(&[Hold {
            prompt_upper: 1,
            answer: ANSWER_ROOM,
        }])
        .unwrap()[0];
    meter.cancel(id);
    assert_eq!((meter.state(id), meter.charged()), (State::Refunded, 0));
    export(
        "cancel_before_dispatch",
        &[
            json!({"root": "unsent", "path": "chat", "observed_sends": 0,
            "reference": "refund", "disposition": "conforming"}),
        ],
    );
}

#[test]
fn what_the_app_cannot_show_is_exported_as_a_named_gap() {
    let gaps = [
        (
            "embeddings",
            "the engine session sends none; session search embeds outside it",
        ),
        (
            "retry_schedule",
            "the wait-and-retry schedule is not reproduced",
        ),
        (
            "server_refusal_resend",
            "the resend after a context refusal is not replayed here",
        ),
        (
            "delayed_acknowledgement",
            "the endpoint acknowledges no cancel",
        ),
        (
            "sibling_admission",
            "no App path admits siblings against one reserve",
        ),
        (
            "template_pricing",
            "a server's chat template is not on the wire",
        ),
        ("device_stop", "no device is observed"),
    ];
    let records: Vec<Value> = gaps
        .iter()
        .map(|(path, reason)| json!({"path": path, "disposition": "unsupported", "reason": reason}))
        .collect();
    export("coverage_gaps", &records);
}
