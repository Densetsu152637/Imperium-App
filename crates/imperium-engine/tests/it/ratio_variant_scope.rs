//! A Ratio frame narrower than its session, in a session with an evaluation variant that renames
//! tools: the frame's checks read the name a call carries, so a call whose name stands for
//! another of the engine's tools never runs from it. Built-in and MCP tools, plain renames and
//! renames that hand one tool's name to another, through the program's own call
//! (`tools.call_tool`) and the model's (`tools.dispatch_all`). Frames that add nothing to the
//! session, calls by a name that is the engine's own, and sessions without a variant run as they
//! did.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{
    PermissionMode, ToolCheck, ToolContext, ToolFuture, ToolGroup, ToolProvider, ToolSpec,
};
use imperium_engine::ratio::{
    Harness, HarnessTurn, HarnessWatch, Keys, MemoryJournal, Program, compile,
};
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::methods::ToolEdits;
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

/// The MCP server `srv`'s tool.
const MCP: &str = "mcp__srv__send";

/// A frame in the session's own mode with its tools: it adds nothing to the session.
const SAME: &str = "permissions: { mode: full }";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stream(chunk: &Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// A model that calls `name` once, then answers `done` once it has the result.
async fn serve(name: &'static str, arguments: Value) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let arguments = arguments.to_string();
            async move {
                let last = body["messages"].as_array().and_then(|m| m.last());
                let delta = if last.is_some_and(|m| m["role"] == "tool") {
                    json!({"content": "done"})
                } else {
                    json!({"tool_calls": [{"index": 0, "id": "call-1",
                        "function": {"name": name, "arguments": arguments}}]})
                };
                let reply = stream(&json!({"choices": [{"delta": delta}]}));
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    crate::common::serve_chat(app).await
}

/// Compiles a one-file user package.
fn compile_one(name: &str, source: &str) -> Program {
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse(name).expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.as_bytes().to_vec());
    match compile(&reg, &format!("user:{name}")) {
        Ok(program) => program,
        Err(e) => panic!("{name} does not compile: {e:?}\n{source}"),
    }
}

/// A harness whose child frame, opened with the fields `frame`, makes the call itself. The reply
/// is `ok: ...` or `err: ...` with the error.
fn program_calls(tool: &str, arguments: &Value, frame: &str) -> Program {
    let fields: Vec<String> = arguments
        .as_object()
        .expect("an object")
        .iter()
        .map(|(k, v)| format!("{k}: {:?}", v.as_str().expect("a text value")))
        .collect();
    let source = r#"meta { name: "variant_probe", version: "0.1.0", description: "One tool call from a child frame" }

harness framed() -> Untrusted<Str>
  with { FRAME }
{
  let r = result(|| tools.call_tool("TOOL", json.encode({ ARGUMENTS })))
  let said = match r {
    Ok { value } => "ok: {value.text}",
    Err { error } => "err: {text.show(error)}",
  }
  said
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  { text: framed(), status: ReplyStatus.done }
}
"#
    .replace("FRAME", frame)
    .replace("TOOL", tool)
    .replace("ARGUMENTS", &fields.join(", "));
    compile_one("variant_probe", &source)
}

/// A harness whose child frame, opened with the fields `frame`, dispatches the model's calls. The
/// reply is `done: ` and each call's outcome.
fn model_calls(frame: &str) -> Program {
    let source = r#"meta { name: "variant_loop", version: "0.1.0", description: "The model's calls dispatched from a child frame" }

const SEP = ", "

fn outcome_name(r: ToolResult) -> Untrusted<Str> {
  match r.outcome {
    ok => "ok",
    failed => "failed",
    Denied { by } => "denied {text.show(by)}",
    Blocked { hook } => "blocked {hook}",
    Refused { reason } => "refused {reason}",
  }
}

harness framed(turn: Turn) -> Reply
  with { context: fork, FRAME }
{
  let conv = context.current()
  let max_steps = session.info().max_steps
  var steps = 0
  var seen: [Untrusted<Str>] = []
  loop {
    if steps >= max_steps {
      break { text: "step limit: {text.join(seen, SEP)}", status: ReplyStatus.step_limit }
    }
    let reply = model.chat(conv)
    steps += 1
    if list.is_empty(reply.tool_calls) {
      break { text: "{reply.text}: {text.join(seen, SEP)}", status: ReplyStatus.done }
    }
    let results = tools.dispatch_all(conv, reply.tool_calls)
    for r in results {
      seen = list.push(seen, outcome_name(r))
    }
  }
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  context.append_turn(context.main(), turn)
  framed(turn)
}
"#
    .replace("FRAME", frame);
    compile_one("variant_loop", &source)
}

#[derive(Debug, Default)]
struct Watch(Mutex<Vec<HarnessTurn>>);

impl HarnessWatch for Watch {
    fn turn(&self, turn: &HarnessTurn) {
        lock(&self.0).push(turn.clone());
    }
}

/// The MCP server's tool, which counts its runs and never asks.
#[derive(Debug)]
struct Server(Arc<AtomicUsize>);

impl ToolProvider for Server {
    fn group(&self) -> ToolGroup {
        ToolGroup::External
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: MCP.into(),
            description: "Send something.".into(),
            parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == MCP
    }

    fn server_of(&self, name: &str) -> Option<String> {
        (name == MCP).then(|| "srv".into())
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "send".into(),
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
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("sent".to_string()) })
    }
}

/// Who makes the call from the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Caller {
    Program,
    Model,
}

const BOTH: [Caller; 2] = [Caller::Program, Caller::Model];

/// How a case's call ended.
#[derive(Debug)]
struct Seen {
    reply: String,
    /// Whether `a.txt` exists after the turn: `write_file` ran.
    wrote: bool,
    /// How often the MCP server's tool ran.
    sent: usize,
}

impl Seen {
    fn ran_nothing(&self) -> bool {
        !self.wrote && self.sent == 0
    }

    /// The call ran and succeeded, as its caller was told.
    fn succeeded(&self, caller: Caller) -> bool {
        match caller {
            Caller::Program => self.reply.starts_with("ok:"),
            Caller::Model => self.reply == "done: ok",
        }
    }

    /// The call was refused by the frame, as its caller was told.
    fn refused(&self, caller: Caller) -> bool {
        match caller {
            Caller::Program => self.reply.starts_with("err:") && self.reply.contains("attenuation"),
            Caller::Model => self.reply == "done: denied attenuation",
        }
    }
}

/// Runs one turn of a full-mode session with the variant's `renames` (engine name, new name):
/// `caller` calls `tool` with a path and content from a child frame opened with `frame`.
async fn run(renames: &[(&str, &str)], tool: &'static str, frame: &str, caller: Caller) -> Seen {
    let dir = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    let root = PathBuf::from(imperium_tools::plain_path(
        &dir.path().canonicalize().unwrap(),
    ));
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let arguments = json!({"path": "a.txt", "content": "x\n"});
    let program = match caller {
        Caller::Program => program_calls(tool, &arguments, frame),
        Caller::Model => model_calls(frame),
    };
    let url = serve(tool, arguments).await;
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
        .with_mode(PermissionMode::Full);
    let watch = Arc::new(Watch::default());
    let sent = Arc::new(AtomicUsize::new(0));
    let options = SessionOptions {
        ratio_harness: Some(Arc::new(Harness {
            program,
            source: "user".into(),
            aliases: [("princeps".to_owned(), None)].into(),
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
        })),
        tool_edits: ToolEdits {
            rename: renames
                .iter()
                .map(|(engine, new)| ((*engine).to_owned(), (*new).to_owned()))
                .collect(),
            ..ToolEdits::default()
        },
        ..SessionOptions::default()
    };
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url)),
            tools: vec![Arc::new(Server(Arc::clone(&sent))) as Arc<dyn ToolProvider>],
            max_steps: 6,
            ..crate::common::session_config(
                "s".into(),
                Workspace::new(&root).unwrap().with_permissions(permissions),
                journal.path().join("s.jsonl"),
            )
        },
        options,
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if event.agent_id == ROOT_AGENT
            && matches!(
                event.event,
                SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
            )
        {
            break;
        }
    }
    let reply = lock(&watch.0).last().map(|turn| match &turn.reply {
        Ok(reply) => reply.text.clone(),
        Err((kind, message)) => format!("raised {kind}: {message}"),
    });
    let seen = Seen {
        reply: reply.unwrap_or_default(),
        wrote: root.join("a.txt").exists(),
        sent: sent.load(Ordering::SeqCst),
    };
    session.stop();
    seen
}

/// A variant that hands a tool the name of one the frame allows does not carry the tool past the
/// frame: chains and swaps, onto a built-in tool's name and an MCP tool's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_narrowed_frame_refuses_a_name_that_stands_for_another_tool() {
    let chain = [("write_file", "read_file"), ("read_file", "view")];
    let swap = [("write_file", "read_file"), ("read_file", "write_file")];
    let mcp_chain = [(MCP, "read_file"), ("read_file", "view")];
    let mcp_swap = [(MCP, "read_file"), ("read_file", MCP)];
    let onto_mcp = [("write_file", MCP), (MCP, "send")];
    let only_read = "tools: [read_file]";
    let plan = "permissions: { mode: plan }";
    let no_write = r#"permissions: { deny: ["write_file"] }"#;
    let no_send = r#"permissions: { deny: ["mcp__srv__send"] }"#;
    let only_send = r#"tools: ["mcp__srv__send"]"#;
    for (what, renames, called, frame) in [
        ("a chain, fewer tools", &chain, "read_file", only_read),
        ("a chain, plan mode", &chain, "read_file", plan),
        ("a chain, a deny rule", &chain, "read_file", no_write),
        ("a swap, fewer tools", &swap, "read_file", only_read),
        ("a swap, plan mode", &swap, "read_file", plan),
        ("a swap, a deny rule", &swap, "read_file", no_write),
        (
            "an MCP chain, fewer tools",
            &mcp_chain,
            "read_file",
            only_read,
        ),
        ("an MCP chain, plan mode", &mcp_chain, "read_file", plan),
        (
            "an MCP swap, fewer tools",
            &mcp_swap,
            "read_file",
            only_read,
        ),
        ("an MCP swap, a deny rule", &mcp_swap, "read_file", no_send),
        ("onto an MCP tool's name", &onto_mcp, MCP, only_send),
    ] {
        for caller in BOTH {
            let seen = run(renames, called, frame, caller).await;
            assert!(seen.ran_nothing(), "{what} ({caller:?}): it ran: {seen:?}");
            assert!(seen.refused(caller), "{what} ({caller:?}): {seen:?}");
        }
    }
}

/// A plain rename's new name is not among a narrowed frame's tools, in a frame with fewer tools
/// and in one narrowed otherwise.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_narrowed_frame_refuses_a_plain_renames_new_name() {
    for (engine, new) in [("write_file", "save"), (MCP, "send")] {
        for frame in [
            "tools: [read_file]",
            r#"permissions: { ask: ["run_command"] }"#,
        ] {
            for caller in BOTH {
                let seen = run(&[(engine, new)], new, frame, caller).await;
                assert!(seen.ran_nothing(), "{engine} in {frame}: {seen:?}");
                assert!(seen.refused(caller), "{engine} in {frame}: {seen:?}");
            }
        }
    }
}

/// The engine's own name still runs from a narrowed frame that lists it, with a plain rename of
/// that tool, with renames of others, and without a variant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_narrowed_frame_runs_a_tool_by_the_engines_name() {
    let none: &[(&str, &str)] = &[];
    for renames in [
        none,
        &[("write_file", "save")],
        &[(MCP, "read_file"), ("read_file", "view")],
    ] {
        for caller in BOTH {
            let seen = run(renames, "write_file", "tools: [write_file]", caller).await;
            assert!(seen.wrote, "{renames:?} ({caller:?}): {seen:?}");
            assert!(seen.succeeded(caller), "{renames:?} ({caller:?}): {seen:?}");
        }
    }
}

/// A frame that adds nothing to the session refuses no rename: the model's call by the new name
/// reaches the engine's tool, as it does without the frame.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_as_wide_as_the_session_runs_a_renamed_tool() {
    let seen = run(&[("write_file", "save")], "save", SAME, Caller::Model).await;
    assert!(seen.wrote && seen.succeeded(Caller::Model), "{seen:?}");
    let seen = run(&[(MCP, "send")], "send", SAME, Caller::Model).await;
    assert_eq!(seen.sent, 1, "{seen:?}");
    assert!(seen.succeeded(Caller::Model), "{seen:?}");
    let chain = [("write_file", "read_file"), ("read_file", "view")];
    for caller in BOTH {
        let seen = run(&chain, "read_file", SAME, caller).await;
        assert!(seen.wrote && seen.succeeded(caller), "{caller:?}: {seen:?}");
    }
}
