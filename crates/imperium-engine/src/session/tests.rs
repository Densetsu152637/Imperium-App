//! Tests of the session's events and key masking.

use super::*;
use imperium_protocol::session::TokenCountMethod;

/// A valid-looking test key (the redaction matches the shape, not the checksum).
const KEY: &str = "imk_test_aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345abcdef";

fn at(agent: &str, event: SessionEvent) -> AgentEvent {
    AgentEvent {
        agent_id: agent.into(),
        event,
    }
}

fn shown(events: &[AgentEvent]) -> String {
    serde_json::to_string(events).unwrap()
}

/// A key split across two text pieces, with a status change between them, comes out
/// masked; the text around it is whole, and another agent's stream is not held up.
#[test]
fn a_key_streamed_in_pieces_never_reaches_the_record() {
    let mut mask = KeyMask::default();
    let mut out = Vec::new();
    let (head, tail) = KEY.split_at(20);
    out.extend(mask.mask(at(
        ROOT_AGENT,
        SessionEvent::TextDelta {
            text: format!("your key is {head}"),
        },
    )));
    out.extend(mask.mask(at(
        ROOT_AGENT,
        SessionEvent::StatusChanged {
            status: SessionStatus::Working,
            detail: None,
        },
    )));
    out.extend(mask.mask(at(
        "t1",
        SessionEvent::TextDelta {
            text: "other agent".into(),
        },
    )));
    out.extend(mask.mask(at(
        ROOT_AGENT,
        SessionEvent::TextDelta {
            text: format!("{tail}, keep it safe"),
        },
    )));
    out.extend(mask.mask(at(
        ROOT_AGENT,
        SessionEvent::TurnCompleted {
            usage: Default::default(),
            cost_usd: None,
            steps: 1,
            no_file_changed: false,
        },
    )));
    let text = shown(&out);
    assert!(!text.contains(&KEY[9..20]), "{text}");
    assert!(!text.contains(&KEY[20..40]), "{text}");
    let reply: String = out
        .iter()
        .filter(|event| event.agent_id == ROOT_AGENT)
        .filter_map(|event| match &event.event {
            SessionEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reply, "your key is imk_test_...cdef, keep it safe");
    assert!(text.contains("other agent"));
    assert!(mask.streams.is_empty());
}

/// A key in a tool's arguments, its output, a permission question or an error is masked in
/// the recorded event.
#[test]
fn a_key_in_any_event_is_masked() {
    let mut mask = KeyMask::default();
    let events = [
        SessionEvent::ToolStarted {
            call_id: "c".into(),
            tool: "run_command".into(),
            summary: format!("curl -H 'Authorization: Bearer {KEY}'"),
            arguments: Some(format!("{{\"command\":\"echo {KEY}\"}}")),
            parent_call_id: None,
        },
        SessionEvent::PermissionRequested {
            request_id: 1,
            tool: "run_command".into(),
            summary: format!("echo {KEY}"),
            suggested_rule: None,
            options: Vec::new(),
            suggested_rules: Vec::new(),
            user_only: None,
            worker: None,
            site: None,
        },
        SessionEvent::ToolFinished {
            call_id: "c".into(),
            ok: true,
            output: KEY.into(),
            tool: None,
            duration_ms: None,
        },
        SessionEvent::TurnFailed {
            message: format!("401 for {KEY}"),
            stopped: None,
            reason: None,
        },
    ];
    for event in events {
        let out = mask.mask(at(ROOT_AGENT, event));
        assert_eq!(out.len(), 1);
        let text = shown(&out);
        assert!(!text.contains(&KEY[9..30]), "{text}");
        assert!(text.contains("imk_test_...cdef"), "{text}");
    }
}

fn compacted(agent: &str, kept_context: bool) -> AgentEvent {
    AgentEvent {
        agent_id: agent.into(),
        event: SessionEvent::ContextCompacted {
            model: "m".into(),
            before_tokens: 10,
            after_tokens: 5,
            summarised_messages: 2,
            budget: 100,
            context_window: Some(120),
            method: TokenCountMethod::Estimated,
            summary_model: "m".into(),
            kept_context,
        },
    }
}

fn skill(agent: &str) -> AgentEvent {
    AgentEvent {
        agent_id: agent.into(),
        event: SessionEvent::ExtensionLoaded {
            kind: ExtensionKind::Skill,
            name: "review".into(),
            tools: Vec::new(),
        },
    }
}

#[test]
fn old_compactions_drop_loaded_skills_and_new_ones_keep_them() {
    let (old, _) = replay_extensions(&[skill("root"), compacted("root", false)]);
    assert!(old.is_empty());
    let (kept, _) = replay_extensions(&[skill("root"), compacted("root", true)]);
    assert!(kept.contains(&("root".to_string(), "review".to_string())));
    // Another agent's old compaction leaves this one's skills.
    let (other, _) = replay_extensions(&[skill("root"), compacted("t1", false)]);
    assert_eq!(other.len(), 1);
}

#[test]
fn a_rebuilt_session_asks_above_every_id_of_before() {
    let asked = |request_id| AgentEvent {
        agent_id: "root".into(),
        event: SessionEvent::QuestionsAsked {
            request_id,
            questions: Vec::new(),
        },
    };
    let far = u64::from(u32::MAX) * 2;
    let floor = emitter::requests_before(&[asked(far), asked(3)]);
    assert_eq!(floor, far);
    assert_eq!(PermissionBroker::starting_after(floor).request().0, far + 1);
    assert_eq!(QuestionBroker::starting_after(floor).request().0, far + 1);
    // A history that lost its requests still gives an id no earlier run reached.
    assert!(emitter::requests_before(&[]) > 1_000_000_000);
}

#[test]
fn a_withdrawn_request_refuses_a_late_answer_and_only_the_latest_are_remembered() {
    let broker = PermissionBroker::default();
    // Withdrawn before the answer: the answer is late, the request expired.
    let (first, mut answer) = broker.request();
    assert!(broker.is_pending(first));
    assert!(broker.cancel(first));
    assert!(!broker.is_pending(first));
    assert!(broker.expired(first));
    assert_eq!(
        broker.resolve(first, PermissionDecision::Allow),
        Resolved::Late
    );
    assert!(
        answer.try_recv().is_err(),
        "a withdrawn request gets no answer"
    );
    // Answered before the withdrawal: the withdrawal finds nothing and says so, and the
    // answer is in the receiver (the agent denies the call anyway).
    let (second, mut answer) = broker.request();
    assert_eq!(
        broker.resolve(second, PermissionDecision::Allow),
        Resolved::Answered
    );
    assert!(!broker.is_pending(second));
    assert!(!broker.cancel(second));
    assert!(!broker.expired(second));
    assert_eq!(
        answer.try_recv(),
        Ok(Reply::Decided(PermissionDecision::Allow))
    );
    // An answer to a request nobody made is neither.
    assert_eq!(
        broker.resolve(9_999, PermissionDecision::Deny),
        Resolved::Unknown
    );
    // Only the latest withdrawals are kept.
    for _ in 0..WITHDRAWN_KEPT {
        let (id, _answer) = broker.request();
        assert!(broker.cancel(id));
    }
    assert!(!broker.expired(first));
    assert_eq!(lock(&broker.withdrawn).len(), WITHDRAWN_KEPT);
    // A denial nobody gave (the broker's own, as the session stops or loses its clients) is
    // no answer: it is told apart from a person's decline. `deny_all` stops the broker taking
    // requests, so this runs on a broker of its own, after the checks above.
    let broker = PermissionBroker::default();
    let (pending, mut waiting) = broker.request();
    broker.deny_pending();
    assert_eq!(waiting.try_recv(), Ok(Reply::Unanswered));
    assert_eq!(
        broker.resolve(pending, PermissionDecision::Deny),
        Resolved::Unknown
    );
    let (_, mut later) = broker.request();
    assert!(later.try_recv().is_err());
    broker.deny_all();
    assert_eq!(later.try_recv(), Ok(Reply::Unanswered));
    let (_, mut after) = broker.request();
    assert_eq!(after.try_recv(), Ok(Reply::Unanswered));
}

fn piece(question: &str, text: &str) -> AgentEvent {
    at(
        ROOT_AGENT,
        SessionEvent::QuestionDelta {
            question_id: question.into(),
            text: text.into(),
        },
    )
}

fn said(text: &str) -> AgentEvent {
    at(ROOT_AGENT, SessionEvent::TextDelta { text: text.into() })
}

fn answered(question: &str) -> AgentEvent {
    at(
        ROOT_AGENT,
        SessionEvent::QuestionAnswered {
            question_id: question.into(),
            outcome: imperium_protocol::session::QuestionOutcome::Answered,
            answer: "done".into(),
            degraded: false,
            untrusted_web: false,
            untrusted_tools: false,
            usage: Default::default(),
            cost_usd: None,
            cached_ratio: None,
            at_ms: 1,
        },
    )
}

fn formed(events: &[AgentEvent], question: &str) -> String {
    events
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::QuestionDelta { question_id, text } if question_id == question => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect()
}

fn replied(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// A key split across two pieces of a forming answer comes out masked, also with the asker's
/// own reply and another question's answer between them.
#[test]
fn a_key_in_a_forming_answer_is_masked_across_its_pieces() {
    let mut mask = KeyMask::default();
    let (head, tail) = KEY.split_at(20);
    let mut out = Vec::new();
    for event in [
        piece("q1", ""),
        piece("q1", &format!("your key is {head}")),
        said("my own reply"),
        piece("q2", "another answer"),
        piece("q1", &format!("{tail}, keep it safe")),
        answered("q1"),
        answered("q2"),
    ] {
        out.extend(mask.mask(event));
    }
    let text = shown(&out);
    assert!(!text.contains(&KEY[9..20]), "{text}");
    assert!(!text.contains(&KEY[20..40]), "{text}");
    assert_eq!(
        formed(&out, "q1"),
        "your key is imk_test_...cdef, keep it safe"
    );
    assert_eq!(formed(&out, "q2"), "another answer");
    assert!(mask.streams.is_empty());
}

/// A question the user asks is under the root while the root's reply streams: neither its
/// events nor its pieces end that reply's stream, so a key split around them stays masked. A
/// tail still held when the question ends is dropped, so nothing follows `question_answered`.
#[test]
fn a_question_beside_a_streaming_reply_leaves_its_key_masked() {
    let mut mask = KeyMask::default();
    let (head, tail) = KEY.split_at(20);
    let mut out = Vec::new();
    for event in [
        said(head),
        at(
            ROOT_AGENT,
            SessionEvent::QuestionAsked {
                question_id: "q1".into(),
                from: "user".into(),
                to: "t1".into(),
                text: "what?".into(),
                at_ms: 1,
            },
        ),
        piece("q1", ""),
        piece("q1", &format!("cut at {head}")),
        answered("q1"),
        said(tail),
    ] {
        out.extend(mask.mask(event));
    }
    assert_eq!(replied(&out), "imk_test_...cdef");
    assert_eq!(formed(&out, "q1"), "cut at ");
    assert!(
        matches!(
            out.iter()
                .rev()
                .find(|event| !matches!(event.event, SessionEvent::TextDelta { .. })),
            Some(AgentEvent {
                event: SessionEvent::QuestionAnswered { .. },
                ..
            })
        ),
        "{out:?}"
    );
}

/// A takeover of a labelled task keeps the task's model: the hosted model its profile names is
/// not chosen for it. The session is hosted and so is the task, so only the label holds it.
#[tokio::test]
async fn a_labelled_task_is_not_taken_over_on_the_profiles_hosted_model() {
    use crate::escalation::{Binding, EscalationConfig};
    use imperium_protocol::session::RejectionKind;
    use serde_json::{Value, json};
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;

    let slot: Arc<OnceLock<SharedSlot>> = Arc::default();
    let (held, step) = (Arc::clone(&slot), Arc::new(AtomicUsize::new(0)));
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let (held, step) = (Arc::clone(&held), Arc::clone(&step));
            async move {
                let messages = body["messages"].as_array().unwrap();
                let subagent = messages.iter().any(|message| {
                    message["role"] == "system"
                        && message["content"]
                            .as_str()
                            .is_some_and(|text| text.starts_with("You are an Imperium subagent"))
                });
                let critic = messages.iter().any(|message| {
                    message["role"] == "user"
                        && message["content"]
                            .as_str()
                            .is_some_and(|text| text.contains("critic: review t1"))
                });
                let call = |name: &str, arguments: Value| {
                    let chunk = json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
                        "id": "c", "function": {"name": name,
                            "arguments": arguments.to_string()}}]}}]});
                    format!("data: {chunk}\n\ndata: [DONE]\n\n")
                };
                let text = |text: &str| {
                    let chunk = json!({"choices": [{"delta": {"content": text}}]});
                    format!("data: {chunk}\n\ndata: [DONE]\n\n")
                };
                let reply = if critic && subagent {
                    // The task has finished: it is labelled before its takeover resumes it.
                    let shared = held.get().and_then(|slot| slot.0.get()).unwrap();
                    shared.label_agent("t1", 1);
                    let verdict = json!({
                        "schema": "doctrine-result/1", "task_id": "t2",
                        "status": "ready for review",
                        "verdicts": [{"goal": "done", "pass": false, "evidence": "read it"}],
                        "commits": [], "paths": [],
                        "next_action": {"action": "none", "owner": "root"}, "lessons": []
                    });
                    text(&format!("```json\n{verdict}\n```"))
                } else if subagent {
                    text("done")
                } else {
                    match step.fetch_add(1, Ordering::SeqCst) {
                        0 => call("spawn_agent", json!({"brief": "work"})),
                        2 => call(
                            "spawn_agent",
                            json!({"brief": "critic: review t1", "role": "critic",
                                "critiques": "t1"}),
                        ),
                        1 | 3 => call("await_tasks", json!({})),
                        _ => text("all done"),
                    }
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let model = |name: &str| crate::ResolvedModel {
        spec: format!("fake:{name}"),
        endpoint: imperium_models::Endpoint {
            base_url: url.clone(),
            api_key: None,
        },
        model: name.into(),
        pricing: None,
        local: false,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    };
    let row = |name: &str, tier| crate::CatalogModel {
        id: name.into(),
        model: model(name),
        tier,
        location: imperium_config::Location::Cloud,
        tags: Vec::new(),
        named_only: false,
        cpu_lane: false,
    };
    let mut profiles = imperium_extensions::builtin_profiles(&["consul"]);
    profiles[0].model = Some("fake:strong".into());
    let dir = tempfile::tempdir().unwrap();
    let session = Session::spawn_with(
        SessionConfig {
            id: "s".into(),
            workspace: imperium_tools::Workspace::new(dir.path()).unwrap(),
            effort: Default::default(),
            model: Some(model("m")),
            catalog: vec![
                row("m", imperium_config::Tier::Standard),
                row("strong", imperium_config::Tier::Strong),
            ],
            routing: Default::default(),
            clients: Default::default(),
            local: None,
            tools: Vec::new(),
            notices: Vec::new(),
            extensions: Default::default(),
            memory: None,
            context: None,
            enforce: imperium_config::Enforce::Warn,
            pre_approved: Vec::new(),
            launcher: None,
            instructions: None,
            personality: None,
            resume: false,
            resume_policy: crate::default_resume_policy(),
            max_steps: 8,
            loop_guard: Default::default(),
            auto_compact: false,
            auto_compact_at: None,
            harness: Default::default(),
            attachments: Default::default(),
            auto_permissions: Default::default(),
            attended: true,
            keep_agent_state: true,
            journal_path: dir.path().join(".sessions/s.jsonl"),
            background: None,
            checkpoints: None,
            budget_gate: None,
            knowledge: Default::default(),
        },
        SessionOptions {
            escalation: Some(EscalationConfig {
                binding: Binding {
                    profile: "consul".into(),
                    kinds: vec![RejectionKind::CriticRejected],
                    threshold: 1,
                },
                profiles,
                hook: None,
            }),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    slot.set(session.shared.clone()).unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    // The takeover's turn is refused before anything is sent, naming the model it would use.
    let mut refused = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        match event.event {
            SessionEvent::TurnFailed { message, .. } if event.agent_id == "t1" => {
                refused.push(message);
            }
            SessionEvent::EscalationHandback(_) => break,
            _ => {}
        }
    }
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].contains("hosted model fake:m;"), "{refused:?}");
}
