//! RATIO-CTX-GATE: a turn a Ratio harness drives gets the workflow's load manifest and is held by
//! the `required-before-action` gate exactly as a native turn is. The manifest, recalled memories
//! and attached files reach the harness's main conversation in the message the native loop would
//! build; the gate is armed before the harness runs, so an entry that never appends the turn is
//! held too; and a required reference that cannot be loaded is named in the refusal.

use crate::common::sse;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;
use imperium_config::{Enforce, HarnessMode, HarnessSettings};
use imperium_engine::ratio::{
    Harness, HarnessNamer, Keys, MemoryJournal, Program, SubagentHarness, SubagentHarnesses,
    compile,
};
use imperium_engine::{Session, SessionConfig, SessionMemory, SessionOptions};
use imperium_memory::{NewEntry, Scope, Store};
use imperium_protocol::session::{
    AgentEvent, Attachment, AttachmentKind, ContextCategory, PermissionDecision, ROOT_AGENT,
    SendMode, SessionEvent,
};
use imperium_tools::Workspace;
use imperium_workflow::{ContextIndex, Pack};
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};
use tokio::sync::broadcast;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn call(name: &str, arguments: Value) -> String {
    sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":format!("{name}-1"),
        "function":{"name":name,"arguments":arguments.to_string()}}]}}]}),
    )
}

fn text(content: &str) -> String {
    sse(json!({"choices":[{"delta":{"content":content}}]}))
}

fn last_user(body: &Value) -> String {
    body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// The references listed as required in the manifest of the latest user message.
fn required_refs(body: &Value) -> Vec<String> {
    last_user(body)
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| line.split_once(" (required"))
        .map(|(reference, _)| reference.to_string())
        .collect()
}

/// Tool results after the latest user message: the step of the current turn.
fn step(body: &Value) -> usize {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let from = messages
        .iter()
        .rposition(|m| m["role"] == "user")
        .map_or(0, |at| at + 1);
    messages[from..]
        .iter()
        .filter(|m| m["role"] == "tool")
        .count()
}

type Bodies = Arc<Mutex<Vec<Value>>>;

/// A model answering each request with `reply(body)`, keeping every request body.
async fn serve(
    reply: impl Fn(&Value) -> String + Clone + Send + Sync + 'static,
) -> (String, Bodies) {
    serve_status(StatusCode::OK, reply).await
}

async fn serve_status(
    status: StatusCode,
    reply: impl Fn(&Value) -> String + Clone + Send + Sync + 'static,
) -> (String, Bodies) {
    let bodies: Bodies = Arc::default();
    let seen = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            let reply = reply.clone();
            async move {
                let answer = reply(&body);
                lock(&seen).push(body);
                (status, [("content-type", "text/event-stream")], answer)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, bodies)
}

fn compile_one(name: &str, source: String) -> Program {
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse(name).expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.clone().into_bytes());
    match compile(&reg, &format!("user:{name}")) {
        Ok(program) => program,
        Err(e) => panic!("{name} does not compile: {e:?}\n{source}"),
    }
}

/// `std:default`'s shape: the turn appended to the main conversation, then model calls with the
/// agent's tools until the model answers without any.
fn model_loop() -> Program {
    model_loop_with_system("")
}

fn model_loop_with_system(setting: &str) -> Program {
    let source = r#"meta { name: "ctx_loop", version: "0.1.0", description: "RATIO-CTX-GATE test loop" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: mainSYSTEM_SETTING }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  var steps = 0
  loop {
    if steps >= 6 {
      break { text: "step limit", status: ReplyStatus.step_limit }
    }
    let reply = model.chat(conv)
    steps += 1
    if list.is_empty(reply.tool_calls) {
      break { text: reply.text, status: ReplyStatus.done }
    }
    let results = tools.dispatch_all(conv, reply.tool_calls)
  }
}
"#;
    compile_one("ctx_loop", source.replace("SYSTEM_SETTING", setting))
}

/// One `tools.call_tool` writing `a.txt`, after appending the turn when `append`; the reply says
/// how the call ended.
fn write_probe(append: bool) -> Program {
    let append = if append {
        "context.append_turn(context.main(), turn)"
    } else {
        ""
    };
    let source = format!(
        r#"meta {{ name: "ctx_probe", version: "0.1.0", description: "RATIO-CTX-GATE test probe" }}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
  {append}
  let r = result(|| tools.call_tool("write_file", json.encode({{ path: "a.txt", content: "x" }})))
  let said = match r {{
    Ok {{ value }} => "ok: {{value.text}}",
    Err {{ error }} => "err: {{text.show(error)}}",
  }}
  {{ text: said, status: ReplyStatus.done }}
}}
"#
    );
    compile_one("ctx_probe", source)
}

fn harness(program: Program) -> Arc<Harness> {
    Arc::new(Harness {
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
        watch: None,
        keys: Keys::derive(&[7; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    })
}

fn canonical(dir: &Path) -> PathBuf {
    PathBuf::from(imperium_tools::plain_path(&dir.canonicalize().unwrap()))
}

/// A workflow pack with one entry file, and a project folder.
struct Setup {
    pack: tempfile::TempDir,
    project: tempfile::TempDir,
    journal: tempfile::TempDir,
    instructions: Option<String>,
    extensions: imperium_extensions::Extensions,
    report_inbox: Option<Arc<dyn imperium_engine::ReportInbox>>,
    memory: Option<SessionMemory>,
}

impl Setup {
    fn new() -> Setup {
        let pack = tempfile::tempdir().unwrap();
        std::fs::write(pack.path().join("AGENTS.md"), "Rules.\n").unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".git")).unwrap();
        Setup {
            pack,
            project,
            journal: tempfile::tempdir().unwrap(),
            instructions: None,
            extensions: Default::default(),
            report_inbox: None,
            memory: None,
        }
    }

    fn root(&self) -> PathBuf {
        canonical(self.project.path())
    }

    /// A session under `required-before-action`, driven by `harness` (the native loop without).
    fn session(&self, url: &str, harness: Option<Arc<Harness>>) -> Session {
        self.session_with(url, harness, HarnessSettings::default(), None)
    }

    /// [`Self::session`] with the harness aids `aids` and a registry of subagent harnesses.
    fn session_with(
        &self,
        url: &str,
        harness: Option<Arc<Harness>>,
        aids: HarnessSettings,
        subagents: Option<Arc<dyn SubagentHarnesses>>,
    ) -> Session {
        let context = ContextIndex::new(vec![Pack::load(self.pack.path()).unwrap()], &self.root());
        let workspace = Workspace::new(&self.root()).unwrap();
        let workspace = match &self.report_inbox {
            Some(inbox) => workspace.with_scratch(inbox.path()),
            None => workspace,
        };
        let config = SessionConfig {
            model: Some(crate::common::openai_model("m", url.into())),
            extensions: self.extensions.clone(),
            memory: self.memory.clone(),
            context: Some(Arc::new(context)),
            enforce: Enforce::RequiredBeforeAction,
            instructions: self.instructions.clone(),
            max_steps: 6,
            harness: aids,
            ..crate::common::session_config(
                "ctx".into(),
                workspace,
                self.journal.path().join("s.jsonl"),
            )
        };
        let options = SessionOptions {
            report_inbox: self.report_inbox.clone(),
            ratio_harness: harness,
            subagent_harnesses: subagents,
            ..SessionOptions::default()
        };
        Session::spawn_with(config, options).unwrap()
    }
}

/// What a turn showed of the root agent.
#[derive(Debug, Default)]
struct Seen {
    finished: Vec<(bool, String)>,
    manifests: usize,
    completed_calls: usize,
    breakdowns: Vec<(Option<u64>, Vec<ContextCategory>)>,
    notices: Vec<String>,
    failure: Option<String>,
}

/// Waits for a successful turn, allowing every permission request.
async fn turn(session: &Session, events: &mut broadcast::Receiver<AgentEvent>) -> Seen {
    let seen = collect_turn(session, events).await;
    assert!(
        seen.failure.is_none(),
        "the turn failed: {:?}",
        seen.failure
    );
    seen
}

async fn collect_turn(session: &Session, events: &mut broadcast::Receiver<AgentEvent>) -> Seen {
    let mut seen = Seen::default();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        match event.event {
            SessionEvent::PermissionRequested { request_id, .. } => {
                session
                    .respond(request_id, PermissionDecision::Allow)
                    .unwrap();
            }
            SessionEvent::ToolFinished { ok, output, .. } => seen.finished.push((ok, output)),
            SessionEvent::ContextManifest { .. } => seen.manifests += 1,
            SessionEvent::ModelCallCompleted { .. } => seen.completed_calls += 1,
            SessionEvent::ContextBreakdown {
                prompt_tokens,
                categories,
                ..
            } => seen.breakdowns.push((prompt_tokens, categories)),
            SessionEvent::Notice { message } => seen.notices.push(message),
            SessionEvent::TurnCompleted { .. } => return seen,
            SessionEvent::TurnFailed { message, .. } => {
                seen.failure = Some(message);
                return seen;
            }
            _ => {}
        }
    }
}

fn attachment(path: &Path) -> Attachment {
    let canonical = path.canonicalize().unwrap().display().to_string();
    let shown = canonical
        .strip_prefix(r"\\?\")
        .unwrap_or(&canonical)
        .to_string();
    Attachment {
        id: "a-notes".into(),
        name: path.file_name().unwrap().to_string_lossy().into_owned(),
        kind: AttachmentKind::Text,
        mime: "text/plain".into(),
        size: std::fs::metadata(path).unwrap().len(),
        path: shown,
        copied: false,
        vision: false,
        preview: None,
    }
}

/// The user message the model was sent for a turn with an attached file (with `<pack>` and
/// `<project>` for the temporary folders), and what the turn showed.
async fn message_sent(harness: Option<Arc<Harness>>) -> (String, Seen) {
    message_sent_with(harness, "summarise the notes", HarnessSettings::default()).await
}

/// [`message_sent`] for `text`, with the harness aids `aids`.
async fn message_sent_with(
    harness: Option<Arc<Harness>>,
    text_sent: &str,
    aids: HarnessSettings,
) -> (String, Seen) {
    let setup = Setup::new();
    let notes = setup.root().join("notes.txt");
    std::fs::write(&notes, "the launch code is 4242").unwrap();
    let (url, bodies) = serve(|_| text("done")).await;
    let session = setup.session_with(&url, harness, aids, None);
    let mut events = session.subscribe();
    session
        .send_with_attachments(
            text_sent.into(),
            vec![attachment(&notes)],
            SendMode::Queue,
            None,
            true,
        )
        .unwrap();
    let seen = turn(&session, &mut events).await;
    session.stop();
    let body = lock(&bodies).last().cloned().expect("a model call");
    // The temporary folders' names are the only difference two sessions may have.
    let pack = setup
        .pack
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let notes = notes.parent().unwrap().display().to_string();
    let message = last_user(&body)
        .replace(&pack, "<pack>")
        .replace(&notes, "<project>");
    (message, seen)
}

#[tokio::test]
async fn append_turn_matches_native() {
    let (native, _) = message_sent(None).await;
    let (ratio, seen) = message_sent(Some(harness(model_loop()))).await;
    // The parts the message carries: the manifest naming the pack's entry, the file, the text.
    for part in [
        "AGENTS.md (required",
        "the launch code is 4242",
        "summarise the notes",
    ] {
        assert!(native.contains(part), "native lacks {part:?}: {native}");
    }
    // A Ratio turn's message is the native one with the required references' text placed
    // after the manifest (a harness's conversation does not keep `context_load` results).
    assert!(ratio.contains(ENTRY_BLOCK), "{ratio}");
    assert_eq!(
        strip_inline(&ratio),
        native,
        "the Ratio turn's message differs from the native one"
    );
    assert!(
        !seen
            .notices
            .iter()
            .any(|n| n.contains("not given to a Ratio harness")),
        "{:?}",
        seen.notices
    );
}

/// `path`, a PNG, attached for a model that reads images.
fn image_attachment(path: &Path) -> Attachment {
    Attachment {
        id: "a-shot".into(),
        kind: AttachmentKind::Image,
        mime: "image/png".into(),
        vision: true,
        ..attachment(path)
    }
}

/// A turn with a file, an image and a recalled memory carries all three to the model, the image
/// as an image part beside the message's text; the next turn's request still holds it.
#[tokio::test]
async fn a_ratio_turn_carries_attached_files_images_and_recalled_memories() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path());
    store
        .save(NewEntry {
            name: "launch-notes".into(),
            description: "How launch notes are summarised".into(),
            kind: "project".into(),
            scope: Scope::Global,
            body: "Summaries of launch notes are one line long.".into(),
            source: "test".into(),
        })
        .unwrap();
    let setup = Setup {
        memory: Some(SessionMemory {
            embedder: None,
            store,
            settings: Default::default(),
            environment: None,
        }),
        ..Setup::new()
    };
    let notes = setup.root().join("notes.txt");
    std::fs::write(&notes, "the launch code is 4242").unwrap();
    let shot = setup.root().join("shot.png");
    std::fs::write(&shot, b"\x89PNG\r\n\x1a\nfake").unwrap();
    let (url, bodies) = serve(|_| text("done")).await;
    let session = setup.session(&url, Some(harness(model_loop())));
    let mut events = session.subscribe();
    session
        .send_with_attachments(
            "summarise the launch notes".into(),
            vec![attachment(&notes), image_attachment(&shot)],
            SendMode::Queue,
            None,
            true,
        )
        .unwrap();
    let seen = turn(&session, &mut events).await;
    session.send("and again".into()).unwrap();
    turn(&session, &mut events).await;
    session.stop();

    assert!(
        !seen
            .notices
            .iter()
            .any(|n| n.contains("not given to a Ratio harness")),
        "{:?}",
        seen.notices
    );
    let bodies = lock(&bodies);
    assert_eq!(bodies.len(), 2);
    for body in bodies.iter() {
        let messages = body["messages"].as_array().unwrap();
        let first = messages.iter().find(|m| m["role"] == "user").unwrap();
        let parts = first["content"].as_array().expect("content parts");
        assert_eq!(parts.len(), 2, "{first}");
        let sent = parts[0]["text"].as_str().unwrap();
        for part in [
            "the launch code is 4242",
            "Summaries of launch notes are one line long.",
            "summarise the launch notes",
        ] {
            assert!(sent.contains(part), "the message lacks {part:?}: {sent}");
        }
        assert_eq!(parts[1]["type"], "image_url");
        let url = parts[1]["image_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:image/png;base64,"), "{url}");
    }
}

#[tokio::test]
async fn a_ratio_turn_reports_the_manifest_in_the_model_calls_context_breakdown() {
    let setup = Setup::new();
    let (url, bodies) = serve(|_| {
        sse(json!({
            "choices": [{"delta": {"content": "done"}}],
            "usage": {"prompt_tokens": 4096, "completion_tokens": 1}
        }))
    })
    .await;
    let session = setup.session(&url, Some(harness(model_loop())));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = turn(&session, &mut events).await;
    session.stop();

    let bodies = lock(&bodies);
    assert_eq!(bodies.len(), 1);
    assert!(last_user(&bodies[0]).contains("AGENTS.md (required"));
    assert_eq!(seen.manifests, 1, "{seen:?}");
    assert_eq!(seen.completed_calls, 1, "{seen:?}");
    let [(prompt_tokens, categories)] = seen.breakdowns.as_slice() else {
        panic!("expected one breakdown for the request: {seen:?}");
    };
    assert_eq!(*prompt_tokens, Some(4096));
    assert!(
        categories
            .iter()
            .any(|part| part.key == "manifest" && part.tokens > 0),
        "{seen:?}"
    );
}

/// The text of a pack entry placed in the turn's message counts under `manifest`, not only the
/// list that names it.
#[tokio::test]
async fn a_pack_loaded_context_counts_in_a_ratio_calls_breakdown() {
    let setup = Setup::new();
    let rules = "Keep every change small.\n".repeat(200);
    std::fs::write(setup.pack.path().join("AGENTS.md"), &rules).unwrap();
    let (url, bodies) = serve(|_| text("done")).await;
    let session = setup.session(&url, Some(harness(model_loop())));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = turn(&session, &mut events).await;
    session.stop();

    let bodies = lock(&bodies);
    assert_eq!(bodies.len(), 1);
    assert!(last_user(&bodies[0]).contains(&rules));
    let [(_, categories)] = seen.breakdowns.as_slice() else {
        panic!("expected one breakdown for the request: {seen:?}");
    };
    // At about four characters a token the entry alone is over this; the list alone is not.
    let floor = i64::try_from(rules.len() / 8).unwrap();
    assert!(
        categories
            .iter()
            .any(|part| part.key == "manifest" && part.tokens > floor),
        "{categories:?}"
    );
}

const PROJECT_INSTRUCTIONS: &str = "These project rules belong to the engine's prompt.";
const HARNESS_ROLE: &str = "Keep fixture replies brief.";

async fn system_call(setting: &str) -> (String, Vec<ContextCategory>) {
    let setup = Setup {
        instructions: Some(PROJECT_INSTRUCTIONS.into()),
        ..Setup::new()
    };
    let (url, bodies) = serve(|_| text("done")).await;
    let setting = format!(", {setting}: prompt {{ system \"{HARNESS_ROLE}\" }}");
    let session = setup.session(&url, Some(harness(model_loop_with_system(&setting))));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = turn(&session, &mut events).await;
    session.stop();

    let bodies = lock(&bodies);
    assert_eq!(bodies.len(), 1);
    let system = &bodies[0]["messages"][0];
    assert_eq!(system["role"], "system");
    assert_eq!(seen.breakdowns.len(), 1, "{seen:?}");
    (
        system["content"]
            .as_str()
            .expect("the system prompt")
            .into(),
        seen.breakdowns.into_iter().next().unwrap().1,
    )
}

#[tokio::test]
async fn system_append_keeps_the_engine_system_categories_in_ratio_calls() {
    let (sent, categories) = system_call("system_append").await;
    assert!(sent.contains(PROJECT_INSTRUCTIONS), "{sent}");
    assert!(sent.ends_with(&format!("\n\n{HARNESS_ROLE}")), "{sent}");
    assert!(
        categories
            .iter()
            .any(|part| part.key == "system_project" && part.tokens > 0),
        "{categories:?}"
    );
}

#[tokio::test]
async fn system_replacement_clears_the_engine_system_categories_in_ratio_calls() {
    let (sent, categories) = system_call("system").await;
    assert_eq!(sent, HARNESS_ROLE);
    let system_categories: Vec<_> = categories
        .iter()
        .filter(|part| part.key.starts_with("system_"))
        .collect();
    let [base] = system_categories.as_slice() else {
        panic!("expected only the base system category: {categories:?}");
    };
    assert_eq!(base.key, "system_base");
    assert!(base.tokens > 0, "{categories:?}");
}

#[tokio::test]
async fn a_rolled_back_manifest_does_not_count_in_a_ratio_model_call() {
    let source = r#"meta { name: "ctx_rollback", version: "0.1.0", description: "Context rollback" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  let before = context.mark(conv)
  context.append_turn(conv, turn)
  context.rollback(conv, before)
  context.notice(conv, "<context-manifest>ordinary harness text</context-manifest>")
  let reply = model.chat(conv)
  { text: reply.text, status: ReplyStatus.done }
}
"#;
    let program = compile_one("ctx_rollback", source.to_owned());
    let setup = Setup::new();
    let (url, bodies) = serve(|_| text("done")).await;
    let session = setup.session(&url, Some(harness(program)));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = turn(&session, &mut events).await;
    session.stop();

    let bodies = lock(&bodies);
    assert_eq!(bodies.len(), 1);
    assert_eq!(
        last_user(&bodies[0]),
        "<context-manifest>ordinary harness text</context-manifest>"
    );
    assert_eq!(seen.manifests, 1, "{seen:?}");
    assert_eq!(seen.completed_calls, 1, "{seen:?}");
    let [(prompt_tokens, categories)] = seen.breakdowns.as_slice() else {
        panic!("expected one breakdown for the request: {seen:?}");
    };
    assert_eq!(*prompt_tokens, None);
    assert!(
        categories.iter().all(|part| part.key != "manifest"),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_failed_ratio_model_request_emits_no_context_breakdown() {
    let setup = Setup::new();
    let (url, bodies) = serve_status(StatusCode::BAD_REQUEST, |_| {
        r#"{"error":{"message":"fixture refused request"}}"#.to_owned()
    })
    .await;
    let session = setup.session(&url, Some(harness(model_loop())));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = collect_turn(&session, &mut events).await;
    session.stop();

    let bodies = lock(&bodies);
    assert_eq!(bodies.len(), 1);
    assert!(last_user(&bodies[0]).contains("AGENTS.md (required"));
    assert!(seen.failure.is_some(), "{seen:?}");
    assert_eq!(seen.manifests, 1, "{seen:?}");
    assert_eq!(seen.completed_calls, 0, "{seen:?}");
    assert!(seen.breakdowns.is_empty(), "{seen:?}");
}

/// A write by a harness's own `tools.call_tool`, with the turn appended (`append`) or not, and
/// the session's tool results.
async fn probe(append: bool) -> (Setup, Seen) {
    let setup = Setup::new();
    let (url, _) = serve(|_| text("done")).await;
    let session = setup.session(&url, Some(harness(write_probe(append))));
    let mut events = session.subscribe();
    session.send("write a.txt".into()).unwrap();
    let seen = turn(&session, &mut events).await;
    session.stop();
    (setup, seen)
}

/// CTX-G2: the required context is in the main conversation once the entry appends the turn,
/// so the write runs; it ran only because the text the gate requires is there.
#[tokio::test]
async fn required_before_action_lets_a_ratio_turn_write_once_its_message_holds_the_context() {
    let (setup, seen) = probe(true).await;
    let (ok, output) = seen.finished.first().expect("the write was dispatched");
    assert!(ok, "{output}");
    assert!(setup.root().join("a.txt").is_file());
}

/// CTX-G6: an entry that never appends the turn never put the required context anywhere, so
/// its write is refused, and the refusal says how a harness passes the gate.
#[tokio::test]
async fn a_ratio_entry_that_skips_append_turn_is_still_gated() {
    let (setup, seen) = probe(false).await;
    let (ok, output) = seen.finished.first().expect("the write was dispatched");
    assert!(!ok, "{output}");
    for part in ["workflow gate", "context.append_turn", "AGENTS.md"] {
        assert!(output.contains(part), "{part}: {output}");
    }
    assert!(!setup.root().join("a.txt").exists());
}

/// The model loads what its message's manifest requires, then writes: the gate opens on a Ratio
/// turn as on a native one.
#[tokio::test]
async fn a_ratio_turn_writes_once_the_required_context_is_loaded() {
    for harnessed in [false, true] {
        let setup = Setup::new();
        let (url, _) = serve(|body| match step(body) {
            0 => call("context_load", json!({"references": required_refs(body)})),
            1 => call("write_file", json!({"path": "a.txt", "content": "x"})),
            _ => text("done"),
        })
        .await;
        let session = setup.session(&url, harnessed.then(|| harness(model_loop())));
        let mut events = session.subscribe();
        session.send("write a.txt".into()).unwrap();
        let seen = turn(&session, &mut events).await;
        session.stop();
        assert!(
            seen.finished.len() == 2 && seen.finished.iter().all(|(ok, _)| *ok),
            "harnessed={harnessed}: {seen:?}"
        );
        assert!(
            setup.root().join("a.txt").is_file(),
            "harnessed={harnessed}"
        );
    }
}

/// A required reference that cannot be loaded (its file went missing after the manifest named
/// it) still holds the gate, and the refusal names it and what to do instead of asking for it
/// forever. (A Ratio turn reads the file as the turn starts, so it holds the text already; the
/// refusal text is the same function's.)
#[tokio::test]
async fn an_unloadable_required_reference_is_named_in_the_refusal() {
    for harnessed in [false] {
        let setup = Setup::new();
        let entry = setup.pack.path().join("AGENTS.md");
        let (url, _) = serve(move |body| match step(body) {
            0 => {
                let _ = std::fs::remove_file(&entry);
                call("write_file", json!({"path": "a.txt", "content": "x"}))
            }
            _ => text("done"),
        })
        .await;
        let session = setup.session(&url, harnessed.then(|| harness(model_loop())));
        let mut events = session.subscribe();
        session.send("write a.txt".into()).unwrap();
        let seen = turn(&session, &mut events).await;
        session.stop();
        let (ok, output) = seen.finished.first().expect("the write was dispatched");
        assert!(!ok, "harnessed={harnessed}: {output}");
        for part in ["cannot be loaded", "AGENTS.md", "workflow.enforce"] {
            assert!(
                output.contains(part),
                "harnessed={harnessed}, {part}: {output}"
            );
        }
        assert!(!setup.root().join("a.txt").exists());
    }
}

/// CTX-G3: a Ratio turn arms the gate through the one function the native turn uses
/// (`arm_gate`, owned by TOOLFAIL/2), reached through the shared turn builder; nothing under
/// `src/ratio` (`ai:ratio-host`) touches the gate's state or re-implements its reset.
#[test]
fn the_ratio_turn_uses_the_native_gate_reset() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let read = |rel: &str| std::fs::read_to_string(src.join(rel)).unwrap();
    let mut sources = Vec::new();
    collect(&src, &mut sources);
    let arms: Vec<_> = sources
        .iter()
        .filter(|(_, text)| text.contains("self.arm_gate("))
        .map(|(path, _)| path.clone())
        .collect();
    assert_eq!(arms.len(), 1, "one caller of arm_gate: {arms:?}");
    assert!(
        arms[0].ends_with(Path::new("agent/turn/run.rs")),
        "{arms:?}"
    );
    let run = read("agent/turn/run.rs");
    let turn_parts = &run[run.find("fn turn_parts(").expect("the shared builder")..];
    let turn_parts = &turn_parts[..turn_parts.find("\n    }\n").unwrap()];
    assert!(turn_parts.contains("self.manifest_part("), "{turn_parts}");
    let ratio_run = read("agent/turn/ratio_run.rs");
    assert!(
        ratio_run.contains("self.turn_parts("),
        "the Ratio turn builds its parts natively"
    );
    for (path, text) in sources
        .iter()
        .filter(|(path, _)| path.starts_with(src.join("ratio")))
    {
        for forbidden in ["unloaded", "arm_gate", "still_unloaded", "manifest_part"] {
            assert!(
                !text.contains(forbidden),
                "{} mentions {forbidden}: the gate belongs to the agent",
                path.display()
            );
        }
    }
}

fn collect(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            out.push((path, text));
        }
    }
}

/// The pack entry's text as a turn's message carries it when served inline.
const ENTRY_BLOCK: &str = "<loaded reference=\"<pack>:AGENTS.md\">\nRules.\n\n</loaded>\n";

/// The opening of the part that carries required references served inline.
const INLINE_OPENING: &str = "<loaded-references>\nThe required references above are loaded here";

/// `message` without the part that carries inlined references (and the separator after it).
fn strip_inline(message: &str) -> String {
    let Some(start) = message.find(INLINE_OPENING) else {
        return message.to_owned();
    };
    let end = message[start..]
        .find("</loaded-references>")
        .map(|at| start + at + "</loaded-references>".len() + "\n\n".len())
        .unwrap();
    format!("{}{}", &message[..start], &message[end..])
}

/// How many user messages a request holds: the turn it belongs to.
fn turn_of(body: &Value) -> usize {
    body["messages"]
        .as_array()
        .map_or(0, |m| m.iter().filter(|m| m["role"] == "user").count())
}

/// How often the text of the pack entry, as loaded, occurs in a request.
fn entry_copies(body: &Value, setup: &Setup) -> usize {
    let pack = setup
        .pack
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let block = ENTRY_BLOCK.replace("<pack>", &pack);
    body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["content"].as_str())
        .map(|content| content.matches(&block).count())
        .sum()
}

/// F1: a Ratio follow-up turn. The harness's conversation is seeded from the user messages and
/// replies only; the first turn's message holds the entry's text, so the second turn finds it
/// there (once, not placed again) and its write runs.
#[tokio::test]
async fn a_ratio_follow_up_turn_keeps_the_required_context_in_view() {
    let setup = Setup::new();
    let (url, bodies) = serve(|body| match step(body) {
        0 => call(
            "write_file",
            json!({"path": format!("t{}.txt", turn_of(body)), "content": "x"}),
        ),
        _ => text("done"),
    })
    .await;
    let session = setup.session(&url, Some(harness(model_loop())));
    let mut events = session.subscribe();
    for n in 1..=2 {
        session.send(format!("turn {n}")).unwrap();
        let seen = turn(&session, &mut events).await;
        assert!(
            seen.finished.iter().all(|(ok, _)| *ok),
            "turn {n}: {seen:?}"
        );
    }
    session.stop();
    assert!(setup.root().join("t1.txt").is_file() && setup.root().join("t2.txt").is_file());
    let last = lock(&bodies).last().cloned().unwrap();
    assert_eq!(entry_copies(&last, &setup), 1, "{last}");
}

/// F1: a native turn loads the entry with `context_load` (a tool result the harness's
/// conversation does not keep), then the session switches to a harness: the Ratio turn's own
/// message carries the entry's text again, so the window holds what the gate counts as loaded.
#[tokio::test]
async fn a_ratio_turn_after_a_native_turn_places_what_the_native_turn_loaded() {
    let setup = Setup::new();
    let (url, bodies) = serve(|body| match (turn_of(body), step(body)) {
        (1, 0) => call("context_load", json!({"references": required_refs(body)})),
        (1, 1) => call("write_file", json!({"path": "t1.txt", "content": "x"})),
        (2, 0) => call("write_file", json!({"path": "t2.txt", "content": "x"})),
        _ => text("done"),
    })
    .await;
    let session = setup.session(&url, None);
    let mut events = session.subscribe();
    session.send("turn 1".into()).unwrap();
    let first = turn(&session, &mut events).await;
    assert!(first.finished.iter().all(|(ok, _)| *ok), "{first:?}");
    session
        .set_harness(Some(harness(model_loop())))
        .await
        .unwrap();
    session.send("turn 2".into()).unwrap();
    let second = turn(&session, &mut events).await;
    session.stop();
    assert!(second.finished.iter().all(|(ok, _)| *ok), "{second:?}");
    let last = lock(&bodies).last().cloned().unwrap();
    let pack = setup
        .pack
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        last_user(&last).contains(&ENTRY_BLOCK.replace("<pack>", &pack)),
        "the Ratio turn's message lacks the entry: {}",
        last_user(&last)
    );
}

/// G1, a recorded decision: the native harness aids (dereference, session state, ambiguity
/// hints) are not added to a Ratio turn's message. They are aids of the native loop for small
/// models (the dereference makes a model call of its own); a Ratio profile owns its aids. With
/// the hints on, the native message carries them and the Ratio one is otherwise the same.
#[tokio::test]
async fn harness_aids_stay_out_of_a_ratio_turns_message() {
    let aids = HarnessSettings {
        hints: HarnessMode::On,
        ..HarnessSettings::default()
    };
    let said = "fix it in the notes";
    let (native, _) = message_sent_with(None, said, aids.clone()).await;
    let (ratio, _) = message_sent_with(Some(harness(model_loop())), said, aids).await;
    let hints =
        imperium_protocol::patterns::render(&imperium_protocol::patterns::retrieve(said, 2))
            .expect("the message triggers a hint");
    assert!(native.contains(&hints), "{native}");
    assert!(!ratio.contains(&hints), "{ratio}");
    assert_eq!(
        strip_inline(&ratio),
        native.replacen(&format!("{hints}\n\n"), "", 1)
    );
}

/// Serves the shipped Apparitor to a model's `spawn_agent`.
#[derive(Debug, Default)]
struct Apparitor;

impl SubagentHarnesses for Apparitor {
    fn resolve(&self, name: &str, _by: HarnessNamer<'_>) -> Result<SubagentHarness, String> {
        if name != "user:apparitor" {
            return Err(format!("`{name}` is not offered"));
        }
        let source = include_str!("../../../../harnesses/apparitor/main.ratio").to_owned();
        Ok(SubagentHarness {
            harness: Arc::unwrap_or_clone(harness(compile_one("apparitor", source))),
            notices: Vec::new(),
        })
    }
}

/// F2: an Apparitor worker whose brief names only `write_file` cannot call `context_load` (its
/// harness refuses every other tool), so its required context is placed in its brief's message:
/// its write runs and its task succeeds, under `required-before-action`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_apparitor_worker_with_required_items_writes_and_succeeds() {
    let setup = Setup::new();
    let (url, _) = serve(|body| {
        let all = body.to_string();
        let last = body["messages"]
            .as_array()
            .and_then(|m| m.last())
            .cloned()
            .unwrap_or_default();
        let content = last["content"].as_str().unwrap_or_default().to_owned();
        if all.contains("You are Apparitor") {
            match step(body) {
                0 => call("write_file", json!({"path": "a.txt", "content": "x"})),
                _ => text("done"),
            }
        } else if last["role"] == "user" {
            call(
                "spawn_agent",
                json!({"brief": "Tools: write_file\n1. Write a.txt.", "harness": "user:apparitor"}),
            )
        } else if content.starts_with("started ") {
            call("await_tasks", json!({}))
        } else {
            text("root done")
        }
    })
    .await;
    let session = setup.session_with(
        &url,
        None,
        HarnessSettings::default(),
        Some(Arc::new(Apparitor)),
    );
    let mut events = session.subscribe();
    session.send("delegate it".into()).unwrap();
    let mut finished = None;
    let mut worker_tools = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("an event within 60 s")
            .unwrap();
        match event.event {
            SessionEvent::PermissionRequested { request_id, .. } => {
                let _ = session.respond(request_id, PermissionDecision::Allow);
            }
            SessionEvent::ToolFinished { ok, output, .. } if event.agent_id != ROOT_AGENT => {
                worker_tools.push((ok, output));
            }
            SessionEvent::TaskFinished { ok, report, .. } => finished = Some((ok, report)),
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
                if event.agent_id == ROOT_AGENT =>
            {
                break;
            }
            _ => {}
        }
    }
    session.stop();
    assert!(worker_tools.iter().all(|(ok, _)| *ok), "{worker_tools:?}");
    let (ok, report) = finished.expect("the worker finished");
    assert!(ok, "{report}");
    assert!(setup.root().join("a.txt").is_file());
}

#[derive(Debug)]
struct Aedile;

impl SubagentHarnesses for Aedile {
    fn resolve(&self, name: &str, _by: HarnessNamer<'_>) -> Result<SubagentHarness, String> {
        if name != "user:aedile" {
            return Err(format!("no harness named {name}"));
        }
        let source = include_str!("../../../../harnesses/aedile/main.ratio").to_owned();
        Ok(SubagentHarness {
            harness: Arc::unwrap_or_clone(harness(compile_one("aedile", source))),
            notices: Vec::new(),
        })
    }
}

#[derive(Debug)]
struct EvalInbox {
    folder: PathBuf,
    reads: Mutex<Vec<String>>,
}

impl imperium_engine::ReportInbox for EvalInbox {
    fn path(&self) -> &Path {
        &self.folder
    }

    fn read<'a>(&'a self, name: &'a str) -> imperium_engine::ReportRead<'a> {
        Box::pin(async move {
            lock(&self.reads).push(name.into());
            std::fs::read_to_string(self.folder.join(name)).map_err(|error| error.to_string())
        })
    }
}

fn doctrine_result(task_id: &str) -> String {
    let result = json!({
        "schema": "doctrine-result/1",
        "task_id": task_id,
        "status": "ready for review",
        "verdicts": [{"goal": "Understands the task", "pass": true, "evidence": "fixture"}],
        "commits": [],
        "paths": [],
        "next_action": {"action": "review", "owner": "root"},
        "lessons": [],
    });
    format!(
        "Done: reviewed work\nVerified: observed the fixture\nNot done: nothing\n\n\x60\x60\x60json\n{result}\n\x60\x60\x60"
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_doctrine_root_delegates_to_a_native_leaf_and_the_aedile_harness() {
    let mut setup = Setup::new();
    let pack = setup.pack.path();
    for (file, text) in [
        (
            "imperium-workflow.toml",
            "iwc = '1.2'\nname = 'lane-test'\nskills_prefix = 'doctrine'\n[hosts]\nimperium = 'IMPERIUM.md'\nclaude-code = 'CLAUDE.md'\n[roles]\nleaf = ['workflows/AGENTS.leaf.md']\n",
        ),
        ("AGENTS.md", "# Shared workflow\n\nCore sentinel"),
        ("IMPERIUM.md", "Imperium host sentinel"),
        ("CLAUDE.md", "Claude-only sentinel"),
        ("workflows/AGENTS.leaf.md", "Leaf sentinel"),
        (
            "agents/validator.md",
            "---\nname: validator\ndescription: Validates work.\n---\nNative named profile sentinel.",
        ),
    ] {
        let dest = pack.join(file);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(dest, text).unwrap();
    }
    let index = ContextIndex::new(vec![Pack::load(pack).unwrap()], &setup.root());
    let folders = [imperium_extensions::AgentFolder::pack(
        pack.join("agents"),
        "lane-test",
        Some("doctrine"),
    )];
    setup.extensions.add_filtered_pack_agents(
        &folders,
        &|_| Err("no skills configured".into()),
        &|path, text| index.serve_pack_agent(path, text),
    );
    let scratch = tempfile::tempdir().unwrap();
    let inbox = Arc::new(EvalInbox {
        folder: canonical(scratch.path()),
        reads: Mutex::default(),
    });
    setup.report_inbox = Some(inbox.clone());
    std::fs::write(inbox.folder.join("t1.r1.md"), doctrine_result("t1")).unwrap();
    let pointer_path = imperium_tools::plain_path(&inbox.folder.join("t1.r1.md"));
    let (url, bodies) = serve(move |body| {
        let prompt = last_user(body);
        if prompt.contains("Native doctrine evaluation") {
            if step(body) == 0 {
                return call("context_load", json!({"references": required_refs(body)}));
            }
            return text(&format!("RESULT t1 | ready for review | 1/1 pass | {pointer_path}"));
        }
        if prompt.contains("Aedile doctrine evaluation") || body.to_string().contains("You are Aedile") {
            return text(&doctrine_result("t2"));
        }
        match step(body) {
            0 => call("context_load", json!({"references": required_refs(body)})),
            1 => call("spawn_agent", json!({"agent": "doctrine:validator", "brief": "Native doctrine evaluation. Return doctrine-result/1."})),
            2 => call("spawn_agent", json!({"harness": "user:aedile", "brief": "Aedile doctrine evaluation. Return doctrine-result/1."})),
            3 => call("await_tasks", json!({})),
            _ => text("Both evaluations finished."),
        }
    }).await;
    let session = setup.session_with(
        &url,
        None,
        HarnessSettings::default(),
        Some(Arc::new(Aedile)),
    );
    let mut events = session.subscribe();
    session
        .send("Delegate both Doctrine evaluations.".into())
        .unwrap();
    let mut loaded = std::collections::BTreeSet::new();
    let mut returned = std::collections::BTreeSet::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event.event {
            SessionEvent::ContextLoaded { references }
                if references
                    .iter()
                    .any(|reference| reference == "lane-test:IMPERIUM.md") =>
            {
                loaded.insert(event.agent_id);
            }
            SessionEvent::TaskFinished {
                task_id,
                ok,
                result,
                report,
                ..
            } => {
                assert!(ok, "{task_id}: {report}");
                let result = result.unwrap_or_else(|| panic!("{task_id}: {report}"));
                assert_eq!(result.task_id, task_id);
                assert_eq!(result.verdicts[0].pass, Some(true));
                returned.insert(task_id);
            }
            SessionEvent::TurnCompleted { .. }
                if event.agent_id == ROOT_AGENT && returned.len() == 2 =>
            {
                break;
            }
            SessionEvent::TurnFailed { message, .. } if event.agent_id == ROOT_AGENT => {
                panic!("{message}")
            }
            _ => {}
        }
    }
    session.stop();
    assert_eq!(
        returned.iter().map(String::as_str).collect::<Vec<_>>(),
        ["t1", "t2"]
    );
    assert!(loaded.contains("t1") && loaded.contains("t2"), "{loaded:?}");
    assert_eq!(lock(&inbox.reads).as_slice(), ["t1.r1.md"]);
    let bodies = lock(&bodies);
    assert!(
        bodies
            .iter()
            .any(|body| body.to_string().contains("Native named profile sentinel"))
    );
    assert!(
        bodies
            .iter()
            .any(|body| body.to_string().contains("You are Aedile"))
    );
    assert!(
        bodies
            .iter()
            .all(|body| !body.to_string().contains("Claude-only sentinel"))
    );
}

/// A profile whose `@turn` frame has the tools `tools`: it never appends the turn's message (so
/// nothing placed there opens the gate), calls `context_load` for `reference` itself, then
/// writes `a.txt`. The reply says how the load ended.
fn load_then_write_probe(tools: &str, reference: &str) -> Program {
    let source = format!(
        r#"meta {{ name: "ctx_load_probe", version: "0.1.0", description: "DCT-LANES/I5 test probe" }}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main, tools: [{tools}] }}
{{
  let l = result(|| tools.call_tool("context_load", json.encode({{ references: ["{reference}"] }})))
  let w = result(|| tools.call_tool("write_file", json.encode({{ path: "a.txt", content: "x" }})))
  let loaded = match l {{
    Ok {{ value }} => "ok: {{value.text}}",
    Err {{ error }} => "err: {{text.show(error)}}",
  }}
  let wrote = match w {{
    Ok {{ value }} => "ok: {{value.text}}",
    Err {{ error }} => "err: {{text.show(error)}}",
  }}
  {{ text: "load {{loaded}}; write {{wrote}}", status: ReplyStatus.done }}
}}
"#
    );
    compile_one("ctx_load_probe", source)
}

/// DCT-LANES/I5: a profile's tool set may name `context_load`, and the call then opens the gate
/// for the profile's write. A set that leaves it out still refuses it and the gate stays closed:
/// it reads project files, so no frame gets it unasked.
#[tokio::test]
async fn a_profile_whose_tool_set_names_context_load_opens_the_gate_with_it() {
    for (tools, named) in [("context_load, write_file", true), ("write_file", false)] {
        let setup = Setup::new();
        let pack = setup.pack.path().file_name().unwrap().to_string_lossy();
        let program = load_then_write_probe(tools, &format!("{pack}:AGENTS.md"));
        let (url, _) = serve(|_| text("done")).await;
        let session = setup.session(&url, Some(harness(program)));
        let mut events = session.subscribe();
        session.send("write a.txt".into()).unwrap();
        let seen = turn(&session, &mut events).await;
        session.stop();
        assert_eq!(
            setup.root().join("a.txt").is_file(),
            named,
            "tools: [{tools}]: {seen:?}"
        );
        if named {
            assert!(
                seen.finished.len() == 2 && seen.finished.iter().all(|(ok, _)| *ok),
                "{seen:?}"
            );
        } else {
            // The frame refuses the load before the agent sees it; the agent refuses the write.
            assert!(
                matches!(seen.finished.as_slice(), [(false, why)] if why.contains("workflow gate")),
                "{seen:?}"
            );
        }
    }
}

/// DCT-LANES/I5: the model of a profile whose tool set names `context_load` is offered it, and
/// its call runs. A set that leaves it out does not offer it.
#[tokio::test]
async fn a_profiles_model_is_offered_context_load_when_its_tool_set_names_it() {
    for (tools, offered) in [
        (
            ", tools: [context_load, write_file]",
            vec!["context_load", "write_file"],
        ),
        (", tools: [write_file]", vec!["write_file"]),
    ] {
        let named = offered.contains(&"context_load");
        let setup = Setup::new();
        let (url, bodies) = serve(|body| match step(body) {
            0 => call("context_load", json!({"references": required_refs(body)})),
            _ => text("done"),
        })
        .await;
        let session = setup.session(&url, Some(harness(model_loop_with_system(tools))));
        let mut events = session.subscribe();
        session.send("read the rules".into()).unwrap();
        let seen = turn(&session, &mut events).await;
        session.stop();
        let first = lock(&bodies).first().cloned().unwrap();
        let mut names: Vec<&str> = first["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tool| tool["function"]["name"].as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, offered);
        assert_eq!(
            seen.finished.iter().any(|(ok, _)| *ok),
            named,
            "{tools}: {seen:?}"
        );
    }
}

/// DCT-LANES/I5: the turn input of a subagent a Ratio profile runs (the shipped Aedile, through
/// its `@task` entry) carries every item its role's manifest requires, listed and with its text,
/// before the brief, in the first request the profile makes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_run_subagents_turn_input_carries_the_required_items() {
    const BRIEF: &str = "Look at the lanes and report.";
    let setup = Setup::new();
    let pack = setup.pack.path();
    std::fs::create_dir_all(pack.join("workflows")).unwrap();
    for (file, content) in [
        (
            "imperium-workflow.toml",
            "iwc = '1.2'\nname = 'lane-test'\n[hosts]\nimperium = 'IMPERIUM.md'\n[roles]\nleaf = ['workflows/AGENTS.leaf.md']\n",
        ),
        ("AGENTS.md", "Core sentinel"),
        ("IMPERIUM.md", "Imperium host sentinel"),
        ("workflows/AGENTS.leaf.md", "Leaf sentinel"),
    ] {
        std::fs::write(pack.join(file), content).unwrap();
    }
    let (url, bodies) = serve(|body| {
        if body.to_string().contains("You are Aedile") {
            return text(&doctrine_result("t1"));
        }
        match step(body) {
            0 => call(
                "spawn_agent",
                json!({"brief": BRIEF, "harness": "user:aedile"}),
            ),
            1 => call("await_tasks", json!({})),
            _ => text("root done"),
        }
    })
    .await;
    let session = setup.session_with(
        &url,
        None,
        HarnessSettings::default(),
        Some(Arc::new(Aedile)),
    );
    let mut events = session.subscribe();
    session.send("delegate it".into()).unwrap();
    let mut required = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("an event within 60 s")
            .unwrap();
        match event.event {
            SessionEvent::PermissionRequested { request_id, .. } => {
                let _ = session.respond(request_id, PermissionDecision::Allow);
            }
            SessionEvent::ContextManifest { role, items, .. } if event.agent_id != ROOT_AGENT => {
                assert_eq!(role, "leaf");
                required.extend(
                    items
                        .into_iter()
                        .filter(|item| item.required)
                        .map(|item| item.reference),
                );
            }
            SessionEvent::TurnCompleted { .. } if event.agent_id == ROOT_AGENT => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    session.stop();

    for file in ["AGENTS.md", "IMPERIUM.md", "workflows/AGENTS.leaf.md"] {
        let reference = format!("lane-test:{file}");
        assert!(required.contains(&reference), "{reference}: {required:?}");
    }
    let bodies = lock(&bodies);
    let first = bodies
        .iter()
        .find(|body| body.to_string().contains("You are Aedile"))
        .expect("the profile made a model call");
    let input = first["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .find(|content| content.contains(BRIEF))
        .expect("the brief is in the profile's conversation");
    let (before, _) = input.split_once(BRIEF).unwrap();
    for reference in &required {
        assert!(
            before.contains(&format!("- {reference} (required"))
                && before.contains(&format!("<loaded reference=\"{reference}\">")),
            "{reference} is not carried: {input}"
        );
    }
    for sentinel in ["Core sentinel", "Imperium host sentinel", "Leaf sentinel"] {
        assert!(before.contains(sentinel), "{sentinel}: {input}");
    }
}

/// [`write_probe`] with a `hook_tool` that answers `verdict`.
fn gated_probe(verdict: &str) -> Program {
    let source = format!(
        r#"meta {{ name: "gated", version: "0.1.0", description: "profile tool gate" }}

pub const HOOKS_VERSION = 1

pub harness hook_tool(tool: Untrusted<Str>, arguments: Untrusted<Str>) -> Str {{
  "{verdict}"
}}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
  context.append_turn(context.main(), turn)
  let r = result(|| tools.call_tool("write_file", json.encode({{ path: "a.txt", content: "x" }})))
  let said = match r {{
    Ok {{ value }} => "ok: {{value.text}}",
    Err {{ error }} => "err: {{text.show(error)}}",
  }}
  {{ text: said, status: ReplyStatus.done }}
}}
"#
    );
    compile_one("gated", source)
}

/// A tool the pinned profile denies is refused at dispatch, also when a Ratio call names it,
/// and a hook that answers something else than it may denies too.
#[tokio::test]
async fn a_profile_tool_gate_refuses_a_ratio_tool_call() {
    for verdict in ["deny", "hide", "allow"] {
        let setup = Setup::new();
        let (url, _) = serve(|_| text("done")).await;
        let session = setup.session(&url, Some(harness(gated_probe(verdict))));
        let mut events = session.subscribe();
        session.send("write a.txt".into()).unwrap();
        let seen = turn(&session, &mut events).await;
        session.stop();
        assert!(
            seen.finished.iter().all(|(ok, _)| !ok),
            "{verdict}: {seen:?}"
        );
        assert!(!setup.root().join("a.txt").exists(), "{verdict}: {seen:?}");
    }
}
