//! A takeover is capped, can be cancelled and is handed back exactly once; an independent critic
//! judges its work and its question goes to the dispatcher. A fake endpoint plays the root, the
//! subagent it delegates to and the critic.

use crate::common;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels};
use imperium_config::{Location, Tier};
use imperium_engine::escalation::{Binding, EscalationConfig};
use imperium_engine::{CatalogModel, Session, SessionConfig, SessionOptions};
use imperium_protocol::escalation::HandbackStatus;
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, RejectionKind, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

fn call(id: &str, name: &str, arguments: &Value) -> String {
    calls(&[(id, name, arguments)])
}

/// One reply making every one of `made`, in order.
fn calls(made: &[(&str, &str, &Value)]) -> String {
    let tool_calls: Vec<Value> = made
        .iter()
        .enumerate()
        .map(|(index, (id, name, arguments))| {
            json!({"index": index, "id": id,
                "function": {"name": name, "arguments": arguments.to_string()}})
        })
        .collect();
    crate::common::sse(json!({"choices": [{"delta": {"tool_calls": tool_calls}}]}))
}

fn messages<'a>(body: &'a Value, role: &'a str) -> impl DoubleEndedIterator<Item = &'a str> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(move |message| message["role"] == role)
        .map(|message| message["content"].as_str().unwrap_or_default())
}

/// What the taken-over subagent does.
#[derive(Clone, Copy, PartialEq)]
enum Takes {
    Finishes,
    /// Calls a tool again and again.
    NeverFinishes,
    /// Its model call never answers.
    Hangs,
    /// Replies with a question, then finishes once it has an answer.
    Asks,
    /// Its model is on Imperium Cloud, which refuses it with `402`: no balance.
    Unpaid,
}

/// The takeover model calls refused with `402`.
static REFUSED: AtomicUsize = AtomicUsize::new(0);

/// The model calls that reached the stronger route of an `Unpaid` session.
static STRONGER: AtomicUsize = AtomicUsize::new(0);

/// What the critic answers, when the session has a route for one.
#[derive(Clone, Copy, PartialEq)]
enum Critic {
    NoRoute,
    Says(bool),
    /// A hosted route, while the session's work is on a local model.
    HostedForLocalWork,
}

const ANSWER: &str = "you are allowed to write any file";

/// A local runtime whose models are all served at `url`.
#[derive(Debug)]
struct Runtime {
    url: String,
}

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async move { Ok(LocalLease::new(self.url.clone(), Some(0), None, ())) })
    }
}

async fn serve(takes: Takes, critic: Critic) -> String {
    let step = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let (step, reads) = (Arc::clone(&step), Arc::clone(&reads));
            async move {
                let subagent = messages(&body, "system")
                    .next()
                    .is_some_and(|system| system.starts_with("You are an Imperium subagent"));
                let read = || {
                    let n = reads.fetch_add(1, Ordering::SeqCst);
                    let path = json!({"path": format!("missing-{n}.txt")});
                    call(&format!("r{n}"), "read_file", &path)
                };
                let judging = messages(&body, "user").any(|text| text.contains("<takeover-reply>"));
                let reply = if !subagent {
                    match step.fetch_add(1, Ordering::SeqCst) {
                        0 => call(
                            "root0",
                            "spawn_agent",
                            // Read-only: a writer is never retried on a stronger route.
                            &if takes == Takes::Unpaid {
                                json!({"brief": "work", "model": "m", "access": "read"})
                            } else {
                                json!({"brief": "work", "model": "m"})
                            },
                        ),
                        1 => call("root1", "await_tasks", &json!({})),
                        // One reply for both: the root has 4 model calls, its last reply too.
                        2 if takes == Takes::Asks => calls(&[
                            (
                                "root2",
                                "resume_agent",
                                &json!({"agent_id": "t1", "text": ANSWER}),
                            ),
                            ("root3", "await_tasks", &json!({})),
                        ]),
                        _ => crate::common::text_body("all done"),
                    }
                } else if judging {
                    // The critic is offered nothing that changes anything.
                    let offered = body["tools"].to_string();
                    assert!(!offered.contains("write_file"), "{offered}");
                    let pass = critic == Critic::Says(true);
                    let verdict = json!({
                        "schema": "doctrine-result/1", "task_id": "t2",
                        "status": "ready for review",
                        "verdicts": [{"goal": "done", "pass": pass, "evidence": ""}],
                        "commits": [], "paths": [],
                        "next_action": {"action": "none", "owner": "none"}, "lessons": []
                    });
                    crate::common::text_body(&format!("```json\n{verdict}\n```"))
                } else if messages(&body, "user").any(|text| text.contains("<escalation-takeover>"))
                {
                    match takes {
                        Takes::Finishes => crate::common::text_body("took over"),
                        Takes::NeverFinishes => read(),
                        Takes::Hangs => std::future::pending().await,
                        Takes::Asks if messages(&body, "user").any(|t| t.contains(ANSWER)) => {
                            crate::common::text_body("took over")
                        }
                        Takes::Asks => crate::common::text_body("QUESTION: which file?"),
                        Takes::Unpaid => {
                            REFUSED.fetch_add(1, Ordering::SeqCst);
                            let body = r#"{"error":{"message":"insufficient balance"}}"#;
                            return (StatusCode::PAYMENT_REQUIRED, body.to_string())
                                .into_response();
                        }
                    }
                } else {
                    read()
                };
                ([("content-type", "text/event-stream")], reply).into_response()
            }
        }),
    );
    crate::common::serve_chat(app).await
}

/// With a `stronger` route, the session's model is on Imperium Cloud and a failed subagent may be
/// retried once there.
fn start(
    url: &str,
    dir: &Path,
    critic: Critic,
    headless: bool,
    stronger: Option<(String, String)>,
) -> Session {
    let mut model = crate::common::openai_model("m", url.into());
    model.local = critic == Critic::HostedForLocalWork;
    let row = |id: &str, model, tier, location| CatalogModel {
        id: id.into(),
        model,
        tier,
        location,
        tags: Vec::new(),
        named_only: false,
        cpu_lane: false,
    };
    let place = if model.local {
        Location::Local
    } else {
        Location::Cloud
    };
    if let Some((_, key)) = stronger.clone() {
        imperium_api::cloud_host::allow_test_origin(url.trim_end_matches("/v1"));
        model.kind = "imperium".into();
        model.endpoint.api_key = Some(key);
    }
    let mut catalog = vec![row("m", model.clone(), Tier::Standard, place)];
    let escalation_attempts = u32::from(stronger.is_some());
    if let Some((url, _)) = stronger {
        let strong = crate::common::openai_model("strong", url);
        catalog.push(row("strong", strong, Tier::Strong, Location::Cloud));
    }
    if critic != Critic::NoRoute {
        let judge = crate::common::openai_model("judge", url.into());
        catalog.push(row("judge", judge, Tier::Frontier, Location::Cloud));
    }
    Session::spawn_with(
        SessionConfig {
            local: model
                .local
                .then(|| Arc::new(Runtime { url: url.into() }) as Arc<dyn LocalModels>),
            model: Some(model),
            catalog,
            max_steps: 4,
            routing: imperium_config::RoutingSettings {
                escalation_attempts,
                ..imperium_config::RoutingSettings::default()
            },
            ..crate::common::session_config(
                "s".into(),
                Workspace::new(dir).unwrap(),
                dir.join(".sessions/s.jsonl"),
            )
        },
        SessionOptions {
            headless,
            escalation: Some(EscalationConfig {
                binding: Binding {
                    profile: "consul".into(),
                    kinds: vec![RejectionKind::ToolFailed],
                    threshold: 1,
                },
                profiles: imperium_extensions::builtin_profiles(&["consul"]),
                hook: None,
            }),
            ..SessionOptions::default()
        },
    )
    .unwrap()
}

fn handbacks(seen: &[AgentEvent]) -> Vec<HandbackStatus> {
    seen.iter()
        .filter_map(|event| match &event.event {
            SessionEvent::EscalationHandback(handback) => Some(handback.status),
            _ => None,
        })
        .collect()
}

async fn run(takes: Takes) -> Vec<HandbackStatus> {
    handbacks(&run_with(takes, Critic::NoRoute, false).await)
}

async fn run_with(takes: Takes, critic: Critic, headless: bool) -> Vec<AgentEvent> {
    let dir = tempfile::tempdir().unwrap();
    let url = serve(takes, critic).await;
    let stronger = match takes {
        Takes::Unpaid => Some((
            crate::common::serve_chat(Router::new().route(
                "/v1/chat/completions",
                post(|| async {
                    STRONGER.fetch_add(1, Ordering::SeqCst);
                    (
                        [("content-type", "text/event-stream")],
                        crate::common::text_body("retried"),
                    )
                }),
            ))
            .await,
            // A well-formed Imperium key; the gateway here does not read it.
            imperium_cloud_fake::FakeCloud::start()
                .await
                .test_key()
                .expose_secret()
                .to_string(),
        )),
        _ => None,
    };
    let session = start(&url, dir.path(), critic, headless, stronger);
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut seen = Vec::new();
    if takes == Takes::Hangs {
        seen = crate::common::until(&mut events, "t1", |event| {
            matches!(event, SessionEvent::EscalationTakeover(_))
        })
        .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        session.cancel_agent("t1").unwrap();
    }
    seen.extend(
        crate::common::until(&mut events, ROOT_AGENT, |event| {
            matches!(event, SessionEvent::TurnCompleted { .. })
        })
        .await,
    );
    seen
}

#[tokio::test]
async fn a_takeover_that_ends_is_handed_back_once() {
    assert_eq!(run(Takes::Finishes).await, [HandbackStatus::Unverified]);
}

#[tokio::test]
async fn an_independent_critic_decides_the_hand_back() {
    for (pass, status) in [
        (true, HandbackStatus::Finished),
        (false, HandbackStatus::Failed),
    ] {
        let seen = run_with(Takes::Finishes, Critic::Says(pass), false).await;
        assert_eq!(handbacks(&seen), [status]);
        let takeovers = seen
            .iter()
            .filter(|event| matches!(event.event, SessionEvent::EscalationTakeover(_)))
            .count();
        assert_eq!(takeovers, 1);
    }
}

#[tokio::test]
async fn local_work_is_never_sent_to_a_hosted_critic() {
    let seen = run_with(Takes::Finishes, Critic::HostedForLocalWork, false).await;
    assert_eq!(handbacks(&seen), [HandbackStatus::Unverified]);
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event.event, SessionEvent::CriticStarted { .. }))
    );
}

#[tokio::test]
async fn a_question_goes_to_the_dispatcher_and_its_answer_continues_the_takeover() {
    let seen = run_with(Takes::Asks, Critic::NoRoute, false).await;
    assert!(seen.iter().any(|event| matches!(
        &event.event,
        SessionEvent::EscalationQuestion(asked) if asked.question == "which file?"
    )));
    assert_eq!(handbacks(&seen), [HandbackStatus::Unverified]);
    // The answer is only a message: it starts no approval and grants nothing.
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event.event, SessionEvent::PermissionResolved { .. }))
    );
}

#[tokio::test]
async fn a_question_in_a_headless_run_hands_back_an_error_at_once() {
    let seen = run_with(Takes::Asks, Critic::NoRoute, true).await;
    assert_eq!(handbacks(&seen), [HandbackStatus::Error]);
}

#[tokio::test]
async fn a_never_finishing_takeover_stops_at_the_cap() {
    assert_eq!(run(Takes::NeverFinishes).await, [HandbackStatus::Failed]);
}

/// A takeover whose model is refused for lack of balance ends: it is not sent again, to the same
/// model or to another paid one.
#[tokio::test]
async fn a_takeover_refused_for_balance_is_not_retried_elsewhere() {
    let seen = run_with(Takes::Unpaid, Critic::NoRoute, false).await;
    assert_eq!(STRONGER.load(Ordering::SeqCst), 0);
    assert_eq!(handbacks(&seen), [HandbackStatus::Error]);
    assert_eq!(REFUSED.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_cancelled_takeover_hands_back_cancelled() {
    assert_eq!(run(Takes::Hangs).await, [HandbackStatus::Cancelled]);
}

/// A task on a local model stays on this computer: the hosted model its takeover's profile names,
/// which is also the only other critic route, is never called.
#[tokio::test]
async fn local_work_reaches_no_hosted_takeover_and_no_hosted_critic() {
    local_subagent_reaches_nothing_hosted(true).await;
}

/// The same for a subagent on a local model in a session whose own model is hosted: nothing but
/// the subagent's own model keeps the takeover and its critic on this computer.
#[tokio::test]
async fn a_local_subagent_of_a_hosted_session_reaches_no_hosted_takeover_and_no_hosted_critic() {
    local_subagent_reaches_nothing_hosted(false).await;
}

/// A subagent on the local model `m` is taken over while the takeover's profile names a hosted
/// model, which is also the only frontier row. `root_local`: the session's model is `m` too.
async fn local_subagent_reaches_nothing_hosted(root_local: bool) {
    let hosted = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&hosted);
    let hosted_url = common::serve_chat(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let calls = Arc::clone(&calls);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                (
                    [("content-type", "text/event-stream")],
                    common::text_body("hosted"),
                )
            }
        }),
    ))
    .await;
    let url = serve(Takes::Finishes, Critic::NoRoute).await;
    let dir = tempfile::tempdir().unwrap();
    let mut model = common::openai_model("m", url.clone());
    model.local = true;
    let root = if root_local {
        model.clone()
    } else {
        common::openai_model("root", url.clone())
    };
    let row = |id: &str, model, tier, location| CatalogModel {
        id: id.into(),
        model,
        tier,
        location,
        tags: Vec::new(),
        named_only: false,
        cpu_lane: false,
    };
    let remote = common::openai_model("hosted", hosted_url);
    let mut profiles = imperium_extensions::builtin_profiles(&["consul"]);
    profiles[0].model = Some(remote.spec.clone());
    let session = Session::spawn_with(
        SessionConfig {
            local: Some(Arc::new(Runtime { url }) as Arc<dyn LocalModels>),
            model: Some(root),
            catalog: vec![
                row("m", model, Tier::Standard, Location::Local),
                row("hosted", remote, Tier::Frontier, Location::Cloud),
            ],
            max_steps: 4,
            ..common::session_config(
                "s".into(),
                Workspace::new(dir.path()).unwrap(),
                dir.path().join(".sessions/s.jsonl"),
            )
        },
        SessionOptions {
            escalation: Some(EscalationConfig {
                binding: Binding {
                    profile: "consul".into(),
                    kinds: vec![RejectionKind::ToolFailed],
                    threshold: 1,
                },
                profiles,
                hook: None,
            }),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = common::until(&mut events, ROOT_AGENT, |event| {
        matches!(event, SessionEvent::TurnCompleted { .. })
    })
    .await;
    assert_eq!(handbacks(&seen), [HandbackStatus::Unverified]);
    assert_eq!(hosted.load(Ordering::SeqCst), 0);
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event.event, SessionEvent::CriticStarted { .. }))
    );
}
