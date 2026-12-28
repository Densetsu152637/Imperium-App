//! Runs the Lictor Ratio package on Ratio's scripted host, with the model's reply fetched from a
//! loopback endpoint: the package first renders its request, then reads the reply.

pub mod loopback;
pub mod tasks;

use std::sync::Arc;

use lictor::Proposal;
use ratio::frame::{Card, Location, Scope, Structured};
use ratio::host::{Host, ModelCard};
use ratio::scripted::Scripted;
use ratio::{CancelToken, Labels, Limits, Outcome, Value};

const PACKAGE: &str = include_str!("../package/main.ratio");

/// What the package sends to the model.
#[derive(Debug)]
pub struct Request {
    pub system: String,
    /// The whole request text after the system prompt.
    pub user: String,
}

struct Ran {
    request: Request,
    value: Option<String>,
}

/// Loads the package and calls it once, answering its model call with `reply`.
fn run(goal: &str, window: &str, reply: &str) -> Result<Ran, String> {
    let package = ratio::PackageId::new(
        ratio::Source::User,
        ratio::names::PackageName::parse("lictor").map_err(|_| "name")?,
    );
    let main = ratio::RelPath::parse("main.ratio").map_err(|_| "path")?;
    let mut registry = ratio::MemoryRegistry::new();
    registry.set_entry(&package, main.clone());
    registry.add_file(&package, main, PACKAGE.as_bytes().to_vec());
    let builtin = ratio::MemoryRegistry::new();
    let name = ratio::QualifiedName::parse("user:lictor").map_err(|_| "name")?;
    let loaded = ratio::Loader::new(&registry, &builtin).load(&name);
    if !loaded.is_clean() {
        return Err(format!("load: {:?}", loaded.diagnostics));
    }
    let checked = ratio::check(&loaded);
    if !checked.is_clean() {
        let all: Vec<String> = checked
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect();
        return Err(format!("check: {all:?}"));
    }
    let program = ratio::lower(&loaded, &checked).map_err(|_| "lower")?;
    let prepared = ratio::prepare(&program).map_err(|_| "prepare")?;
    let host = Arc::new(ratio::ScriptedHost::new("turn", Scope::session()));
    host.card(ModelCard {
        name: Arc::from("default"),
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
    host.script(Scripted::text(reply, Labels::NONE));
    host.load(&prepared);
    let session = host.session();
    let entry = prepared
        .find("main.ratio", "propose_once")
        .ok_or("no entry")?;
    let evaluation = ratio::evaluate_with(
        Arc::clone(&prepared),
        entry,
        vec![Value::text(goal), Value::text(window)],
        Limits::default(),
        CancelToken::new(),
        &session,
        Arc::clone(&host) as Arc<dyn Host>,
    )
    .map_err(|_| "start")?;
    let finished = ratio::block_on(evaluation);
    let value = match &finished.outcome {
        Outcome::Returned(v) => Some(ratio::interp::to_json_text(&prepared, v)),
        Outcome::Raised(_) => None,
    };
    let calls = host.model_calls();
    let first = calls.first().ok_or("no model call")?;
    let system = first.rendered.system_text().to_string();
    let all = first.rendered.all_text();
    let user = all.strip_prefix(&system).unwrap_or(&all).to_string();
    Ok(Ran {
        request: Request { system, user },
        value,
    })
}

/// The request the package makes for this goal and window.
pub fn request(goal: &str, window: &str) -> Result<Request, String> {
    run(goal, window, "{}").map(|r| r.request)
}

/// The proposal the package reads from a model reply, if it is a well-formed one.
pub fn read(goal: &str, window: &str, reply: &str) -> Result<Option<Proposal>, String> {
    let Some(value) = run(goal, window, reply)?.value else {
        return Ok(None);
    };
    Ok(serde_json::from_str::<serde_json::Value>(&value)
        .ok()
        .and_then(|v| {
            let mut out = serde_json::json!({
                "generation": v.get("generation")?, "ref": v.get("target")?, "action": v.get("action")?,
            });
            if let Some(text) = v.get("text").filter(|t| !t.is_null()) {
                out["text"] = text.clone();
            }
            Proposal::from_json(&out.to_string())
        }))
}
