//! Instruction files met while exploring: an agent whose file tools touch a nested directory
//! gets the `AGENTS.md` and `CLAUDE.md` files of that directory and its parents, once each,
//! outermost first. Nothing is loaded when the workflow is turned off.

use crate::common::sse;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{PermissionRule, RuleAction};
use imperium_config::Enforce;
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use imperium_workflow::ContextIndex;
use serde_json::{Value, json};

fn call(id: usize, name: &str, arguments: Value) -> String {
    sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":format!("call{id}"),
        "function":{"name":name,"arguments":arguments.to_string()}}]}}]}),
    )
}

/// A model that explores `pkg/deep`, reads a file there, lists the parent, then answers; it
/// keeps the last request it was sent.
type Script = Vec<(&'static str, Value)>;

fn default_script() -> Script {
    vec![
        ("list_dir", json!({"path": "pkg/deep"})),
        ("read_file", json!({"path": "pkg/deep/notes.txt"})),
        ("list_dir", json!({"path": "pkg"})),
    ]
}

async fn explorer(last: Arc<Mutex<Option<Value>>>, script: Script) -> String {
    let steps = Arc::new(AtomicUsize::new(0));
    let script = Arc::new(script);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let steps = Arc::clone(&steps);
            let last = Arc::clone(&last);
            let script = Arc::clone(&script);
            async move {
                *last.lock().unwrap() = Some(body);
                let step = steps.fetch_add(1, Ordering::SeqCst);
                let body = match script.get(step) {
                    Some((name, arguments)) => call(step, name, arguments.clone()),
                    None => sse(json!({"choices":[{"delta":{"content":"done"}}]})),
                };
                ([("content-type", "text/event-stream")], body)
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn model(url: &str) -> ResolvedModel {
    ResolvedModel {
        spec: "cloud:root".into(),
        endpoint: Endpoint {
            base_url: url.into(),
            api_key: None,
        },
        model: "root".into(),
        pricing: None,
        local: false,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    }
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("pkg/deep")).unwrap();
    std::fs::write(root.join("AGENTS.md"), "Project rules.\n").unwrap();
    std::fs::write(root.join("pkg/AGENTS.md"), "Package rules.\n").unwrap();
    std::fs::write(
        root.join("pkg/CLAUDE.md"),
        "@AGENTS.md\nPackage Claude rules.\n",
    )
    .unwrap();
    std::fs::write(root.join("pkg/deep/AGENTS.md"), "Deep rules.\n").unwrap();
    std::fs::write(root.join("pkg/deep/CLAUDE.md"), "Deep Claude rules.\n").unwrap();
    std::fs::write(root.join("pkg/deep/notes.txt"), "notes\n").unwrap();
    dir
}

/// Runs the explorer in `project` and returns the last request it saw and the references the
/// session reported loading.
async fn explore(project: &tempfile::TempDir, workflow: bool) -> (Value, Vec<Vec<String>>) {
    let workspace = Workspace::new(project.path()).unwrap();
    explore_with(project, workspace, workflow, default_script()).await
}

async fn explore_with(
    project: &tempfile::TempDir,
    workspace: Workspace,
    workflow: bool,
    script: Script,
) -> (Value, Vec<Vec<String>>) {
    let last = Arc::new(Mutex::new(None));
    let url = explorer(Arc::clone(&last), script).await;
    let context = workflow.then(|| Arc::new(ContextIndex::new(Vec::new(), project.path())));
    let session = Session::spawn(SessionConfig {
        model: Some(model(&url)),
        context,
        enforce: Enforce::Off,
        max_steps: 8,
        ..crate::common::session_config(
            "instructions".into(),
            workspace,
            project.path().join(".journal.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("Look around pkg/deep".into()).unwrap();
    let mut loaded = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        match event.event {
            SessionEvent::ContextLoaded { references } => loaded.push(references),
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    let request = last.lock().unwrap().take().unwrap();
    (request, loaded)
}

/// The text of every user message in `request`.
fn user_messages(request: &Value) -> Vec<String> {
    request["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn exploring_a_nested_directory_loads_its_instruction_files_and_its_parents_once() {
    let dir = project();
    let (request, loaded) = explore(&dir, true).await;
    let users = user_messages(&request);
    let instructions: Vec<&String> = users
        .iter()
        .filter(|text| text.starts_with("<workflow-instructions>"))
        .collect();
    // One message for the first touch; the later reads and the parent listing add nothing.
    assert_eq!(instructions.len(), 1, "{users:#?}");
    let text = instructions[0];
    let position = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle} missing from {text}"))
    };
    let order = [
        "pkg/AGENTS.md\"",
        "pkg/CLAUDE.md\"",
        "pkg/deep/AGENTS.md\"",
        "pkg/deep/CLAUDE.md\"",
    ]
    .map(position);
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "outermost first, nearest last: {order:?}"
    );
    for rule in ["Package rules.", "Deep rules.", "Deep Claude rules."] {
        assert_eq!(text.matches(rule).count(), 1, "{rule} once");
    }
    // The project folder's own files are the manifest's to serve, not served again here.
    assert!(!text.contains("Project rules."));
    // pkg/CLAUDE.md imports AGENTS.md, which was served just before it: not repeated.
    assert!(text.contains("Package Claude rules."));
    assert!(!text.contains("<imported-file"));
    // The journal records them, once each.
    let references: Vec<&String> = loaded.iter().flatten().collect();
    assert_eq!(references.len(), 4, "{references:?}");
    assert!(
        references
            .iter()
            .all(|reference| reference.starts_with("instructions:"))
    );
}

#[tokio::test]
async fn nothing_is_loaded_when_the_workflow_is_off() {
    let dir = project();
    let (request, loaded) = explore(&dir, false).await;
    assert!(
        user_messages(&request)
            .iter()
            .all(|text| !text.contains("<workflow-instructions>"))
    );
    assert!(loaded.is_empty());
}

#[tokio::test]
async fn denied_or_failed_calls_load_nothing() {
    let dir = project();
    std::fs::create_dir_all(dir.path().join("denied")).unwrap();
    std::fs::create_dir_all(dir.path().join("empty")).unwrap();
    std::fs::write(dir.path().join("denied/AGENTS.md"), "Denied rules.\n").unwrap();
    std::fs::write(dir.path().join("denied/secret.txt"), "s\n").unwrap();
    std::fs::write(dir.path().join("empty/AGENTS.md"), "Empty rules.\n").unwrap();
    let deny = PermissionRule {
        tool: "read_file".into(),
        pattern: "denied/**".into(),
        action: RuleAction::Deny,
    };
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(Permissions::new(
            SharedRules::new(vec![deny]),
            SharedRules::new(Vec::new()),
        ));
    let script = vec![
        ("read_file", json!({"path": "denied/secret.txt"})),
        ("read_file", json!({"path": "empty/missing.txt"})),
    ];
    let (request, loaded) = explore_with(&dir, workspace, true, script).await;
    let all = user_messages(&request).join("\n");
    assert!(
        !all.contains("Denied rules.") && !all.contains("Empty rules."),
        "{all}"
    );
    assert!(loaded.is_empty());
}

#[tokio::test]
async fn a_symlinked_instruction_file_leading_outside_is_not_loaded() {
    let dir = project();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.md"), "Outside secret.\n").unwrap();
    std::fs::create_dir_all(dir.path().join("linked")).unwrap();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(
        outside.path().join("secret.md"),
        dir.path().join("linked/AGENTS.md"),
    );
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(
        outside.path().join("secret.md"),
        dir.path().join("linked/AGENTS.md"),
    );
    if let Err(error) = made {
        eprintln!("SKIPPED: symbolic links cannot be created here: {error}");
        return;
    }
    // A legitimate sibling in the same directory is the positive control.
    std::fs::write(dir.path().join("linked/CLAUDE.md"), "Sibling rules.\n").unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    let script = vec![("list_dir", json!({"path": "linked"}))];
    let (request, _) = explore_with(&dir, workspace, true, script).await;
    let all = user_messages(&request).join("\n");
    assert!(all.contains("Sibling rules."), "{all}");
    assert!(!all.contains("Outside secret."));
}

#[tokio::test]
async fn a_non_utf8_instruction_file_is_skipped_without_a_note() {
    let dir = project();
    std::fs::create_dir_all(dir.path().join("binary")).unwrap();
    std::fs::write(
        dir.path().join("binary/AGENTS.md"),
        [0xff, 0xfe, 0x80, 0x00],
    )
    .unwrap();
    // A legitimate sibling in the same directory is the positive control.
    std::fs::write(dir.path().join("binary/CLAUDE.md"), "Sibling rules.\n").unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    let script = vec![("list_dir", json!({"path": "binary"}))];
    let (request, loaded) = explore_with(&dir, workspace, true, script).await;
    let all = user_messages(&request).join("\n");
    assert!(all.contains("Sibling rules."), "{all}");
    assert!(!all.contains("binary/AGENTS.md"), "skipped: {all}");
    assert!(!all.contains("not loaded"), "and no note: {all}");
    assert!(
        loaded
            .iter()
            .flatten()
            .all(|reference| !reference.contains("AGENTS.md")),
        "{loaded:?}"
    );
}

#[tokio::test]
async fn a_worktree_root_file_is_skipped_only_when_the_manifest_serves_the_same_text() {
    // The project (what the manifest serves) and a worktree session rooted elsewhere.
    let project = tempfile::tempdir().unwrap();
    let worktree = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("AGENTS.md"), "Project rules.\n").unwrap();
    std::fs::write(project.path().join("CLAUDE.md"), "Same text.\n").unwrap();
    std::fs::write(worktree.path().join("AGENTS.md"), "Worktree rules.\n").unwrap();
    std::fs::write(worktree.path().join("CLAUDE.md"), "Same text.\n").unwrap();
    let workspace = Workspace::new(worktree.path()).unwrap();
    let script = vec![("list_dir", json!({"path": "."}))];
    let (request, _) = explore_with(&project, workspace, true, script).await;
    let all = user_messages(&request).join("\n");
    assert!(all.contains("<instruction-file"), "{all}");
    assert!(all.contains("Worktree rules."));
    assert_eq!(
        all.matches("Same text.").count(),
        0,
        "identical: served already"
    );
}
