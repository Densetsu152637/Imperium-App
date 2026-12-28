//! One rule that refuses a read holds for all three askers: a `read_file` call at its turn, the
//! reads run ahead (`harness.parallel_reads`), and the lines an edit's result shows. The same
//! step without the rule shows that the rule, and nothing else, made the difference.

use crate::common::sse;

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{PermissionRule, RuleAction};
use imperium_config::HarnessSettings;
use imperium_engine::{ReadGate, ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::{Invocation, Workspace};
use serde_json::{Value, json};

/// A fake model: its first reply makes `calls` (id, tool, arguments) in one step, its second is
/// text. Every request body is read and kept.
struct Fake {
    calls: Vec<(&'static str, &'static str, Value)>,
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
                                "function": {"name": name, "arguments": arguments.to_string()}})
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

/// Records the path of every read run ahead.
#[derive(Debug, Default)]
struct RanAhead(Mutex<Vec<String>>);

impl ReadGate for RanAhead {
    fn before<'a>(
        &'a self,
        invocation: &'a Invocation,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        self.0
            .lock()
            .unwrap()
            .push(invocation.path().unwrap_or_default().to_string());
        Box::pin(std::future::ready(()))
    }
}

fn start(url: &str, workspace: Workspace, gate: Arc<RanAhead>) -> Session {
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
                context_window: Some(100_000),
                kind: "openai".into(),
                reasoning: None,
            }),
            max_steps: 20,
            attended: false,
            harness: HarnessSettings {
                parallel_reads: 4,
                ..HarnessSettings::default()
            },
            ..crate::common::session_config("s".into(), workspace, dir.join(".sessions/s.jsonl"))
        },
        SessionOptions {
            read_gate: Some(gate),
            ..SessionOptions::default()
        },
    )
    .unwrap()
}

/// What one step did: the paths read ahead (sorted) and each call's result in call order.
struct Step {
    ahead: Vec<String>,
    results: Vec<String>,
}

/// Runs one step that reads three files and then edits two of them, with `refusing` on top of
/// a rule that lets edits run without asking.
async fn step(refusing: &[(&str, &str, RuleAction)]) -> Step {
    let fake = Arc::new(Fake {
        calls: vec![
            ("c1", "read_file", json!({"path": "a.txt"})),
            ("c2", "read_file", json!({"path": "b.txt"})),
            ("c3", "read_file", json!({"path": "notes.txt"})),
            (
                "c4",
                "edit_file",
                json!({"path": "notes.txt", "old_string": "sesame", "new_string": "poppy"}),
            ),
            (
                "c5",
                "edit_file",
                json!({"path": "a.txt", "old_string": "alpha", "new_string": "omega"}),
            ),
        ],
        requests: Mutex::new(Vec::new()),
    });
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha").unwrap();
    std::fs::write(dir.path().join("b.txt"), "bravo").unwrap();
    std::fs::write(dir.path().join("notes.txt"), "sesame").unwrap();
    let rule = |tool: &str, pattern: &str, action| PermissionRule {
        tool: tool.into(),
        pattern: pattern.into(),
        action,
    };
    let mut rules = vec![rule("edit_file", "", RuleAction::Allow)];
    rules.extend(
        refusing
            .iter()
            .map(|(tool, pattern, action)| rule(tool, pattern, *action)),
    );
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(Permissions::new(
            SharedRules::new(Vec::new()),
            SharedRules::new(rules),
        ));
    let gate = Arc::new(RanAhead::default());
    let session = start(&url, workspace, Arc::clone(&gate));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        match event {
            // Nobody allows what a rule asks about.
            SessionEvent::PermissionRequested { request_id, .. } => {
                session
                    .respond(request_id, PermissionDecision::deny_with("Not that file."))
                    .unwrap();
            }
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { .. } => panic!("turn failed: {event:?}"),
            _ => {}
        }
    }
    let results: Vec<String> = fake.requests.lock().unwrap()[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap_or_default().to_string())
        .collect();
    let mut ahead = gate.0.lock().unwrap().clone();
    ahead.sort();
    Step { ahead, results }
}

#[tokio::test]
async fn one_refusing_rule_holds_for_a_call_a_read_ahead_and_an_edits_lines() {
    // An ask rule on reading does not reach edits, so the edit of the file runs; the read asks
    // and is answered no.
    let Step { ahead, results } = step(&[("read_file", "notes.txt", RuleAction::Ask)]).await;
    // Not read ahead.
    assert_eq!(ahead, ["a.txt", "b.txt"]);
    // Not read at its turn.
    assert!(!results[2].contains("sesame"), "{results:?}");
    // The edit is done and says only which file it changed.
    assert!(results[3].starts_with("edited "), "{results:?}");
    assert_eq!(results[3].trim_end().lines().count(), 1, "{results:?}");
    assert!(!results[3].contains("poppy"), "{results:?}");
    // A file the rule does not name still shows its lines.
    assert!(results[4].contains("omega"), "{results:?}");
}

#[tokio::test]
async fn a_deny_rule_on_reading_refuses_the_edit_too() {
    let Step { ahead, results } = step(&[("read_file", "notes.txt", RuleAction::Deny)]).await;
    assert_eq!(ahead, ["a.txt", "b.txt"]);
    for refused in &results[2..4] {
        assert!(refused.contains("A permission rule denies"), "{results:?}");
    }
    assert!(!results[2].contains("sesame"), "{results:?}");
    assert!(results[4].contains("omega"), "{results:?}");
}

#[tokio::test]
async fn without_the_rule_the_same_step_reads_and_shows_as_before() {
    let Step { ahead, results } = step(&[]).await;
    assert_eq!(ahead, ["a.txt", "b.txt", "notes.txt"]);
    assert!(results[2].contains("sesame"), "{results:?}");
    assert!(results[3].contains("poppy"), "{results:?}");
    assert!(results[4].contains("omega"), "{results:?}");
}
