//! Task scopes where the caller has less authority than whoever filled them. A harness frame
//! narrower than the session (its folders, rules, mode or tool set) cannot recall what the
//! session read outside it, and a turn woken by review comments begins and ends no task.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::PermissionMode;
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::ratio::{
    Harness, HarnessTurn, HarnessWatch, Keys, MemoryJournal, Program, compile,
};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

/// How a summary request starts (the summariser's system prompt).
const SUMMARISER: &str = "You summarise one finished piece of a coding agent's work";

/// One reply of the model: a call (tool, arguments), or `None` for a final answer.
type Step = Option<(&'static str, Value)>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A model that answers with the next of `steps`, and a summary request with a summary.
async fn serve(steps: Vec<Step>) -> String {
    let steps = Arc::new(steps);
    let next = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let (steps, next) = (Arc::clone(&steps), Arc::clone(&next));
            async move {
                let summary = body["messages"][0]["content"]
                    .as_str()
                    .is_some_and(|system| system.starts_with(SUMMARISER));
                let delta = if summary {
                    json!({"content": "Read a file."})
                } else {
                    let n = next.fetch_add(1, Ordering::SeqCst);
                    match steps.get(n).cloned().flatten() {
                        Some((name, arguments)) => json!({"tool_calls": [{"index": 0,
                            "id": format!("call-{n}"), "function": {"name": name,
                                "arguments": arguments.to_string()}}]}),
                        None => json!({"content": "done"}),
                    }
                };
                let chunk = json!({"choices": [{"delta": delta}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn canonical(dir: &Path) -> PathBuf {
    PathBuf::from(imperium_tools::plain_path(&dir.canonicalize().unwrap()))
}

/// A session in full mode with task scopes on, on the native loop.
fn start(url: String, root: &Path, journal: &Path) -> Session {
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
        .with_mode(PermissionMode::Full);
    Session::spawn_with(
        SessionConfig {
            model: Some(ResolvedModel {
                spec: "fake:m".into(),
                endpoint: Endpoint {
                    base_url: url,
                    api_key: None,
                },
                model: "m".into(),
                pricing: None,
                local: false,
                context_window: Some(100_000),
                kind: "openai".into(),
                reasoning: None,
            }),
            max_steps: 20,
            harness: HarnessSettings {
                task_scope: HarnessMode::On,
                ..HarnessSettings::default()
            },
            ..crate::common::session_config(
                "s".into(),
                Workspace::new(root).unwrap().with_permissions(permissions),
                journal.join("s.jsonl"),
            )
        },
        SessionOptions::default(),
    )
    .unwrap()
}

/// Runs one turn and returns its tool results, as (ok, output). Nothing in it may ask.
async fn turn(session: &Session, text: &str) -> Vec<(bool, String)> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut results = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        match event.event {
            SessionEvent::ToolFinished { ok, output, .. } => results.push((ok, output)),
            SessionEvent::TurnCompleted { .. } => return results,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            SessionEvent::PermissionRequested { .. } => panic!("nothing should ask"),
            _ => {}
        }
    }
}

/// A harness that calls `tool` with `arguments` (a Ratio record) from a child frame opened with
/// `frame`, and replies with what the call gave (`ok: ...`) or how it was refused (`err: ...`).
fn probe(frame: &str, tool: &str, arguments: &str) -> Program {
    let source = format!(
        r#"meta {{ name: "recall_probe", version: "0.1.0", description: "Test probe: one tool call from a child frame" }}

harness framed() -> Untrusted<Str>
  with {{ {frame} }}
{{
  let r = result(|| tools.call_tool("{tool}", json.encode({arguments})))
  let said = match r {{
    Ok {{ value }} => "ok: {{value.text}}",
    Err {{ error }} => "err: {{text.show(error)}}",
  }}
  said
}}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
  {{ text: framed(), status: ReplyStatus.done }}
}}
"#
    );
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse("recall_probe").expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.clone().into_bytes());
    match compile(&reg, "user:recall_probe") {
        Ok(program) => program,
        Err(e) => panic!("the probe does not compile: {e:?}\n{source}"),
    }
}

#[derive(Debug, Default)]
struct Watch(Mutex<Vec<HarnessTurn>>);

impl HarnessWatch for Watch {
    fn turn(&self, turn: &HarnessTurn) {
        lock(&self.0).push(turn.clone());
    }
}

/// Switches the session to the harness of `program`, runs a turn and returns the harness's reply.
async fn harness_turn(session: &Session, program: Program) -> String {
    let watch = Arc::new(Watch::default());
    let harness = Harness {
        program,
        source: "user".into(),
        aliases: Default::default(),
        settings: Default::default(),
        headless: false,
        cost_cap: None,
        token_cap: None,
        card: Card {
            max_output: Some(4000),
            window: Some(32_768),
            prices: None,
            local: false,
            structured: ratio::host::Structured::None,
            logprobs: false,
            thinking_cap: false,
            reasoning_stream: false,
        },
        watch: Some(Arc::clone(&watch) as Arc<dyn HarnessWatch>),
        keys: Keys::derive(&[7; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    };
    session.set_harness(Some(Arc::new(harness))).await.unwrap();
    turn(session, "probe").await;
    let turns = lock(&watch.0);
    match &turns.last().expect("a harness turn").reply {
        Ok(reply) => reply.text.clone(),
        Err((kind, message)) => panic!("the harness raised {kind}: {message}"),
    }
}

/// The session reads a file outside the folder a later frame is confined to, and the scope that
/// holds it is ejected. No narrowed frame can recall it: not one confined to folders or under a
/// deny rule, which refuse the direct read too, nor one narrowed by an ask rule, its mode or its
/// tool set. A frame that adds nothing to the session recalls it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_narrowed_frame_cannot_recall_what_was_read_outside_it() {
    let (dir, journal) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = canonical(dir.path());
    std::fs::create_dir_all(root.join("inside")).unwrap();
    let filler: String = (0..250)
        .map(|n| format!("outside-line {n:03} of the file\n"))
        .collect();
    std::fs::write(root.join("outside.txt"), filler).unwrap();
    let plan = |read: &str, report: &str| {
        json!({"goal": "look", "steps": [{"title": "read the file", "status": read},
            {"title": "report", "status": report}]})
    };
    let url = serve(vec![
        Some(("update_plan", plan("in_progress", "pending"))),
        Some(("read_file", json!({"path": "outside.txt"}))),
        Some(("update_plan", plan("done", "in_progress"))),
        None,
    ])
    .await;
    let session = start(url, &root, journal.path());
    let results = turn(&session, "read the file").await;
    assert!(results.iter().all(|(ok, _)| *ok), "{results:?}");

    let recall = r#"{ id: "1" }"#;
    let open = harness_turn(
        &session,
        probe("permissions: { mode: full }", "recall_scope", recall),
    )
    .await;
    assert!(
        open.starts_with("ok:") && open.contains("outside-line 249"),
        "the scope is there to recall: {open}"
    );

    let folders = format!(
        r#"permissions: {{ paths: ["{}/inside"] }}"#,
        root.display().to_string().replace('\\', "/")
    );
    let deny = r#"permissions: { deny: ["read_file(outside.txt)"] }"#;
    // These two frames refuse the read itself.
    for (frame, kind) in [(folders.as_str(), "attenuation"), (deny, "rule")] {
        let read = harness_turn(
            &session,
            probe(frame, "read_file", r#"{ path: "outside.txt" }"#),
        )
        .await;
        assert!(
            read.starts_with("err:") && read.contains(kind),
            "{frame}: {read}"
        );
    }
    for frame in [
        folders.as_str(),
        deny,
        r#"permissions: { ask: ["read_file"] }"#,
        "permissions: { mode: plan }",
        "tools: [recall_scope]",
    ] {
        let refused = harness_turn(&session, probe(frame, "recall_scope", recall)).await;
        assert!(
            refused.starts_with("err:") && refused.contains("attenuation"),
            "{frame}: {refused}"
        );
        assert!(!refused.contains("outside-line"), "{frame}: {refused}");
    }
    session.stop();
}

/// A capped turn begins and ends no task: a task's title and summary go to the scope index, which
/// later turns read, and ending one moves out results an earlier turn gathered. The task the
/// user's own turn began is still open once the cap is lifted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capped_turn_begins_and_ends_no_task() {
    let (dir, journal) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let url = serve(vec![
        Some(("begin_task", json!({"title": "the first task"}))),
        None,
        Some(("begin_task", json!({"title": "a planted task"}))),
        Some(("end_task", json!({}))),
        None,
        Some(("end_task", json!({}))),
        None,
    ])
    .await;
    let session = start(url, &canonical(dir.path()), journal.path());
    let first = turn(&session, "begin").await;
    assert!(first.len() == 1 && first[0].0, "{first:?}");

    session.workspace().permissions().cap();
    let capped = turn(&session, "a comment").await;
    assert_eq!(capped.len(), 2, "{capped:?}");
    for (ok, output) in &capped {
        assert!(
            !ok && output.contains("not available in a turn woken"),
            "{capped:?}"
        );
    }

    session.workspace().permissions().uncap();
    let last = turn(&session, "end").await;
    assert!(
        last.len() == 1 && last[0].0 && last[0].1.contains("the first task"),
        "{last:?}"
    );
    session.stop();
}
