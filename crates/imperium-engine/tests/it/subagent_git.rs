//! A subagent's `git push` through the whole loop: refused with a reason that points at the root
//! agent in every permission mode (even with every command allowed), asked every time when the
//! user set `permissions.subagent_push = "ask"`, and left alone for the root agent. A command
//! that skips a hook asks for the subagent as for the root.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{PermissionMode, PermissionRule, RuleAction, SubagentPush};
use imperium_engine::{Session, SessionConfig};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{AgentEvent, PermissionDecision, ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

type Step = Option<(&'static str, Value)>;

/// A model that answers the root agent's requests with the next of `root` and a subagent's with
/// the next of `sub` (a tool call, or `None` for a final answer).
async fn model(root: Vec<Step>, sub: Vec<Step>) -> String {
    let root_step = Arc::new(AtomicUsize::new(0));
    let sub_step = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let (root_step, sub_step) = (Arc::clone(&root_step), Arc::clone(&sub_step));
            let (root, sub) = (root.clone(), sub.clone());
            async move {
                let subagent = body["messages"][0]["content"]
                    .as_str()
                    .is_some_and(|system| system.contains("Imperium subagent"));
                let (script, counter) = if subagent {
                    (&sub, &sub_step)
                } else {
                    (&root, &root_step)
                };
                let index = counter.fetch_add(1, Ordering::SeqCst);
                let chunk = match script.get(index).cloned().flatten() {
                    Some((name, arguments)) => json!({"choices":[{"delta":{"tool_calls":[{
                        "index": 0, "id": format!("call{index}"),
                        "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
                    None => json!({"choices":[{"delta":{"content":"done"}}]}),
                };
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    crate::common::serve_chat(app).await
}

struct Setup {
    // Kept so the project folder outlives the session.
    _project: tempfile::TempDir,
    session: Session,
}

/// A session whose subagent push setting is `push` and whose mode is `mode`, with every command
/// allowed by a rule (so only the floor and the git rules stand in the way).
async fn start(root: Vec<Step>, sub: Vec<Step>, mode: PermissionMode, push: SubagentPush) -> Setup {
    let project = tempfile::tempdir().unwrap();
    let url = model(root, sub).await;
    let allow = PermissionRule {
        tool: "run_command".into(),
        pattern: String::new(),
        action: RuleAction::Allow,
    };
    let permissions = Permissions::new(SharedRules::new(vec![allow]), SharedRules::default())
        .with_subagent_push(push);
    let workspace = Workspace::new(project.path())
        .unwrap()
        .with_permissions(permissions);
    workspace.permissions().set_mode(mode);
    let session = Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", url)),
        max_steps: 20,
        ..crate::common::session_config(
            "subagent-git".into(),
            workspace,
            project.path().join(".journal.jsonl"),
        )
    })
    .unwrap();
    Setup {
        _project: project,
        session,
    }
}

/// What one turn did: the commands' results by agent (`ok`, output), and the questions asked.
#[derive(Debug, Default)]
struct Turn {
    root_results: Vec<(bool, String)>,
    sub_results: Vec<(bool, String)>,
    asked: Vec<(String, String)>,
}

/// Sends `text`, answers every question with `answer`, and returns what the turn did.
async fn run_turn(session: &Session, text: &str, answer: PermissionDecision) -> Turn {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let seen = Mutex::new(Turn::default());
    loop {
        let AgentEvent { agent_id, event } =
            tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("an event within 20 s")
                .unwrap();
        let mut turn = seen.lock().unwrap();
        match event {
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            SessionEvent::PermissionRequested {
                request_id,
                tool,
                summary,
                ..
            } => {
                turn.asked.push((tool, summary));
                session.respond(request_id, answer.clone()).unwrap();
            }
            SessionEvent::ToolFinished {
                ok,
                output,
                tool: Some(tool),
                ..
            } if tool == "run_command" => {
                if agent_id == ROOT_AGENT {
                    turn.root_results.push((ok, output));
                } else {
                    turn.sub_results.push((ok, output));
                }
            }
            _ => {}
        }
    }
    seen.into_inner().unwrap()
}

/// The root starts a subagent and waits for it; the subagent runs `command`.
fn delegated(command: &'static str) -> (Vec<Step>, Vec<Step>) {
    (
        vec![
            Some(("spawn_agent", json!({"brief": "publish the work"}))),
            Some(("await_tasks", json!({}))),
            None,
        ],
        vec![Some(("run_command", json!({"command": command}))), None],
    )
}

const MODES: [PermissionMode; 5] = [
    PermissionMode::Ask,
    PermissionMode::Default,
    PermissionMode::Auto,
    PermissionMode::AcceptEdits,
    PermissionMode::Full,
];

#[tokio::test]
async fn a_subagents_push_is_refused_in_every_mode_with_a_reason_pointing_at_the_root() {
    for mode in MODES {
        for command in [
            "git push origin main",
            "git -C . push",
            "env GIT_TERMINAL_PROMPT=0 git push",
            "sh -c 'git push'",
            "cmd /c git push",
        ] {
            let (root, sub) = delegated(command);
            let setup = start(root, sub, mode, SubagentPush::Deny).await;
            let turn = run_turn(&setup.session, "delegate", PermissionDecision::Allow).await;
            assert!(turn.asked.is_empty(), "{mode} {command}: {:?}", turn.asked);
            assert_eq!(turn.sub_results.len(), 1, "{mode} {command}: {turn:?}");
            let (ok, output) = &turn.sub_results[0];
            assert!(!ok, "{mode} {command}: {output}");
            assert!(
                output.contains("only the root agent pushes"),
                "{mode} {command}: {output}"
            );
        }
    }
}

#[tokio::test]
async fn with_the_override_a_subagents_push_asks_every_time_and_a_no_stops_it() {
    for mode in MODES {
        let (root, sub) = delegated("git push origin main");
        let setup = start(root, sub, mode, SubagentPush::Ask).await;
        let turn = run_turn(&setup.session, "delegate", PermissionDecision::Deny).await;
        assert_eq!(turn.asked.len(), 1, "{mode}: {turn:?}");
        assert_eq!(turn.asked[0].0, "run_command", "{mode}");
        assert_eq!(turn.sub_results.len(), 1, "{mode}: {turn:?}");
        let (ok, output) = &turn.sub_results[0];
        assert!(!ok, "{mode}: {output}");
        assert!(output.contains("denied"), "{mode}: {output}");
    }
}

#[tokio::test]
async fn a_push_only_guessed_asks_a_subagent_even_in_full_mode() {
    // A program named by a `cmd` variable is not read, only its words: the push is guessed, so
    // the subagent is asked rather than refused.
    let (root, sub) = delegated("%GIT% push origin main");
    let setup = start(root, sub, PermissionMode::Full, SubagentPush::Deny).await;
    let turn = run_turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    assert_eq!(turn.asked.len(), 1, "{turn:?}");
    assert_eq!(turn.asked[0].0, "run_command");
    assert_eq!(turn.sub_results.len(), 1, "{turn:?}");
    let (ok, output) = &turn.sub_results[0];
    assert!(!ok, "{output}");
    assert!(!output.contains("only the root agent pushes"), "{output}");
}

#[tokio::test]
async fn skipping_a_hook_asks_for_a_subagent_and_the_root_alike() {
    for mode in MODES {
        let (root, sub) = delegated("git commit --no-verify -m x");
        let setup = start(root, sub, mode, SubagentPush::Deny).await;
        let turn = run_turn(&setup.session, "delegate", PermissionDecision::Deny).await;
        assert_eq!(turn.asked.len(), 1, "{mode}: {turn:?}");
        assert!(!turn.sub_results[0].0, "{mode}: {turn:?}");

        let root = vec![
            Some((
                "run_command",
                json!({"command": "git -c core.hooksPath=x commit -m x"}),
            )),
            None,
        ];
        let setup = start(root, Vec::new(), mode, SubagentPush::Deny).await;
        let turn = run_turn(&setup.session, "commit", PermissionDecision::Deny).await;
        assert_eq!(turn.asked.len(), 1, "{mode}: {turn:?}");
        assert!(!turn.root_results[0].0, "{mode}: {turn:?}");
    }
}

#[tokio::test]
async fn the_root_agents_push_is_not_refused() {
    // In a folder that is no repository the push itself fails, but it is run, not refused.
    let root = vec![
        Some(("run_command", json!({"command": "git push origin main"}))),
        None,
    ];
    let setup = start(root, Vec::new(), PermissionMode::Full, SubagentPush::Deny).await;
    let turn = run_turn(&setup.session, "publish", PermissionDecision::Deny).await;
    assert!(turn.asked.is_empty(), "{turn:?}");
    assert_eq!(turn.root_results.len(), 1, "{turn:?}");
    assert!(
        !turn.root_results[0]
            .1
            .contains("only the root agent pushes"),
        "{turn:?}"
    );
}
