//! A choice of a hosted model counts only for the task it was made for: after a session is
//! switched to a local model, nothing new goes to a subagent that runs hosted without one.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::Uri;
use axum::routing::{get, post};
use axum::{Json, Router};
use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels};
use imperium_config::{Location, RoutingRule, Tier};
use imperium_engine::{CatalogModel, ResolvedModel, Session, SessionConfig, agents_dir};
use imperium_models::Endpoint;
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use serde_json::{Value, json};
use tokio::sync::watch;

/// A fake endpoint. The root's message `call <tool> <arguments>` is answered with that call,
/// then `done`. A subagent's request waits while `held` and reports that it is unsure.
#[derive(Debug)]
struct Fake {
    subagent_models: Mutex<Vec<String>>,
    /// The model of every request for a summary.
    summary_models: Mutex<Vec<String>>,
    measurement_requests: Mutex<Vec<String>>,
    held: watch::Receiver<bool>,
}

fn stream(delta: Value) -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": delta}]})
    )
}

fn root_call(said: &str) -> Option<(String, String)> {
    if let Some((_, after)) = said.split_once("stored as artefact ") {
        let (id, _) = after.split_once(' ').expect("artefact id");
        let reduce = said.contains("with reducer").then_some("merge the reports");
        return Some((
            "delegate_chunks".into(),
            json!({
                "artefact_id": id,
                "chunk_tokens": 40_000,
                "brief": "report on the chunk",
                "reduce": reduce,
            })
            .to_string(),
        ));
    }
    let (_, call) = said.split_once("call ")?;
    let (tool, arguments) = call.split_once(' ')?;
    Some((tool.into(), arguments.into()))
}

async fn measure(State(fake): State<Arc<Fake>>, uri: Uri) -> Json<Value> {
    let path = uri.path();
    fake.measurement_requests
        .lock()
        .unwrap()
        .push(path.to_string());
    Json(match path {
        "/tokenize" => json!({"tokens": [1]}),
        "/apply-template" => json!({"prompt": "rendered"}),
        "/props" => json!({"n_ctx": 65_536}),
        _ => unreachable!(),
    })
}

async fn serve(fake: Arc<Fake>) -> String {
    let measurement = Router::new()
        .route("/tokenize", post(measure))
        .route("/apply-template", post(measure))
        .route("/props", get(measure))
        .with_state(Arc::clone(&fake));
    let chat = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let system = messages[0]["content"].as_str().unwrap_or_default();
                if system.starts_with("You summarise") {
                    let model = body["model"].as_str().unwrap_or_default().to_string();
                    fake.summary_models.lock().unwrap().push(model);
                }
                let reply = if system.contains("Imperium subagent") {
                    let model = body["model"].as_str().unwrap_or_default().to_string();
                    fake.subagent_models.lock().unwrap().push(model);
                    let _ = fake.held.clone().wait_for(|held| !*held).await;
                    stream(json!({"content": "CONFIDENCE: LOW\nnot sure"}))
                } else {
                    let asked = messages.iter().rposition(|m| m["role"] == "user");
                    let said = asked
                        .and_then(|at| messages[at]["content"].as_str())
                        .unwrap_or_default();
                    let answered =
                        asked.is_some_and(|at| messages[at..].iter().any(|m| m["role"] == "tool"));
                    match root_call(said) {
                        Some((tool, arguments)) if !answered => stream(json!({"tool_calls": [{
                            "index": 0, "id": "c1",
                            "function": {"name": tool, "arguments": arguments}}]})),
                        _ => stream(json!({"content": "done"})),
                    }
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    crate::common::serve_chat(chat.merge(measurement)).await
}

#[derive(Debug)]
struct Runtime(String);

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async move { Ok(LocalLease::new(self.0.clone(), Some(0), None, ())) })
    }
}

fn model(spec: &str, url: &str, local: bool) -> ResolvedModel {
    ResolvedModel {
        spec: spec.into(),
        endpoint: Endpoint {
            base_url: url.into(),
            api_key: None,
        },
        model: spec.split_once(':').unwrap().1.into(),
        pricing: None,
        local,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    }
}

struct Lab {
    dir: tempfile::TempDir,
    session: Session,
    fake: Arc<Fake>,
    hold: watch::Sender<bool>,
    url: String,
}

/// A session on the hosted `cloud:big`, with a stronger hosted row, one retry, and a rule of
/// the user's that sends tasks of another tag to the cloud.
async fn lab() -> Lab {
    lab_with_rule(unmatched_rule()).await
}

fn unmatched_rule() -> RoutingRule {
    RoutingRule {
        when_tag: Some("other".into()),
        location: Some(Location::Cloud),
        ..Default::default()
    }
}

async fn lab_with_rule(rule: RoutingRule) -> Lab {
    let (hold, held) = watch::channel(false);
    let fake = Arc::new(Fake {
        subagent_models: Mutex::new(Vec::new()),
        summary_models: Mutex::new(Vec::new()),
        measurement_requests: Mutex::new(Vec::new()),
        held,
    });
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start_session(dir.path(), &url, rule, false);
    Lab {
        dir,
        session,
        fake,
        hold,
        url,
    }
}

fn start_session(dir: &std::path::Path, url: &str, rule: RoutingRule, resume: bool) -> Session {
    let row = CatalogModel {
        id: "strong".into(),
        model: ResolvedModel {
            context_window: Some(65_536),
            kind: "llamacpp".into(),
            ..model("cloud:strong", url, false)
        },
        tier: Tier::Strong,
        location: Location::Cloud,
        tags: Vec::new(),
        named_only: false,
        cpu_lane: false,
    };
    let root_model = if resume {
        model("llamacpp:qwen", url, true)
    } else {
        ResolvedModel {
            context_window: Some(16_384),
            ..model("cloud:big", url, false)
        }
    };
    Session::spawn(SessionConfig {
        model: Some(root_model),
        catalog: vec![row],
        routing: imperium_config::RoutingSettings {
            escalation_attempts: 1,
            rules: vec![rule],
            ..Default::default()
        },
        local: Some(Arc::new(Runtime(url.into())) as Arc<dyn LocalModels>),
        resume,
        max_steps: 5,
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

impl Lab {
    /// Runs the root's one `tool` call; its result and the turn's notices.
    async fn call(&self, tool: &str, arguments: Value) -> (bool, String, Vec<String>) {
        self.send_and_wait(format!("call {tool} {arguments}")).await
    }

    async fn send_and_wait(&self, text: String) -> (bool, String, Vec<String>) {
        let mut events = self.session.subscribe();
        self.session.send(text).unwrap();
        let (mut ok, mut output, mut notices) = (false, String::new(), Vec::new());
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("an event within 20 s")
                .unwrap();
            let root = event.agent_id == imperium_protocol::session::ROOT_AGENT;
            match event.event {
                SessionEvent::ToolFinished {
                    ok: finished,
                    output: said,
                    ..
                } if root => (ok, output) = (finished, said),
                SessionEvent::Notice { message } => notices.push(message),
                SessionEvent::TurnCompleted { .. } if root => return (ok, output, notices),
                SessionEvent::TurnFailed { message, .. } if root => panic!("{message}"),
                _ => {}
            }
        }
    }

    async fn switch_to_local(&self) {
        self.session
            .set_model(model("llamacpp:qwen", &self.url, true))
            .await
            .unwrap();
    }

    async fn spawn(&self) {
        let (ok, told, _) = self
            .call(
                "spawn_agent",
                json!({"brief": "look", "access": "read", "model": "cloud:big"}),
            )
            .await;
        assert!(ok, "{told}");
    }

    async fn delegate_chunks(&self, reduce: bool) {
        let mode = if reduce {
            "with reducer"
        } else {
            "chunks only"
        };
        let (ok, told, _) = self
            .send_and_wait(format!("{mode}\n{}", "words ".repeat(10_000)))
            .await;
        assert!(ok && told.contains("(1 chunks)"), "{told}");
    }

    fn restart(self) -> Self {
        let Self {
            dir,
            session,
            fake,
            hold,
            url,
        } = self;
        drop(session);
        let session = start_session(dir.path(), &url, unmatched_rule(), true);
        Self {
            dir,
            session,
            fake,
            hold,
            url,
        }
    }

    async fn resume_and_report(&self, id: &str) -> (bool, String) {
        let mut events = self.session.subscribe();
        let spec = self.session.resume_agent(id, "go on".into()).unwrap();
        assert_eq!(spec, "cloud:strong");
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("an event within 20 s")
                .unwrap();
            if let SessionEvent::TaskFinished {
                task_id,
                ok,
                report,
                ..
            } = event.event
                && task_id == id
            {
                return (ok, report);
            }
        }
    }

    fn subagent_requests(&self) -> Vec<String> {
        self.fake.subagent_models.lock().unwrap().clone()
    }

    fn measurement_requests(&self) -> Vec<String> {
        self.fake.measurement_requests.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn nothing_new_reaches_a_running_hosted_subagent_after_the_switch() {
    let lab = lab().await;
    lab.hold.send(true).unwrap();
    lab.spawn().await;
    while lab.subagent_requests().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let refused = lab
        .session
        .set_model(model("llamacpp:qwen", &lab.url, true))
        .await
        .expect_err("a hosted subagent is running");
    assert!(refused.to_string().contains("t1"), "{refused}");

    // Once it has finished the switch goes through. The session was still hosted when the
    // unsure report came, so it was retried on the stronger model.
    lab.hold.send(false).unwrap();
    lab.call("await_tasks", json!({})).await;
    assert_eq!(lab.subagent_requests(), ["big", "strong"]);
    lab.switch_to_local().await;
}

#[tokio::test]
async fn a_hosted_subagent_nobody_chose_is_not_resumed_or_asked_after_the_switch() {
    let lab = lab().await;
    lab.spawn().await;
    lab.call("await_tasks", json!({})).await;
    let (ok, told, _) = lab
        .call(
            "keep_as_knowledge",
            json!({"agent_id": "t1", "topic": "it"}),
        )
        .await;
    assert!(ok, "{told}");
    let before = lab.subagent_requests().len();
    lab.switch_to_local().await;

    let (ok, told, _) = lab
        .call("resume_agent", json!({"agent_id": "t1", "text": "go on"}))
        .await;
    assert!(!ok && told.contains("session is local"), "{told}");
    let (ok, told, _) = lab
        .call("ask_agent", json!({"agent": "t1", "question": "what?"}))
        .await;
    assert!(!ok && told.contains("session is local"), "{told}");
    assert_eq!(lab.subagent_requests().len(), before);
}

/// The running worker is t1 without a reducer. With a reducer, t2 is the task the root
/// controls and t1 is collected by t2. Both can be resumed once their reports are finished.
async fn exercise_chunk_continuation(rule: RoutingRule, chosen: bool, reduce: bool) {
    let lab = lab_with_rule(rule).await;
    lab.hold.send(true).unwrap();
    lab.delegate_chunks(reduce).await;
    if chosen {
        lab.switch_to_local().await;
        let running_id = if reduce { "t2" } else { "t1" };
        let (ok, told, _) = lab
            .call(
                "queue_agent",
                json!({"agent_id": running_id, "text": "one more"}),
            )
            .await;
        assert!(ok, "{told}");
    } else {
        // A hosted worker nobody chose is in the way of the switch while it runs.
        let refused = lab
            .session
            .set_model(model("llamacpp:qwen", &lab.url, true))
            .await;
        assert!(refused.is_err());
    }

    lab.hold.send(false).unwrap();
    let (ok, told, _) = lab.call("await_tasks", json!({})).await;
    assert!(ok, "{told}");
    if chosen {
        assert_eq!(
            lab.subagent_requests(),
            vec!["strong"; 2 + usize::from(reduce)]
        );
    }

    // The reopened local session has no matching rule. It needs the agent's saved choice.
    let lab = lab.restart();
    lab.switch_to_local().await;
    for id in if reduce { &["t1", "t2"][..] } else { &["t1"] } {
        if chosen {
            let (ok, report) = lab.resume_and_report(id).await;
            assert!(ok, "{report}");
        } else {
            let refused = lab
                .session
                .resume_agent(id, "go on".into())
                .expect_err("no hosted choice was recorded");
            assert!(refused.contains("session is local"), "{refused}");
        }
    }
}

#[tokio::test]
async fn chosen_chunk_workers_and_reducers_can_continue_after_switching_to_local() {
    let cloud_rule = RoutingRule {
        when_tier: Some(Tier::Standard),
        location: Some(Location::Cloud),
        ..Default::default()
    };
    exercise_chunk_continuation(cloud_rule, true, false).await;
    let named_rule = RoutingRule {
        when_tier: Some(Tier::Standard),
        use_models: vec!["strong".into()],
        ..Default::default()
    };
    exercise_chunk_continuation(named_rule, true, true).await;
}

#[tokio::test]
async fn automatically_routed_chunks_and_reducers_stay_off_after_switching_to_local() {
    exercise_chunk_continuation(unmatched_rule(), false, false).await;
    exercise_chunk_continuation(unmatched_rule(), false, true).await;
}

#[tokio::test]
async fn chunk_choice_is_bound_to_its_model_and_does_not_send_labelled_data() {
    let rule = RoutingRule {
        use_models: vec!["strong".into()],
        ..Default::default()
    };
    let lab = lab_with_rule(rule).await;
    lab.delegate_chunks(true).await;
    let (ok, told, _) = lab.call("await_tasks", json!({})).await;
    assert!(ok, "{told}");
    lab.switch_to_local().await;

    let lab = lab.restart();
    lab.switch_to_local().await;
    let before = lab.measurement_requests().len();
    let (ok, report) = lab.resume_and_report("t2").await;
    assert!(ok, "{report}");
    assert!(
        lab.measurement_requests()[before..]
            .iter()
            .any(|path| path == "/tokenize")
    );

    let journal = lab.dir.path().join(".sessions/s.jsonl");
    let record_path = agents_dir(&journal).join("t1.json");
    let mut record: Value = serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();
    assert_eq!(record["chosen"], "cloud:strong");
    record["chosen"] = json!("cloud:other");
    std::fs::write(record_path, serde_json::to_vec(&record).unwrap()).unwrap();
    lab.session.notify(SessionEvent::ConversationLabelled {
        conversation: 1,
        message: 2,
        labels: 1,
    });

    let lab = lab.restart();
    lab.switch_to_local().await;
    let chat_before = lab.subagent_requests();
    let measurement_before = lab.measurement_requests();
    let refused = lab
        .session
        .resume_agent("t1", "go on".into())
        .expect_err("the recorded choice is for a different model");
    assert!(refused.contains("session is local"), "{refused}");
    let (ok, report) = lab.resume_and_report("t2").await;
    assert!(!ok && report.contains("labelled"), "{report}");
    assert_eq!(lab.subagent_requests(), chat_before);
    assert_eq!(lab.measurement_requests(), measurement_before);
}

/// Only a user who asks for it in the switch has the hosted model switched from summarise, once.
#[tokio::test]
async fn the_hosted_previous_model_summarises_only_when_asked_in_the_switch() {
    for asked in [false, true] {
        let lab = lab().await;
        for text in ["one", "two", "three", "four"] {
            lab.send_and_wait(text.into()).await;
        }
        let target = ResolvedModel {
            context_window: Some(65_536),
            ..model("llamacpp:qwen", &lab.url, true)
        };
        if asked {
            lab.session.set_model_summarizing(target).await.unwrap();
        } else {
            lab.session.set_model(target).await.unwrap();
        }
        let summaries = lab.fake.summary_models.lock().unwrap().clone();
        let expected: &[&str] = if asked { &["big"] } else { &[] };
        assert_eq!(summaries, expected, "asked: {asked}");
    }
}

/// A hosted subagent that was stopped goes on with the session's local model.
#[tokio::test]
async fn a_stopped_hosted_subagent_resumes_on_the_local_model() {
    let lab = lab().await;
    lab.hold.send(true).unwrap();
    lab.spawn().await;
    while lab.subagent_requests().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let lab = lab.restart();
    lab.switch_to_local().await;
    let spec = lab.session.resume_agent("t1", "go on".into()).unwrap();
    assert_eq!(spec, "llamacpp:qwen");
    lab.hold.send(false).unwrap();
}
