//! Read-only calls of one model step run at the same time (`harness.parallel_reads`)
//! and their results go back in call order. The overlap itself is proved in the unit tests of
//! `agent/parallel.rs` (a barrier only three overlapping jobs pass); these tests check what the
//! model and the clients see: the same results and events as with the setting off, writes and
//! asks keeping their place in the order.

use crate::common::sse;

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::{get, post};
use imperium_api::{
    PermissionRule, RuleAction, ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec,
};
use imperium_config::HarnessSettings;
use imperium_engine::{ReadGate, ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{AgentEvent, PermissionDecision, SessionEvent};
use imperium_tools::{Invocation, Workspace};
use imperium_web::{Searxng, Web, WebTools};
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// A fake model: its first reply makes `calls` (id, tool, arguments) in one step, its second
/// is text. Every request body is kept.
struct Fake {
    calls: Vec<(String, String, String)>,
    requests: Mutex<Vec<Value>>,
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                let first = {
                    let mut requests = fake.requests.lock().unwrap();
                    requests.push(body);
                    requests.len() == 1
                };
                let reply = if first {
                    let calls: Vec<Value> = fake
                        .calls
                        .iter()
                        .enumerate()
                        .map(|(index, (id, name, arguments))| {
                            json!({"index": index, "id": id,
                                "function": {"name": name, "arguments": arguments}})
                        })
                        .collect();
                    sse(json!({"choices": [{"delta": {"tool_calls": calls}}]}))
                } else {
                    sse(json!({"choices": [{"delta": {"content": "done"}}]}))
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn start(url: &str, workspace: Workspace, parallel_reads: u32) -> Session {
    start_gated(url, workspace, parallel_reads, None)
}

fn start_gated(
    url: &str,
    workspace: Workspace,
    parallel_reads: u32,
    read_gate: Option<Arc<dyn ReadGate>>,
) -> Session {
    start_full(url, workspace, parallel_reads, read_gate, Vec::new())
}

fn start_full(
    url: &str,
    workspace: Workspace,
    parallel_reads: u32,
    read_gate: Option<Arc<dyn ReadGate>>,
    tools: Vec<Arc<dyn ToolProvider>>,
) -> Session {
    start_sized(
        url,
        workspace,
        HarnessSettings {
            parallel_reads,
            ..HarnessSettings::default()
        },
        Some(100_000),
        read_gate,
        tools,
    )
}

/// A hosted model with `context_window` (`None`: unknown) and the given harness settings.
fn start_sized(
    url: &str,
    workspace: Workspace,
    harness: HarnessSettings,
    context_window: Option<u64>,
    read_gate: Option<Arc<dyn ReadGate>>,
    tools: Vec<Arc<dyn ToolProvider>>,
) -> Session {
    let dir = workspace.root().to_path_buf();
    Session::spawn_with(
        SessionConfig {
            model: Some(ResolvedModel {
                spec: "a:model".into(),
                endpoint: Endpoint {
                    base_url: url.into(),
                    api_key: None,
                },
                model: "model".into(),
                pricing: None,
                local: false,
                context_window,
                kind: "openai".into(),
                reasoning: None,
            }),
            tools,
            max_steps: 20,
            attended: false,
            harness,
            ..crate::common::session_config("s".into(), workspace, dir.join(".sessions/s.jsonl"))
        },
        SessionOptions {
            read_gate,
            ..SessionOptions::default()
        },
    )
    .unwrap()
}

async fn next(events: &mut broadcast::Receiver<AgentEvent>) -> SessionEvent {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        assert!(
            !matches!(event, SessionEvent::TurnFailed { .. }),
            "turn failed: {event:?}"
        );
        if !matches!(
            event,
            SessionEvent::StatusChanged { .. } | SessionEvent::ContextBreakdown { .. }
        ) {
            return event;
        }
    }
}

/// Events up to and including the end of the turn.
async fn to_the_end(events: &mut broadcast::Receiver<AgentEvent>) -> Vec<SessionEvent> {
    let mut seen = Vec::new();
    loop {
        let event = next(events).await;
        let done = matches!(event, SessionEvent::TurnCompleted { .. });
        seen.push(event);
        if done {
            return seen;
        }
    }
}

fn call(id: &str, tool: &str, arguments: Value) -> (String, String, String) {
    (id.into(), tool.into(), arguments.to_string())
}

fn files(dir: &std::path::Path) {
    std::fs::write(dir.join("a.txt"), "alpha").unwrap();
    std::fs::write(dir.join("b.txt"), "bravo").unwrap();
    std::fs::write(dir.join("c.txt"), "charlie").unwrap();
    std::fs::write(dir.join("secret.txt"), "sesame").unwrap();
}

fn rules(list: &[(&str, &str, RuleAction)]) -> SharedRules {
    SharedRules::new(
        list.iter()
            .map(|(tool, pattern, action)| PermissionRule {
                tool: (*tool).into(),
                pattern: (*pattern).into(),
                action: *action,
            })
            .collect(),
    )
}

/// The tool messages the second request carries, in order, as (call id, content).
fn tool_messages(request: &Value) -> Vec<(String, String)> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| {
            (
                message["tool_call_id"].as_str().unwrap().to_string(),
                message["content"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// Each call id is announced once and finished once, the start before the finish; the finishes
/// come in the order of `ids`.
fn assert_well_formed(events: &[SessionEvent], ids: &[&str]) {
    let position = |wanted: &str, finished: bool| {
        let found: Vec<usize> = events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| match event {
                SessionEvent::ToolStarted { call_id, .. } if !finished && call_id == wanted => {
                    Some(index)
                }
                SessionEvent::ToolFinished { call_id, .. } if finished && call_id == wanted => {
                    Some(index)
                }
                _ => None,
            })
            .collect();
        assert_eq!(found.len(), 1, "{wanted} finished={finished}: {events:?}");
        found[0]
    };
    let mut last_finish = 0;
    for id in ids {
        let (started, finished) = (position(id, false), position(id, true));
        assert!(started < finished, "{id} finished before it started");
        assert!(finished > last_finish, "{id} finished out of call order");
        last_finish = finished;
    }
}

/// `body` with the directory's unique name replaced, so two runs in different directories can
/// be compared (the rest of the path is the same however the system spells it).
fn without_dir(body: &Value, dir: &std::path::Path) -> Value {
    let name = dir.file_name().unwrap().to_string_lossy().to_string();
    serde_json::from_str(&body.to_string().replace(&name, "<dir>")).unwrap()
}

/// Runs one step of `calls` and returns the first and second requests (the directory's path
/// replaced) and the turn's events.
async fn run(
    calls: Vec<(String, String, String)>,
    parallel_reads: u32,
    permissions: Option<Permissions>,
) -> (Vec<Value>, Vec<SessionEvent>) {
    let fake = Arc::new(Fake {
        calls,
        requests: Mutex::new(Vec::new()),
    });
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    files(dir.path());
    let mut workspace = Workspace::new(dir.path()).unwrap();
    if let Some(permissions) = permissions {
        workspace = workspace.with_permissions(permissions);
    }
    let session = start(&url, workspace, parallel_reads);
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = to_the_end(&mut events).await;
    let requests = fake
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|body| without_dir(body, dir.path()))
        .collect();
    (requests, seen)
}

#[tokio::test]
async fn reads_of_a_step_come_back_in_call_order_exactly_as_one_at_a_time() {
    let calls = || {
        vec![
            call("c1", "read_file", json!({"path": "c.txt"})),
            call("c2", "read_file", json!({"path": "a.txt"})),
            call("c3", "read_file", json!({"path": "missing.txt"})),
            call("c4", "read_file", json!({"path": "b.txt"})),
        ]
    };
    let (one_at_a_time, _) = run(calls(), 0, None).await;
    let (together, events) = run(calls(), 4, None).await;

    let results = tool_messages(&together[1]);
    let ids: Vec<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["c1", "c2", "c3", "c4"]);
    assert!(results[0].1.contains("charlie"), "{results:?}");
    assert!(results[1].1.contains("alpha"), "{results:?}");
    assert!(results[2].1.starts_with("error:"), "{results:?}");
    assert!(results[3].1.contains("bravo"), "{results:?}");
    assert_well_formed(&events, &["c1", "c2", "c3", "c4"]);
    // What the model is sent, the system prompt and the tools included, is the same with the
    // setting off.
    assert_eq!(together, one_at_a_time);
}

#[tokio::test]
async fn a_read_after_a_write_sees_the_write() {
    let calls = vec![
        call("r1", "read_file", json!({"path": "a.txt"})),
        call(
            "w1",
            "write_file",
            json!({"path": "a.txt", "content": "rewritten"}),
        ),
        call("r2", "read_file", json!({"path": "a.txt"})),
        call("r3", "read_file", json!({"path": "b.txt"})),
    ];
    let permissions = Permissions::new(rules(&[]), rules(&[("write_file", "", RuleAction::Allow)]));
    let (requests, events) = run(calls, 4, Some(permissions)).await;

    let results = tool_messages(&requests[1]);
    let ids: Vec<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["r1", "w1", "r2", "r3"]);
    assert!(results[0].1.contains("alpha"), "{results:?}");
    assert!(results[2].1.contains("rewritten"), "{results:?}");
    assert!(!results[2].1.contains("alpha"), "{results:?}");
    assert_well_formed(&events, &["r1", "w1", "r2", "r3"]);
}

#[tokio::test]
async fn a_read_that_asks_does_not_run_before_its_approval() {
    let calls = vec![
        call("r1", "read_file", json!({"path": "a.txt"})),
        call("r2", "read_file", json!({"path": "secret.txt"})),
        call("r3", "read_file", json!({"path": "b.txt"})),
        call("r4", "read_file", json!({"path": "c.txt"})),
    ];
    let fake = Arc::new(Fake {
        calls,
        requests: Mutex::new(Vec::new()),
    });
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    files(dir.path());
    let permissions = Permissions::new(
        rules(&[]),
        rules(&[("read_file", "secret.txt", RuleAction::Ask)]),
    );
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(permissions);
    let session = start(&url, workspace, 4);
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();

    // Everything up to the question: the first read is done, and nothing after the asking
    // read has been announced or finished.
    let mut before = Vec::new();
    let request_id = loop {
        match next(&mut events).await {
            SessionEvent::PermissionRequested {
                request_id, tool, ..
            } => {
                assert_eq!(tool, "read_file");
                break request_id;
            }
            event => before.push(event),
        }
    };
    for event in &before {
        if let SessionEvent::ToolStarted { call_id, .. }
        | SessionEvent::ToolFinished { call_id, .. } = event
        {
            assert_eq!(call_id, "r1", "{call_id} ran before the approval");
        }
    }
    assert_eq!(fake.requests.lock().unwrap().len(), 1);

    session
        .respond(request_id, PermissionDecision::Allow)
        .unwrap();
    let mut after = to_the_end(&mut events).await;
    before.append(&mut after);
    assert_well_formed(&before, &["r1", "r2", "r3", "r4"]);
    let results = tool_messages(&fake.requests.lock().unwrap()[1]);
    let ids: Vec<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["r1", "r2", "r3", "r4"]);
    assert!(results[1].1.contains("sesame"), "{results:?}");
    assert!(results[3].1.contains("charlie"), "{results:?}");
}

#[tokio::test]
async fn a_denied_read_leaves_the_others_of_its_step_alone() {
    let calls = vec![
        call("r1", "read_file", json!({"path": "a.txt"})),
        call("r2", "read_file", json!({"path": "secret.txt"})),
        call("r3", "read_file", json!({"path": "b.txt"})),
    ];
    let permissions = Permissions::new(
        rules(&[("read_file", "secret.txt", RuleAction::Deny)]),
        rules(&[]),
    );
    let (requests, events) = run(calls, 4, Some(permissions)).await;

    let results = tool_messages(&requests[1]);
    assert!(results[0].1.contains("alpha"), "{results:?}");
    assert!(
        results[1].1.contains("permission rule denies"),
        "{results:?}"
    );
    assert!(!results[1].1.contains("sesame"), "{results:?}");
    assert!(results[2].1.contains("bravo"), "{results:?}");
    // The refused call is only finished (it never started); the others keep their order.
    let finished: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolFinished { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(finished, ["r1", "r2", "r3"]);
}

/// A gate the test controls: it counts the reads that reached it, and what each does there is
/// `on_read`'s (wait for the others, never finish, change a rule).
type OnRead = Box<dyn Fn(&Invocation) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

struct Gate {
    entered: AtomicUsize,
    on_read: OnRead,
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Gate")
    }
}

impl ReadGate for Gate {
    fn before<'a>(
        &'a self,
        invocation: &'a Invocation,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        self.entered.fetch_add(1, Ordering::SeqCst);
        (self.on_read)(invocation)
    }
}

fn gate(
    on_read: impl Fn(&Invocation) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync + 'static,
) -> Arc<Gate> {
    Arc::new(Gate {
        entered: AtomicUsize::new(0),
        on_read: Box::new(on_read),
    })
}

fn three_reads() -> Vec<(String, String, String)> {
    vec![
        call("r1", "read_file", json!({"path": "a.txt"})),
        call("r2", "read_file", json!({"path": "b.txt"})),
        call("r3", "read_file", json!({"path": "c.txt"})),
    ]
}

async fn serve_calls(calls: Vec<(String, String, String)>) -> (Arc<Fake>, String) {
    let fake = Arc::new(Fake {
        calls,
        requests: Mutex::new(Vec::new()),
    });
    let url = serve(Arc::clone(&fake)).await;
    (fake, url)
}

#[tokio::test]
async fn the_reads_of_a_step_overlap_in_the_engine() {
    // Each read waits at the gate for the other two: the turn can only go on if all three
    // reads of the step are running at the same time.
    let barrier = Arc::new(tokio::sync::Barrier::new(3));
    let held = gate(move |_| {
        let barrier = Arc::clone(&barrier);
        Box::pin(async move {
            barrier.wait().await;
        })
    });
    let (fake, url) = serve_calls(three_reads()).await;
    let dir = tempfile::tempdir().unwrap();
    files(dir.path());
    let session = start_gated(
        &url,
        Workspace::new(dir.path()).unwrap(),
        4,
        Some(held.clone()),
    );
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = to_the_end(&mut events).await;

    assert_eq!(held.entered.load(Ordering::SeqCst), 3);
    assert_well_formed(&seen, &["r1", "r2", "r3"]);
    let results = tool_messages(&fake.requests.lock().unwrap()[1]);
    assert!(results[0].1.contains("alpha") && results[2].1.contains("charlie"));
}

#[tokio::test]
async fn a_stop_while_reads_run_changes_no_result() {
    // Every read hangs at the gate until the session is stopped.
    let held = gate(|_| Box::pin(std::future::pending()));
    let (fake, url) = serve_calls(three_reads()).await;
    let dir = tempfile::tempdir().unwrap();
    files(dir.path());
    let session = start_gated(
        &url,
        Workspace::new(dir.path()).unwrap(),
        4,
        Some(held.clone()),
    );
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while held.entered.load(Ordering::SeqCst) < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("all three reads reach the gate");
    session.stop();

    // The reads that were cut off wait for the resume, and are then read again in order, as in
    // a sequential run.
    let mut seen = Vec::new();
    while let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await
    {
        seen.push(event.event);
    }
    assert!(!seen.iter().any(|event| matches!(
        event,
        SessionEvent::ToolStarted { .. } | SessionEvent::ToolFinished { .. }
    )));
    assert_eq!(fake.requests.lock().unwrap().len(), 1);
    session.resume_work();
    seen.extend(to_the_end(&mut events).await);
    assert_well_formed(&seen, &["r1", "r2", "r3"]);
    let results = tool_messages(&fake.requests.lock().unwrap()[1]);
    assert!(results[0].1.contains("alpha"), "{results:?}");
    assert!(results[1].1.contains("bravo"), "{results:?}");
    assert!(results[2].1.contains("charlie"), "{results:?}");
    assert!(results.iter().all(|(_, text)| !text.contains("cancelled")));
}

#[tokio::test]
async fn a_read_that_starts_to_ask_after_the_run_is_read_again_after_the_approval() {
    // While the reads are held at the gate the environment's rules change so that b.txt asks.
    let environment = rules(&[]);
    let changing = environment.clone();
    let held = gate(move |invocation| {
        if matches!(invocation, Invocation::ReadFile { path, .. } if path == "b.txt") {
            changing.set(vec![PermissionRule {
                tool: "read_file".into(),
                pattern: "b.txt".into(),
                action: RuleAction::Ask,
            }]);
        }
        Box::pin(async {})
    });
    let (fake, url) = serve_calls(three_reads()).await;
    let dir = tempfile::tempdir().unwrap();
    files(dir.path());
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(Permissions::new(rules(&[]), environment));
    let session = start_gated(&url, workspace, 4, Some(held));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();

    let request_id = loop {
        if let SessionEvent::PermissionRequested { request_id, .. } = next(&mut events).await {
            break request_id;
        }
    };
    // The run already read b.txt; the file changes before the user answers.
    std::fs::write(dir.path().join("b.txt"), "bravo, changed").unwrap();
    session
        .respond(request_id, PermissionDecision::Allow)
        .unwrap();
    to_the_end(&mut events).await;
    let results = tool_messages(&fake.requests.lock().unwrap()[1]);
    assert!(results[0].1.contains("alpha"), "{results:?}");
    assert!(results[1].1.contains("bravo, changed"), "{results:?}");
}

#[tokio::test]
async fn call_tool_without_tool_loading_runs_nothing_ahead() {
    // With tool loading off `call_tool` is no tool: it is not unwrapped, so the read inside it
    // must not be run ahead either.
    let reads = gate(|_| Box::pin(async {}));
    let calls = ["r1", "r2", "r3"]
        .into_iter()
        .zip(["a.txt", "b.txt", "c.txt"])
        .map(|(id, file)| {
            call(
                id,
                "call_tool",
                json!({"name": "read_file", "arguments": {"path": file}}),
            )
        })
        .collect();
    let (_fake, url) = serve_calls(calls).await;
    let dir = tempfile::tempdir().unwrap();
    files(dir.path());
    let session = start_gated(
        &url,
        Workspace::new(dir.path()).unwrap(),
        4,
        Some(reads.clone()),
    );
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    to_the_end(&mut events).await;
    assert_eq!(reads.entered.load(Ordering::SeqCst), 0);
}

/// A provider with two tools, `lookup` and `lookup_slow`, that report how many of its calls
/// ran at once. `read_only` is what it says of its tools.
#[derive(Debug)]
struct Lookups {
    read_only: bool,
    running: AtomicUsize,
    peak: AtomicUsize,
}

impl ToolProvider for Lookups {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "lookup".into(),
            description: "Look a word up.".into(),
            parameters: json!({"type": "object", "properties": {"word": {"type": "string"}}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "lookup"
    }

    fn read_only(&self, name: &str) -> bool {
        self.read_only && name == "lookup"
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "look a word up".into(),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(150)).await;
            self.running.fetch_sub(1, Ordering::SeqCst);
            Ok(format!("meaning of {arguments}"))
        })
    }
}

async fn run_lookups(read_only: bool) -> (Arc<Lookups>, Vec<(String, String)>) {
    let calls = ["w1", "w2", "w3"]
        .into_iter()
        .map(|id| call(id, "lookup", json!({"word": id})))
        .collect();
    let (fake, url) = serve_calls(calls).await;
    let provider = Arc::new(Lookups {
        read_only,
        running: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
    });
    let dir = tempfile::tempdir().unwrap();
    let session = start_full(
        &url,
        Workspace::new(dir.path()).unwrap(),
        4,
        None,
        vec![provider.clone() as Arc<dyn ToolProvider>],
    );
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    to_the_end(&mut events).await;
    let results = tool_messages(&fake.requests.lock().unwrap()[1]);
    (provider, results)
}

#[tokio::test]
async fn a_provider_tool_that_opts_in_as_read_only_runs_with_the_others_of_its_step() {
    let (provider, results) = run_lookups(true).await;
    assert_eq!(provider.peak.load(Ordering::SeqCst), 3);
    // Results come back in call order, as in a sequential run.
    let ids: Vec<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["w1", "w2", "w3"]);
    assert!(results[0].1.contains("w1") && results[2].1.contains("w3"));
}

#[tokio::test]
async fn a_provider_tool_runs_one_at_a_time_unless_it_says_it_is_read_only() {
    let (provider, results) = run_lookups(false).await;
    assert_eq!(provider.peak.load(Ordering::SeqCst), 1);
    assert_eq!(results.len(), 3);
}

/// A read-only provider tool that numbers its runs, so a test can tell a run kept from the
/// run-ahead from a fresh one. `on_first_run` fires as the first run starts (while the
/// others of the step are still running ahead); `needs_sampler` makes a run without a sampler
/// fail, as an MCP tool that samples does when it runs ahead.
struct Numbered {
    runs: AtomicUsize,
    needs_sampler: bool,
    on_first_run: Box<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for Numbered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Numbered")
    }
}

impl ToolProvider for Numbered {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "lookup".into(),
            description: "Look a word up.".into(),
            parameters: json!({"type": "object", "properties": {"word": {"type": "string"}}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "lookup"
    }

    fn read_only(&self, name: &str) -> bool {
        name == "lookup"
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "look a word up".into(),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        context: &'a ToolContext<'a>,
        _name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let run = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
            if run == 1 {
                (self.on_first_run)();
            }
            if self.needs_sampler && context.sampler.is_none() {
                return Err("needs a sampler".into());
            }
            Ok(format!("run {run}"))
        })
    }
}

/// Runs three `lookup` calls of one step against `provider`, answering every approval request
/// with Allow; returns the tool messages and how many approvals were asked.
async fn run_numbered(
    provider: Arc<Numbered>,
    permissions: Option<Permissions>,
) -> (Vec<(String, String)>, usize) {
    let calls = ["w1", "w2", "w3"]
        .into_iter()
        .map(|id| call(id, "lookup", json!({"word": id})))
        .collect();
    let (fake, url) = serve_calls(calls).await;
    let dir = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::new(dir.path()).unwrap();
    if let Some(permissions) = permissions {
        workspace = workspace.with_permissions(permissions);
    }
    let session = start_full(
        &url,
        workspace,
        4,
        None,
        vec![provider as Arc<dyn ToolProvider>],
    );
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut asked = 0;
    loop {
        match next(&mut events).await {
            SessionEvent::PermissionRequested { request_id, .. } => {
                asked += 1;
                session
                    .respond(request_id, PermissionDecision::Allow)
                    .unwrap();
            }
            SessionEvent::TurnCompleted { .. } => break,
            _ => {}
        }
    }
    let results = tool_messages(&fake.requests.lock().unwrap()[1]);
    (results, asked)
}

#[tokio::test]
async fn a_provider_call_that_starts_to_ask_after_the_run_runs_again_after_the_approval() {
    // The tools run ahead while they are allowed; before their turns the mode changes so that
    // they ask. The user approves, and each call runs fresh instead of using the kept output.
    let environment = rules(&[]);
    let changing = environment.clone();
    let provider = Arc::new(Numbered {
        runs: AtomicUsize::new(0),
        needs_sampler: false,
        on_first_run: Box::new(move || {
            changing.set(vec![PermissionRule {
                tool: "lookup".into(),
                pattern: String::new(),
                action: RuleAction::Ask,
            }]);
        }),
    });
    let (results, asked) = run_numbered(
        provider.clone(),
        Some(Permissions::new(rules(&[]), environment)),
    )
    .await;
    assert_eq!(asked, 3);
    // Three runs ahead, three fresh ones in call order.
    assert_eq!(provider.runs.load(Ordering::SeqCst), 6);
    assert_eq!(results[0].1, "run 4", "{results:?}");
    assert_eq!(results[1].1, "run 5", "{results:?}");
    assert_eq!(results[2].1, "run 6", "{results:?}");
}

#[tokio::test]
async fn a_provider_result_kept_from_a_failed_run_ahead_is_run_again_with_the_sampler() {
    let provider = Arc::new(Numbered {
        runs: AtomicUsize::new(0),
        needs_sampler: true,
        on_first_run: Box::new(|| {}),
    });
    let (results, asked) = run_numbered(provider.clone(), None).await;
    assert_eq!(asked, 0);
    // The three runs ahead had no sampler and failed; each call ran again at its turn.
    assert_eq!(provider.runs.load(Ordering::SeqCst), 6);
    assert_eq!(results[0].1, "run 4", "{results:?}");
    assert_eq!(results[1].1, "run 5", "{results:?}");
    assert_eq!(results[2].1, "run 6", "{results:?}");
}

/// A file of 1,000 lines and about 60,000 characters: under the 2,000-line cap of a read, past
/// the 32,000 characters a read gets when the window is unknown, and within the 100,000 a
/// hosted model with an unknown window is given.
fn big_file(dir: &std::path::Path) {
    let filler = "x".repeat(50);
    let text: String = (0..1000)
        .map(|n| {
            format!(
                "row {n:04} {filler}
"
            )
        })
        .collect();
    assert!(text.len() > 32_000 && text.len() < 90_000);
    std::fs::write(dir.join("big.txt"), text).unwrap();
}

/// The results of one step of `calls` against a hosted model with no known context window.
async fn unknown_window_results(
    calls: Vec<(String, String, String)>,
    parallel_reads: u32,
) -> Vec<(String, String)> {
    let fake = Arc::new(Fake {
        calls,
        requests: Mutex::new(Vec::new()),
    });
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    files(dir.path());
    big_file(dir.path());
    let harness = HarnessSettings {
        parallel_reads,
        // Saving a large result would hide what the read itself returned.
        result_spill: false,
        ..HarnessSettings::default()
    };
    let session = start_sized(
        &url,
        Workspace::new(dir.path()).unwrap(),
        harness,
        None,
        None,
        Vec::new(),
    );
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    to_the_end(&mut events).await;
    let requests = fake.requests.lock().unwrap();
    tool_messages(&requests[1])
}

#[tokio::test]
async fn a_hosted_model_with_no_known_window_reads_a_large_file_with_the_large_budget() {
    let read = |id: &str| call(id, "read_file", json!({"path": "big.txt"}));
    // One call at a time: `run_tool` sizes the read.
    let alone = unknown_window_results(vec![read("c1")], 0).await;
    assert!(
        alone[0].1.contains("row 0999"),
        "cut short: {}",
        alone[0].1.len()
    );
    // Two reads of a step run ahead together: the prefetch sizes them the same way.
    let together = unknown_window_results(vec![read("c1"), read("c2")], 4).await;
    for (id, content) in &together {
        assert!(
            content.contains("row 0999"),
            "{id} cut short: {}",
            content.len()
        );
    }
}

/// Counts the requests of a local server that are in flight at once; each answers after a
/// pause, so only calls that really run together make the peak above one.
#[derive(Default)]
struct InFlight {
    now: AtomicUsize,
    peak: AtomicUsize,
}

impl InFlight {
    async fn hold(&self) {
        let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.now.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Runs a step of three calls to `tool` (ids `w1`..`w3`, arguments from `arguments`) against
/// the real web tools whose pages and search are served by `site`, with no ask (the site's
/// host is an allowed domain). Returns the tool messages the model got back.
async fn run_web(
    site: &str,
    tool: &str,
    arguments: impl Fn(usize) -> Value,
) -> Vec<(String, String)> {
    let calls = (1..=3)
        .map(|n| call(&format!("w{n}"), tool, arguments(n)))
        .collect();
    let (fake, url) = serve_calls(calls).await;
    let provider = Arc::new(WebTools {
        web: Web::new(Some(Arc::new(Searxng { url: site.into() }))),
        allow_domains: vec!["127.0.0.1".into()],
        browser: None,
        downloads: None,
    });
    let dir = tempfile::tempdir().unwrap();
    let session = start_full(
        &url,
        Workspace::new(dir.path()).unwrap(),
        4,
        None,
        vec![provider as Arc<dyn ToolProvider>],
    );
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    to_the_end(&mut events).await;
    tool_messages(&fake.requests.lock().unwrap()[1])
}

#[tokio::test]
async fn web_fetches_of_a_step_overlap_and_come_back_in_call_order() {
    let flight = Arc::new(InFlight::default());
    let held = Arc::clone(&flight);
    let site = serve_router(Router::new().route(
        "/page/{n}",
        get(move |axum::extract::Path(n): axum::extract::Path<u32>| {
            let held = Arc::clone(&held);
            async move {
                held.hold().await;
                ([("content-type", "text/plain")], format!("page number {n}"))
            }
        }),
    ))
    .await;
    let results = run_web(
        &site,
        "web_fetch",
        |n| json!({"url": format!("{site}/page/{n}")}),
    )
    .await;
    assert_eq!(flight.peak.load(Ordering::SeqCst), 3);
    let ids: Vec<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["w1", "w2", "w3"]);
    for (n, (_, text)) in results.iter().enumerate() {
        assert!(text.contains(&format!("page number {}", n + 1)), "{text}");
    }
}

#[tokio::test]
async fn web_searches_of_a_step_overlap_and_come_back_in_call_order() {
    let flight = Arc::new(InFlight::default());
    let held = Arc::clone(&flight);
    let site = serve_router(Router::new().route(
        "/search",
        get(
            move |axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>| {
                let held = Arc::clone(&held);
                async move {
                    held.hold().await;
                    let q = query.get("q").cloned().unwrap_or_default();
                    axum::Json(json!({"results": [
                        {"title": format!("hit for {q}"), "url": "https://example.org/x", "content": "c"}
                    ]}))
                }
            },
        ),
    ))
    .await;
    let results = run_web(
        &site,
        "web_search",
        |n| json!({"query": format!("topic{n}")}),
    )
    .await;
    assert_eq!(flight.peak.load(Ordering::SeqCst), 3);
    let ids: Vec<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["w1", "w2", "w3"]);
    for (n, (_, text)) in results.iter().enumerate() {
        assert!(text.contains(&format!("hit for topic{}", n + 1)), "{text}");
    }
}

async fn serve_router(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// A local site whose pages `/page/{n}` answer after a pause (a status 500 for the pages in
/// `failing`), recording the path of each request as it arrives and how many were in flight at
/// once.
async fn page_site(failing: Vec<u32>) -> (String, Arc<InFlight>, Arc<Mutex<Vec<String>>>) {
    let flight = Arc::new(InFlight::default());
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let (held, seen) = (Arc::clone(&flight), Arc::clone(&arrivals));
    let site = serve_router(Router::new().route(
        "/page/{n}",
        get(move |axum::extract::Path(n): axum::extract::Path<u32>| {
            let (held, seen, failing) = (Arc::clone(&held), Arc::clone(&seen), failing.clone());
            async move {
                seen.lock().unwrap().push(format!("/page/{n}"));
                held.hold().await;
                if failing.contains(&n) {
                    return (
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        [("content-type", "text/plain")],
                        format!("broken page {n}"),
                    );
                }
                (
                    axum::http::StatusCode::OK,
                    [("content-type", "text/plain")],
                    format!("page number {n}"),
                )
            }
        }),
    ))
    .await;
    (site, flight, arrivals)
}

/// `answer` with a comment on a No: a bare one ends the root agent's turn, and these tests look at
/// what the agent does next.
fn going_on(answer: &PermissionDecision) -> PermissionDecision {
    match answer {
        PermissionDecision::Deny => PermissionDecision::deny_with("no"),
        given => given.clone(),
    }
}

/// Runs a step of `web_fetch` calls (ids `w1`..) of `urls` against the real web tools, with
/// only `127.0.0.1` an allowed domain. When a call asks, `answer` is the decision and
/// `at_question` is given the paths the site has seen so far. Returns the tool messages.
async fn run_fetches(
    urls: Vec<String>,
    answer: PermissionDecision,
    at_question: impl FnOnce(&[String]),
    arrivals: &Arc<Mutex<Vec<String>>>,
) -> Vec<(String, String)> {
    let calls = urls
        .iter()
        .enumerate()
        .map(|(index, url)| call(&format!("w{}", index + 1), "web_fetch", json!({"url": url})))
        .collect();
    let (fake, url) = serve_calls(calls).await;
    let provider = Arc::new(WebTools {
        web: Web::new(None),
        allow_domains: vec!["127.0.0.1".into()],
        browser: None,
        downloads: None,
    });
    let dir = tempfile::tempdir().unwrap();
    let session = start_full(
        &url,
        Workspace::new(dir.path()).unwrap(),
        4,
        None,
        vec![provider as Arc<dyn ToolProvider>],
    );
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut at_question = Some(at_question);
    loop {
        match next(&mut events).await {
            SessionEvent::PermissionRequested { request_id, .. } => {
                if let Some(check) = at_question.take() {
                    check(&arrivals.lock().unwrap());
                }
                session.respond(request_id, going_on(&answer)).unwrap();
            }
            SessionEvent::TurnCompleted { .. } => break,
            _ => {}
        }
    }
    tool_messages(&fake.requests.lock().unwrap()[1])
}

/// `localhost` is not an allowed domain (`127.0.0.1` is) but reaches the same local site.
fn asking(site: &str, n: u32) -> String {
    format!("{}/page/{n}", site.replace("127.0.0.1", "localhost"))
}

#[tokio::test]
async fn a_web_fetch_that_asks_starts_only_after_its_approval_while_the_allowed_ones_overlap() {
    let (site, flight, arrivals) = page_site(vec![]).await;
    let urls = vec![
        format!("{site}/page/1"),
        format!("{site}/page/2"),
        asking(&site, 3),
        format!("{site}/page/4"),
    ];
    let results = run_fetches(
        urls,
        PermissionDecision::Allow,
        |seen| {
            let mut seen = seen.to_vec();
            seen.sort();
            // The two allowed fetches ahead of the question already ran, together; the asking
            // one and the one after it have not started.
            assert_eq!(seen, ["/page/1", "/page/2"], "{seen:?}");
        },
        &arrivals,
    )
    .await;
    assert_eq!(flight.peak.load(Ordering::SeqCst), 2);
    let ids: Vec<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["w1", "w2", "w3", "w4"]);
    for (n, (_, text)) in results.iter().enumerate() {
        assert!(text.contains(&format!("page number {}", n + 1)), "{text}");
    }
    // The asking fetch started after the two that ran ahead.
    let seen = arrivals.lock().unwrap().clone();
    assert_eq!(seen.len(), 4, "{seen:?}");
    assert_eq!(seen[2], "/page/3", "{seen:?}");
}

#[tokio::test]
async fn a_web_fetch_whose_approval_is_denied_never_runs_and_the_others_are_intact() {
    let (site, _flight, arrivals) = page_site(vec![]).await;
    let urls = vec![
        format!("{site}/page/1"),
        format!("{site}/page/2"),
        asking(&site, 3),
    ];
    let results = run_fetches(
        urls,
        PermissionDecision::Deny,
        |seen| assert_eq!(seen.len(), 2, "{seen:?}"),
        &arrivals,
    )
    .await;
    let ids: Vec<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["w1", "w2", "w3"]);
    assert!(results[0].1.contains("page number 1"), "{results:?}");
    assert!(results[1].1.contains("page number 2"), "{results:?}");
    assert!(!results[2].1.contains("page number 3"), "{results:?}");
    assert!(
        !arrivals
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == "/page/3"),
        "the refused fetch reached the site"
    );
}

#[tokio::test]
async fn a_failing_web_fetch_among_overlapping_ones_is_reported_on_its_own_result_in_order() {
    let (site, flight, arrivals) = page_site(vec![2]).await;
    let urls = (1..=3).map(|n| format!("{site}/page/{n}")).collect();
    let results = run_fetches(urls, PermissionDecision::Allow, |_| {}, &arrivals).await;
    assert_eq!(flight.peak.load(Ordering::SeqCst), 3);
    let ids: Vec<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["w1", "w2", "w3"]);
    assert!(results[0].1.contains("page number 1"), "{results:?}");
    assert!(results[2].1.contains("page number 3"), "{results:?}");
    let failed = &results[1].1;
    assert!(!failed.contains("page number"), "{failed}");
    assert!(
        failed.contains("500") || failed.to_lowercase().contains("error"),
        "{failed}"
    );
}

#[tokio::test]
async fn a_read_only_command_runs_ahead_and_any_other_ends_the_run() {
    let show = if cfg!(windows) {
        "type a.txt"
    } else {
        "cat a.txt"
    };
    let calls = vec![
        call("r1", "read_file", json!({"path": "b.txt"})),
        call("c1", "run_command", json!({ "command": show })),
        call("c2", "run_command", json!({"command": "mkdir made"})),
    ];
    // The read and the listed command wait for each other; the other command never gets here.
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let held = gate(move |_| {
        let barrier = Arc::clone(&barrier);
        Box::pin(async move {
            barrier.wait().await;
        })
    });
    let (fake, url) = serve_calls(calls).await;
    let dir = tempfile::tempdir().unwrap();
    files(dir.path());
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(Permissions::new(
            // The user's own rules: one for every command is never applied.
            rules(&[
                (
                    "run_command",
                    show.split(' ').next().unwrap(),
                    RuleAction::Allow,
                ),
                ("run_command", "mkdir", RuleAction::Allow),
            ]),
            rules(&[]),
        ));
    let session = start_gated(&url, workspace, 4, Some(held.clone()));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(60), to_the_end(&mut events))
        .await
        .expect("the listed command ran ahead with the read");
    assert_eq!(held.entered.load(Ordering::SeqCst), 2);
    let requests = fake.requests.lock().unwrap();
    let results = tool_messages(&requests[1]);
    assert!(results[1].1.contains("alpha"), "{results:?}");
    assert!(dir.path().join("made").is_dir());
}
