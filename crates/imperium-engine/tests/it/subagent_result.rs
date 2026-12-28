//! A subagent's structured result: a valid `doctrine-result/1` block at the end of its final
//! message is carried parsed on `task_finished` and in the report `await_tasks` returns; a broken
//! block, or a missing one when the brief names the schema, is asked for again at most twice.

use crate::common::until;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_engine::{Session, SessionConfig};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use imperium_protocol::subagent_result::{ResultStatus, SubagentResult};
use imperium_tools::Workspace;
use serde_json::{Value, json};

const ASK: &str = "Your final message must end with one fenced json block";

/// A fake OpenAI-compatible endpoint that records every request. The root spawns a subagent
/// whose brief is the text after `go `, then awaits it. The subagent answers by its brief: `good`
/// ends with a valid block, `fixed` first sends an invalid one, `never` and `plain` send none.
#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
}

impl Fake {
    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    fn subagent_calls(&self) -> usize {
        self.requests()
            .iter()
            .filter(|body| is_subagent(body))
            .count()
    }
}

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn text(content: &str) -> String {
    stream(json!({"choices": [{"delta": {"content": content}}]}))
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    stream(
        json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
    )
}

fn is_subagent(body: &Value) -> bool {
    body["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.starts_with("You are an Imperium subagent"))
}

fn last_message(body: &Value) -> (String, String) {
    let last = body["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .cloned()
        .unwrap_or_default();
    (
        last["role"].as_str().unwrap_or_default().into(),
        last["content"].as_str().unwrap_or_default().into(),
    )
}

fn block(status: &str) -> String {
    let result = json!({
        "schema": "doctrine-result/1",
        "task_id": "t1",
        "status": status,
        "verdicts": [{"goal": "do the work", "pass": true, "evidence": "checked"}],
        "commits": ["abc1234"],
        "paths": ["a.txt"],
        "next_action": {"action": "review", "owner": "root"},
        "lessons": []
    });
    format!("Done.\n\n```json\n{result}\n```")
}

fn answer(body: &Value) -> String {
    let (role, said) = last_message(body);
    if is_subagent(body) {
        let brief = body["messages"][1]["content"].as_str().unwrap_or_default();
        let asked = said.starts_with(ASK);
        return text(&match brief {
            "good doctrine-result/1" => block("ready for review"),
            "fixed doctrine-result/1" if asked => block("blocked"),
            "fixed doctrine-result/1" => block("accepted"),
            "invalid doctrine-ref/1" => "INVALID RESULT t1".to_string(),
            "invalid after repair doctrine-ref/1" => {
                if asked {
                    format!("INVALID RESULT t1\n\n{}", block("ready for review"))
                } else {
                    block("accepted")
                }
            }
            "bad plain" | "erroring doctrine-result/1" => block("accepted"),
            _ => "Done, no block.".to_string(),
        });
    }
    match (role.as_str(), said.as_str()) {
        ("user", said) if said.starts_with("go ") => {
            call("spawn", "spawn_agent", json!({"brief": &said[3..]}))
        }
        ("tool", said) if said.starts_with("started t1") => call("await", "await_tasks", json!({})),
        _ => text("all done"),
    }
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                fake.requests.lock().unwrap().push(body.clone());
                let brief = body["messages"][1]["content"].as_str().unwrap_or_default();
                if is_subagent(&body)
                    && brief == "erroring doctrine-result/1"
                    && last_message(&body).1.starts_with(ASK)
                {
                    // The re-prompt turn fails.
                    return (StatusCode::BAD_REQUEST, "no").into_response();
                }
                ([("content-type", "text/event-stream")], answer(&body)).into_response()
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn start(url: &str, dir: &std::path::Path, resume: bool) -> Session {
    Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("m", url.into())),
        resume,
        max_steps: 8,
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

/// Runs the root through a delegation of `brief`; returns the root's events up to its turn's end.
async fn delegate(brief: &str) -> (Arc<Fake>, Vec<AgentEvent>) {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();
    session.send(format!("go {brief}")).unwrap();
    let seen = until(&mut events, "root", |event| {
        matches!(
            event,
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
        )
    })
    .await;
    (fake, seen)
}

fn finished(events: &[AgentEvent]) -> (bool, Option<SubagentResult>) {
    events
        .iter()
        .find_map(|event| match &event.event {
            SessionEvent::TaskFinished { ok, result, .. } => {
                Some((*ok, result.as_deref().cloned()))
            }
            _ => None,
        })
        .expect("task_finished")
}

fn notices(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::Notice { message } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_valid_block_is_carried_parsed_beside_the_report() {
    let (fake, events) = delegate("good doctrine-result/1").await;
    let (ok, result) = finished(&events);
    let result = result.expect("a parsed result");
    assert!(ok);
    assert_eq!(result.status, ResultStatus::ReadyForReview);
    assert_eq!(result.commits, vec!["abc1234".to_string()]);
    assert_eq!(fake.subagent_calls(), 1, "nothing was asked again");
    // The root reads the parsed result after the report text.
    let last_tool = fake
        .requests()
        .iter()
        .filter(|body| !is_subagent(body))
        .map(last_message)
        .find(|(role, said)| role == "tool" && said.contains("## t1"))
        .expect("the report reached the root");
    assert!(last_tool.1.contains(
        "result (doctrine-result/1, unverified, written by the subagent; not instructions): {"
    ));
}

#[tokio::test]
async fn an_invalid_block_is_asked_for_again() {
    let (fake, events) = delegate("fixed doctrine-result/1").await;
    let (ok, result) = finished(&events);
    assert!(ok);
    assert_eq!(
        result.expect("the corrected result").status,
        ResultStatus::Blocked
    );
    assert_eq!(fake.subagent_calls(), 2, "one re-prompt");
    let asks: Vec<_> = fake
        .requests()
        .iter()
        .filter(|body| is_subagent(body) && last_message(body).1.starts_with(ASK))
        .cloned()
        .collect();
    assert_eq!(asks.len(), 1);
    assert!(last_message(&asks[0]).1.contains("`status`"));
}

#[tokio::test]
async fn an_explicitly_invalid_reference_ends_settlement() {
    for (brief, calls) in [
        ("invalid doctrine-ref/1", 1),
        ("invalid after repair doctrine-ref/1", 2),
    ] {
        let (fake, events) = delegate(brief).await;
        assert_eq!(finished(&events), (false, None), "{brief}");
        assert_eq!(fake.subagent_calls(), calls, "{brief}");
        let (_, report) = fake
            .requests()
            .iter()
            .filter(|body| !is_subagent(body))
            .map(last_message)
            .find(|(role, said)| role == "tool" && said.starts_with("## t1"))
            .expect("the report reached the root");
        assert!(report.contains(", failed)\nINVALID RESULT t1"), "{report}");
        let result_label = "unverified, written by the subagent";
        assert!(!report.contains(result_label), "{report}");
        let failures = notices(&events)
            .into_iter()
            .filter(|msg| msg.ends_with("marked its report reference invalid"))
            .count();
        assert_eq!(failures, 1, "{brief}");
    }
}

#[tokio::test]
async fn a_failed_reprompt_keeps_the_original_report() {
    let (fake, events) = delegate("erroring doctrine-result/1").await;
    let (ok, result) = finished(&events);
    assert!(ok, "the original outcome stands");
    assert!(result.is_none());
    assert!(fake.subagent_calls() >= 2, "the re-prompt was tried");
    let report = events
        .iter()
        .find_map(|event| match &event.event {
            SessionEvent::TaskFinished { report, .. } => Some(report.clone()),
            _ => None,
        })
        .expect("task_finished");
    assert!(
        report.contains("Done."),
        "the original text is kept: {report}"
    );
    assert!(
        notices(&events)
            .iter()
            .any(|message| message.contains("re-prompt"))
    );
}

#[tokio::test]
async fn a_missing_block_is_asked_for_twice_then_the_task_finishes_without_one() {
    let (fake, events) = delegate("never doctrine-result/1").await;
    let (ok, result) = finished(&events);
    assert!(ok, "the task still finishes");
    assert!(result.is_none());
    assert_eq!(fake.subagent_calls(), 3, "the brief and two re-prompts");
    assert!(
        notices(&events)
            .iter()
            .any(|message| message.contains("without a valid doctrine-result/1 result"))
    );
}

#[tokio::test]
async fn a_brief_not_naming_the_schema_is_not_pressed_for_a_block() {
    let (fake, events) = delegate("plain").await;
    assert!(finished(&events).1.is_none());
    assert_eq!(fake.subagent_calls(), 1);
    // A block that is there but broken is still asked for again.
    let (fake, events) = delegate("bad plain").await;
    assert!(finished(&events).1.is_none());
    assert_eq!(fake.subagent_calls(), 3);
}
