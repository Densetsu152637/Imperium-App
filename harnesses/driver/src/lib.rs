//! Runs the Ratio harnesses on Ratio's scripted host: loads `consul`, `emperor` and the `drive`
//! scenarios from this repository, runs one scenario with queued model replies, and returns what
//! it returned and the system prompt of every model call it made.
//!
//! Ratio's scripted host answers model calls in the order they are made. The order follows
//! Ratio's scheduler and is deterministic, so every test that routes replies by position asserts
//! that order first.

use std::path::Path;
use std::sync::{Arc, Mutex};

use ratio::frame::{Card, Location, Scope, Structured};
use ratio::host::{DeniedBy, Host, HostError, ModelCard};
use ratio::scripted::Scripted;
use ratio::{CancelToken, Labels, Limits, Outcome};

/// What a scenario did.
pub struct Ran {
    /// The returned value as JSON text, or the raised error's kind and message.
    pub outcome: Result<String, String>,
    /// Each model call's full system prompt, in call order.
    pub systems: Vec<String>,
    /// Each model call's whole request text (the system prompt, then every message), in call order.
    pub requests: Vec<String>,
    /// Each `eval.metric` call's name and value, in call order.
    pub metrics: Vec<(String, f64)>,
}

impl Ran {
    /// The returned JSON value, decoded (scenarios return `json.stringify` of a critique).
    pub fn json(&self) -> serde_json::Value {
        let text = self.outcome.as_ref().unwrap_or_else(|e| panic!("raised: {e}"));
        let inner: String = serde_json::from_str(text).expect("a JSON string");
        serde_json::from_str(&inner).expect("a JSON critique")
    }
}

fn add_dir(reg: &mut ratio::MemoryRegistry, pkg: &ratio::PackageId, dir: &Path) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "ratio") {
            let name = p.file_name().unwrap().to_str().unwrap().to_string();
            let rel = ratio::RelPath::parse(&name).unwrap();
            if name == "main.ratio" {
                reg.set_entry(pkg, rel.clone());
            }
            reg.add_file(pkg, rel, std::fs::read(&p).unwrap());
        }
    }
}

fn package(name: &str) -> ratio::PackageId {
    ratio::PackageId::new(ratio::Source::User, ratio::names::PackageName::parse(name).unwrap())
}

/// Runs the scenario `func` of `driver/drive/main.ratio` with these model replies, in call order.
pub fn run(func: &str, replies: &[&str]) -> Ran {
    let scripted = replies.iter().map(|r| Scripted::text(r, Labels::NONE)).collect();
    run_scripted(func, scripted)
}

/// Runs the scenario `func` with replies that name their call: each answers the first call whose
/// request holds its `when` text (a phrase of the method's frozen system prompt), whatever order
/// the calls are made in.
pub fn run_when(func: &str, replies: &[(&str, &str)]) -> Ran {
    let scripted = replies
        .iter()
        .map(|(when, r)| Scripted { when: Some((*when).to_string()), ..Scripted::text(r, Labels::NONE) })
        .collect();
    run_scripted(func, scripted)
}

/// As `run_when`, and a call whose request holds one of the `denied` texts is refused (`Denied`)
/// instead of answered. Each refusal answers one call.
pub fn run_denied(func: &str, replies: &[(&str, &str)], denied: &[&str]) -> Ran {
    let mut scripted: Vec<Scripted> = denied
        .iter()
        .map(|when| Scripted {
            when: Some((*when).to_string()),
            answer: Err(HostError::Denied { by: DeniedBy::Rule, message: "refused by a rule".to_string() }),
            ..Scripted::text("", Labels::NONE)
        })
        .collect();
    scripted.extend(replies.iter().map(|(when, r)| Scripted { when: Some((*when).to_string()), ..Scripted::text(r, Labels::NONE) }));
    run_scripted(func, scripted)
}

/// Runs Apparitor's `@task` entry on `brief`, with a model that first calls each tool of `calls`,
/// in one reply, then answers `last`. Also returns the tools the host was asked to run.
pub fn run_apparitor(brief: &str, calls: &[&str], last: &str) -> (Ran, Vec<String>) {
    let calls = calls
        .iter()
        .enumerate()
        .map(|(i, name)| ratio::host::ToolCall {
            id: format!("call-{i}").into(),
            name: (*name).into(),
            arguments: ratio::host::Labelled::new("{}".to_string(), Labels::NONE),
        })
        .collect();
    let replies = vec![Scripted::text("", Labels::NONE).with_tool_calls(calls), Scripted::text(last, Labels::NONE)];
    let task = ratio::Value::record(vec![
        ("brief", ratio::Value::text(brief)),
        ("title", ratio::Value::text("task")),
        ("follow_up", ratio::Value::bool(false)),
    ])
    .expect("a record");
    let dispatched = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&dispatched);
    let ran = run_entry("apparitor", "task", vec![task], replies, move |host| {
        // A `tools.dispatch` reaches the host as the tool `dispatch`, carrying the model's call.
        host.tool("dispatch", ratio::host::ToolClass::abort(false), ratio::scripted::Behaviour::Reply(ratio::Value::unit()));
        host.tool_handler(move |call| {
            let calls = call.tool_calls().expect("the calls read");
            seen.lock().expect("not poisoned").extend(calls.iter().map(|c| c.name.to_string()));
            None
        });
    });
    let dispatched = dispatched.lock().expect("not poisoned").clone();
    (ran, dispatched)
}

fn run_scripted(func: &str, replies: Vec<Scripted>) -> Ran {
    run_entry("drive", func, vec![], replies, |_| {})
}

fn run_entry(
    package_name: &str,
    func: &str,
    args: Vec<ratio::Value>,
    replies: Vec<Scripted>,
    setup: impl FnOnce(&ratio::ScriptedHost),
) -> Ran {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut reg = ratio::MemoryRegistry::new();
    for name in ["consul", "emperor", "aedile", "apparitor", "quaestor"] {
        add_dir(&mut reg, &package(name), &root.join(name));
    }
    add_dir(&mut reg, &package("drive"), &root.join("driver/drive"));
    let builtin = ratio::MemoryRegistry::new();
    let loaded = ratio::Loader::new(&reg, &builtin).load(&ratio::QualifiedName::parse(&format!("user:{package_name}")).unwrap());
    assert!(loaded.is_clean(), "load: {:?}", loaded.diagnostics);
    let checked = ratio::check(&loaded);
    let diags: Vec<String> = checked.diagnostics.iter().map(ToString::to_string).collect();
    assert!(checked.is_clean(), "check: {diags:#?}");
    let program = ratio::lower(&loaded, &checked).expect("lowers");
    let prepared = ratio::prepare(&program).expect("prepares");
    let host = Arc::new(ratio::ScriptedHost::new("turn", Scope::session()));
    for name in ["princeps", "default"] {
        host.card(ModelCard {
            name: Arc::from(name),
            location: Location::Local,
            card: Card {
                max_output: Some(4000),
                window: Some(32768),
                prices: None,
                local: true,
                structured: Structured::None,
                logprobs: false,
                thinking_cap: false,
                reasoning_stream: false,
            },
        });
    }
    // Engine reads and effects besides model calls, answered as often as asked. No tools, and a
    // headless run (so precedent's live web search is skipped, as in eval H2).
    for _ in 0..200 {
        host.op("tools.has", Ok(ratio::Value::bool(false)));
        host.op("eval.is_headless", Ok(ratio::Value::bool(true)));
        host.op("model.window", Ok(ratio::Value::int(32768)));
        // A conversation is a number to the scripted host.
        host.op("context.main", Ok(ratio::Value::int(1)));
        host.op("session.info", Ok(ratio::Value::record(vec![("max_steps", ratio::Value::int(8))]).expect("a record")));
        for op in ["context.append_task", "context.notice", "tools.refuse", "eval.metric", "eval.label", "log.info", "log.warn", "log.debug", "session.notify"] {
            host.op(op, Ok(ratio::Value::unit()));
        }
    }
    for r in replies {
        host.script(r);
    }
    setup(&host);
    host.load(&prepared);
    // A harness run as the entry opens its own frame, which the host must have started.
    let wanted = format!("::{func}");
    for origin in prepared.loaded().harnesses {
        if let ratio::frame::FrameOrigin::Harness { package, entry_hash, key } = origin
            && !args.is_empty()
            && key.ends_with(&wanted)
        {
            host.start_entry(ratio::frame::FrameOrigin::Entry { package, entry_hash, key });
        }
    }
    let session = host.session();
    let entry = prepared.find("main.ratio", func).unwrap_or_else(|| panic!("no scenario {func}"));
    let eval = ratio::evaluate_with(
        Arc::clone(&prepared), entry, args, Limits::default(), CancelToken::new(), &session,
        Arc::clone(&host) as Arc<dyn Host>,
    )
    .expect("starts");
    let fin = ratio::block_on(eval);
    let outcome = match &fin.outcome {
        Outcome::Returned(v) => Ok(ratio::interp::to_json_text(&prepared, v)),
        Outcome::Raised(e) => Err(format!("{} {}", e.kind(&prepared), e.message().unwrap_or_default())),
    };
    let systems = host.model_calls().iter().map(|m| m.rendered.system_text().to_string()).collect();
    let requests = host.model_calls().iter().map(|m| m.rendered.all_text()).collect();
    let metrics = host
        .ops_seen()
        .iter()
        .filter(|(name, _)| name == "eval.metric")
        .filter_map(|(_, args)| {
            let name = args.iter().find_map(|(_, v)| v.as_text())?;
            let value = args.iter().find_map(|(_, v)| v.as_float())?;
            Some((name.to_string(), value))
        })
        .collect();
    Ran { outcome, systems, requests, metrics }
}
