//! Ratio tools (`tool` declarations) on Imperium's host: a scripted model is offered them beside
//! the engine's tools, its calls are routed by name (the engine's to the dispatcher, a Ratio
//! tool's to the program), and a tool never does what the frame that called it may not. Then what
//! each tool's closure can do, as `harnesses.check` reports it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use imperium_api::{FunctionCall, ToolCall, ToolSpec};
use imperium_engine::ratio::{
    CallOutcome, DispatchCall, DispatchFuture, Dispatched, Dispatcher, HostConfig, ModelEntry,
    Program, RatioHost, TapeMode, TurnExtras, TurnInput, TurnOutcome, compile, run_turn_with,
};
use imperium_models::{ChatClient, ChatFuture, ChatRequest, Completion};
use ratio::frame::{Card, Context, Location, Mode, Scope, Structured};
use ratio::{CancelToken, Limits, MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

const NOTE: &str = "ratio__tooled__note";
const ECHO: &str = "ratio__tooled__echo";
const KEY: [u8; 32] = [7; 32];

/// `CONFIG` is more of the entry's `with` block.
const PROGRAM: &str = r#"meta { name: "tooled", version: "0.1.0", description: "RatioHost test probe: tools of its own" }

fn keep(line: Untrusted<Str>) -> Untrusted<Str> {
  tools.call_tool("write_file", json.encode({ path: "notes.txt", content: line })).text
}

/// Keeps a line in the notes.
pub tool note(line: Untrusted<Str>) -> Untrusted<Str> { keep(line) }

/// Says a word back.
pub tool echo(word: Untrusted<Str>) -> Untrusted<Str> { "echo {word}" }

/// Lets the model keep notes on its own.
pub tool helper() -> Int {
  let conv = context.current()
  model.loop(conv, tools: [note]).steps
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main CONFIG }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  let reply = model.chat(conv, tools: [read_file, note, echo])
  tools.dispatch_all(conv, reply.tool_calls)
  let last = model.chat(conv, tools: [echo])
  { text: last.text, status: ReplyStatus.done }
}
"#;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What one request offered (the tools' names) and carried (its messages, as sent).
#[derive(Clone, Debug)]
struct Asked {
    tools: Vec<ToolSpec>,
    messages: Vec<Value>,
}

impl Asked {
    fn names(&self) -> Vec<&str> {
        self.tools.iter().map(|t| t.name.as_str()).collect()
    }

    /// The tool results in it, in order: the call each answers, and its text.
    fn results(&self) -> Vec<(&str, &str)> {
        self.messages
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| {
                (
                    m["tool_call_id"].as_str().unwrap_or_default(),
                    m["content"].as_str().unwrap_or_default(),
                )
            })
            .collect()
    }
}

/// A model that gives `replies` in order, then `done`.
#[derive(Debug, Default)]
struct Scripted {
    replies: Mutex<VecDeque<Completion>>,
    asked: Mutex<Vec<Asked>>,
}

impl ChatClient for Scripted {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        lock(&self.asked).push(Asked {
            tools: request.tools.to_vec(),
            messages: request.messages.iter().map(|m| m.to_wire()).collect(),
        });
        let reply = lock(&self.replies)
            .pop_front()
            .unwrap_or_else(|| Completion {
                text: "done".to_owned(),
                ..Completion::default()
            });
        Box::pin(async move {
            on_text(&reply.text);
            Ok(reply)
        })
    }
}

/// The engine's side: records each call it is given and runs nothing.
#[derive(Debug, Default)]
struct Engine {
    ran: Mutex<Vec<(String, Value)>>,
}

impl Dispatcher for Engine {
    fn dispatch(&self, call: DispatchCall) -> DispatchFuture {
        let started = call.gate.start();
        lock(&self.ran).push((
            call.name.clone(),
            serde_json::from_str(&call.arguments).expect("JSON arguments"),
        ));
        Box::pin(async move {
            assert!(started, "the call was not withdrawn");
            Dispatched {
                text: format!("{} ran", call.name),
                outcome: CallOutcome::Ok,
            }
        })
    }
}

fn program(config: &str) -> Program {
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse("tooled").expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").expect("a path");
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, PROGRAM.replace("CONFIG", config).into_bytes());
    compile(&reg, "user:tooled").unwrap_or_else(|e| panic!("the probe does not compile: {e}"))
}

fn model(client: Arc<Scripted>) -> ModelEntry {
    let mut clients = imperium_engine::ChatClients::default();
    let served: Arc<dyn imperium_engine::ChatClient> = client;
    clients.register("scripted", move |_http, _endpoint| Arc::clone(&served));
    let runtime = Arc::new(imperium_engine::ModelRuntime::new(
        clients,
        reqwest::Client::new(),
        None,
    ));
    let resolved = imperium_engine::ResolvedModel {
        spec: "eval:m".to_owned(),
        endpoint: imperium_engine::Endpoint {
            base_url: "http://unreachable.invalid/v1".into(),
            api_key: None,
        },
        model: "m".to_owned(),
        pricing: None,
        local: false,
        context_window: None,
        kind: "scripted".into(),
        reasoning: None,
    };
    let card = Card {
        max_output: Some(4000),
        window: Some(32_768),
        prices: None,
        local: true,
        structured: Structured::None,
        logprobs: false,
        thinking_cap: false,
        reasoning_stream: false,
    };
    let mut entry = ModelEntry::new("default", resolved, runtime, card);
    entry.location = Location::Local;
    entry
}

fn spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.to_owned(),
        description: format!("the engine's {name}"),
        parameters: json!({"type": "object"}),
    }
}

fn call(id: &str, name: &str, arguments: &Value) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        kind: "function".to_owned(),
        function: FunctionCall {
            name: name.to_owned(),
            arguments: arguments.to_string(),
        },
    }
}

/// Runs one turn whose model first makes `calls`, with `config` on the entry and `tape`.
fn run(
    config: &str,
    calls: Vec<ToolCall>,
    tape: Option<TapeMode>,
) -> (TurnOutcome, Arc<Scripted>, Arc<Engine>) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let client = Arc::new(Scripted::default());
    lock(&client.replies).push_back(Completion {
        tool_calls: calls,
        ..Completion::default()
    });
    let engine = Arc::new(Engine::default());
    let mut scope = Scope::session();
    scope.mode = Mode::Default;
    scope.attended = false;
    scope.context = Context::Main;
    let mut host = HostConfig::new(rt.handle().clone(), scope);
    host.models = vec![model(Arc::clone(&client))];
    host.tool_specs = vec![spec("read_file"), spec("write_file")];
    host.dispatcher = Some(Arc::clone(&engine) as Arc<dyn Dispatcher>);
    let host = RatioHost::new(host);
    let input = TurnInput {
        message: "Take a note.".to_owned(),
        index: 0,
        resumed: false,
    };
    let outcome = ratio::block_on(run_turn_with(
        &host,
        &program(config),
        &input,
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            tape,
            ..TurnExtras::default()
        },
    ))
    .expect("the turn starts");
    (outcome, client, engine)
}

fn three_calls() -> Vec<ToolCall> {
    vec![
        call("c1", NOTE, &json!({"line": "buy milk"})),
        call("c2", "read_file", &json!({"path": "a.txt"})),
        call("c3", ECHO, &json!({"word": "hi"})),
    ]
}

#[test]
fn a_model_is_offered_ratio_tools_beside_the_engines_and_its_calls_go_by_name() {
    let (outcome, client, engine) = run("", three_calls(), None);
    assert_eq!(outcome.reply.expect("replies").text, "done");

    let asked = lock(&client.asked).clone();
    assert_eq!(asked.len(), 2);
    // The engine's tools that `tools` names, then the Ratio tools: `write_file` is not named.
    assert_eq!(asked[0].names(), ["read_file", NOTE, ECHO]);
    let note = &asked[0].tools[1];
    assert_eq!(note.description, "Keeps a line in the notes.");
    assert_eq!(
        note.parameters,
        json!({
            "type": "object",
            "properties": {"line": {"type": "string"}},
            "required": ["line"],
            "additionalProperties": false,
        })
    );
    assert_eq!(asked[1].names(), [ECHO]);

    // The engine saw what the tool itself called and the model's own call, never a Ratio name.
    assert_eq!(
        *lock(&engine.ran),
        [
            (
                "write_file".to_owned(),
                json!({"path": "notes.txt", "content": "buy milk"})
            ),
            ("read_file".to_owned(), json!({"path": "a.txt"})),
        ]
    );
    // Every call is answered on the conversation, in the calls' order.
    assert_eq!(
        asked[1].results(),
        [
            ("c1", "write_file ran"),
            ("c2", "read_file ran"),
            ("c3", "echo hi"),
        ]
    );
}

#[test]
fn a_ratio_tool_does_no_more_than_the_frame_that_called_it() {
    let calls = vec![call("c1", NOTE, &json!({"line": "buy milk"}))];
    let (outcome, client, engine) = run(", tools: [read_file]", calls, None);
    assert!(outcome.reply.is_ok(), "{outcome:?}");
    assert!(
        lock(&engine.ran).is_empty(),
        "the frame has no `write_file`, so its tool cannot call it"
    );
    let asked = lock(&client.asked).clone();
    let results = asked[1].results();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, "c1");
    assert!(results[0].1.contains("write_file"), "{results:?}");
    assert_ne!(results[0].1, "write_file ran");
}

#[test]
fn a_ratio_tool_the_last_chat_did_not_offer_is_not_run() {
    // `helper` is declared, and no chat of this turn names it: Ratio refuses the whole reply.
    let calls = vec![call("c1", "ratio__tooled__helper", &json!({}))];
    let (outcome, client, engine) = run(", tools: [read_file]", calls, None);
    let asked = lock(&client.asked).clone();
    assert!(!asked[0].names().contains(&"ratio__tooled__helper"));
    let refused = format!("{:?}", outcome.reply.expect_err("the reply is refused"));
    assert!(refused.contains("offers only some tools"), "{refused}");
    assert_eq!(asked.len(), 1, "the tool made no model call of its own");
    assert!(lock(&engine.ran).is_empty());
}

#[test]
fn a_recorded_turn_replays_its_routing_without_the_model_or_the_engine() {
    let (live, _, _) = run("", three_calls(), Some(TapeMode::Record { key: KEY }));
    let tape = live.tape.clone().expect("a tape");
    let (again, client, engine) = run("", Vec::new(), Some(TapeMode::Replay { tape, key: KEY }));
    assert_eq!(
        again.reply.expect("replays").text,
        live.reply.expect("replies").text
    );
    assert_eq!(
        again.tape_report.expect("a report").diverged,
        Vec::<String>::new()
    );
    assert!(lock(&client.asked).is_empty());
    assert!(lock(&engine.ran).is_empty());
}

#[test]
fn each_tools_closure_says_what_it_can_do() {
    let program = program("");
    let tool = |name: &str| {
        program
            .tools
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("{name} is declared: {:?}", program.tools))
    };
    assert_eq!(program.tools.len(), 3);
    // Through the function it calls.
    let note = tool(NOTE);
    assert_eq!(note.description, "Keeps a line in the notes.");
    assert!(note.effects.contains("tools.call_tool"), "{note:?}");
    assert!(note.named_tools.contains("write_file"), "{note:?}");
    // A tool that only computes has none, whatever the rest of the package does.
    let echo = tool(ECHO);
    assert!(
        echo.effects.is_empty() && echo.named_tools.is_empty(),
        "{echo:?}"
    );
    // Through a tool it offers to a model.
    let helper = tool("ratio__tooled__helper");
    assert!(helper.effects.iter().any(|e| e.starts_with("model.")));
    assert!(helper.effects.contains("tools.call_tool"), "{helper:?}");
    assert!(helper.named_tools.contains("write_file"), "{helper:?}");
    assert!(!helper.named_tools.contains(NOTE), "{helper:?}");
}
