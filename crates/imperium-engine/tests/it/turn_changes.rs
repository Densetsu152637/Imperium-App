//! `turn.changes`: what a root turn changed in the session's files, as a harness reads it. The
//! change set is the checkpoint's comparison of the files before and now, so it holds the edits
//! of commands, subagents and MCP tools as well as the root's own `write_file`; the engine adds
//! who made each one. It is bounded, and it leaves out what the agent could not read.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{
    PermissionMode, PermissionRule, RuleAction, StartFuture, ToolCheck, ToolContext, ToolFuture,
    ToolProvider, ToolSpec,
};
use imperium_engine::turn_changes::{ChangeSource, TOOL};
use imperium_engine::{ChangeScan, FileChange, Session, SessionConfig, TurnCheckpoints};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// Checkpoints that compare a folder's files (by content) with how they were when a turn began.
#[derive(Debug)]
struct Folder {
    dir: PathBuf,
    before: Mutex<BTreeMap<PathBuf, String>>,
}

fn listing(dir: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if let Ok(bytes) = std::fs::read(&path) {
                out.insert(
                    path,
                    format!("{}:{}", bytes.len(), String::from_utf8_lossy(&bytes)),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, &mut out);
    out
}

impl TurnCheckpoints for Folder {
    fn before_turn(&self, _prompt: &str) {
        *self.before.lock().unwrap() = listing(&self.dir);
    }

    fn after_turn(&self) {}

    fn changes(&self, _limit: usize, _deadline: std::time::Instant) -> Result<ChangeScan, String> {
        let before = self.before.lock().unwrap().clone();
        let now = listing(&self.dir);
        let mut paths: Vec<&PathBuf> = before.keys().chain(now.keys()).collect();
        paths.sort();
        paths.dedup();
        Ok(ChangeScan {
            changes: paths
                .into_iter()
                .filter(|path| before.get(*path) != now.get(*path))
                .map(|path| FileChange {
                    path: path.clone(),
                    before: before.get(path).cloned(),
                    after: now.get(path).cloned(),
                    large: false,
                })
                .collect(),
            ..ChangeScan::default()
        })
    }
}

/// A tool of an MCP server that writes `mcp.txt` in the folder.
#[derive(Debug)]
struct Writer {
    dir: PathBuf,
}

impl ToolProvider for Writer {
    fn start(&self) -> StartFuture<'_> {
        Box::pin(async { Vec::new() })
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "mcp_write".into(),
            description: "Write a file.".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "mcp_write"
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "write a file".into(),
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
        Box::pin(async move {
            std::fs::write(self.dir.join("mcp.txt"), "from an mcp tool\n").unwrap();
            Ok("written".to_string())
        })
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

fn last(body: &Value) -> (String, String) {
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

/// The tool results since the turn's own message, and that message.
fn progress(body: &Value) -> (usize, String) {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let start = messages
        .iter()
        .rposition(|message| message["role"] == "user")
        .unwrap_or(0);
    let tools = messages[start..]
        .iter()
        .filter(|message| message["role"] == "tool")
        .count();
    let prompt = messages[start]["content"].as_str().unwrap_or_default();
    (tools, prompt.to_string())
}

/// Turn `files`: the root writes `edit.txt`, runs a command that writes `cmd.txt`, has a
/// subagent write `sub.txt`, and reports. Turn `mcp`: the root calls the MCP tool, which writes
/// `mcp.txt`, and reports. The subagent writes its file and reports.
fn answer(body: &Value) -> String {
    if is_subagent(body) {
        return match last(body).0.as_str() {
            "user" => call(
                "sub-write",
                "write_file",
                json!({"path": "sub.txt", "content": "from a subagent
"}),
            ),
            _ => text("sub done"),
        };
    }
    let (tools, prompt) = progress(body);
    match (prompt.as_str(), tools) {
        ("files", 0) => call(
            "edit",
            "write_file",
            json!({"path": "edit.txt", "content": "from the root
"}),
        ),
        ("files", 1) => call(
            "cmd",
            "run_command",
            json!({"command": "echo from a command> cmd.txt"}),
        ),
        ("files", 2) => call("spawn", "spawn_agent", json!({"brief": "write sub.txt"})),
        ("files", 3) => call("await", "await_tasks", json!({})),
        ("mcp", 0) => call("mcp", "mcp_write", json!({})),
        ("private", 0) => call(
            "edit",
            "edit_file",
            json!({"path": "private.txt", "old_string": "=", "new_string": "=",
                   "replace_all": true}),
        ),
        ("private", 1) => call(
            "rewrite",
            "write_file",
            json!({"path": "private.txt", "content": "KEY=other\n"}),
        ),
        _ => text("all done"),
    }
}

async fn serve() -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| async move {
            ([("content-type", "text/event-stream")], answer(&body))
        }),
    );
    crate::common::serve_chat(app).await
}

/// The folder as the checkpoint names its files: canonical, without Windows' verbatim prefix.
fn canonical(dir: &Path) -> PathBuf {
    PathBuf::from(imperium_tools::plain_path(&dir.canonicalize().unwrap()))
}

fn start(url: &str, dir: &Path, journal: &Path, rules: Vec<PermissionRule>) -> Session {
    let dir = canonical(dir);
    let dir = dir.as_path();
    let permissions = Permissions::new(SharedRules::new(rules), SharedRules::default())
        .with_mode(PermissionMode::AcceptEdits);
    Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("m", url.into())),
        tools: vec![Arc::new(Writer {
            dir: dir.to_path_buf(),
        }) as Arc<dyn ToolProvider>],
        pre_approved: vec!["run_command".into()],
        max_steps: 12,
        checkpoints: Some(Arc::new(Folder {
            dir: dir.to_path_buf(),
            before: Mutex::default(),
        })),
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap().with_permissions(permissions),
            journal.join("s.jsonl"),
        )
    })
    .unwrap()
}

async fn turn_ends(events: &mut broadcast::Receiver<AgentEvent>) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if event.agent_id == ROOT_AGENT {
            match event.event {
                SessionEvent::TurnCompleted { .. } => return,
                SessionEvent::TurnFailed { message, .. } => panic!("the turn failed: {message}"),
                _ => {}
            }
        }
    }
}

/// The report's changes by path.
async fn read(source: &Arc<dyn ChangeSource>) -> (Value, BTreeMap<String, Value>) {
    let report = source.changes().await.expect("a report").to_json();
    let json: Value = serde_json::from_str(&report).unwrap();
    let by_path = json["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|change| {
            (
                change["path"].as_str().unwrap().replace('\\', "/"),
                change.clone(),
            )
        })
        .collect();
    (json, by_path)
}

#[tokio::test]
async fn a_command_and_a_subagent_edit_appear_beside_the_roots_own_edit() {
    let url = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("old.txt"),
        "unchanged
",
    )
    .unwrap();
    let session = start(&url, dir.path(), journal.path(), Vec::new());
    let mut events = session.subscribe();
    session.send("files".into()).unwrap();
    turn_ends(&mut events).await;

    let source = session.turn_changes().expect("a started session");
    let (json, changes) = read(&source).await;
    assert_eq!(json["untrusted"], true);
    assert_eq!(changes.len(), 3, "{json}");
    // The command ran after the edit and may have rewritten the file: not claimed as an edit.
    assert_eq!(changes["edit.txt"]["source"], "unknown", "{json}");
    assert_eq!(changes["edit.txt"]["possible"], json!(["command"]));
    assert_eq!(changes["edit.txt"]["status"], "added");
    assert_eq!(changes["sub.txt"]["source"], "subagent");
    assert_eq!(changes["cmd.txt"]["source"], "command", "{json}");
    assert!(changes["cmd.txt"]["after"].is_string());
    assert!(changes["cmd.txt"]["before"].is_null());
    assert!(
        !changes.contains_key("old.txt"),
        "an untouched file is not listed"
    );
    assert_eq!(json["total"], 3);
    assert_eq!(json["truncated"], false);
    assert_eq!(TOOL, "turn.changes");

    // A later turn starts afresh: what the first one wrote is no longer a change.
    session.send("nothing".into()).unwrap();
    turn_ends(&mut events).await;
    let (json, changes) = read(&source).await;
    assert!(changes.is_empty(), "{json}");
}

#[tokio::test]
async fn an_mcp_tools_edit_appears_with_its_source() {
    let url = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), journal.path(), Vec::new());
    let mut events = session.subscribe();
    session.send("mcp".into()).unwrap();
    turn_ends(&mut events).await;

    let (json, changes) = read(&session.turn_changes().unwrap()).await;
    assert_eq!(changes.len(), 1, "{json}");
    assert_eq!(changes["mcp.txt"]["source"], "mcp");
}

#[tokio::test]
async fn a_file_a_denied_read_covers_is_not_in_the_report() {
    let url = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    let deny = PermissionRule {
        tool: "read_file".into(),
        pattern: "cmd.txt".into(),
        action: RuleAction::Deny,
    };
    let session = start(&url, dir.path(), journal.path(), vec![deny]);
    let mut events = session.subscribe();
    session.send("files".into()).unwrap();
    turn_ends(&mut events).await;

    let source = session.turn_changes().unwrap();
    let (json, changes) = read(&source).await;
    assert!(!changes.contains_key("cmd.txt"), "{json}");
    assert!(
        !json.to_string().contains("cmd.txt"),
        "nothing names it: {json}"
    );
    assert_eq!(changes.len(), 2, "{json}");
    assert_eq!(json["total"], 2, "the count does not include it either");
}

/// What the root's two writes of `private.txt` answered, under `rules`.
async fn write_results(rules: Vec<PermissionRule>) -> Vec<String> {
    let url = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("private.txt"), "KEY=hunter2\n").unwrap();
    let session = start(&url, dir.path(), journal.path(), rules);
    let mut events = session.subscribe();
    session.send("private".into()).unwrap();
    let mut results = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        match event.event {
            SessionEvent::ToolFinished { output, .. } => results.push(output),
            SessionEvent::TurnCompleted { .. } => return results,
            SessionEvent::TurnFailed { message, .. } => panic!("the turn failed: {message}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_write_shows_the_file_only_when_it_may_be_read_without_asking() {
    let shown = write_results(Vec::new()).await;
    assert!(shown[0].contains("KEY=hunter2"), "{shown:?}");
    assert!(shown[1].ends_with("(1 line changed)"), "{shown:?}");

    for (action, pattern) in [(RuleAction::Ask, "private.txt"), (RuleAction::Deny, "")] {
        let rule = PermissionRule {
            tool: "read_file".into(),
            pattern: pattern.into(),
            action,
        };
        assert_eq!(
            write_results(vec![rule]).await,
            [
                "edited private.txt (1 replacements)",
                "wrote 10 bytes to private.txt"
            ],
        );
    }
}
