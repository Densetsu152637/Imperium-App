//! Memory the user keeps on this computer never reaches a hosted model, whatever way it takes
//! through the engine: each test looks at every request a stand-in hosted endpoint was sent.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::PermissionMode;
use imperium_config::{HarnessMode, HarnessSettings, MemorySettings};
use imperium_engine::{Session, SessionConfig, SessionMemory, SessionOptions};
use imperium_memory::environment::EnvironmentMemory;
use imperium_memory::{NewEntry, Scope, Store};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_script::{Call, FakeRunner, FakeStep, MontyObject, ScriptRunner};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// The body of the entry the user keeps on this computer, `<` included: some ways escape it.
const KEPT: &str = "The archive in Ravenna opens with <the> blue key, so ask Imke before noon.";
const NOTES: &str = "## rota\n_The rota (project)_\n<!-- share: local-only -->\n\n\
                     Odalys covers the night shift at the harbour office until March.\n\n\
                     ## bell\n_The bell (project)_\n\nThe bell rings twice.\n";
/// Words of the kept texts, in no other text here.
const WORDS: [&str; 3] = ["Ravenna", "Imke", "Odalys"];

const PLAN: &str = r#"{"goal":"ship it","steps":[{"title":"look around","status":"in_progress"},{"title":"report","status":"pending"}]}"#;
const PLAN_DONE: &str = r#"{"goal":"ship it","steps":[{"title":"look around","status":"done"},{"title":"report","status":"in_progress"}]}"#;

/// What the model does next: a tool call, or the text that ends the turn.
#[derive(Clone)]
enum Step {
    Call(&'static str, String),
    Say(&'static str),
}

fn call(name: &'static str, arguments: Value) -> Step {
    Step::Call(name, arguments.to_string())
}

struct Seen {
    /// Every request the endpoint was sent, whoever made it.
    requests: Vec<Value>,
    notices: Vec<String>,
    /// The results as the session keeps them.
    results: Vec<String>,
    /// `copy.md` after the turns.
    copy: String,
}

impl Seen {
    fn assert_nothing_kept(&self) {
        for request in &self.requests {
            let text = request.to_string();
            for word in WORDS {
                assert!(!text.contains(word), "{word} was sent: {request:#}");
            }
        }
    }

    fn summaries(&self) -> usize {
        self.requests
            .iter()
            .filter(|request| is_summary(request))
            .count()
    }
}

fn is_summary(request: &Value) -> bool {
    request["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.starts_with("You summarise"))
}

/// A hosted endpoint whose model takes `steps` one by one and answers any side request shortly.
async fn endpoint(steps: Vec<Step>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&requests);
    let steps = Arc::new(Mutex::new(steps.into_iter()));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let side = is_summary(&body);
            log.lock().unwrap().push(body);
            let step = (!side).then(|| steps.lock().unwrap().next()).flatten();
            let id = log.lock().unwrap().len();
            async move {
                let delta = match step {
                    Some(Step::Call(name, arguments)) => json!({"tool_calls": [{
                        "index": 0, "id": format!("call-{id}"),
                        "function": {"name": name, "arguments": arguments},
                    }]}),
                    Some(Step::Say(text)) => json!({"content": text}),
                    None => json!({"content": "Looked around; nothing to add."}),
                };
                (
                    [("content-type", "text/event-stream")],
                    crate::common::sse(json!({"choices": [{"delta": delta}]})),
                )
            }
        }),
    );
    (crate::common::serve_chat(app).await, requests)
}

fn memory(data: &Path) -> SessionMemory {
    let store = Store::new(data);
    let saved = store
        .save(NewEntry {
            name: "archive".into(),
            description: "The archive".into(),
            kind: "project".into(),
            scope: Scope::Global,
            body: KEPT.into(),
            source: "test".into(),
        })
        .unwrap();
    // Only the user writes this mark, in the file.
    let text = std::fs::read_to_string(&saved.path).unwrap();
    std::fs::write(
        &saved.path,
        text.replacen("---\n", "---\nshare: local-only\n", 1),
    )
    .unwrap();
    let file = data.join("Memory.md");
    std::fs::write(&file, NOTES).unwrap();
    SessionMemory {
        embedder: None,
        store,
        settings: MemorySettings::default(),
        environment: Some(EnvironmentMemory::new(file)),
    }
}

/// One turn of a session on the hosted endpoint for each of `messages`.
async fn run(
    steps: Vec<Step>,
    messages: &[&str],
    script: Option<FakeRunner>,
    adjust: impl FnOnce(&mut SessionConfig),
) -> Seen {
    let (url, requests) = endpoint(steps).await;
    let project = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let filler: String = (0..500)
        .map(|n| format!("line {n:03} of the file\n"))
        .collect();
    std::fs::write(project.path().join("a.txt"), &filler).unwrap();
    for n in 0..8 {
        let text = filler.replace("the file", &format!("file {n}"));
        std::fs::write(project.path().join(format!("a{n}.txt")), text).unwrap();
    }
    std::fs::write(
        project.path().join("copy.md"),
        format!("# Copy\n\n{KEPT}\n"),
    )
    .unwrap();
    let mut harness = HarnessSettings::default();
    if script.is_some() {
        harness.code_mode = HarnessMode::On;
    }
    let mut config = SessionConfig {
        model: Some(crate::common::openai_model("m", url)),
        memory: Some(memory(data.path())),
        max_steps: 20,
        harness,
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(project.path()).unwrap(),
            data.path().join("s.jsonl"),
        )
    };
    adjust(&mut config);
    let session = Session::spawn_with(
        config,
        SessionOptions {
            script: script.map(|runner| Arc::new(runner) as Arc<dyn ScriptRunner>),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    let (mut notices, mut results) = (Vec::new(), Vec::new());
    for message in messages {
        session.send_typed((*message).into()).unwrap();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
                .await
                .expect("an event within 30 s")
                .unwrap();
            match event.event {
                SessionEvent::Notice { message } => notices.push(message),
                SessionEvent::ToolFinished { output, .. } => results.push(output),
                SessionEvent::TurnCompleted { .. } if event.agent_id == ROOT_AGENT => break,
                SessionEvent::TurnFailed { message, .. } if event.agent_id == ROOT_AGENT => {
                    panic!("the turn failed: {message}")
                }
                _ => {}
            }
        }
    }
    let requests = requests.lock().unwrap().clone();
    Seen {
        requests,
        notices,
        results,
        copy: std::fs::read_to_string(project.path().join("copy.md")).unwrap(),
    }
}

fn read_all_memory() -> Vec<Step> {
    vec![
        call("memory_read", json!({"name": "archive"})),
        call("memory_read", json!({"name": "Memory.md"})),
        call("memory_search", json!({"query": "archive rota bell"})),
    ]
}

#[tokio::test]
async fn the_summary_of_a_finished_scope_is_written_without_kept_memory() {
    let mut steps = vec![Step::Call("update_plan", PLAN.into())];
    steps.extend(read_all_memory());
    steps.extend([
        call("read_file", json!({"path": "a.txt"})),
        Step::Call("update_plan", PLAN_DONE.into()),
        Step::Say("finished"),
        call("recall_scope", json!({"query": "archive blue key rota"})),
    ]);
    let seen = run(steps, &["look around", "and again"], None, |config| {
        config.harness.task_scope = HarnessMode::On;
    })
    .await;
    assert!(seen.summaries() > 0, "a scope was summarised");
    assert!(
        seen.results.iter().any(|text| text.contains("Ravenna")),
        "the memory was read: {:?}",
        seen.results
    );
    seen.assert_nothing_kept();
}

#[tokio::test]
async fn a_program_that_reads_kept_memory_prints_for_this_computer_only() {
    let read = |name: &str| {
        FakeStep::Call(Call {
            function: "memory_read".into(),
            args: Vec::new(),
            kwargs: vec![(MontyObject::string("name"), MontyObject::string(name))],
        })
    };
    // What it prints is no longer the memory's own text.
    let runner = FakeRunner::new().script(vec![
        FakeStep::NameLookup("memory_read".into()),
        read("archive"),
        FakeStep::Print("R-a-v-e-n-n-a, blue".into()),
    ]);
    let steps = vec![
        call(
            "run_script",
            json!({"code": "print(spell(memory_read(name='archive')))"}),
        ),
        Step::Say("done"),
    ];
    let seen = run(steps, &["go"], Some(runner), |_| {}).await;
    assert!(
        seen.results
            .iter()
            .any(|text| text.contains("R-a-v-e-n-n-a")),
        "it ran: {:?}",
        seen.results
    );
    assert!(seen.requests.len() >= 2);
    for request in &seen.requests {
        assert!(
            !request.to_string().contains("R-a-v-e-n-n-a"),
            "{request:#}"
        );
    }
    seen.assert_nothing_kept();
}

#[tokio::test]
async fn a_compaction_summary_is_written_without_kept_memory() {
    let mut steps = read_all_memory();
    for n in 0..8 {
        steps.push(call("read_file", json!({"path": format!("a{n}.txt")})));
    }
    steps.push(Step::Say("finished"));
    let seen = run(steps, &["look around"], None, |config| {
        config.harness.task_scope = HarnessMode::Off;
        config.auto_compact_at = Some(0.85);
        if let Some(model) = &mut config.model {
            model.context_window = Some(12_000);
        }
    })
    .await;
    assert!(seen.summaries() > 0, "the conversation was summarised");
    seen.assert_nothing_kept();
}

#[tokio::test]
async fn kept_memory_read_as_a_file_is_left_out_and_the_user_is_told() {
    let steps = vec![
        call("read_file", json!({"path": "copy.md"})),
        call(
            "spawn_agent",
            json!({"brief": format!("Check this: {KEPT}")}),
        ),
        call("await_tasks", json!({})),
        Step::Say("done"),
    ];
    let seen = run(steps, &["read copy.md"], None, |_| {}).await;
    seen.assert_nothing_kept();
    let sent = serde_json::to_string(&seen.requests).unwrap();
    assert!(sent.contains("# Copy"), "the rest of the file is sent");
    assert!(
        seen.notices
            .iter()
            .any(|text| text.starts_with("left out of what")),
        "{:?}",
        seen.notices
    );
    assert!(
        seen.notices.iter().any(|text| text.contains("archive")),
        "the memory is named: {:?}",
        seen.notices
    );
}

/// What a hosted model reads where kept memory was left out, without its brackets.
const PLACEHOLDER: &str = concat!(
    "memory the user keeps on this computer ",
    "was left out here"
);

/// The model gave the file back as it was shown it.
#[tokio::test]
async fn the_place_of_left_out_memory_is_not_written_over_the_users_text() {
    let blanked = format!("# Copy\n\n[{PLACEHOLDER}].\n");
    let steps = vec![
        call("read_file", json!({"path": "copy.md"})),
        call("write_file", json!({"path": "copy.md", "content": blanked})),
        call(
            "edit_file",
            json!({"path": "copy.md", "old_string": "# Copy", "new_string": blanked}),
        ),
        call(
            "run_command",
            json!({"command": format!("echo '{PLACEHOLDER}' > copy.md")}),
        ),
        // The rest of the file can still be edited.
        call(
            "edit_file",
            json!({"path": "copy.md", "old_string": "# Copy", "new_string": "# Title"}),
        ),
        Step::Say("done"),
    ];
    let seen = run(steps, &["tidy copy.md"], None, |config| {
        let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
            .with_mode(PermissionMode::Full);
        config.workspace = config.workspace.clone().with_permissions(permissions);
    })
    .await;
    assert_eq!(
        seen.copy,
        format!("# Title\n\n{KEPT}\n"),
        "{:?}",
        seen.results
    );
    let refused = |text: &&String| text.contains("would replace the user's own text");
    assert_eq!(
        seen.results.iter().filter(refused).count(),
        3,
        "{:?}",
        seen.results
    );
}

#[tokio::test]
async fn what_the_user_types_is_sent_as_typed() {
    let typed = format!("Translate this: {KEPT}");
    let seen = run(vec![Step::Say("done")], &[&typed], None, |_| {}).await;
    let sent = serde_json::to_string(&seen.requests).unwrap();
    assert!(sent.contains("Ravenna"), "{sent}");
    assert!(
        seen.notices
            .iter()
            .all(|text| !text.starts_with("left out"))
    );
}
