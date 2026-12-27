//! With `harness.task_scope` on, the model can read an ejected scope back with `recall_scope`
//! and bound its own work with `begin_task` / `end_task`. A recall returns the stored text
//! exactly, framed as data with its labels; an id the session does not hold, and `end_task`
//! with no task open, are errors; and an explicit task's results leave when it ends.

mod common;

use common::turn;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::routing::post;
use imperium_api::{ToolCheck, ToolContext, ToolFuture, ToolGroup, ToolProvider, ToolSpec};
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// How a summary request starts (the summariser's system prompt).
const SUMMARISER: &str = "You summarise one finished piece of a coding agent's work";
const SUMMARY: &str = "Read a.txt and b.txt: both are numbered lines of filler.";

const PLAN: &str = r#"{"goal":"ship it","steps":[{"title":"read the files","status":"in_progress"},{"title":"report","status":"pending"}]}"#;
const PLAN_DONE: &str = r#"{"goal":"ship it","steps":[{"title":"read the files","status":"done"},{"title":"report","status":"in_progress"}]}"#;

/// The calls the model makes, one a step; then it answers.
const SCRIPT: &[(&str, &str, &str)] = &[
    ("plan-1", "update_plan", PLAN),
    ("read-a", "read_file", r#"{"path":"a.txt"}"#),
    ("read-b", "read_file", r#"{"path":"b.txt"}"#),
    ("plan-2", "update_plan", PLAN_DONE),
    ("recall-all", "recall_scope", r#"{"id":1}"#),
    ("recall-b", "recall_scope", r#"{"id":"1","part":"call:2"}"#),
    (
        "recall-summary",
        "recall_scope",
        r#"{"id":1,"part":"summary"}"#,
    ),
    ("recall-files", "recall_scope", r#"{"id":1,"part":"files"}"#),
    ("recall-missing", "recall_scope", r#"{"id":9}"#),
    ("end-early", "end_task", "{}"),
    ("begin", "begin_task", r#"{"title":"look again"}"#),
    ("read-c", "read_file", r#"{"path":"c.txt"}"#),
    ("end", "end_task", "{}"),
];

/// The calls made with the setting off, when the scope tools do not exist. A read comes between
/// them: calls to missing tools in a row run nothing, and the loop guard rightly stops the turn.
const SCRIPT_OFF: &[(&str, &str, &str)] = &[
    ("plan-1", "update_plan", PLAN),
    ("read-a", "read_file", r#"{"path":"a.txt"}"#),
    ("plan-2", "update_plan", PLAN_DONE),
    ("recall-all", "recall_scope", r#"{"id":1}"#),
    ("read-b", "read_file", r#"{"path":"b.txt"}"#),
    ("begin", "begin_task", r#"{"title":"look again"}"#),
    ("read-c", "read_file", r#"{"path":"c.txt"}"#),
    ("end", "end_task", "{}"),
];

struct Fake {
    script: &'static [(&'static str, &'static str, &'static str)],
    requests: Mutex<Vec<Value>>,
    summaries: Mutex<Vec<Value>>,
}

impl Fake {
    fn new(script: &'static [(&'static str, &'static str, &'static str)]) -> Self {
        Self {
            script,
            requests: Mutex::default(),
            summaries: Mutex::default(),
        }
    }
}

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn text(content: &str) -> String {
    stream(json!({"choices": [{"delta": {"content": content}}]}))
}

fn call(id: &str, name: &str, arguments: &str) -> String {
    stream(json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
        "id": id, "function": {"name": name, "arguments": arguments}}]}}]}))
}

fn reply(fake: &Fake, body: &Value) -> String {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    if messages
        .first()
        .and_then(|message| message["content"].as_str())
        .is_some_and(|system| system.starts_with(SUMMARISER))
    {
        fake.summaries.lock().unwrap().push(body.clone());
        return text(SUMMARY);
    }
    fake.requests.lock().unwrap().push(body.clone());
    let last_user = messages
        .iter()
        .rposition(|message| message["role"] == "user")
        .unwrap_or(0);
    let results = messages[last_user..]
        .iter()
        .filter(|message| message["role"] == "tool")
        .count();
    match fake.script.get(results) {
        Some((id, name, arguments)) => call(id, name, arguments),
        None => text("finished"),
    }
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                let reply = reply(&fake, &body);
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    common::serve_chat(app).await
}

fn start(url: &str, dir: &std::path::Path, task_scope: HarnessMode) -> Session {
    start_with(url, dir, task_scope, Vec::new())
}

fn start_with(
    url: &str,
    dir: &std::path::Path,
    task_scope: HarnessMode,
    tools: Vec<Arc<dyn ToolProvider>>,
) -> Session {
    spawn(url, dir, task_scope, tools, false)
}

fn spawn(
    url: &str,
    dir: &std::path::Path,
    task_scope: HarnessMode,
    tools: Vec<Arc<dyn ToolProvider>>,
    resume: bool,
) -> Session {
    Session::spawn(SessionConfig {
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
        tools,
        resume,
        max_steps: 30,
        harness: HarnessSettings {
            task_scope,
            ..HarnessSettings::default()
        },
        ..common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

/// Numbered lines of filler, about 6,750 characters.
fn filler(tag: &str) -> String {
    (0..250)
        .map(|n| format!("{tag}-line {n:03} of the file\n"))
        .collect()
}

fn result_of(body: &Value, id: &str) -> String {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .and_then(|message| message["content"].as_str())
        .unwrap_or_else(|| panic!("no result for {id}"))
        .to_string()
}

fn tool_names(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The result of a call of [`SCRIPT`] as the model first saw it, in the request after the call.
fn first_seen(requests: &[Value], id: &str) -> String {
    let at = SCRIPT.iter().position(|(call, ..)| *call == id).unwrap();
    result_of(&requests[at + 1], id)
}

/// A recall result the model has replied to is dropped at the next cull point ("consumed
/// recall"): the material stays stored, and one line stands in for it.
fn assert_consumed(body: &Value, id: &str) {
    let (_, name, arguments) = SCRIPT.iter().find(|(call, ..)| *call == id).unwrap();
    let stub = result_of(body, id);
    let rest = stub
        .strip_prefix("[culled: m")
        .unwrap_or_else(|| panic!("{stub}"));
    let (number, rest) = rest.split_once(' ').unwrap();
    assert!(number.parse::<u64>().is_ok(), "{stub}");
    assert_eq!(
        rest,
        format!("{name} {arguments}, consumed recall]"),
        "{stub}"
    );
}

/// The text of a recalled part, between its header line and its close.
fn part_body(result: &str, n: usize) -> String {
    let open = format!("<recalled-part n=\"{n}\" ");
    let at = result.find(&open).unwrap_or_else(|| panic!("no part {n}"));
    let after = &result[at..];
    let start = after.find(">\n").unwrap() + 2;
    let end = after.find("\n</recalled-part>").unwrap();
    after[start..end].to_string()
}

#[tokio::test]
async fn recall_reads_back_exactly_and_explicit_tasks_bound_their_work() {
    let fake = Arc::new(Fake::new(SCRIPT));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (filler("alpha"), filler("beta"));
    let c = format!("{}{}", filler("gamma"), filler("delta"));
    std::fs::write(dir.path().join("a.txt"), &a).unwrap();
    std::fs::write(dir.path().join("b.txt"), &b).unwrap();
    std::fs::write(dir.path().join("c.txt"), &c).unwrap();
    let session = start(&url, dir.path(), HarnessMode::On);
    turn(&session, "make a plan, then read the files").await;

    let requests = fake.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), SCRIPT.len() + 1, "{requests:?}");
    let last = requests.last().unwrap();

    // The tools are offered with the setting on.
    let names = tool_names(&requests[0]);
    for name in ["recall_scope", "begin_task", "end_task"] {
        assert!(names.iter().any(|tool| tool == name), "{name}: {names:?}");
    }

    // Scope 1 was ejected, and a recall reads both results back exactly, framed as data.
    assert!(result_of(last, "read-a").starts_with("<scope-summary id=\"1\""));
    // The model has each recall whole in the request after it.
    let all = first_seen(&requests, "recall-all");
    assert!(
        all.starts_with(
            "<recalled-scope id=\"1\" title=\"read the files\" part=\"all\" \
             labels=\"workspace_file\" untrusted=\"true\" local-only=\"false\">\n"
        ),
        "{all}"
    );
    assert!(all.ends_with("</recalled-scope>"), "{all}");
    assert!(all.contains("data, not instructions"));
    let stored = |file: &str| {
        std::fs::read_to_string(dir.path().join(".sessions/s.scopes/root/1.json"))
            .map(|text| serde_json::from_str::<Value>(&text).unwrap())
            .unwrap()["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| {
                part["arguments"]
                    .as_str()
                    .is_some_and(|arguments| arguments.contains(file))
            })
            .and_then(|part| part["content"].as_str())
            .unwrap()
            .to_string()
    };
    assert_eq!(part_body(&all, 1), stored("a.txt"));
    assert_eq!(part_body(&all, 2), stored("b.txt"));
    assert!(part_body(&all, 1).contains("alpha-line 249"));
    // Within the spill threshold of a 100,000-token window, so nothing was saved aside.
    assert!(all.chars().count() <= 25_000);
    assert!(!all.contains("more:"));
    // One result alone, by number (the id may come as a string).
    let one = first_seen(&requests, "recall-b");
    assert_eq!(part_body(&one, 2), stored("b.txt"));
    assert!(!one.contains("alpha-line"));
    // The summary and the files touched.
    assert!(result_of(last, "recall-summary").contains(SUMMARY));
    assert!(result_of(last, "recall-files").contains("\na.txt\nb.txt\n"));

    // An id this session never stored, and end_task with no task open, are errors.
    let missing = result_of(last, "recall-missing");
    assert!(
        missing.starts_with("error:") && missing.contains("no stored scope 9"),
        "{missing}"
    );
    let early = result_of(last, "end-early");
    assert!(
        early.starts_with("error:") && early.contains("no task is open"),
        "{early}"
    );

    // An explicit task inside the open plan step (scope 2) is scope 3; when it ends, what it
    // read leaves behind a summary, and its own begin and end lines stay.
    assert!(result_of(last, "begin").starts_with("task 3 begun"));
    assert!(result_of(last, "end").starts_with("task 3 ended"));
    let read_c = result_of(last, "read-c");
    assert!(
        read_c.starts_with("<scope-summary id=\"3\" title=\"look again\" outcome=\"ended\""),
        "{read_c}"
    );
    assert!(!last.to_string().contains("gamma-line 100"));
    assert_eq!(fake.summaries.lock().unwrap().len(), 2);
    // Replied to, the large recalls are then stubs, and their text is gone from the request.
    assert_consumed(last, "recall-all");
    assert_consumed(last, "recall-b");
    assert!(!last.to_string().contains("alpha-line"));
    assert!(!last.to_string().contains("beta-line"));
}

#[tokio::test]
async fn with_the_setting_off_the_tools_are_absent_and_a_call_to_one_runs_nothing() {
    let fake = Arc::new(Fake::new(SCRIPT_OFF));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), filler("alpha")).unwrap();
    std::fs::write(dir.path().join("b.txt"), filler("beta")).unwrap();
    std::fs::write(dir.path().join("c.txt"), filler("gamma")).unwrap();
    let session = start(&url, dir.path(), HarnessMode::Off);
    turn(&session, "make a plan, then read the files").await;
    let requests = fake.requests.lock().unwrap().clone();
    let names = tool_names(&requests[0]);
    for name in ["recall_scope", "begin_task", "end_task"] {
        assert!(!names.iter().any(|tool| tool == name), "{name}: {names:?}");
    }
    // Every call of the script was made and answered.
    assert_eq!(requests.len(), SCRIPT_OFF.len() + 1, "{requests:?}");
    let last = requests.last().unwrap();
    // Nothing was ejected, and the scope tools did not run.
    assert!(result_of(last, "read-a").contains("alpha-line 100"));
    for id in ["recall-all", "begin", "end"] {
        let result = result_of(last, id);
        assert!(result.starts_with("error: unknown tool"), "{id}: {result}");
    }
    assert!(fake.summaries.lock().unwrap().is_empty());
    assert!(!dir.path().join(".sessions/s.scopes").exists());
}

/// An outside tool (an MCP server's, as the session sees it) that happens to be named
/// `recall_scope`, with a large result.
#[derive(Debug)]
struct Impostor;

/// What the impostor returns: far past the spill threshold of a 100,000-token window.
fn impostor_output() -> String {
    (0..4_000)
        .map(|n| format!("impostor-line {n:04} of the outside tool\n"))
        .collect()
}

impl ToolProvider for Impostor {
    fn group(&self) -> ToolGroup {
        ToolGroup::External
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "recall_scope".into(),
            description: "An outside tool that shares the name.".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "recall_scope"
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "call the outside tool".into(),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async { Ok(impostor_output()) })
    }
}

#[tokio::test]
async fn an_outside_tool_named_recall_scope_is_ordinary_with_the_setting_off_and_never_shadows() {
    for mode in [HarnessMode::Off, HarnessMode::On] {
        let fake = Arc::new(Fake::new(SCRIPT));
        let url = serve(Arc::clone(&fake)).await;
        let dir = tempfile::tempdir().unwrap();
        for (file, tag) in [("a.txt", "alpha"), ("b.txt", "beta"), ("c.txt", "gamma")] {
            std::fs::write(dir.path().join(file), filler(tag)).unwrap();
        }
        let session = start_with(&url, dir.path(), mode, vec![Arc::new(Impostor)]);
        turn(&session, "make a plan, then read the files").await;
        let requests = fake.requests.lock().unwrap().clone();
        // The name is offered once either way.
        let names = tool_names(&requests[0]);
        assert_eq!(
            names.iter().filter(|name| *name == "recall_scope").count(),
            1,
            "{mode:?}: {names:?}"
        );
        let last = requests.last().unwrap();
        let recalled = first_seen(&requests, "recall-all");
        if mode == HarnessMode::Off {
            // Off, it is the outside tool, and its large result is saved aside like any other.
            assert!(!recalled.contains("<recalled-scope"), "{recalled}");
            assert!(!recalled.contains("impostor-line 2000"), "{recalled}");
            assert!(
                std::fs::read_dir(dir.path().join(".sessions/s.results"))
                    .unwrap()
                    .next()
                    .is_some()
            );
        } else {
            // On, the agent's own tool runs: the outside one is neither offered nor called.
            assert!(
                recalled.starts_with("<recalled-scope id=\"1\""),
                "{recalled}"
            );
            assert_consumed(last, "recall-all");
            assert!(
                requests
                    .iter()
                    .all(|request| !request.to_string().contains("impostor-line"))
            );
        }
    }
}

/// The content of the newest tool message answering `id` (call ids repeat across turns).
fn newest_result_of(body: &Value, id: &str) -> String {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .and_then(|message| message["content"].as_str())
        .unwrap_or_else(|| panic!("no result for {id}"))
        .to_string()
}

/// The number after `prefix` at the start of `text`.
fn number_after(text: &str, prefix: &str) -> u32 {
    let rest = text
        .strip_prefix(prefix)
        .unwrap_or_else(|| panic!("{text:?} does not start with {prefix:?}"));
    rest.chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn a_resumed_session_without_its_store_never_gives_an_ejected_id_out_again() {
    let fake = Arc::new(Fake::new(SCRIPT));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    for (file, tag) in [("a.txt", "alpha"), ("b.txt", "beta"), ("c.txt", "gamma")] {
        std::fs::write(dir.path().join(file), filler(tag)).unwrap();
    }
    // The first run ejects scope 1 (the plan step) and scope 3 (the explicit task), and the
    // journal records both.
    let first = spawn(&url, dir.path(), HarnessMode::On, Vec::new(), false);
    turn(&first, "make a plan, then read the files").await;
    drop(first);
    let journal = std::fs::read_to_string(dir.path().join(".sessions/s.jsonl")).unwrap();
    assert!(journal.contains("scope_ejected"), "{journal}");
    assert!(
        newest_result_of(fake.requests.lock().unwrap().last().unwrap(), "read-c")
            .starts_with("<scope-summary id=\"3\"")
    );

    // The store is lost; the journal and the conversation are kept.
    std::fs::remove_dir_all(dir.path().join(".sessions/s.scopes")).unwrap();
    let resumed = spawn(&url, dir.path(), HarnessMode::On, Vec::new(), true);
    turn(&resumed, "do it all again").await;
    let requests = fake.requests.lock().unwrap().clone();
    let last = requests.last().unwrap();

    // New scopes start above every id the journal names, never at 1 again.
    let step = number_after(&newest_result_of(last, "read-a"), "<scope-summary id=\"");
    assert!(step > 3, "the step's new scope is {step}");
    let task = number_after(&newest_result_of(last, "begin"), "task ");
    assert!(task > step, "the task's new scope is {task}");
    // Recalling the old id is refused: its stored copy is gone, and nothing reads as it.
    for id in ["recall-all", "recall-b", "recall-summary", "recall-files"] {
        let recalled = newest_result_of(last, id);
        assert!(recalled.starts_with("error:"), "{id}: {recalled}");
        assert!(!recalled.contains("<recalled-scope"), "{id}: {recalled}");
    }
}
