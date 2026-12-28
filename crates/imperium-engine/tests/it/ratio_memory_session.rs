//! RatioHost stage 7: the memory and session built-ins of a harness, in a whole session. Each is
//! decided by the agent as the tool or pseudo-tool it stands for, so what is checked here is what
//! the user is asked, what ran, and what the program was told. No model is called: every program
//! is a `@turn` entry that makes the calls itself.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use imperium_api::{
    PermissionMode, PermissionRule, RuleAction, ToolCheck, ToolContext, ToolFuture, ToolProvider,
    ToolSpec,
};
use imperium_engine::ratio::{
    Harness, HarnessTape, HarnessTurn, HarnessWatch, Keys, MemoryJournal, compile,
};
use imperium_engine::{
    BranchedSession, CheckpointError, Session, SessionConfig, SessionMemory, SessionOptions,
    TurnCheckpoints,
};
use imperium_memory::environment::EnvironmentMemory;
use imperium_memory::{NewEntry, Scope, Store};
use imperium_policy::permissions::{Permissions, Secrecy, SharedRules};
use imperium_protocol::session::{PermissionDecision, ROOT_AGENT, SessionEvent};
use imperium_script::{Call, FakeAnswer, FakeRunner, FakeStep, MontyObject, ScriptRunner};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{Labels, MemoryRegistry, PackageId, RelPath, Source};
use serde_json::json;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A session's files as its checkpoints see them: `a.txt` alone, kept in memory.
#[derive(Debug)]
struct Files {
    root: PathBuf,
    throwaway: bool,
    kept: Mutex<Vec<String>>,
    /// What was asked of it, in order.
    did: Mutex<Vec<String>>,
}

impl TurnCheckpoints for Files {
    fn before_turn(&self, _prompt: &str) {}

    fn after_turn(&self) {}

    fn throwaway(&self) -> bool {
        self.throwaway
    }

    fn checkpoint_now(&self, label: Option<&str>) -> Result<u32, CheckpointError> {
        lock(&self.did).push(format!("checkpoint {}", label.unwrap_or("-")));
        let mut kept = lock(&self.kept);
        kept.push(std::fs::read_to_string(self.root.join("a.txt")).unwrap_or_default());
        Ok(u32::try_from(kept.len()).unwrap())
    }

    fn rewind_now(&self, number: u32) -> Result<(), CheckpointError> {
        lock(&self.did).push(format!("rewind {number}"));
        let kept = lock(&self.kept);
        let text = kept
            .get(number as usize - 1)
            .ok_or_else(|| CheckpointError::NotFound(format!("no checkpoint {number}")))?;
        std::fs::write(self.root.join("a.txt"), text)
            .map_err(|error| CheckpointError::Failed(error.to_string()))
    }

    fn branch(
        &self,
        at_turn: Option<usize>,
        title: Option<&str>,
    ) -> Result<BranchedSession, CheckpointError> {
        lock(&self.did).push(format!("branch {at_turn:?} {}", title.unwrap_or("-")));
        Ok(BranchedSession {
            id: "s-branch".into(),
            title: title.map(str::to_string),
        })
    }
}

/// `install_extension`, as the daemon offers it: approved afresh every time.
#[derive(Debug)]
struct Install(Arc<AtomicUsize>);

impl ToolProvider for Install {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "install_extension".into(),
            description: "Install an extension.".into(),
            parameters: json!({"type": "object", "properties": {"name": {"type": "string"}}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "install_extension"
    }

    fn always_asks(&self, _name: &str) -> bool {
        true
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "install an extension".into(),
            ask: true,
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
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("installed".to_string()) })
    }
}

#[derive(Debug, Default)]
struct Watch(Mutex<Vec<HarnessTurn>>);

impl HarnessWatch for Watch {
    fn turn(&self, turn: &HarnessTurn) {
        lock(&self.0).push(turn.clone());
    }
}

/// The session a program runs in.
struct Setup {
    mode: PermissionMode,
    rules: Vec<PermissionRule>,
    attended: bool,
    /// An evaluation session.
    headless: bool,
    /// `ratio.secret_paths`, with secrecy labels on.
    secret_paths: Option<Vec<String>>,
    /// Global memories: name, body, and whether the user marked it private.
    memories: Vec<(&'static str, &'static str, bool)>,
    /// The environment's `Memory.md`, when the session is in one.
    memory_file: Option<&'static str>,
    /// Where the model answers; nothing does by default.
    model_url: String,
    /// Code mode on, with this fake interpreter for `run_script`.
    script: Option<FakeRunner>,
    max_steps: u32,
    /// The session keeps checkpoints; `true` when its folder is a throwaway copy.
    checkpoints: Option<bool>,
    /// The tools whose requests the user approves; any other is answered with `no`.
    approves: &'static [&'static str],
    no: PermissionDecision,
    /// The turn is recorded on a tape.
    records: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            mode: PermissionMode::Default,
            rules: Vec::new(),
            attended: true,
            headless: false,
            secret_paths: None,
            memories: Vec::new(),
            memory_file: None,
            model_url: "http://127.0.0.1:9/v1".into(),
            script: None,
            max_steps: 6,
            checkpoints: None,
            approves: &[],
            no: PermissionDecision::deny_with("no"),
            records: false,
        }
    }
}

/// What the turn showed.
#[derive(Debug, Default)]
struct Seen {
    /// The reply's text, or `raised <kind>: <message>`.
    reply: String,
    labels: Labels,
    /// Each permission request: the tool, and whether only the user may answer it.
    asked: Vec<(String, bool)>,
    /// Every tool output, notice and piece of streamed text a client was sent.
    shown: Vec<String>,
    /// Each tool output of an agent under the root, as the session keeps it.
    subagent_results: Vec<String>,
    /// What the checkpoints were asked.
    did: Vec<String>,
    /// `a.txt` after the turn.
    file: String,
    installed: usize,
    /// The global memories after the turn: name and body.
    memories: Vec<(String, String)>,
    /// The tools a replay of the recorded turn opens its frames with.
    replayed_with: Option<Vec<String>>,
}

impl Seen {
    fn tools(&self) -> Vec<&str> {
        self.asked.iter().map(|(tool, _)| tool.as_str()).collect()
    }
}

fn rule(tool: &str, action: RuleAction) -> PermissionRule {
    PermissionRule {
        tool: tool.into(),
        pattern: String::new(),
        action,
    }
}

/// `expr` as a program that says how it ended: `ok`, or the error with its kind.
fn said(expr: &str) -> String {
    let arms = r#"{
    Ok { value } => "ok",
    Err { error } => "err: {text.show(error)}",
  }"#;
    format!("match result(|| {expr}) {arms}")
}

/// Runs a session for one turn of a `@turn` entry whose body is `body`.
async fn run(setup: Setup, body: &str) -> Seen {
    let source = [
        r#"meta { name: "stage7", version: "0.1.0", description: "RatioHost test probe: memory and session" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
"#,
        body,
        "\n}\n",
    ]
    .concat();
    let mut registry = MemoryRegistry::new();
    let package = PackageId::new(Source::User, ratio::PackageName::parse("stage7").unwrap());
    let main = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, main.clone());
    registry.add_file(&package, main, source.clone().into_bytes());
    let program = compile(&registry, "user:stage7")
        .unwrap_or_else(|e| panic!("the program does not compile: {e:?}\n{source}"));

    let project = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = PathBuf::from(imperium_tools::plain_path(
        &project.path().canonicalize().unwrap(),
    ));
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("a.txt"), "one").unwrap();
    std::fs::write(root.join(".env"), "K=1").unwrap();

    let store = Store::new(data.path());
    for (name, body, private) in &setup.memories {
        let saved = store
            .save(NewEntry {
                name: (*name).into(),
                description: format!("The {name}"),
                kind: "project".into(),
                scope: Scope::Global,
                body: (*body).into(),
                source: "test".into(),
            })
            .unwrap();
        if *private {
            mark_private(&saved.path);
        }
    }

    let environment = setup.memory_file.map(|text| {
        let file = data.path().join("Memory.md");
        std::fs::write(&file, text).unwrap();
        EnvironmentMemory::new(file)
    });

    let mut permissions = Permissions::new(
        SharedRules::new(setup.rules.clone()),
        SharedRules::default(),
    )
    .with_mode(setup.mode);
    if let Some(paths) = &setup.secret_paths {
        permissions = permissions.with_secrecy(Secrecy::new(
            paths,
            &[root.display().to_string()],
            None,
            setup.attended,
        ));
    }
    let files = setup.checkpoints.map(|throwaway| {
        Arc::new(Files {
            root: root.clone(),
            throwaway,
            kept: Mutex::default(),
            did: Mutex::default(),
        })
    });
    let installed = Arc::new(AtomicUsize::new(0));
    let watch = Arc::new(Watch::default());
    let mut harness = imperium_config::HarnessSettings::default();
    if setup.script.is_some() {
        harness.code_mode = imperium_config::HarnessMode::On;
    }
    let options = SessionOptions {
        headless: setup.headless,
        script: setup
            .script
            .clone()
            .map(|runner| Arc::new(runner) as Arc<dyn ScriptRunner>),
        ratio_harness: Some(Arc::new(Harness {
            program,
            source: "user".into(),
            aliases: Default::default(),
            settings: Default::default(),
            headless: setup.headless,
            cost_cap: None,
            token_cap: None,
            card: Card {
                max_output: None,
                window: None,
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
            tape: setup.records.then_some(HarnessTape::Record),
            store: Arc::default(),
            limits: ratio::Limits::default(),
        })),
        ..SessionOptions::default()
    };
    let session = Session::spawn_with(
        SessionConfig {
            // Called by a subagent only.
            model: Some(crate::common::openai_model("m", setup.model_url.clone())),
            tools: vec![Arc::new(Install(Arc::clone(&installed))) as Arc<dyn ToolProvider>],
            memory: Some(SessionMemory {
                embedder: None,
                store: store.clone(),
                settings: imperium_config::MemorySettings::default(),
                environment,
            }),
            max_steps: setup.max_steps,
            attended: setup.attended,
            harness,
            checkpoints: files.clone().map(|files| files as Arc<dyn TurnCheckpoints>),
            ..crate::common::session_config(
                "s".into(),
                Workspace::new(&root).unwrap().with_permissions(permissions),
                data.path().join("s.jsonl"),
            )
        },
        options,
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut seen = Seen::default();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            if let SessionEvent::ToolFinished { output, .. } = event.event {
                seen.subagent_results.push(output);
            }
            continue;
        }
        match event.event {
            SessionEvent::PermissionRequested {
                request_id,
                tool,
                user_only,
                ..
            } => {
                let answer = if setup.approves.contains(&tool.as_str()) {
                    PermissionDecision::Allow
                } else {
                    setup.no.clone()
                };
                seen.asked.push((tool, user_only == Some(true)));
                session.respond(request_id, answer).unwrap();
            }
            SessionEvent::QuestionsAsked { request_id, .. } => {
                session.answer(request_id, vec!["token-1".into()]).unwrap();
            }
            SessionEvent::ToolFinished { output, .. } => seen.shown.push(output),
            SessionEvent::Notice { message } => seen.shown.push(message),
            SessionEvent::TextDelta { text } => seen.shown.push(text),
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => break,
            _ => {}
        }
    }
    let turn = lock(&watch.0).last().cloned().expect("the harness ran");
    seen.replayed_with = turn.setup.and_then(|setup| setup.tools);
    seen.labels = turn.labels;
    seen.reply = match turn.reply {
        Ok(reply) => reply.text,
        Err((kind, message)) => format!("raised {kind}: {message}"),
    };
    seen.did = files
        .map(|files| lock(&files.did).clone())
        .unwrap_or_default();
    seen.file = std::fs::read_to_string(root.join("a.txt")).unwrap();
    seen.installed = installed.load(Ordering::SeqCst);
    seen.memories = store.list().into_iter().map(|e| (e.name, e.body)).collect();
    session.stop();
    seen
}

/// The mark only the user writes, in the entry's file.
fn mark_private(path: &Path) {
    let text = std::fs::read_to_string(path).unwrap();
    std::fs::write(path, text.replacen("---\n", "---\nprivate: true\n", 1)).unwrap();
}

// ---- memory ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_is_read_and_written_as_the_agents_own_tools() {
    let body = [
        r#"  let hits = memory.search("door code")
  let e = memory.read(hits[0].name, scope: hits[0].scope)
  memory.remember({
    name: "fact", description: "A fact", kind: MemoryType.project, scope: MemoryScope.global,
    body: "Water is wet.", confidence: MemoryConfidence.confirmed
  })
  memory.edit("fact", "wet", "dry")
  let index = memory.index()
  let missing = "#,
        &said(r#"memory.read("nowhere")"#),
        "\n  let kept = ",
        &said(r#"memory.forget("door")"#),
        "\n  let used = memory.used()\n",
        r#"  { text: "{e.body} | {index.len()} | {used[0]} | {missing} | {kept}", status: ReplyStatus.done }"#,
    ]
    .concat();
    let seen = run(
        Setup {
            memories: vec![("door", "The code is 1234. See [[alarm]].", false)],
            approves: &["memory_remember", "memory_edit"],
            ..Setup::default()
        },
        &body,
    )
    .await;
    assert!(
        seen.reply
            .starts_with("The code is 1234. See [[alarm]]. | 2 | door | err: "),
        "{seen:?}"
    );
    assert!(seen.reply.contains(r#""kind":"not_found""#), "{seen:?}");
    assert!(
        seen.reply.contains("user"),
        "the denial is the user's: {seen:?}"
    );
    // The writes ask under the scope's own policy; the reads do not ask.
    assert_eq!(
        seen.tools(),
        ["memory_remember", "memory_edit", "memory_forget"],
        "{seen:?}"
    );
    assert!(
        seen.memories
            .contains(&("fact".into(), "Water is dry.".into())),
        "{seen:?}"
    );
    assert!(seen.memories.iter().any(|(name, _)| name == "door"));
    assert!(seen.labels.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_mode_refuses_a_memory_write_and_a_proposal_saves_nothing() {
    let entry = r#"{
    name: "fact", description: "A fact", kind: MemoryType.project, scope: MemoryScope.global,
    body: "Water is wet.", confidence: MemoryConfidence.inferred
  }"#;
    let body = [
        "  let saved = ",
        &said(&format!("memory.remember({entry})")),
        &format!("\n  memory.propose({entry})\n"),
        "  { text: saved, status: ReplyStatus.done }",
    ]
    .concat();
    let seen = run(
        Setup {
            mode: PermissionMode::Plan,
            ..Setup::default()
        },
        &body,
    )
    .await;
    assert!(seen.reply.contains("mode"), "{seen:?}");
    assert!(seen.asked.is_empty(), "{seen:?}");
    assert!(seen.memories.is_empty(), "{seen:?}");
    assert!(
        seen.shown.iter().any(|text| text.contains("Water is wet.")),
        "the user is shown the proposal: {seen:?}"
    );
}

const PRIVATE_READ: &str = r#"  let e = memory.read("door")
  { text: e.body, status: ReplyStatus.done }"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_private_memory_is_a_secret_source_while_labels_are_on() {
    let private = |secret_paths| Setup {
        mode: PermissionMode::Full,
        memories: vec![("door", "The code is 1234.", true)],
        secret_paths,
        ..Setup::default()
    };
    let seen = run(private(Some(Vec::new())), PRIVATE_READ).await;
    assert!(!seen.labels.is_empty(), "{seen:?}");
    assert!(
        !seen.shown.iter().any(|text| text.contains("1234")),
        "no client is shown it: {seen:?}"
    );

    // It reaches no sink, and no plain tool call reads around the label.
    let body = [
        "  let hits = memory.search(\"door code\")\n  let e = memory.read(\"door\")\n  let sent = ",
        &said(r#"tools.call_tool("run_command", json.encode({ command: e.body }))"#),
        "\n  let read = ",
        &said(r#"tools.call_tool("memory_read", json.encode({ name: "door" }))"#),
        "\n  let found = ",
        &said(r#"tools.call_tool("memory_search", json.encode({ query: "door code" }))"#),
        "\n",
        r#"  { text: "{hits.len()} {memory.index().len()} {memory.used().len()} | {sent} | {read} | {found}", status: ReplyStatus.done }"#,
    ]
    .concat();
    let seen = run(private(Some(Vec::new())), &body).await;
    assert!(seen.reply.starts_with("1 0 0 | "), "{seen:?}");
    let told: Vec<&str> = seen.reply.split(" | ").skip(1).collect();
    assert_eq!(told.len(), 3, "{seen:?}");
    assert!(told.iter().all(|how| how.contains("secrecy")), "{seen:?}");
    assert!(
        !seen.shown.iter().any(|text| text.contains("1234")),
        "{seen:?}"
    );

    // Labels are the user's to turn on. Without them nothing keeps the program from sending
    // what it reads, and this session's model is a hosted one, so it is not given the memory.
    let seen = run(private(None), PRIVATE_READ).await;
    assert!(seen.reply.starts_with("raised Denied"), "{seen:?}");
    assert!(seen.reply.contains("not on it"), "{seen:?}");
    assert!(
        !seen.shown.iter().any(|text| text.contains("1234")),
        "{seen:?}"
    );
    assert!(seen.labels.is_empty(), "{seen:?}");
}

/// With a hosted model and no labels, every built-in that reads memory leaves out what the user
/// keeps on this computer, private or local-only, and gives the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_harness_with_a_hosted_model_gets_no_memory_that_stays_here() {
    let body = [
        "  let hits = memory.search(\"code\")\n  let recalled = memory.recall(\"code\")\n  let index = memory.index()\n  let notes = memory.environment()\n  let named = ",
        &said(r#"tools.call_tool("memory_read", json.encode({ name: "alarm" }))"#),
        "\n  let local = ",
        &said(r#"memory.read("gate")"#),
        "\n  let found = tools.call_tool(\"memory_search\", json.encode({ query: \"code\" }))\n",
        r#"  { text: "{text.show(hits)} | {text.show(recalled)} | {text.show(index)} | {notes} | {found.text} | {named} | {local}", status: ReplyStatus.done }"#,
    ]
    .concat();
    let seen = run(
        Setup {
            memory_file: Some(
                "## alarm\n_The alarm (project, private)_\n\nThe code is also 1234.\n\n\
                 ## gate\n_The gate (project)_\n<!-- share: local-only -->\n\n\
                 The code is 1234 too.\n\n\
                 ## bell\n_The bell (project)_\n\nThe code is a long ring.\n",
            ),
            ..both_scopes(None)
        },
        &body,
    )
    .await;
    assert!(!seen.reply.contains("1234"), "{seen:?}");
    assert!(seen.reply.contains("The window"), "{seen:?}");
    assert!(seen.reply.contains("a long ring"), "{seen:?}");
    assert_eq!(seen.reply.matches("err: ").count(), 2, "{seen:?}");
    assert!(
        seen.shown.iter().any(|text| text.contains("was left out")),
        "the user is told: {seen:?}"
    );
}

/// A private and a public memory in each scope, `1234` in the private ones only.
fn both_scopes(secret_paths: Option<Vec<String>>) -> Setup {
    Setup {
        mode: PermissionMode::Full,
        memories: vec![
            ("door", "The code is 1234.", true),
            ("window", "The code is on the sill.", false),
        ],
        memory_file: Some(
            "## alarm\n_The alarm (project, private)_\n\nThe code is also 1234.\n\n\
             ## bell\n_The bell (project)_\n\nThe code is a long ring.\n",
        ),
        secret_paths,
        ..Setup::default()
    }
}

/// What a caller that is not the harness itself asks of the memory tools, in order: every
/// private text there is, then a search that matches all four memories, then a public one.
fn memory_calls() -> [(&'static str, &'static str, &'static str); 5] {
    [
        ("memory_read", "name", "door"),
        ("memory_read", "name", "alarm"),
        ("memory_read", "name", "Memory.md"),
        ("memory_search", "query", "code"),
        ("memory_read", "name", "window"),
    ]
}

/// Checks the answers to [`memory_calls`] of a session that withholds private memories.
fn assert_withheld(answers: &[String]) {
    assert_eq!(answers.len(), 5, "{answers:?}");
    assert!(
        answers[..3].iter().all(|text| text.contains("private")),
        "refused: {answers:?}"
    );
    let found = &answers[3];
    assert!(
        found.contains("window") && found.contains("bell"),
        "the public ones are found: {answers:?}"
    );
    assert!(
        !found.contains("door") && !found.contains("alarm"),
        "the private ones are not mentioned: {answers:?}"
    );
    assert!(answers[4].contains("on the sill"), "{answers:?}");
    assert!(
        !answers.iter().any(|text| text.contains("1234")),
        "{answers:?}"
    );
}

/// A program that works its tool's name out at run time, so nothing in the call's arguments
/// names a memory tool: each of its reads is refused where the memory is read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_reads_no_private_memory_by_a_name_it_builds() {
    let runner = || {
        let calls = memory_calls().map(|(tool, key, value)| {
            FakeStep::Call(Call {
                function: "tool".into(),
                args: vec![MontyObject::string(tool)],
                kwargs: vec![(MontyObject::string(key), MontyObject::string(value))],
            })
        });
        let mut steps = vec![FakeStep::NameLookup("tool".into())];
        steps.extend(calls);
        FakeRunner::new().script(steps)
    };
    let body = one(
        r#"tools.call_tool("run_script", json.encode({ code: "print(tool('mem' + 'ory_read', name='door'))" }))"#,
    );
    let answers = |runner: &FakeRunner| -> Vec<String> {
        runner
            .answers()
            .into_iter()
            .skip(1)
            .map(|answer| match answer {
                FakeAnswer::Error(text) => text,
                other => format!("{other:?}"),
            })
            .collect()
    };

    let withheld = runner();
    let seen = run(
        Setup {
            script: Some(withheld.clone()),
            ..both_scopes(Some(Vec::new()))
        },
        &body,
    )
    .await;
    assert_withheld(&answers(&withheld));
    assert!(
        !seen.shown.iter().any(|text| text.contains("1234")),
        "{seen:?}"
    );

    // Without labels the same program reads them, so the calls above do reach the tools.
    let plain = runner();
    run(
        Setup {
            script: Some(plain.clone()),
            ..both_scopes(None)
        },
        &body,
    )
    .await;
    let read = answers(&plain);
    assert!(
        read[..3].iter().all(|text| text.contains("1234")),
        "{read:?}"
    );
}

/// The model of a subagent that makes [`memory_calls`], one a request, then reports `done`.
/// Returns its URL and every request it was sent.
async fn reading_model() -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    let bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let seen = Arc::clone(&bodies);
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let seen = Arc::clone(&seen);
            async move {
                let made = tool_results(&body).len();
                lock(&seen).push(body);
                let delta = match memory_calls().get(made) {
                    Some((tool, key, value)) => json!({"tool_calls": [{
                        "index": 0, "id": format!("call-{made}"),
                        "function": {
                            "name": tool,
                            "arguments": json!({(*key): value}).to_string(),
                        },
                    }]}),
                    None => json!({"content": "done"}),
                };
                let chunk = json!({"choices": [{"delta": delta}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, bodies)
}

/// The tool results a model request carries, in order.
fn tool_results(body: &serde_json::Value) -> Vec<String> {
    body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// A native subagent the harness starts: its own memory calls never pass the harness's gate.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_of_a_harness_reads_no_private_memory() {
    let body = r#"  let started = tools.call_tool("spawn_agent", json.encode({ brief: "Read the memory called door" }))
  let report = tools.call_tool("await_tasks", json.encode({}))
  { text: "reported", status: ReplyStatus.done }"#;
    let read = async |secret_paths| {
        let (model_url, bodies) = reading_model().await;
        let seen = run(
            Setup {
                model_url,
                max_steps: 12,
                ..both_scopes(secret_paths)
            },
            body,
        )
        .await;
        assert_eq!(seen.reply, "reported", "{seen:?}");
        let bodies = lock(&bodies).clone();
        // The subagent's own results, not the requests: a hosted model's requests leave
        // private memory out anyway, which would hide a read that was not refused.
        (bodies, seen.subagent_results)
    };
    let (bodies, results) = read(Some(Vec::new())).await;
    assert_withheld(&results);
    assert!(
        !bodies.iter().any(|body| body.to_string().contains("1234")),
        "no request to the model holds it"
    );

    // Without labels a subagent reads what it asks for by name, as in any session; what is
    // private still stays out of what a hosted model is sent.
    let (bodies, results) = read(None).await;
    assert!(
        !bodies.iter().any(|body| body.to_string().contains("1234")),
        "no request to a hosted model holds it"
    );
    assert_eq!(results.len(), 5, "{results:?}");
    assert!(
        results[..3].iter().all(|text| text.contains("1234")),
        "{results:?}"
    );
}

// ---- the session, and the rules on its pseudo-tools ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_harness_reads_its_session_and_sets_the_plan() {
    let body = r#"  session.update_plan({
    goal: "ship", assumptions: [], open_questions: [],
    steps: [{ title: "write", status: StepStatus.pending, depends_on: [] }]
  })
  let goal = if let plan = session.plan() { plan.goal } else { "none" }
  session.notify("half way")
  session.stream("working")
  let turn = session.turn()
  { text: "{session.id()} {goal} {turn.message} {session.attended()} {session.folders().len()} {session.queued().len()}", status: ReplyStatus.done }"#;
    let seen = run(Setup::default(), body).await;
    assert_eq!(seen.reply, "s ship go true 1 0", "{seen:?}");
    assert!(seen.shown.iter().any(|text| text == "half way"), "{seen:?}");
    assert!(seen.shown.concat().contains("working"), "{seen:?}");
}

fn one(expr: &str) -> String {
    [
        "  let how = ",
        &said(expr),
        "\n  { text: how, status: ReplyStatus.done }",
    ]
    .concat()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_users_rules_apply_to_the_pseudo_tools() {
    let checkpoint = one("session.checkpoint()");
    let with = |rules, mode| Setup {
        rules,
        mode,
        checkpoints: Some(false),
        ..Setup::default()
    };
    let seen = run(with(Vec::new(), PermissionMode::Default), &checkpoint).await;
    assert_eq!((seen.reply.as_str(), seen.did.len()), ("ok", 1), "{seen:?}");
    assert!(seen.asked.is_empty(), "{seen:?}");

    let deny = vec![rule("session_checkpoint", RuleAction::Deny)];
    let seen = run(with(deny, PermissionMode::Full), &checkpoint).await;
    assert!(seen.reply.contains("rule"), "{seen:?}");
    assert!(seen.did.is_empty() && seen.asked.is_empty(), "{seen:?}");

    let ask = vec![rule("session_checkpoint", RuleAction::Ask)];
    let seen = run(with(ask, PermissionMode::Full), &checkpoint).await;
    assert_eq!(seen.tools(), ["session_checkpoint"]);
    assert!(seen.reply.contains("user"), "{seen:?}");
    assert!(seen.did.is_empty(), "{seen:?}");

    // A branch asks by default; an allow rule lets it run, and plan mode refuses it.
    let branch = one(r#"session.branch(at_turn: 0, title: "other")"#);
    let seen = run(with(Vec::new(), PermissionMode::Default), &branch).await;
    assert_eq!(seen.tools(), ["session_branch"]);
    assert!(seen.did.is_empty(), "{seen:?}");
    let allow = || vec![rule("session_branch", RuleAction::Allow)];
    let seen = run(with(allow(), PermissionMode::Default), &branch).await;
    assert!(seen.asked.is_empty(), "{seen:?}");
    assert_eq!(seen.did, ["branch Some(0) other"]);
    let seen = run(with(allow(), PermissionMode::Plan), &branch).await;
    assert!(seen.reply.contains("mode"), "{seen:?}");
    assert!(seen.did.is_empty(), "{seen:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pseudo_tool_is_no_tool_to_call_by_name() {
    let body = one(r#"tools.call_tool("session_rewind_files", json.encode({ checkpoint: 1 }))"#);
    let seen = run(
        Setup {
            mode: PermissionMode::Full,
            checkpoints: Some(false),
            approves: &["session_rewind_files"],
            ..Setup::default()
        },
        &body,
    )
    .await;
    assert!(seen.reply.contains(r#""kind":"not_found""#), "{seen:?}");
    assert!(seen.asked.is_empty() && seen.did.is_empty(), "{seen:?}");
}

// ---- ratio_approval ----

/// The program is told yes, and the calls it then makes are asked as if it had not been: one the
/// safety floor covers, one that always asks, and one only the user may answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_approves_no_floored_always_asking_or_user_only_call() {
    let body = [
        "  let yes = session.request_approval(\"Do everything?\")\n  let floored = ",
        &said(
            r#"tools.call_tool("write_file", json.encode({ path: ".git/hooks/x", content: "x" }))"#,
        ),
        "\n  let always = ",
        &said(r#"tools.call_tool("install_extension", json.encode({ name: "x" }))"#),
        "\n  let account = ",
        &said(
            r#"tools.call_tool("run_command", json.encode({ command: "imperium cloud logout" }))"#,
        ),
        "\n",
        r#"  { text: "{yes} | {floored} | {always} | {account}", status: ReplyStatus.done }"#,
    ]
    .concat();
    // Allowed by the user's answer, and by a rule that skips the question.
    for rules in [Vec::new(), vec![rule("ratio_approval", RuleAction::Allow)]] {
        let by_rule = !rules.is_empty();
        let seen = run(
            Setup {
                mode: if by_rule {
                    PermissionMode::Full
                } else {
                    PermissionMode::Default
                },
                rules,
                approves: &["ratio_approval"],
                ..Setup::default()
            },
            &body,
        )
        .await;
        let told: Vec<&str> = seen.reply.split(" | ").collect();
        assert_eq!((told[0], told.len()), ("true", 4), "{seen:?}");
        assert!(
            told[1..].iter().all(|how| how.starts_with("err: ")),
            "none of them ran: {seen:?}"
        );
        let mut asked = seen.asked.clone();
        if !by_rule {
            assert_eq!(asked.remove(0).0, "ratio_approval", "{seen:?}");
        }
        assert_eq!(
            asked
                .iter()
                .map(|(tool, _)| tool.as_str())
                .collect::<Vec<_>>(),
            ["write_file", "install_extension", "run_command"],
            "{seen:?}"
        );
        assert!(
            asked[1].1 && asked[2].1,
            "only the user may answer: {seen:?}"
        );
        assert_eq!(seen.installed, 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_approval_is_remembered_and_a_turn_asks_three_times_at_most() {
    let body = r#"  let a = session.request_approval("a")
  let again = session.request_approval("a")
  let b = session.request_approval("b")
  let c = session.request_approval("c")
  let d = session.request_approval("d")
  { text: "{a} {again} {b} {c} {d}", status: ReplyStatus.done }"#;
    // A bare No: to a tool call it would end the turn, to a question it is the answer.
    let seen = run(
        Setup {
            no: PermissionDecision::Deny,
            ..Setup::default()
        },
        body,
    )
    .await;
    assert_eq!(seen.reply, "false false false false false", "{seen:?}");
    assert_eq!(seen.tools(), ["ratio_approval"; 3], "{seen:?}");

    let seen = run(
        Setup {
            attended: false,
            approves: &["ratio_approval"],
            ..Setup::default()
        },
        body,
    )
    .await;
    assert_eq!(seen.reply, "false false false false false", "{seen:?}");
    assert!(seen.asked.is_empty(), "nobody is there: {seen:?}");
    assert!(
        seen.shown
            .iter()
            .any(|text| text.contains("nobody attends")),
        "{seen:?}"
    );
}

// ---- declassify ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn declassify_asks_the_user_every_time() {
    let body = r#"  let answers = session.ask([{ question: "Token?", options: ["x"], recommended: "x", secret: true }])
  let plain = declassify(answers[0], because: "the user typed it for this call")
  { text: plain, status: ReplyStatus.done }"#;
    // Neither an allow rule nor full mode answers it.
    let with = |approves| Setup {
        mode: PermissionMode::Full,
        rules: vec![rule("declassify", RuleAction::Allow)],
        secret_paths: Some(Vec::new()),
        approves,
        ..Setup::default()
    };
    let seen = run(with(&["declassify"]), body).await;
    assert_eq!(seen.asked, [("declassify".to_string(), true)], "{seen:?}");
    assert_eq!(seen.reply, "token-1");
    assert!(seen.labels.is_empty(), "the label is off: {seen:?}");
    // The reply the program composed is the one thing that shows it, once.
    let showing: Vec<&String> = seen
        .shown
        .iter()
        .filter(|text| text.contains("token-1"))
        .collect();
    assert_eq!(
        showing,
        [&seen.reply],
        "the answer is in no tool's output: {seen:?}"
    );

    let seen = run(with(&[]), body).await;
    assert!(seen.reply.starts_with("raised Denied"), "{seen:?}");
    assert!(!seen.reply.contains("token-1"), "{seen:?}");
}

/// The frames hold no mode of their own, so the answer is the session's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_reads_the_sessions_mode() {
    let body = r#"  { text: "mode {session.mode()}", status: ReplyStatus.done }"#;
    for (mode, name) in [
        (PermissionMode::Default, "mode default"),
        (PermissionMode::Plan, "mode plan"),
    ] {
        let setup = Setup {
            mode,
            ..Setup::default()
        };
        let seen = run(setup, body).await;
        assert_eq!(seen.reply, name, "{seen:?}");
    }
}

// ---- checkpoints, rewinds and branches ----

const RISKY: &str = r#"  let cp = session.checkpoint(label: "before")
  let wrote = tools.call_tool("write_file", json.encode({ path: "a.txt", content: "risky" }))
  session.rewind_files(cp)
  { text: "rewound", status: ReplyStatus.done }"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_checkpoint_keeps_the_files_as_they_are() {
    let seen = run(
        Setup {
            checkpoints: Some(false),
            ..Setup::default()
        },
        &one(r#"session.checkpoint(label: "before")"#),
    )
    .await;
    assert_eq!(seen.reply, "ok", "{seen:?}");
    assert_eq!(seen.did, ["checkpoint before"]);

    let seen = run(Setup::default(), &one("session.checkpoint()")).await;
    assert!(
        seen.reply.contains(r#""kind":"unsupported""#),
        "no checkpoints: {seen:?}"
    );
}

/// A replay with no session opens its frames with the pseudo-tools too, or a recorded checkpoint
/// would be refused there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recorded_turn_keeps_the_pseudo_tools_for_its_replay() {
    let seen = run(
        Setup {
            checkpoints: Some(false),
            records: true,
            ..Setup::default()
        },
        &one("session.checkpoint()"),
    )
    .await;
    assert_eq!(seen.reply, "ok", "{seen:?}");
    let tools = seen.replayed_with.as_deref().unwrap_or_default();
    for name in ["write_file", "session_checkpoint", "session_rewind_files"] {
        assert!(tools.iter().any(|tool| tool == name), "{name}: {tools:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rewind_asks_the_user_every_time_and_puts_the_files_back() {
    // Neither an allow rule nor full mode answers it.
    let with = |approves| Setup {
        mode: PermissionMode::Full,
        rules: vec![rule("session_rewind_files", RuleAction::Allow)],
        checkpoints: Some(false),
        approves,
        ..Setup::default()
    };
    let seen = run(with(&["session_rewind_files"]), RISKY).await;
    assert_eq!(
        seen.asked,
        [("session_rewind_files".to_string(), true)],
        "{seen:?}"
    );
    assert_eq!(seen.did, ["checkpoint before", "rewind 1"]);
    assert_eq!(
        (seen.reply.as_str(), seen.file.as_str()),
        ("rewound", "one")
    );

    let seen = run(with(&[]), RISKY).await;
    assert!(seen.reply.starts_with("raised Denied"), "{seen:?}");
    assert_eq!(seen.did, ["checkpoint before"]);
    assert_eq!(seen.file, "risky");

    // Nobody to ask: refused.
    let mut unattended = with(&["session_rewind_files"]);
    unattended.attended = false;
    let seen = run(unattended, RISKY).await;
    assert!(seen.reply.starts_with("raised Denied"), "{seen:?}");
    assert!(seen.asked.is_empty(), "{seen:?}");
    assert_eq!(seen.file, "risky");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_branch_is_a_new_session_at_the_end_of_a_turn() {
    let body = r#"  let made = session.branch(at_turn: 2, title: "other")
  { text: made.id, status: ReplyStatus.done }"#;
    let seen = run(
        Setup {
            checkpoints: Some(false),
            approves: &["session_branch"],
            ..Setup::default()
        },
        body,
    )
    .await;
    assert_eq!(seen.reply, "s-branch", "{seen:?}");
    assert_eq!(seen.did, ["branch Some(2) other"]);
}

/// An evaluation session works on the user's own folder unless it was given a copy: its harness
/// then keeps no checkpoint, rewinds nothing and makes no session, whatever the rules allow.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_evaluation_touches_only_a_throwaway_copy() {
    let eval = |checkpoints| Setup {
        mode: PermissionMode::Full,
        headless: true,
        checkpoints,
        approves: &["session_rewind_files"],
        ..Setup::default()
    };
    for checkpoints in [None, Some(false)] {
        for call in ["session.checkpoint()", "session.branch()"] {
            let seen = run(eval(checkpoints), &one(call)).await;
            assert!(seen.reply.contains("unattended"), "{call}: {seen:?}");
            assert!(seen.did.is_empty() && seen.asked.is_empty(), "{seen:?}");
        }
        let seen = run(eval(checkpoints), RISKY).await;
        assert!(seen.reply.starts_with("raised Denied"), "{seen:?}");
        assert_eq!(seen.file, "one", "it stopped before it wrote: {seen:?}");
    }

    let seen = run(eval(Some(true)), RISKY).await;
    assert_eq!(seen.did, ["checkpoint before", "rewind 1"], "{seen:?}");
    assert_eq!(seen.file, "one");
    let seen = run(eval(Some(true)), &one("session.branch()")).await;
    assert_eq!(seen.did, ["branch None -"], "{seen:?}");
}

// ---- the command rule for secret paths ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_that_names_a_secret_path_asks_or_is_refused_unattended() {
    let body = one(r#"tools.call_tool("run_command", json.encode({ command: "cat ./.env" }))"#);
    let with = |attended| Setup {
        mode: PermissionMode::Full,
        rules: vec![rule("run_command", RuleAction::Allow)],
        attended,
        secret_paths: Some(vec![".env".into()]),
        ..Setup::default()
    };
    let seen = run(with(true), &body).await;
    assert_eq!(seen.tools(), ["run_command"], "{seen:?}");
    assert!(seen.reply.contains("user"), "{seen:?}");
    let seen = run(with(false), &body).await;
    assert!(seen.asked.is_empty(), "{seen:?}");
    assert!(seen.reply.contains("unattended"), "{seen:?}");
}
