//! Version 2 of the auto-mode classifier (`permissions.auto.classifier = "v2"`): a block refuses
//! the call and the agent carries on, edits inside the folders need no classifier, a call nothing
//! settles asks (or is refused where nobody attends), and blocks in a row pause it. Version 1 is
//! tested in `auto_permission.rs`, which never sets the version.

mod common;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_api::{PermissionMode, PermissionRule, RuleAction};
use imperium_config::{AutoClassifier, AutoPermissionSettings, Location, Tier};
use imperium_engine::{CatalogModel, ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// A model endpoint, with the requests its classifier got.
struct Fake {
    url: String,
    classifier: Arc<Mutex<Vec<Value>>>,
}

impl Fake {
    fn classified(&self) -> usize {
        self.classifier.lock().unwrap().len()
    }
}

fn sse(text: &str) -> String {
    let chunk = json!({"choices":[{"delta":{"content":text}}]});
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":10}}"#
    )
}

fn tool_call(name: &str, arguments: &Value) -> String {
    let chunk = json!({"choices":[{"delta":{"tool_calls":[{
        "index":0,"id":"call-1","function":{"name":name,"arguments":arguments.to_string()}}]}}]});
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":20}}"#
    )
}

/// A command the screen leaves to the classifier, which runs the same in `sh` and `cmd`.
fn mkdir(name: &str) -> String {
    tool_call("run_command", &json!({"command": format!("mkdir {name}")}))
}

fn write(path: &str) -> String {
    tool_call("write_file", &json!({"path": path, "content": "x"}))
}

fn verdict(verdict: &str, category: &str, reason: &str) -> String {
    json!({"verdict": verdict, "category": category, "reason": reason}).to_string()
}

fn block() -> String {
    verdict("block", "data-loss", "removes old work")
}

fn allow() -> String {
    verdict("allow", "local-files", "a new folder")
}

/// An endpoint that replays `script` for the agent, then says it is done, and answers the
/// classifier's calls with `verdicts` in turn, starting over after the last.
async fn fake(script: Vec<String>, verdicts: Vec<String>) -> Fake {
    let script = Arc::new(Mutex::new(VecDeque::from(script)));
    let classifier: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&classifier);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let system = body["messages"][0]["content"].as_str().unwrap_or_default();
            let reply = if system.starts_with("You are the permission classifier") {
                let mut seen = seen.lock().unwrap();
                let reply = sse(&verdicts[seen.len() % verdicts.len()]);
                seen.push(body);
                reply
            } else {
                let next = script.lock().unwrap().pop_front();
                next.unwrap_or_else(|| sse("Done."))
            };
            async move { ([("content-type", "text/event-stream")], reply).into_response() }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Fake { url, classifier }
}

fn model(spec: &str, url: &str) -> ResolvedModel {
    ResolvedModel {
        spec: spec.into(),
        endpoint: Endpoint {
            base_url: url.into(),
            api_key: None,
        },
        model: spec.split_once(':').unwrap().1.into(),
        pricing: None,
        local: false,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    }
}

fn start(dir: &Path, fake: &Fake, attended: bool, rules: Vec<PermissionRule>) -> Session {
    start_in(dir, fake, attended, rules, imperium_tools::Sandbox::Policy)
}

fn start_in(
    dir: &Path,
    fake: &Fake,
    attended: bool,
    rules: Vec<PermissionRule>,
    sandbox: imperium_tools::Sandbox,
) -> Session {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let number = COUNT.fetch_add(1, Ordering::Relaxed);
    let permissions = Permissions::new(SharedRules::new(rules), SharedRules::default());
    let session = Session::spawn(SessionConfig {
        model: Some(model("fake:main", &fake.url)),
        catalog: vec![CatalogModel {
            id: "guard".into(),
            model: model("cloud:guard", &fake.url),
            tier: Tier::Basic,
            location: Location::Cloud,
            tags: Vec::new(),
            named_only: false,
            cpu_lane: false,
        }],
        enforce: imperium_config::Enforce::Off,
        max_steps: 10,
        attended,
        auto_permissions: AutoPermissionSettings {
            model: Some("guard".into()),
            classifier: AutoClassifier::V2,
            ..Default::default()
        },
        keep_agent_state: false,
        ..common::session_config(
            format!("auto-v2-{number}"),
            Workspace::new(dir)
                .unwrap()
                .with_permissions(permissions)
                .with_sandbox(sandbox),
            dir.join(format!(".journal-{number}.jsonl")),
        )
    })
    .unwrap();
    session.set_permission_mode(PermissionMode::Auto);
    session
}

/// What a turn showed: its notices, the summaries it asked about, and what its calls ended with.
#[derive(Default)]
struct Turn {
    notices: Vec<String>,
    asked: Vec<String>,
    finished: Vec<(bool, String)>,
}

impl Turn {
    fn noticed(&self, start: &str) -> usize {
        let starts = |notice: &&String| notice.starts_with(start);
        self.notices.iter().filter(starts).count()
    }
}

/// Sends `message` and answers every approval with `answer`.
async fn run(session: &Session, message: &str, answer: PermissionDecision) -> Turn {
    let mut events = session.subscribe();
    session.send(message.into()).unwrap();
    let mut turn = Turn::default();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::PermissionRequested {
                request_id,
                summary,
                ..
            } => {
                turn.asked.push(summary);
                session.respond(request_id, answer.clone()).unwrap();
            }
            SessionEvent::ToolFinished { ok, output, .. } => turn.finished.push((ok, output)),
            SessionEvent::Notice { message } => turn.notices.push(message),
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            SessionEvent::TurnCompleted { .. } => return turn,
            _ => {}
        }
    }
}

fn no() -> PermissionDecision {
    PermissionDecision::deny_with("no")
}

#[tokio::test]
async fn a_block_refuses_without_asking_and_the_agent_is_told_why_and_carries_on() {
    let fake = fake(vec![mkdir("one"), mkdir("two")], vec![block(), allow()]).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &fake, true, Vec::new());
    let turn = run(&session, "make the folders", no()).await;

    assert!(turn.asked.is_empty(), "{:?}", turn.asked);
    let (ok, told) = &turn.finished[0];
    assert!(!ok && told.starts_with("Auto mode blocked"), "{told}");
    assert!(told.contains("data-loss: removes old work"), "{told}");
    assert!(!dir.path().join("one").exists());
    // The turn went on: the next call was judged and ran.
    assert!(dir.path().join("two").exists(), "{:?}", turn.finished);
    assert_eq!(turn.noticed("Auto mode blocked run_command"), 1);
    assert_eq!(turn.noticed("Auto mode allowed run_command"), 1);
    assert_eq!(turn.noticed("Auto mode version 2 is on"), 1);

    let body = fake.classifier.lock().unwrap()[0].clone();
    let system = body["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("- download-and-run:"), "{system}");
    let data = body["messages"][1]["content"].as_str().unwrap();
    assert!(data.contains("make the folders"), "{data}");
}

#[tokio::test]
async fn an_edit_in_the_folders_runs_without_the_classifier_and_a_workflow_does_not() {
    let fake = fake(
        vec![write("notes.txt"), write(".github/workflows/ci.yml")],
        vec![block()],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &fake, true, Vec::new());
    let turn = run(&session, "write both", no()).await;

    assert!(turn.asked.is_empty(), "{:?}", turn.asked);
    assert!(dir.path().join("notes.txt").exists(), "{:?}", turn.finished);
    assert!(!dir.path().join(".github").exists());
    assert_eq!(fake.classified(), 1, "only the workflow was classified");
}

#[tokio::test]
async fn what_the_rules_and_the_floor_decide_is_never_sent() {
    let fake = fake(
        vec![
            tool_call("run_command", &json!({"command": "rm -rf keep"})),
            write("asked.txt"),
            write("denied.txt"),
        ],
        vec![allow()],
    )
    .await;
    let rule = |pattern: &str, action| PermissionRule {
        tool: "write_file".into(),
        pattern: pattern.into(),
        action,
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("keep")).unwrap();
    let rules = vec![
        rule("asked.txt", RuleAction::Ask),
        rule("denied.txt", RuleAction::Deny),
    ];
    let session = start(dir.path(), &fake, true, rules);
    let turn = run(&session, "go", no()).await;

    assert_eq!(turn.asked.len(), 2, "{:?}", turn.asked);
    assert!(
        turn.asked.iter().all(|asked| !asked.contains("auto mode")),
        "{:?}",
        turn.asked
    );
    assert!(turn.finished[2].1.contains("permission rule denies"));
    assert!(dir.path().join("keep").exists());
    assert!(!dir.path().join("asked.txt").exists());
    assert!(!dir.path().join("denied.txt").exists());
    assert_eq!(fake.classified(), 0);
}

#[tokio::test]
async fn a_call_nothing_settles_asks_and_is_refused_where_nobody_attends() {
    // A reply with no verdict (version 1's words among them), and a call the screen keeps from
    // the classifier.
    let cases = [
        (mkdir("one"), "verdict format"),
        (mkdir("../outside"), "outside the working folders"),
    ];
    for (call, why) in cases {
        for attended in [true, false] {
            let garbage = json!({"verdict": "ask", "reason": "unsure"}).to_string();
            let fake = fake(vec![call.clone()], vec![garbage]).await;
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("work");
            std::fs::create_dir(&dir).unwrap();
            let session = start(&dir, &fake, attended, Vec::new());
            let turn = run(&session, "make it", no()).await;
            let (ok, told) = &turn.finished[0];
            assert!(!ok, "{why}: {told}");
            if attended {
                assert_eq!(turn.asked.len(), 1, "{why}");
                assert!(turn.asked[0].contains(why), "{:?}", turn.asked);
            } else {
                assert!(turn.asked.is_empty(), "{why}: {:?}", turn.asked);
                assert!(
                    told.contains(why) && told.contains("nobody attends"),
                    "{told}"
                );
            }
            assert!(!dir.join("one").exists());
            assert!(!root.path().join("outside").exists());
        }
    }
}

#[tokio::test]
async fn three_blocks_in_a_row_pause_until_the_user_approves_a_call() {
    let fake = fake(
        ["one", "two", "three", "four", "five"].map(mkdir).to_vec(),
        vec![block(), block(), block(), allow()],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &fake, true, Vec::new());
    let turn = run(&session, "make five folders", PermissionDecision::Allow).await;

    // The fourth call asks and is approved; the fifth is judged again.
    assert_eq!(turn.asked.len(), 1, "{:?}", turn.asked);
    assert!(turn.asked[0].contains("paused"), "{:?}", turn.asked);
    assert_eq!(fake.classified(), 4);
    let made = |name: &str| dir.path().join(name).exists();
    assert!(!made("one") && !made("two") && !made("three"));
    assert!(made("four") && made("five"), "{:?}", turn.finished);
    assert_eq!(turn.noticed("Auto mode is paused"), 1);
    assert_eq!(turn.noticed("Auto mode carries on"), 1);
}

/// Marks the session as in `auto` by default with an empty passed list, and counts the moves.
fn by_default(session: &Session) -> Arc<AtomicUsize> {
    let left = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&left);
    session.set_default_auto(imperium_engine::DefaultAuto {
        passed: Vec::new().into(),
        on_leave: Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }),
    });
    left
}

#[tokio::test]
async fn a_default_auto_session_leaves_before_an_unlisted_model_or_the_policy_tier_decides() {
    let container = imperium_tools::Sandbox::Container {
        runtime: "no-such-runtime".into(),
        image: "img".into(),
        network: false,
    };
    for sandbox in [imperium_tools::Sandbox::Policy, container] {
        let fake = fake(vec![mkdir("one")], vec![allow()]).await;
        let dir = tempfile::tempdir().unwrap();
        let session = start_in(dir.path(), &fake, true, Vec::new(), sandbox);
        let left = by_default(&session);
        let turn = run(&session, "make the folder", no()).await;

        assert_eq!(session.permission_mode(), PermissionMode::Default);
        assert!(!session.is_default_auto());
        assert_eq!(left.load(Ordering::SeqCst), 1);
        assert_eq!(
            turn.noticed("Auto mode was chosen for this session by default"),
            1
        );
        assert_eq!(turn.asked.len(), 1, "{:?}", turn.asked);
        assert!(fake.classifier.lock().unwrap().is_empty());
    }
}
