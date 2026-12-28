use crate::common::text_body;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::Pricing;
use imperium_api::{PermissionMode, PermissionRule, RuleAction};
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{AgentEvent, PermissionDecision, PermissionOption, SessionEvent};
use imperium_tools::Workspace;
use tokio::sync::broadcast;

/// A fake endpoint that replays one scripted SSE body per request.
async fn scripted_endpoint(bodies: Vec<String>) -> Endpoint {
    let calls = Arc::new(AtomicUsize::new(0));
    let bodies = Arc::new(bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            let body = bodies[index.min(bodies.len() - 1)].clone();
            async move { ([("content-type", "text/event-stream")], body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Endpoint {
        base_url,
        api_key: None,
    }
}

fn tool_call_body(name: &str, arguments: &str) -> String {
    let chunk = serde_json::json!({"choices":[{"delta":{"tool_calls":[{
        "index":0,"id":"call-1","function":{"name":name,"arguments":arguments}}]}}]});
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":20}}"#
    )
}

/// The next event, skipping status changes (tested on their own in tests/usage_limits.rs) and
/// context breakdowns (tests/context.rs).
async fn next(events: &mut broadcast::Receiver<AgentEvent>) -> SessionEvent {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        if !matches!(
            event,
            SessionEvent::StatusChanged { .. } | SessionEvent::ContextBreakdown { .. }
        ) {
            return event;
        }
    }
}

/// Every client is told to close an answered request before the call it was for goes on.
async fn resolved(events: &mut broadcast::Receiver<AgentEvent>, asked: u64) {
    let SessionEvent::PermissionResolved { request_id } = next(events).await else {
        panic!("expected the request to be resolved");
    };
    assert_eq!(request_id, asked);
}

fn start(endpoint: Endpoint, dir: &std::path::Path) -> Session {
    start_in(endpoint, dir, Workspace::new(dir).unwrap())
}

fn start_in(endpoint: Endpoint, dir: &std::path::Path, workspace: Workspace) -> Session {
    start_with(endpoint, dir, workspace, Vec::new())
}

fn start_with(
    endpoint: Endpoint,
    dir: &std::path::Path,
    workspace: Workspace,
    pre_approved: Vec<String>,
) -> Session {
    let mut config = config(endpoint, dir, workspace);
    config.pre_approved = pre_approved;
    Session::spawn(config).unwrap()
}

fn config(endpoint: Endpoint, dir: &std::path::Path, workspace: Workspace) -> SessionConfig {
    SessionConfig {
        model: Some(ResolvedModel {
            spec: "fake:model".into(),
            endpoint,
            model: "model".into(),
            local: false,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
            pricing: Some(Pricing {
                input_usd_per_mtok: 1.0,
                output_usd_per_mtok: 2.0,
                cached_input_usd_per_mtok: None,
                cache_write_usd_per_mtok: None,
            }),
        }),
        max_steps: 5,
        ..crate::common::session_config("test".into(), workspace, dir.join(".journal/test.jsonl"))
    }
}

#[tokio::test]
async fn an_approved_write_changes_the_file_and_the_turn_reports_cost() {
    let endpoint = scripted_endpoint(vec![
        tool_call_body("write_file", r#"{"path":"hello.txt","content":"hi"}"#),
        text_body("Created hello.txt."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    let mut events = session.subscribe();
    session.send("create hello.txt".into()).unwrap();

    assert!(matches!(
        next(&mut events).await,
        SessionEvent::TurnStarted { .. }
    ));
    let SessionEvent::ModelCallCompleted {
        usage,
        cost_usd,
        tokens_per_sec,
        ..
    } = next(&mut events).await
    else {
        panic!("expected per-call telemetry");
    };
    assert_eq!(usage.prompt_tokens, 100);
    // 100 × $1 + 20 × $2, per million tokens.
    assert!((cost_usd.unwrap() - 0.00014).abs() < 1e-12);
    assert!(tokens_per_sec.is_some());
    let SessionEvent::PermissionRequested {
        request_id, tool, ..
    } = next(&mut events).await
    else {
        panic!("expected a permission request");
    };
    assert_eq!(tool, "write_file");
    session
        .respond(request_id, PermissionDecision::Allow)
        .unwrap();
    resolved(&mut events, request_id).await;

    // The transcript shows each call with its arguments, result, and duration.
    let SessionEvent::ToolStarted { arguments, .. } = next(&mut events).await else {
        panic!("expected the tool to start");
    };
    assert!(arguments.unwrap().contains("hello.txt"));
    let SessionEvent::ToolFinished {
        ok,
        tool,
        duration_ms,
        ..
    } = next(&mut events).await
    else {
        panic!("expected the tool to finish");
    };
    assert!(ok);
    assert_eq!(tool.as_deref(), Some("write_file"));
    assert!(duration_ms.is_some());
    assert!(matches!(
        next(&mut events).await,
        SessionEvent::TextDelta { .. }
    ));
    assert!(matches!(
        next(&mut events).await,
        SessionEvent::ModelCallCompleted { .. }
    ));
    let SessionEvent::TurnCompleted {
        usage,
        cost_usd,
        steps,
        ..
    } = next(&mut events).await
    else {
        panic!("expected the turn to complete");
    };
    assert_eq!(steps, 2);
    assert_eq!(usage.prompt_tokens, 250);
    assert_eq!(usage.completion_tokens, 30);
    // 250 × $1 + 30 × $2, per million tokens.
    assert!((cost_usd.unwrap() - 0.00031).abs() < 1e-12);

    assert_eq!(
        std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
        "hi"
    );
    let journal = std::fs::read_to_string(dir.path().join(".journal/test.jsonl")).unwrap();
    let (history, _) = session.subscribe_with_history();
    // Nine turn events, a context breakdown after each of the two model calls, and the status
    // changes they caused (working, needs attention while asking, working, idle).
    let count = |matches: fn(&SessionEvent) -> bool| {
        history.iter().filter(|event| matches(&event.event)).count()
    };
    let statuses = count(|event| matches!(event, SessionEvent::StatusChanged { .. }));
    let breakdowns = count(|event| matches!(event, SessionEvent::ContextBreakdown { .. }));
    assert_eq!(history.len() - statuses - breakdowns, 9);
    assert_eq!(statuses, 4);
    assert_eq!(breakdowns, 2);
    assert_eq!(journal.lines().count(), history.len());
    assert!(matches!(history[0].event, SessionEvent::TurnStarted { .. }));
    assert!(history.iter().all(|event| event.agent_id == "root"));
    assert!(journal.contains(r#""type":"turn_completed""#));
}

#[tokio::test]
async fn a_denied_command_does_not_run() {
    let endpoint = scripted_endpoint(vec![
        tool_call_body(
            "run_command",
            r#"{"command":"echo should-not-run > ran.txt"}"#,
        ),
        text_body("Understood."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    let mut events = session.subscribe();
    session.send("run it".into()).unwrap();

    next(&mut events).await;
    next(&mut events).await;
    let SessionEvent::PermissionRequested { request_id, .. } = next(&mut events).await else {
        panic!("expected a permission request");
    };
    session
        .respond(request_id, PermissionDecision::Deny)
        .unwrap();
    resolved(&mut events, request_id).await;
    let SessionEvent::ToolFinished { ok, output, .. } = next(&mut events).await else {
        panic!("expected the denied tool to finish");
    };
    assert!(!ok);
    assert!(output.contains("denied"));
    assert!(!dir.path().join("ran.txt").exists());
}

/// Commands have no session allowance: an older client that answers "for this session" allows the
/// one call, and the same line asks again.
#[tokio::test]
async fn a_command_allowed_for_the_session_asks_again() {
    let endpoint = scripted_endpoint(vec![
        tool_call_body("run_command", r#"{"command":"echo one > one.txt"}"#),
        tool_call_body("run_command", r#"{"command":"echo one > one.txt"}"#),
        text_body("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    let mut events = session.subscribe();
    session.send("run them".into()).unwrap();
    let (seen, asked) = run_turn(&session, &mut events, PermissionDecision::AllowForSession).await;
    assert_eq!(asked, ["run_command", "run_command"], "{seen:?}");
    assert_eq!(finished(&seen).len(), 2, "{seen:?}");
    assert!(finished(&seen).iter().all(|(ok, _)| *ok), "{seen:?}");
    assert!(dir.path().join("one.txt").exists());
}

/// The options and suggested rule patterns of each permission request in `seen`.
fn offers(seen: &[SessionEvent]) -> Vec<(Vec<PermissionOption>, Vec<String>)> {
    seen.iter()
        .filter_map(|event| match event {
            SessionEvent::PermissionRequested {
                options,
                suggested_rules,
                ..
            } => Some((
                options.clone(),
                suggested_rules
                    .iter()
                    .map(|rule| rule.pattern.clone())
                    .collect(),
            )),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn edits_allowed_for_the_session_run_in_the_working_folder_and_commands_still_ask() {
    use PermissionOption::{
        Allow, AllowAlways, AllowAndSwitchMode, AllowForSession, Deny, DenyWithComment,
    };
    let endpoint = scripted_endpoint(vec![
        tool_call_body("write_file", r#"{"path":"a.txt","content":"a"}"#),
        tool_call_body("write_file", r#"{"path":"sub/b.txt","content":"b"}"#),
        tool_call_body(
            "edit_file",
            r#"{"path":"a.txt","old_string":"a","new_string":"c"}"#,
        ),
        tool_call_body(
            "run_command",
            r#"{"command":"cargo --list && git status && npm run x"}"#,
        ),
        text_body("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    let mut events = session.subscribe();
    session.send("edit".into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let event = next(&mut events).await;
        if let SessionEvent::PermissionRequested {
            request_id, tool, ..
        } = &event
        {
            let answer = if tool == "run_command" {
                PermissionDecision::deny_with("not now")
            } else {
                PermissionDecision::AllowForSession
            };
            session.respond(*request_id, answer).unwrap();
        }
        let done = matches!(event, SessionEvent::TurnCompleted { .. });
        seen.push(event);
        if done {
            break;
        }
    }
    // One question for the three edits, one for the command.
    let offers = offers(&seen);
    assert_eq!(offers.len(), 2, "{offers:?}");
    assert_eq!(
        offers[0].0,
        [
            Allow,
            AllowAlways,
            AllowForSession,
            AllowAndSwitchMode,
            Deny,
            DenyWithComment
        ]
    );
    assert_eq!(
        offers[1].0,
        [
            Allow,
            AllowAlways,
            AllowAndSwitchMode,
            Deny,
            DenyWithComment
        ]
    );
    // `cargo --list` would allow every cargo command, `cargo run` included: it gets no rule.
    assert_eq!(offers[1].1, ["git status", "npm run"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "c"
    );
    assert!(dir.path().join("sub/b.txt").exists());
}

/// Two writes in one answer of the model, then whatever `after` holds.
fn two_writes(after: &str) -> Vec<String> {
    let calls = serde_json::json!({"choices":[{"delta":{"tool_calls":[
        {"index":0,"id":"a","function":{"name":"write_file",
            "arguments":"{\"path\":\"a.txt\",\"content\":\"a\"}"}},
        {"index":1,"id":"b","function":{"name":"write_file",
            "arguments":"{\"path\":\"b.txt\",\"content\":\"b\"}"}}
    ]}}]});
    vec![
        format!("data: {calls}\n\ndata: [DONE]\n\n"),
        text_body(after),
    ]
}

/// Answers the first request of a turn with `answer` and allows the rest; the turn's events.
async fn answer_first(
    session: &Session,
    events: &mut broadcast::Receiver<AgentEvent>,
    answer: PermissionDecision,
) -> Vec<SessionEvent> {
    let mut answer = Some(answer);
    let mut seen = Vec::new();
    loop {
        let event = next(events).await;
        if let SessionEvent::PermissionRequested { request_id, .. } = &event {
            let decision = answer.take().unwrap_or(PermissionDecision::Allow);
            session.respond(*request_id, decision).unwrap();
        }
        let done = matches!(
            event,
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
        );
        seen.push(event);
        if done {
            return seen;
        }
    }
}

#[tokio::test]
async fn a_bare_no_stops_the_root_turn_and_the_next_message_starts_another() {
    let (endpoint, requests) = recording_endpoint(two_writes("Understood.")).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    let mut events = session.subscribe();
    session.send("write both".into()).unwrap();
    let seen = answer_first(&session, &mut events, PermissionDecision::Deny).await;
    // The second write neither asked nor ran, and the model was not called again.
    assert_eq!(offers(&seen).len(), 1, "{seen:?}");
    let results = finished(&seen);
    assert_eq!(results.len(), 2, "{results:?}");
    assert!(results.iter().all(|(ok, _)| !ok), "{results:?}");
    assert!(results[1].1.contains("was not run"), "{results:?}");
    assert!(!dir.path().join("a.txt").exists() && !dir.path().join("b.txt").exists());
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(seen.iter().any(|event| matches!(event,
        SessionEvent::Notice { message } if message.contains("the turn stopped"))));
    assert!(matches!(
        seen.last(),
        Some(SessionEvent::TurnCompleted { .. })
    ));

    // The stop belongs to that turn: the next one runs, with both results in its history.
    session.send("go on".into()).unwrap();
    let again = answer_first(&session, &mut events, PermissionDecision::Allow).await;
    assert!(matches!(
        again.last(),
        Some(SessionEvent::TurnCompleted { .. })
    ));
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let tools = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .count();
    assert_eq!(tools, 2);
}

#[tokio::test]
async fn a_comment_on_a_no_reaches_the_agent_and_the_turn_goes_on() {
    let (endpoint, requests) = recording_endpoint(two_writes("Using b.txt.")).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    let mut events = session.subscribe();
    session.send("write both".into()).unwrap();
    let seen = answer_first(
        &session,
        &mut events,
        PermissionDecision::deny_with("only b.txt, please"),
    )
    .await;
    assert_eq!(offers(&seen).len(), 2, "{seen:?}");
    assert!(!dir.path().join("a.txt").exists() && dir.path().join("b.txt").exists());
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let told = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool")
        .and_then(|message| message["content"].as_str())
        .unwrap();
    assert!(told.starts_with("The user denied this action."), "{told}");
    assert!(told.contains("only b.txt, please"), "{told}");
}

/// A call the floor covers, an ask rule's call and a call in a capped turn are asked one time only.
#[tokio::test]
async fn a_call_that_must_ask_every_time_offers_this_call_or_no() {
    for (what, command, ask_rule, capped) in [
        ("floor", "rm -rf keep", false, false),
        ("ask rule", "git status", true, false),
        ("cap", "git status", false, true),
    ] {
        let endpoint = scripted_endpoint(vec![
            tool_call_body(
                "run_command",
                &serde_json::json!({"command": command}).to_string(),
            ),
            text_body("Done."),
        ])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let list: &[_] = if ask_rule {
            &[("run_command", "git", RuleAction::Ask)]
        } else {
            &[]
        };
        let workspace = Workspace::new(dir.path())
            .unwrap()
            .with_permissions(Permissions::new(rules(list), SharedRules::default()));
        if capped {
            workspace.permissions().cap_for_life();
        }
        let session = start_in(endpoint, dir.path(), workspace);
        let mut events = session.subscribe();
        session.send("go".into()).unwrap();
        let seen = answer_first(&session, &mut events, PermissionDecision::Deny).await;
        assert_eq!(
            offers(&seen),
            [(
                vec![PermissionOption::Allow, PermissionOption::Deny],
                Vec::new()
            )],
            "{what}"
        );
    }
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

#[tokio::test]
async fn an_allow_rule_runs_a_command_without_asking() {
    let endpoint = scripted_endpoint(vec![
        tool_call_body("run_command", r#"{"command":"mkdir made"}"#),
        text_body("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    // `mkdir` is allowed globally; the environment's rule for every command is not applied.
    let permissions = Permissions::new(
        rules(&[("run_command", "mkdir", RuleAction::Allow)]),
        rules(&[("run_command", "", RuleAction::Allow)]),
    );
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(permissions);
    let session = start_in(endpoint, dir.path(), workspace);
    let mut events = session.subscribe();
    session.send("run it".into()).unwrap();

    next(&mut events).await;
    next(&mut events).await;
    assert!(matches!(
        next(&mut events).await,
        SessionEvent::ToolStarted { .. }
    ));
    assert!(matches!(
        next(&mut events).await,
        SessionEvent::ToolFinished { ok: true, .. }
    ));
    assert!(dir.path().join("made").is_dir());
}

#[tokio::test]
async fn a_deny_rule_refuses_without_asking_and_an_ask_rule_asks_for_reads() {
    let endpoint = scripted_endpoint(vec![
        tool_call_body("write_file", r#"{"path":"secrets/.env","content":"x"}"#),
        tool_call_body("read_file", r#"{"path":"notes.txt"}"#),
        text_body("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "private").unwrap();
    let permissions = Permissions::new(
        rules(&[("*", ".env", RuleAction::Deny)]),
        rules(&[("read_file", "notes.txt", RuleAction::Ask)]),
    );
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(permissions);
    let session = start_in(endpoint, dir.path(), workspace);
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();

    next(&mut events).await;
    next(&mut events).await;
    let SessionEvent::ToolFinished { ok, output, .. } = next(&mut events).await else {
        panic!("expected the denied write to finish at once");
    };
    assert!(!ok);
    assert!(output.contains("permission rule denies"), "{output}");
    assert!(!dir.path().join("secrets").exists());

    // The read asks, because of the environment's ask rule: every time, so it offers no rule.
    next(&mut events).await;
    let SessionEvent::PermissionRequested {
        request_id,
        tool,
        suggested_rule,
        options,
        suggested_rules,
        ..
    } = next(&mut events).await
    else {
        panic!("expected the read to ask");
    };
    assert_eq!(tool, "read_file");
    assert!(suggested_rule.is_none() && suggested_rules.is_empty());
    assert_eq!(options, [PermissionOption::Allow, PermissionOption::Deny]);
    session
        .respond(request_id, PermissionDecision::Allow)
        .unwrap();
    resolved(&mut events, request_id).await;
    assert!(matches!(
        next(&mut events).await,
        SessionEvent::ToolStarted { .. }
    ));
}

/// A fake endpoint that tells the root agent and subagents apart by their system prompt.
async fn delegating_endpoint(
    root_calls: Arc<AtomicUsize>,
    sub_calls: Arc<AtomicUsize>,
) -> Endpoint {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let root_calls = Arc::clone(&root_calls);
            let sub_calls = Arc::clone(&sub_calls);
            async move {
                let system = body["messages"][0]["content"].as_str().unwrap_or_default();
                let body = if system.contains("subagent") {
                    let n = sub_calls.fetch_add(1, Ordering::SeqCst);
                    text_body(&format!("report {n}"))
                } else {
                    match root_calls.fetch_add(1, Ordering::SeqCst) {
                        0 => {
                            let calls = serde_json::json!({"choices":[{"delta":{"tool_calls":[
                                {"index":0,"id":"a","function":{"name":"spawn_agent","arguments":"{\"brief\":\"check docs\"}"}},
                                {"index":1,"id":"b","function":{"name":"spawn_agent","arguments":"{\"brief\":\"check tests\",\"tier\":\"basic\"}"}}
                            ]}}]});
                            format!("data: {calls}

data: [DONE]

")
                        }
                        1 => tool_call_body("await_tasks", "{}"),
                        _ => text_body("Both checks are done."),
                    }
                };
                ([("content-type", "text/event-stream")], body)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Endpoint {
        base_url,
        api_key: None,
    }
}

#[tokio::test]
async fn the_root_delegates_waits_without_model_calls_and_collects_reports() {
    let root_calls = Arc::new(AtomicUsize::new(0));
    let sub_calls = Arc::new(AtomicUsize::new(0));
    let endpoint = delegating_endpoint(Arc::clone(&root_calls), Arc::clone(&sub_calls)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    let mut events = session.subscribe();
    session.send("check docs and tests".into()).unwrap();

    let mut spawned = Vec::new();
    let mut finished = Vec::new();
    let mut breakdowns = std::collections::BTreeMap::<String, usize>::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        match event.event {
            SessionEvent::TaskSpawned { task_id, .. } => spawned.push(task_id),
            SessionEvent::TaskFinished { task_id, ok, .. } => {
                assert!(ok);
                assert_eq!(event.agent_id, task_id);
                finished.push(task_id);
            }
            SessionEvent::TurnCompleted { steps, .. } if event.agent_id == "root" => {
                assert_eq!(steps, 3);
                break;
            }
            SessionEvent::ContextBreakdown { .. } => {
                *breakdowns.entry(event.agent_id).or_default() += 1;
            }
            SessionEvent::TurnFailed { message, .. } => {
                panic!("{} failed: {message}", event.agent_id)
            }
            _ => {}
        }
    }
    // Every agent reports what each of its own model calls read.
    assert_eq!(
        breakdowns.into_iter().collect::<Vec<_>>(),
        [("root".into(), 3), ("t1".into(), 1), ("t2".into(), 1)]
    );
    assert_eq!(spawned, ["t1", "t2"]);
    finished.sort();
    assert_eq!(finished, ["t1", "t2"]);
    // Spawn, await, and summary: waiting for the subagents cost the root no model calls.
    assert_eq!(root_calls.load(Ordering::SeqCst), 3);
    assert_eq!(sub_calls.load(Ordering::SeqCst), 2);
}

/// A single-call result: whether the task succeeded, its report, and the tool counts offered
/// on each subagent model call.
struct SingleCall {
    ok: bool,
    report: String,
    tools_offered: Vec<usize>,
}

/// Runs a root that spawns one single-call subagent, which answers with `sub_reply`.
async fn run_single_call(sub_reply: String) -> SingleCall {
    let tools_offered = Arc::new(std::sync::Mutex::new(Vec::<usize>::new()));
    let sub_calls = Arc::new(AtomicUsize::new(0));
    let root_calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post({
            let tools_offered = Arc::clone(&tools_offered);
            let sub_calls = Arc::clone(&sub_calls);
            let root_calls = Arc::clone(&root_calls);
            move |axum::Json(body): axum::Json<serde_json::Value>| {
                let sub_reply = sub_reply.clone();
                let tools_offered = Arc::clone(&tools_offered);
                let sub_calls = Arc::clone(&sub_calls);
                let root_calls = Arc::clone(&root_calls);
                async move {
                    let system = body["messages"][0]["content"].as_str().unwrap_or_default();
                    let reply = if system.contains("subagent") {
                        sub_calls.fetch_add(1, Ordering::SeqCst);
                        let tools = body["tools"].as_array().map_or(0, Vec::len);
                        tools_offered.lock().unwrap().push(tools);
                        sub_reply.clone()
                    } else {
                        match root_calls.fetch_add(1, Ordering::SeqCst) {
                            0 => tool_call_body(
                                "spawn_agent",
                                r#"{"brief":"solve it","single_call":true}"#,
                            ),
                            1 => tool_call_body("await_tasks", "{}"),
                            _ => text_body("done"),
                        }
                    };
                    ([("content-type", "text/event-stream")], reply)
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = tempfile::tempdir().unwrap();
    let session = start(
        Endpoint {
            base_url,
            api_key: None,
        },
        dir.path(),
    );
    let mut events = session.subscribe();
    session.send("solve it".into()).unwrap();

    let mut result = None;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        match event.event {
            SessionEvent::TaskFinished { ok, report, .. } => result = Some((ok, report)),
            SessionEvent::TurnCompleted { .. } if event.agent_id == "root" => break,
            SessionEvent::TurnFailed { message, .. } if event.agent_id == "root" => {
                panic!("turn failed: {message}")
            }
            _ => {}
        }
    }
    // One model call, whatever it returned.
    assert_eq!(sub_calls.load(Ordering::SeqCst), 1);
    let (ok, report) = result.expect("the task finished");
    let tools_offered = tools_offered.lock().unwrap().clone();
    SingleCall {
        ok,
        report,
        tools_offered,
    }
}

#[tokio::test]
async fn a_single_call_subagent_makes_one_model_call_with_no_tools_and_its_reply_is_the_report() {
    let result = run_single_call(text_body("the proof is: x = 2")).await;
    assert!(result.ok);
    assert_eq!(result.report, "the proof is: x = 2");
    assert_eq!(result.tools_offered, [0]);
}

#[tokio::test]
async fn a_single_call_subagent_with_a_blank_reply_fails() {
    for reply in ["", " \n\t "] {
        let result = run_single_call(text_body(reply)).await;
        assert!(!result.ok, "{reply:?} counted as a report");
        assert!(result.report.contains("no reply"), "{}", result.report);
    }
}

#[tokio::test]
async fn a_single_call_subagent_ignores_stray_tool_calls() {
    let text = serde_json::json!({"choices":[{"delta":{"content":"x = 2"}}]});
    let call = serde_json::json!({"choices":[{"delta":{"tool_calls":[{
        "index":0,"id":"call-1","function":{"name":"read_file","arguments":"{}"}}]}}]});
    let body = format!(
        "data: {text}\n\ndata: {call}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":150,"completion_tokens":10}}"#
    );
    let result = run_single_call(body).await;
    assert!(result.ok);
    assert_eq!(result.report, "x = 2");
}

/// `answer` with a comment on a No: a bare one ends the root agent's turn, and these tests look at
/// what the agent does next.
fn going_on(answer: &PermissionDecision) -> PermissionDecision {
    match answer {
        PermissionDecision::Deny => PermissionDecision::deny_with("no"),
        given => given.clone(),
    }
}

/// Every event until the turn ends, answering permission requests with `answer` (and recording
/// which tools asked).
async fn run_turn(
    session: &Session,
    events: &mut broadcast::Receiver<AgentEvent>,
    answer: PermissionDecision,
) -> (Vec<SessionEvent>, Vec<String>) {
    let mut seen = Vec::new();
    let mut asked = Vec::new();
    loop {
        let event = next(events).await;
        if let SessionEvent::PermissionRequested {
            request_id, tool, ..
        } = &event
        {
            asked.push(tool.clone());
            session.respond(*request_id, going_on(&answer)).unwrap();
        }
        let done = matches!(
            event,
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
        );
        seen.push(event);
        if done {
            return (seen, asked);
        }
    }
}

fn finished(events: &[SessionEvent]) -> Vec<(bool, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolFinished { ok, output, .. } => Some((*ok, output.clone())),
            _ => None,
        })
        .collect()
}

/// Counts the sessions an agent asks to start.
#[derive(Debug, Default)]
struct CountingLauncher(AtomicUsize);

impl imperium_engine::SessionLauncher for CountingLauncher {
    fn launch<'a>(
        &'a self,
        _brief: &'a str,
        _model: Option<&'a str>,
    ) -> imperium_engine::LaunchFuture<'a> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("launched".to_string()) })
    }
}

#[tokio::test]
async fn plan_mode_refuses_to_start_a_session() {
    let endpoint = scripted_endpoint(vec![
        tool_call_body("start_session", r#"{"brief":"write the release notes"}"#),
        text_body("Here is the plan."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let launcher = Arc::new(CountingLauncher::default());
    let mut config = config(endpoint, dir.path(), Workspace::new(dir.path()).unwrap());
    config.launcher = Some(Arc::clone(&launcher) as Arc<dyn imperium_engine::SessionLauncher>);
    let session = Session::spawn(config).unwrap();
    session.set_permission_mode(PermissionMode::Plan);
    let mut events = session.subscribe();
    session.send("plan the release".into()).unwrap();
    let (seen, asked) = run_turn(&session, &mut events, PermissionDecision::Allow).await;
    assert!(asked.is_empty(), "{asked:?}");
    let results = finished(&seen);
    assert!(
        !results[0].0 && results[0].1.contains("plan mode"),
        "{results:?}"
    );
    assert_eq!(
        launcher.0.load(Ordering::SeqCst),
        0,
        "no session was started"
    );
}

#[tokio::test]
async fn plan_mode_refuses_writes_and_commands_but_reads() {
    let endpoint = scripted_endpoint(vec![
        tool_call_body("write_file", r#"{"path":"plan.txt","content":"x"}"#),
        tool_call_body("run_command", r#"{"command":"echo ran > ran.txt"}"#),
        tool_call_body("read_file", r#"{"path":"notes.txt"}"#),
        text_body("Here is the plan."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "context").unwrap();
    // Even an allow rule for everything does not lift plan mode.
    let permissions = Permissions::new(
        rules(&[("*", "", RuleAction::Allow)]),
        SharedRules::default(),
    )
    .with_mode(PermissionMode::Plan);
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(permissions);
    let session = start_in(endpoint, dir.path(), workspace);
    let mut events = session.subscribe();
    session.send("plan it".into()).unwrap();
    let (seen, asked) = run_turn(&session, &mut events, PermissionDecision::Allow).await;
    assert!(asked.is_empty(), "nothing asks in plan mode: {asked:?}");
    let results = finished(&seen);
    assert_eq!(results.len(), 3, "{results:?}");
    assert!(
        !results[0].0 && results[0].1.contains("plan mode"),
        "{results:?}"
    );
    assert!(
        !results[1].0 && results[1].1.contains("plan mode"),
        "{results:?}"
    );
    assert!(
        results[2].0 && results[2].1.contains("context"),
        "{results:?}"
    );
    assert!(!dir.path().join("plan.txt").exists());
    assert!(!dir.path().join("ran.txt").exists());
}

#[tokio::test]
async fn full_access_runs_without_asking_but_deny_rules_and_the_floor_hold() {
    let endpoint = scripted_endpoint(vec![
        tool_call_body("write_file", r#"{"path":"made.txt","content":"x"}"#),
        tool_call_body("write_file", r#"{"path":"blocked.txt","content":"x"}"#),
        tool_call_body("run_command", r#"{"command":"rm -rf made.txt"}"#),
        text_body("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let permissions = Permissions::new(
        rules(&[("write_file", "blocked.txt", RuleAction::Deny)]),
        SharedRules::default(),
    );
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(permissions);
    let session = start_in(endpoint, dir.path(), workspace);
    session.set_permission_mode(PermissionMode::Full);
    assert_eq!(session.permission_mode(), PermissionMode::Full);
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let (seen, asked) = run_turn(&session, &mut events, PermissionDecision::Deny).await;
    // Only the destructive command asked (and was denied).
    assert_eq!(asked, ["run_command"]);
    let results = finished(&seen);
    assert!(results[0].0, "{results:?}");
    assert!(
        results[1].1.contains("permission rule denies"),
        "{results:?}"
    );
    assert!(dir.path().join("made.txt").exists());
    assert!(!dir.path().join("blocked.txt").exists());
}

#[tokio::test]
async fn the_safety_floor_asks_even_for_a_pre_approved_tool_in_an_unattended_session() {
    let endpoint = scripted_endpoint(vec![
        tool_call_body("run_command", r#"{"command":"echo ok > ran.txt"}"#),
        tool_call_body("run_command", r#"{"command":"rm -rf keep"}"#),
        text_body("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("keep")).unwrap();
    std::fs::write(dir.path().join("keep").join("file.txt"), "x").unwrap();
    // As auto-fix starts its sessions: run_command pre-approved, nobody watching.
    let session = start_with(
        endpoint,
        dir.path(),
        Workspace::new(dir.path()).unwrap(),
        vec!["run_command".into()],
    );
    let mut events = session.subscribe();
    session.send("fix it".into()).unwrap();
    let (seen, asked) = run_turn(&session, &mut events, PermissionDecision::Deny).await;
    // The ordinary command ran without asking; the destructive one waited for approval.
    assert_eq!(asked, ["run_command"]);
    assert!(dir.path().join("ran.txt").exists());
    assert!(seen.iter().any(|event| matches!(event,
            SessionEvent::PermissionRequested { summary, .. } if summary.contains("rm -rf keep"))));
    assert!(dir.path().join("keep").join("file.txt").exists());
}

#[tokio::test]
async fn background_commands_are_killed_when_the_session_stops() {
    let slow = if cfg!(windows) {
        "ping -n 60 127.0.0.1"
    } else {
        "sleep 60"
    };
    let endpoint = scripted_endpoint(vec![
        tool_call_body(
            "run_command",
            &serde_json::json!({"command": slow, "background": true}).to_string(),
        ),
        text_body("Started."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    session.set_permission_mode(PermissionMode::Full);
    let mut events = session.subscribe();
    session.send("serve".into()).unwrap();
    let (seen, asked) = run_turn(&session, &mut events, PermissionDecision::Deny).await;
    assert!(asked.is_empty(), "{asked:?}");
    let results = finished(&seen);
    assert!(results[0].1.contains("started p1"), "{results:?}");
    let processes = session.workspace().processes().clone();
    assert_eq!(processes.running(), 1);
    session.stop();
    for _ in 0..100 {
        if processes.running() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(processes.running(), 0, "stopping the session kills it");
}

/// A subagent that started a background command and finished: the command is stopped and its
/// entry leaves the session's table (the root's own commands are not touched).
#[tokio::test]
async fn a_finished_subagents_background_commands_are_released() {
    let slow = if cfg!(windows) {
        "ping -n 60 127.0.0.1"
    } else {
        "sleep 60"
    };
    let root_calls = Arc::new(AtomicUsize::new(0));
    let sub_calls = Arc::new(AtomicUsize::new(0));
    let (roots, subs) = (Arc::clone(&root_calls), Arc::clone(&sub_calls));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let (roots, subs) = (Arc::clone(&roots), Arc::clone(&subs));
            async move {
                let system = body["messages"][0]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let reply = if system.starts_with("You are an Imperium subagent") {
                    match subs.fetch_add(1, Ordering::SeqCst) {
                        0 => tool_call_body(
                            "run_command",
                            &serde_json::json!({"command": slow, "background": true}).to_string(),
                        ),
                        _ => text_body("report"),
                    }
                } else if system.starts_with("You are Imperium, a coding agent") {
                    match roots.fetch_add(1, Ordering::SeqCst) {
                        0 => tool_call_body("spawn_agent", r#"{"brief":"start a server"}"#),
                        1 => tool_call_body("await_tasks", "{}"),
                        _ => text_body("Done."),
                    }
                } else {
                    text_body("Title")
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let endpoint = Endpoint {
        base_url,
        api_key: None,
    };
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    session.set_permission_mode(PermissionMode::Full);
    let mut events = session.subscribe();
    session.send("serve".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        match event.event {
            SessionEvent::TurnCompleted { .. } if event.agent_id == "root" => break,
            SessionEvent::TurnFailed { message, .. } => {
                panic!("{} failed: {message}", event.agent_id)
            }
            _ => {}
        }
    }
    assert_eq!(
        sub_calls.load(Ordering::SeqCst),
        2,
        "the subagent ran its command"
    );
    let processes = session.workspace().processes().clone();
    assert_eq!(processes.running(), 0, "its command was stopped");
    assert!(processes.ended("p1").is_err(), "its entry is gone");
}

/// The personality joins the root agent's system prompt after its reply rules, and never a
/// subagent's.
#[tokio::test]
async fn only_the_root_prompt_carries_the_personality_after_the_reply_rules() {
    // The block as the daemon builds it: the personality, then the pack's voice rules.
    const PERSONALITY: &str = "Personality: speak as Marcus Aurelius. MARKER-7f3a <voice-strength>VOICE-MARKER-2b9c</voice-strength>";
    let root_calls = Arc::new(AtomicUsize::new(0));
    let sub_calls = Arc::new(AtomicUsize::new(0));
    let systems = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&systems);
    let (roots, subs) = (Arc::clone(&root_calls), Arc::clone(&sub_calls));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let (roots, subs, seen) = (Arc::clone(&roots), Arc::clone(&subs), Arc::clone(&seen));
            async move {
                let system = body["messages"][0]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let reply = if system.starts_with("You are an Imperium subagent") {
                    subs.fetch_add(1, Ordering::SeqCst);
                    text_body("report")
                } else if system.starts_with("You are Imperium, a coding agent") {
                    match roots.fetch_add(1, Ordering::SeqCst) {
                        0 => tool_call_body("spawn_agent", r#"{"brief":"check docs"}"#),
                        1 => tool_call_body("await_tasks", "{}"),
                        _ => text_body("Done."),
                    }
                } else {
                    text_body("Title")
                };
                seen.lock().unwrap().push(system);
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let endpoint = Endpoint {
        base_url,
        api_key: None,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(endpoint, dir.path(), Workspace::new(dir.path()).unwrap());
    config.personality = Some(PERSONALITY.into());
    let session = Session::spawn(config).unwrap();
    let mut events = session.subscribe();
    session.send("check the docs".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        match event.event {
            SessionEvent::TurnCompleted { .. } if event.agent_id == "root" => break,
            SessionEvent::TurnFailed { message, .. } => {
                panic!("{} failed: {message}", event.agent_id)
            }
            _ => {}
        }
    }
    assert_eq!(sub_calls.load(Ordering::SeqCst), 1);
    let systems = systems.lock().unwrap().clone();
    let (root, others): (Vec<_>, Vec<_>) = systems
        .iter()
        .partition(|system| system.starts_with("You are Imperium, a coding agent"));
    assert_eq!(root.len(), 3);
    for system in root {
        let style = system
            .find("lead with the result")
            .expect("the reply rules");
        let personality = system.find(PERSONALITY).expect("the personality");
        assert!(
            style < personality,
            "the personality follows the reply rules"
        );
    }
    assert!(!others.is_empty());
    for system in others {
        assert!(!system.contains("MARKER-7f3a"), "{system}");
        assert!(!system.contains("VOICE-MARKER-2b9c"), "{system}");
    }
}

/// A fake endpoint like [`scripted_endpoint`] that also records every request body.
async fn recording_endpoint(
    bodies: Vec<String>,
) -> (Endpoint, Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let bodies = Arc::new(bodies);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(request): axum::Json<serde_json::Value>| {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            let body = bodies[index.min(bodies.len() - 1)].clone();
            recorded.lock().unwrap().push(request);
            async move { ([("content-type", "text/event-stream")], body) }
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
        seen,
    )
}

/// The text of every message in `request` that carries a background-command notice.
fn notices(request: &serde_json::Value) -> Vec<String> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .filter(|text| text.contains("<background-notice>"))
        .map(str::to_string)
        .collect()
}

#[tokio::test]
async fn a_background_command_that_ends_is_reported_to_the_agent_once() {
    let (background, wait) = if cfg!(windows) {
        (
            "ping -n 2 127.0.0.1 > NUL & echo finished-ok & exit 2",
            "ping -n 4 127.0.0.1 > NUL",
        )
    } else {
        ("sleep 1; echo finished-ok; exit 2", "sleep 3")
    };
    let (endpoint, requests) = recording_endpoint(vec![
        tool_call_body(
            "run_command",
            &serde_json::json!({"command": background, "background": true}).to_string(),
        ),
        // A foreground command that outlasts the background one.
        tool_call_body(
            "run_command",
            &serde_json::json!({"command": wait}).to_string(),
        ),
        text_body("Noted."),
        text_body("Still noted."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    session.set_permission_mode(PermissionMode::Full);
    let mut events = session.subscribe();
    session.send("serve".into()).unwrap();
    let (seen, asked) = run_turn(&session, &mut events, PermissionDecision::Deny).await;
    assert!(asked.is_empty(), "{asked:?}");
    // Clients are shown it too, as an ordinary notice.
    assert!(
        seen.iter().any(|event| matches!(event,
            SessionEvent::Notice { message } if message.contains("p1") && message.contains("code 2"))),
        "{seen:?}"
    );
    session.send("anything else?".into()).unwrap();
    run_turn(&session, &mut events, PermissionDecision::Deny).await;

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    // Still running when the second call is made: nothing to report yet.
    assert!(notices(&requests[1]).is_empty());
    // Ended during the foreground command: told at the next safe point, as a user message
    // after the complete tool round.
    let told = notices(&requests[2]);
    assert_eq!(told.len(), 1, "{told:?}");
    for part in ["p1", "exited with code 2", "finished-ok", "command_output"] {
        assert!(told[0].contains(part), "{part}: {}", told[0]);
    }
    let messages = requests[2]["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["role"], "user");
    assert_eq!(messages[messages.len() - 2]["role"], "tool");
    // The next turn carries it in the history, and nothing new: it is never told twice.
    assert_eq!(notices(&requests[3]).len(), 1);
}

#[tokio::test]
async fn a_foreground_command_gets_no_notice() {
    let (endpoint, requests) = recording_endpoint(vec![
        tool_call_body("run_command", r#"{"command":"echo hi && exit 1"}"#),
        text_body("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(endpoint, dir.path());
    session.set_permission_mode(PermissionMode::Full);
    let mut events = session.subscribe();
    session.send("run it".into()).unwrap();
    run_turn(&session, &mut events, PermissionDecision::Deny).await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| notices(request).is_empty()));
}

/// A daemon that stops while a request waits, then a new request in the rebuilt session: the ids
/// differ, and an answer to the old one runs nothing.
#[tokio::test]
async fn a_request_after_a_restart_is_not_answered_by_an_old_card() {
    let write = tool_call_body("write_file", r#"{"path":"out.txt","content":"x"}"#);
    let endpoint = scripted_endpoint(vec![write.clone(), write, text_body("Done.")]).await;
    let (before, after) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let asked = |mut events: broadcast::Receiver<AgentEvent>| async move {
        loop {
            if let SessionEvent::PermissionRequested { request_id, .. } = next(&mut events).await {
                return (request_id, events);
            }
        }
    };
    let first = start(endpoint.clone(), before.path());
    let events = first.subscribe();
    first.send("write it".into()).unwrap();
    let (old, _) = asked(events).await;

    // The journal as a daemon killed now leaves it.
    let mut settings = config(
        endpoint,
        after.path(),
        Workspace::new(after.path()).unwrap(),
    );
    settings.resume = true;
    std::fs::create_dir_all(settings.journal_path.parent().unwrap()).unwrap();
    std::fs::copy(
        before.path().join(".journal/test.jsonl"),
        &settings.journal_path,
    )
    .unwrap();
    let rebuilt = Session::spawn(settings).unwrap();
    let events = rebuilt.subscribe();
    rebuilt.send("write it again".into()).unwrap();
    let (new, mut events) = asked(events).await;
    assert!(new > old, "{new} after {old}");
    assert!(rebuilt.asked_before_start(old) && !rebuilt.asked_before_start(new));

    // Answers are taken in order: the old one would have run the call before the denial.
    rebuilt.respond(old, PermissionDecision::Allow).unwrap();
    rebuilt.respond(new, PermissionDecision::Deny).unwrap();
    loop {
        if let SessionEvent::ToolFinished { ok, .. } = next(&mut events).await {
            assert!(!ok, "the call was denied");
            break;
        }
    }
    assert!(!after.path().join("out.txt").exists());
}
