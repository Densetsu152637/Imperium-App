//! A conversation that holds labelled (secret) data stays labelled across turns and restarts:
//! while it does, no hosted model is given it, for a turn, a summary (compaction) or a task
//! delegated from it. The label is journalled as a `conversation_labelled` event on the root's
//! main conversation (what a Ratio turn that read a secret leaves), so a resumed session keeps
//! it.

use crate::common::text_body;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{AcquireFuture, Availability, ChatMessage, LocalLease, LocalModels};
use imperium_engine::{CatalogModel, ResolvedModel, Session, SessionConfig, SwitchError};
use imperium_models::Endpoint;
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;

fn call_body(name: &str, arguments: &str) -> String {
    let call =
        serde_json::json!([{"index":0,"id":"a","function":{"name":name,"arguments":arguments}}]);
    let chunk = serde_json::json!({"choices":[{"delta":{"tool_calls":call}}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// Answers each request with the next of `script` (a tool call), then with `text`; counts them.
async fn endpoint(
    script: Vec<(&'static str, String)>,
    text: &'static str,
) -> (Endpoint, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_body: axum::Json<serde_json::Value>| {
            let step = counted.fetch_add(1, Ordering::SeqCst);
            let reply = match script.get(step) {
                Some((name, arguments)) => call_body(name, arguments),
                None => text_body(text),
            };
            async move { ([("content-type", "text/event-stream")], reply) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (
        Endpoint {
            base_url,
            api_key: None,
        },
        requests,
    )
}

fn model(spec: &str, endpoint: &Endpoint, local: bool) -> ResolvedModel {
    ResolvedModel {
        spec: spec.into(),
        endpoint: endpoint.clone(),
        model: "model".into(),
        local,
        context_window: Some(32_000),
        kind: "openai".into(),
        reasoning: None,
        pricing: None,
    }
}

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

fn spawn(
    dir: &std::path::Path,
    root: ResolvedModel,
    catalog: Vec<CatalogModel>,
    local: Option<Arc<dyn LocalModels>>,
    resume: bool,
) -> Session {
    spawn_routed(dir, root, catalog, local, resume, Default::default())
}

fn spawn_routed(
    dir: &std::path::Path,
    root: ResolvedModel,
    catalog: Vec<CatalogModel>,
    local: Option<Arc<dyn LocalModels>>,
    resume: bool,
    routing: imperium_config::RoutingSettings,
) -> Session {
    Session::spawn(SessionConfig {
        model: Some(root),
        catalog,
        routing,
        local,
        resume,
        max_steps: 5,
        harness: imperium_config::HarnessSettings {
            dereference: imperium_config::HarnessMode::Off,
            state: imperium_config::HarnessMode::Off,
            hints: imperium_config::HarnessMode::Off,
            clarify: imperium_config::HarnessMode::Off,
            ..Default::default()
        },
        ..crate::common::session_config("test".into(), Workspace::new(dir).unwrap(), journal(dir))
    })
    .unwrap()
}

fn journal(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(".journal/test.jsonl")
}

/// A session whose root conversation a Ratio turn labelled, then closed: the journal holds the
/// label and `turns` exchanges are kept as its conversation.
async fn labelled_session(dir: &std::path::Path, turns: usize) {
    let (unused, _) = endpoint(Vec::new(), "unused").await;
    let first = spawn(
        dir,
        model("fake:first", &unused, false),
        Vec::new(),
        None,
        false,
    );
    first.notify(SessionEvent::ConversationLabelled {
        conversation: 1,
        message: 2,
        labels: 1,
    });
    drop(first);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut messages = vec![ChatMessage::System {
        content: "system".into(),
    }];
    for turn in 0..turns {
        messages.push(ChatMessage::user(format!(
            "message {turn}: {}",
            "words ".repeat(200)
        )));
        messages.push(ChatMessage::Assistant {
            content: Some(format!("reply {turn}: the secret is in here")),
            tool_calls: Vec::new(),
        });
    }
    std::fs::write(
        imperium_engine::messages_path(&journal(dir)),
        serde_json::to_vec(&messages).unwrap(),
    )
    .unwrap();
}

/// The root's next turn: `Ok` with its reply, or `Err` with why it failed.
async fn turn(session: &Session, text: &str) -> (Result<String, String>, Vec<SessionEvent>) {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            seen.push(event.event);
            continue;
        }
        match event.event {
            SessionEvent::TurnCompleted { .. } => {
                return (Ok(String::new()), seen);
            }
            SessionEvent::TurnFailed { message, .. } => return (Err(message), seen),
            other => seen.push(other),
        }
    }
}

/// After a restart, the labelled conversation runs on a local model, and a turn on a hosted
/// model (the one resumed with, or switched to) is refused before any request.
#[tokio::test]
async fn a_labelled_conversation_is_refused_to_a_hosted_model_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    labelled_session(dir.path(), 1).await;

    let (hosted, hosted_requests) = endpoint(Vec::new(), "hosted reply").await;
    let resumed = spawn(
        dir.path(),
        model("cloud:big", &hosted, false),
        Vec::new(),
        None,
        true,
    );
    let (result, _) = turn(&resumed, "go on").await;
    let message = result.expect_err("refused");
    assert!(message.contains("labelled"), "{message}");
    assert_eq!(hosted_requests.load(Ordering::SeqCst), 0);
    drop(resumed);
    tokio::time::sleep(Duration::from_millis(200)).await;

    // On a local model it runs; switched to a hosted one, the next turn is refused.
    let (on_machine, local_requests) = endpoint(Vec::new(), "local reply").await;
    let runtime: Arc<dyn LocalModels> = Arc::new(Runtime {
        url: on_machine.base_url.clone(),
    });
    let resumed = spawn(
        dir.path(),
        model("local:small", &on_machine, true),
        Vec::new(),
        Some(runtime),
        true,
    );
    let (result, _) = turn(&resumed, "go on locally").await;
    result.expect("a local model reads it");
    assert!(local_requests.load(Ordering::SeqCst) > 0);
    resumed
        .set_model(model("cloud:big", &hosted, false))
        .await
        .expect("switched");
    let (result, _) = turn(&resumed, "and now hosted").await;
    let message = result.expect_err("refused");
    assert!(message.contains("labelled"), "{message}");
    assert_eq!(hosted_requests.load(Ordering::SeqCst), 0);
}

/// Compacting a labelled conversation on a hosted model sends it nowhere: no hosted model
/// writes the summary, and the compaction fails saying why.
#[tokio::test]
async fn a_labelled_conversation_is_not_summarised_by_a_hosted_model() {
    let dir = tempfile::tempdir().unwrap();
    labelled_session(dir.path(), 12).await;
    let (hosted, hosted_requests) = endpoint(Vec::new(), "a summary").await;
    let resumed = spawn(
        dir.path(),
        model("cloud:big", &hosted, false),
        Vec::new(),
        None,
        true,
    );
    let error = resumed.compact().await.expect_err("not compacted");
    assert!(
        matches!(&error, SwitchError::Summary(why) if why.contains("labelled")),
        "{error}"
    );
    assert_eq!(hosted_requests.load(Ordering::SeqCst), 0);
}

/// A labelled root delegates no task to a hosted model: the spawn is refused, and the hosted
/// model receives nothing.
#[tokio::test]
async fn a_labelled_root_delegates_nothing_to_a_hosted_model() {
    let dir = tempfile::tempdir().unwrap();
    labelled_session(dir.path(), 1).await;
    let (strong, strong_requests) = endpoint(Vec::new(), "done").await;
    let (root, _) = endpoint(
        vec![(
            "spawn_agent",
            r#"{"brief":"do it","model":"strong","access":"read"}"#.to_string(),
        )],
        "all done",
    )
    .await;
    let runtime: Arc<dyn LocalModels> = Arc::new(Runtime {
        url: root.base_url.clone(),
    });
    // The user's own rule names the hosted model, so only the label stands in the way.
    let routing = imperium_config::RoutingSettings {
        rules: vec![imperium_config::RoutingRule {
            use_models: vec!["strong".into()],
            ..Default::default()
        }],
        ..Default::default()
    };
    let resumed = spawn_routed(
        dir.path(),
        model("local:root", &root, true),
        vec![CatalogModel {
            id: "strong".into(),
            model: model("strong:m", &strong, false),
            tier: imperium_config::Tier::Strong,
            location: imperium_config::Location::Cloud,
            tags: Vec::new(),
            named_only: false,
            cpu_lane: false,
        }],
        Some(runtime),
        true,
        routing,
    );
    let (result, events) = turn(&resumed, "delegate it").await;
    result.expect("the root's turn completes");
    let refused = events.iter().any(|event| {
        matches!(event, SessionEvent::ToolFinished { ok: false, output, .. }
            if output.contains("labelled"))
    });
    assert!(refused, "{events:?}");
    assert_eq!(strong_requests.load(Ordering::SeqCst), 0);
}
