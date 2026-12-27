//! The typed built-ins (`tools.read_file`, `tools.run_command`, `eval.run_tests`, ...): each one
//! makes the call the model would have made, through the same checks and dispatch as
//! `tools.call_tool`, and its result's text is read into the record chapter 06 gives
//! ([`parse`], [`report`]).
//!
//! `tools.browser_screenshot` answers with the picture itself, as Ratio's `Image`.
//!
//! **Installs.** `tools.install_extension` is an agent's install like any other: the tool asks the
//! user every time, and what it installs is withheld until they approve it in the desktop app.
//! The host adds one refusal of its own, for every way a program can make the call: a frame nobody
//! attends has no one to ask ([`super::gate`]).

mod parse;
mod report;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use std::sync::Arc;

use ::ratio::host::{
    DeniedBy, EffectCtx, HostError, HostFuture, Operation, ToolInvocation, ToolOutcome,
};
use ::ratio::{Labels, Value};
use serde_json::{Map, Value as Json, json};

use super::gate::{CallOutcome, DispatchCall, Dispatched, outcome_of};
use super::{RatioHost, ready};

/// How long `tools.run_command` runs by default, and `eval.run_tests` (chapter 06), in seconds.
const COMMAND_SECONDS: u64 = 120;
const TESTS_SECONDS: u64 = 600;

/// The most schemas `tools.tool_search` answers a query with.
const MAX_FOUND: usize = 10;

/// A skill the session can load (`tools.skills`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillFact {
    /// The name `load_skill` takes.
    pub name: String,
    pub description: String,
    /// `builtin`, `user`, `plugin` or `project`.
    pub origin: &'static str,
    pub loaded: bool,
}

/// A plugin the user has (`tools.plugins`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginFact {
    /// The name `activate_plugin` takes.
    pub name: String,
    pub description: String,
    /// `builtin`, `user`, `plugin` or `project`.
    pub origin: &'static str,
    /// Not turned off in the session's settings.
    pub enabled: bool,
    /// Whether its servers run in this session. A plugin without servers is never activated.
    pub active: bool,
    /// Kept out of the session until the user approves it.
    pub withheld: bool,
    pub has_harnesses: bool,
}

/// What a host reads of the session its harness runs in, as it is when it is asked.
pub trait SessionReads: Send + Sync {
    /// The skills the agent may load.
    fn skills(&self) -> Vec<SkillFact>;

    /// The plugins the user has: loaded, turned off or withheld.
    fn plugins(&self) -> Vec<PluginFact>;

    /// The connected MCP servers' tools: each one's server and the name it is called by.
    fn mcp_tools(&self) -> Vec<(String, String)>;

    /// Whether a file tool given `path` would find a file there; `None` where the host cannot
    /// tell (a remote runtime, a path outside the session).
    fn exists(&self, path: &str) -> Option<bool>;

    /// Keeps `text` as an artefact of the session; its handle.
    fn store(&self, text: &str) -> String;

    /// An artefact's text; `None` for a handle the session does not have.
    fn artefact(&self, id: &str) -> Option<Arc<str>>;
}

/// What a typed built-in's result is read with.
pub(super) struct Typed {
    builtin: Arc<str>,
    /// The tool's arguments.
    arguments: Json,
    /// `tools.run_command(check: true)`.
    check: bool,
    /// Whether the file a write names was there before it.
    existed: Option<bool>,
}

fn invalid(message: impl Into<String>) -> HostError {
    HostError::Invalid {
        message: message.into(),
    }
}

/// JSON as a value: an object is a record, a list a list.
pub(super) fn value_of(json: &Json) -> Result<Value, HostError> {
    let large = |fault| invalid(format!("the result is too large to return ({fault:?})"));
    Ok(match json {
        Json::Null => Value::none(),
        Json::Bool(b) => Value::bool(*b),
        Json::Number(n) => match n.as_i64() {
            Some(n) => Value::int(n),
            None => Value::float(n.as_f64().unwrap_or_default()),
        },
        Json::String(text) => Value::text(text),
        Json::Array(items) => {
            let items: Result<Vec<Value>, HostError> = items.iter().map(value_of).collect();
            Value::list(items?).map_err(large)?
        }
        Json::Object(fields) => record(fields, Vec::new())?,
    })
}

/// A record of `fields` and of the values JSON cannot give (an enum's, a `Json`).
fn record(fields: &Map<String, Json>, more: Vec<(&str, Value)>) -> Result<Value, HostError> {
    let mut all = more;
    for (name, field) in fields {
        all.push((name.as_str(), value_of(field)?));
    }
    Value::record(all)
        .map_err(|fault| invalid(format!("the result is too large to return ({fault:?})")))
}

fn with(json: &Json, more: Vec<(&str, Value)>) -> Result<Value, HostError> {
    match json {
        Json::Object(fields) => record(fields, more),
        other => value_of(other),
    }
}

/// A tool's specification as a `ToolSchema`.
fn schema_of(spec: &imperium_api::ToolSpec) -> Result<Value, HostError> {
    let schema = Value::json_from_str(&spec.parameters.to_string(), Labels::NONE)
        .map_err(|fault| invalid(format!("the schema of `{}`: {fault:?}", spec.name)))?;
    with(
        &json!({ "name": spec.name, "description": spec.description }),
        vec![("schema", schema)],
    )
}

/// A `Duration` as JSON text writes it (`120s`, `1500ms`, `2m`), in whole seconds, rounded up.
fn seconds(duration: &str) -> Option<u64> {
    let end = duration.find(|c: char| !c.is_ascii_digit())?;
    let amount: u64 = duration[..end].parse().ok()?;
    Some(match &duration[end..] {
        "h" => amount.saturating_mul(3600),
        "m" => amount.saturating_mul(60),
        "s" => amount,
        "ms" => amount.div_ceil(1_000),
        "us" => amount.div_ceil(1_000_000),
        _ => return None,
    })
}

/// The session tool that answers a call. Ratio names two browser built-ins `browser_open` and
/// `browser_read`; the session's tools for them are `browser_navigate`, `browser_tab_new` (for
/// `new_tab: true`) and `browser_get_text`.
pub(super) fn tool_of(call: &ToolInvocation) -> &str {
    match &*call.builtin {
        "tools.browser_open" => {
            let new_tab = call.arg("new_tab").and_then(|value| value.as_bool());
            if new_tab == Some(true) {
                "browser_tab_new"
            } else {
                "browser_navigate"
            }
        }
        "tools.browser_read" => "browser_get_text",
        _ => &call.tool,
    }
}

/// A built-in's parameters, each with the tool's name for it and whether it must be given. `None`
/// for a built-in this host does not know.
#[rustfmt::skip]
fn parameters(builtin: &str) -> Option<&'static [(&'static str, &'static str, bool)]> {
    let parameters: &'static [(&'static str, &'static str, bool)] = match builtin {
        "tools.read_file" => &[("path", "path", true), ("offset", "offset", false), ("limit", "limit", false)],
        "tools.write_file" => &[("path", "path", true), ("content", "content", true)],
        "tools.edit_file" => &[("path", "path", true), ("old", "old_string", true), ("new", "new_string", true)],
        "tools.list_dir" => &[("path", "path", true), ("offset", "offset", false)],
        "tools.glob" => &[
            ("pattern", "pattern", true), ("path", "path", false), ("max_results", "max_results", false),
            ("offset", "offset", false), ("include_ignored", "include_ignored", false),
        ],
        "tools.grep" => &[
            ("pattern", "pattern", true), ("path", "path", false), ("glob", "glob", false),
            ("case_insensitive", "case_insensitive", false), ("context", "context", false),
            ("max_results", "max_results", false), ("offset", "offset", false),
            ("include_ignored", "include_ignored", false),
        ],
        "tools.run_command" | "tools.run_background" => &[("command", "command", true)],
        "tools.command_output" => &[("p", "id", true), ("since", "since", false)],
        "tools.command_stop" => &[("p", "id", true)],
        "tools.web_search" => &[("query", "query", true), ("count", "count", false)],
        "tools.web_fetch" => &[("url", "url", true), ("offset", "offset", false), ("limit", "limit", false)],
        "tools.browser_open" => &[("url", "url", true)],
        "tools.browser_read"
        | "tools.browser_screenshot"
        | "tools.browser_tabs"
        | "tools.preview_close"
        | "tools.mcp_prompts" => &[],
        "tools.browser_click" => &[("selector", "ref", true)],
        "tools.browser_type" => &[("selector", "ref", true), ("text", "text", true), ("submit", "submit", false)],
        "tools.browser_switch" | "tools.browser_close" => &[("tab", "tab", true)],
        "tools.browser_download" => &[("url", "url", true), ("filename", "filename", false)],
        "tools.preview_open" => &[("target", "target", true)],
        "tools.media_image" => &[
            ("prompt_", "prompt", true), ("width", "width", false), ("height", "height", false),
            ("name", "name", false),
        ],
        "tools.media_video" => &[
            ("prompt_", "prompt", true), ("image", "image", false), ("frames", "frames", false),
            ("fps", "fps", false), ("width", "width", false), ("height", "height", false),
            ("name", "name", false),
        ],
        "tools.media_speak" => &[("text", "text", true), ("voice", "voice", false), ("name", "name", false)],
        "tools.media_transcribe" => &[("path", "path", true)],
        "tools.mcp_resources" => &[("cursor", "cursor", false)],
        "tools.mcp_read_resource" => &[("uri", "uri", true)],
        "tools.mcp_get_prompt" => &[("name", "name", true), ("arguments", "arguments", false)],
        "tools.load_skill" | "tools.activate_plugin" => &[("name", "name", true)],
        "tools.set_model_card" => &[("model", "model", true), ("card", "card", false)],
        "tools.install_extension" => &[
            ("kind", "kind", true), ("source", "source", true), ("path", "path", false),
            ("revision", "revision", false),
        ],
        "tools.uninstall_extension" => &[("kind", "kind", true), ("name", "name", true)],
        "tools.suggest_local_model" => &[
            ("task", "task", true), ("needs", "needs", true), ("context_tokens", "context_tokens", false),
        ],
        "tools.run_script" => &[("code", "code", true)],
        _ => return None,
    };
    Some(parameters)
}

const SCREENSHOT: &str = "tools.browser_screenshot";

/// Ratio's limits of an image (`Value::image`): encoded bytes, pixels a side, pixels in all.
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_IMAGE_SIDE: u32 = 4096;
const MAX_IMAGE_PIXELS: u64 = 8_388_608;

/// The `Image` a `browser_screenshot` call made: its first picture. Refused by name when there is
/// none or it is over Ratio's limits. No error carries the picture.
fn screenshot_of(images: &crate::ratio::KeptImages) -> Result<Value, HostError> {
    let url = crate::ratio::lock(images)
        .first()
        .map(|image| image.data_url().to_owned())
        .ok_or_else(|| invalid(format!("`{SCREENSHOT}`: the tool gave no picture")))?;
    image_of(&url)
}

fn image_of(url: &str) -> Result<Value, HostError> {
    let refused = |why: String| invalid(format!("`{SCREENSHOT}`: {why}"));
    let (mime, encoded) = url
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
        .ok_or_else(|| refused("the picture is not a base64 data URL".to_owned()))?;
    if !matches!(mime, "image/png" | "image/jpeg") {
        return Err(refused(format!(
            "the picture is {mime}; a program takes PNG or JPEG only"
        )));
    }
    let bytes = BASE64
        .decode(encoded)
        .map_err(|_| refused("the picture is not base64".to_owned()))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(refused(format!(
            "the picture is {} bytes, over the limit of 4 MiB",
            bytes.len()
        )));
    }
    let (width, height) = dimensions(mime, &bytes)
        .ok_or_else(|| refused(format!("the size of the {mime} picture cannot be read")))?;
    if width > MAX_IMAGE_SIDE
        || height > MAX_IMAGE_SIDE
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(refused(format!(
            "the picture is {width} by {height} pixels, over the limit of 4096 a side and \
             8388608 in all"
        )));
    }
    Value::host_image(mime, width, height, bytes).map_err(|fault| refused(format!("{fault:?}")))
}

/// The width and height a PNG's header or a JPEG's frame marker names.
fn dimensions(mime: &str, bytes: &[u8]) -> Option<(u32, u32)> {
    let short = |at: usize| Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let long = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    if mime == "image/png" {
        return Some((long(16)?, long(20)?));
    }
    let mut at = 2;
    loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        match marker {
            // Fill bytes before a marker, and the markers that have no segment.
            0xff => at += 1,
            0x01 | 0xd0..=0xd8 => at += 2,
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                return Some((u32::from(short(at + 7)?), u32::from(short(at + 5)?)));
            }
            _ => at += 2 + usize::from(short(at + 2)?),
        }
    }
}

/// Whether a failed tool's message says that what it was given is not there.
fn says_missing(text: &str) -> bool {
    // The system's own words are in its language; its code is not (2: no file, 3: no folder).
    ["(os error 2)", "(os error 3)"]
        .iter()
        .any(|code| text.contains(code))
        || text.starts_with("error: no background process ")
        || text.starts_with("error: unknown tool ")
}

impl RatioHost {
    /// An argument as JSON: plain data without a loaded program, anything else by its rendering.
    fn argument(&self, value: &Value) -> Json {
        if let Some(text) = value.as_text() {
            text.into()
        } else if let Some(number) = value.as_int() {
            number.into()
        } else if let Some(flag) = value.as_bool() {
            flag.into()
        } else {
            self.json_of(value)
        }
    }

    /// The tool's arguments for a typed built-in's call.
    pub(super) fn typed_arguments(&self, call: &ToolInvocation) -> Result<Json, HostError> {
        let builtin = &*call.builtin;
        let parameters = parameters(builtin).ok_or_else(|| {
            HostError::unsupported(format!("`{builtin}` is not answered by RatioHost yet"))
        })?;
        let mut arguments = Map::new();
        for (name, tool_name, required) in parameters {
            match call.arg(name).filter(|value| !value.is_none()) {
                Some(value) => {
                    arguments.insert((*tool_name).to_owned(), self.argument(value));
                }
                None if *required => {
                    return Err(invalid(format!("`{builtin}`: `{name}` is missing")));
                }
                None => {}
            }
        }
        match builtin {
            "tools.run_command" => {
                let timeout = self.timeout(call.arg("timeout"), COMMAND_SECONDS);
                arguments.insert("timeout_s".to_owned(), timeout.into());
            }
            "tools.run_background" => {
                arguments.insert("background".to_owned(), true.into());
            }
            // The tool's own default is another one.
            "tools.web_search" => {
                arguments.entry("count").or_insert_with(|| 10.into());
            }
            "tools.browser_click" | "tools.browser_type" => {
                let reference = arguments.get("ref").and_then(Json::as_str);
                if !reference.is_some_and(|given| given.starts_with("ref_")) {
                    return Err(invalid(format!(
                        "`{builtin}`: `selector` is an element's ref (`ref_12`), as \
                         `browser_read_page` and `browser_find` give it; the browser takes no \
                         CSS selector"
                    )));
                }
            }
            // `{ kind: url, url }` or `{ kind: command, command, port }`: the tool takes the fields.
            "tools.preview_open" => {
                let target = arguments.remove("target").unwrap_or_default();
                let Json::Object(mut target) = target else {
                    return Err(invalid(
                        "`tools.preview_open`: `target` is no preview target",
                    ));
                };
                target.remove("kind");
                arguments = target;
            }
            _ => {}
        }
        Ok(Json::Object(arguments))
    }

    /// A timeout argument in whole seconds, within what `run_command` takes.
    fn timeout(&self, given: Option<&Value>, default: u64) -> u64 {
        given
            .filter(|value| !value.is_none())
            .and_then(|value| seconds(self.json_of(value).as_str()?))
            .unwrap_or(default)
            .clamp(1, 3600)
    }

    /// The tools the frame may call, as the agent offers them.
    fn frame_tools(
        &self,
        frame: &::ratio::frame::FrameCtx,
    ) -> impl Iterator<Item = &imperium_api::ToolSpec> {
        let scope = self.frames.scope_of(&frame.path);
        self.tool_specs.iter().filter(move |spec| {
            scope
                .as_ref()
                .is_some_and(|scope| scope.tools.allows(&spec.name))
        })
    }

    /// `tools.tool_search`: the frame's tools by exact name, or those a query's words name best.
    pub(super) fn find_tools(
        &self,
        frame: &::ratio::frame::FrameCtx,
        call: &ToolInvocation,
    ) -> Result<ToolOutcome, HostError> {
        let names = call.arg("names").and_then(Value::elements);
        let names: Vec<String> = names
            .unwrap_or_default()
            .iter()
            .filter_map(|name| name.as_text().map(str::to_owned))
            .collect();
        let query = call.arg("query").and_then(Value::as_text);
        let words: Vec<String> = query
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut found: Vec<(usize, &imperium_api::ToolSpec)> = self
            .frame_tools(frame)
            .filter_map(|spec| {
                if names.contains(&spec.name) {
                    return Some((usize::MAX, spec));
                }
                let name = spec.name.to_lowercase();
                let description = spec.description.to_lowercase();
                let score: usize = words
                    .iter()
                    .map(|word| {
                        3 * usize::from(name.contains(word.as_str()))
                            + usize::from(description.contains(word.as_str()))
                    })
                    .sum();
                (score > 0).then_some((score, spec))
            })
            .collect();
        found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        found.truncate(names.len() + MAX_FOUND);
        let schemas: Result<Vec<Value>, HostError> =
            found.into_iter().map(|(_, spec)| schema_of(spec)).collect();
        Ok(ToolOutcome {
            value: Value::list(schemas?).map_err(|fault| invalid(format!("{fault:?}")))?,
        })
    }

    /// The engine reads of `tools.*`: what the session has, with no call made.
    pub(super) fn tools_read(
        &self,
        frame: &::ratio::frame::FrameCtx,
        op: &Operation,
    ) -> Result<Value, HostError> {
        let list = |items: Vec<Value>| {
            Value::list(items).map_err(|fault| invalid(format!("`{}`: {fault:?}", op.builtin)))
        };
        match &*op.builtin {
            "tools.offered" => {
                let schemas: Result<Vec<Value>, HostError> =
                    self.frame_tools(frame).map(schema_of).collect();
                list(schemas?)
            }
            "tools.spec" => {
                let named = op.args.iter().find(|(name, _)| &**name == "name");
                let named = named.and_then(|(_, name)| name.as_text());
                self.frame_tools(frame)
                    .find(|spec| Some(spec.name.as_str()) == named)
                    .map_or_else(|| Ok(Value::none()), schema_of)
            }
            "tools.skills" => {
                let skills = self.reads(op)?.skills();
                let skills: Result<Vec<Value>, HostError> = skills
                    .into_iter()
                    .map(|skill| {
                        let origin = self.enum_value("ExtensionOrigin", skill.origin, None)?;
                        with(
                            &json!({
                                "name": skill.name,
                                "description": skill.description,
                                "loaded": skill.loaded,
                            }),
                            vec![("origin", origin)],
                        )
                    })
                    .collect();
                list(skills?)
            }
            "tools.mcp_servers" => {
                let scope = self.frames.scope_of(&frame.path);
                let mut servers: Vec<(String, Vec<String>)> = Vec::new();
                for (server, tool) in self.reads(op)?.mcp_tools() {
                    if !scope.as_ref().is_some_and(|s| s.tools.allows(&tool)) {
                        continue;
                    }
                    // The name `tools.mcp_call` takes: without `mcp__<server>__`.
                    let bare = tool
                        .strip_prefix("mcp__")
                        .and_then(|tool| tool.get(server.len()..))
                        .and_then(|tool| tool.strip_prefix("__"))
                        .unwrap_or(&tool)
                        .to_owned();
                    match servers.iter_mut().find(|(name, _)| *name == server) {
                        Some((_, tools)) => tools.push(bare),
                        None => servers.push((server, vec![bare])),
                    }
                }
                let servers: Result<Vec<Value>, HostError> = servers
                    .iter()
                    .map(|(name, tools)| {
                        let has = |tool: &str| tools.iter().any(|t| t == tool);
                        value_of(&json!({
                            "name": name,
                            "tools": tools,
                            "resources": has("resources_list"),
                            "prompts": has("prompts_list"),
                        }))
                    })
                    .collect();
                list(servers?)
            }
            "tools.plugins" => {
                let plugins = self.reads(op)?.plugins();
                let plugins: Result<Vec<Value>, HostError> = plugins
                    .into_iter()
                    .map(|plugin| {
                        let origin = self.enum_value("ExtensionOrigin", plugin.origin, None)?;
                        with(
                            &json!({
                                "name": plugin.name,
                                "description": plugin.description,
                                "enabled": plugin.enabled,
                                "active": plugin.active,
                                "withheld": plugin.withheld,
                                "has_harnesses": plugin.has_harnesses,
                            }),
                            vec![("origin", origin)],
                        )
                    })
                    .collect();
                list(plugins?)
            }
            other => Err(HostError::unsupported(format!(
                "`{other}` is not answered by RatioHost yet"
            ))),
        }
    }

    /// What the session lets a host read of it.
    pub(super) fn reads(&self, op: &Operation) -> Result<&Arc<dyn SessionReads>, HostError> {
        self.session.as_ref().ok_or_else(|| {
            HostError::unsupported(format!(
                "`{}`: this host has no session to read",
                op.builtin
            ))
        })
    }

    pub(super) fn enum_value(
        &self,
        name: &str,
        variant: &str,
        payload: Option<Value>,
    ) -> Result<Value, HostError> {
        let prepared = super::lock(&self.prepared).clone();
        prepared
            .ok_or_else(|| invalid("no program is loaded"))?
            .enum_value(name, variant, payload)
            .map_err(|fault| invalid(format!("{fault:?}")))
    }

    /// Runs a program's own call and answers with the record its built-in returns.
    pub(super) fn dispatch_typed(
        self: &Arc<Self>,
        dispatch: DispatchCall,
        cx: EffectCtx,
        call: &ToolInvocation,
    ) -> HostFuture<Result<ToolOutcome, HostError>> {
        let any = matches!(&*call.builtin, "tools.call_tool" | "tools.mcp_call");
        if any && dispatch.name == crate::turn_changes::TOOL {
            return self.dispatch_call(dispatch, cx, call.in_defer);
        }
        let arguments: Json = serde_json::from_str(&dispatch.arguments).unwrap_or_default();
        let existed = (&*call.builtin == "tools.write_file")
            .then(|| {
                self.session
                    .as_ref()?
                    .exists(arguments["path"].as_str().unwrap_or_default())
            })
            .flatten();
        let typed = Typed {
            builtin: Arc::clone(&call.builtin),
            check: call.arg("check").and_then(Value::as_bool) == Some(true),
            arguments,
            existed,
        };
        let (id, name) = (dispatch.id.clone(), dispatch.name.clone());
        // The program is given the picture itself, so the agent keeps it here and describes
        // none of it to a model.
        let mut dispatch = dispatch;
        let images = (&*call.builtin == SCREENSHOT).then(crate::ratio::KeptImages::default);
        dispatch.images = images.clone();
        let done = self.run_dispatch(dispatch, cx, call.in_defer);
        let host = Arc::clone(self);
        self.spawn(async move {
            let done = done.await?;
            let value = match images {
                Some(images) if done.outcome == CallOutcome::Ok => screenshot_of(&images)?,
                _ => host.typed_result(&typed, done, &id, &name)?,
            };
            Ok(ToolOutcome { value })
        })
    }

    /// The value a built-in returns for how its call ended.
    fn typed_result(
        &self,
        typed: &Typed,
        done: Dispatched,
        id: &str,
        name: &str,
    ) -> Result<Value, HostError> {
        let builtin = &*typed.builtin;
        // A command that ran and failed is a result, unless the program checks it.
        if builtin == "tools.run_command"
            && matches!(done.outcome, CallOutcome::Ok | CallOutcome::Failed)
            && let Some(ran) = parse::ran(&done.text)
        {
            if typed.check && ran.timed_out {
                return Err(HostError::Timeout { message: done.text });
            }
            if typed.check && ran.exit_code != 0 {
                return Err(HostError::ToolFailed {
                    message: ::ratio::host::Labelled::plain(done.text),
                    data: Value::none(),
                });
            }
            return value_of(&json!({
                "exit_code": ran.exit_code,
                "stdout": ran.stdout,
                "stderr": ran.stderr,
                "timed_out": ran.timed_out,
            }));
        }
        // `tools.call_tool` tells a tool's own failure as it always did.
        if done.outcome == CallOutcome::Failed
            && builtin != "tools.call_tool"
            && says_missing(&done.text)
        {
            return Err(HostError::NotFound { message: done.text });
        }
        if done.outcome != CallOutcome::Ok {
            return outcome_of(done, id, name).map(|outcome| outcome.value);
        }
        let text = done.text.as_str();
        let given = |argument: &str| typed.arguments[argument].as_str().unwrap_or_default();
        let unread = || invalid(format!("`{builtin}`: its result could not be read: {text}"));
        match builtin {
            "tools.call_tool" => self.any_result(id, name, text),
            "tools.mcp_call" => {
                let block = json!({ "type": "text", "text": text }).to_string();
                let block = Value::json_from_str(&block, Labels::NONE)
                    .map_err(|fault| invalid(format!("{fault:?}")))?;
                let content =
                    Value::list(vec![block]).map_err(|fault| invalid(format!("{fault:?}")))?;
                with(
                    &json!({ "text": text, "is_error": false }),
                    vec![("content", content)],
                )
            }
            "tools.read_file" => value_of(&parse::file_text(given("path"), text)),
            "tools.write_file" => value_of(&json!({
                "path": parse::written_path(text, given("path")),
                "bytes": given("content").len(),
                "created": typed.existed == Some(false),
            })),
            "tools.edit_file" => value_of(&json!({
                "path": parse::written_path(text, given("path")),
                "bytes": given("new_string").len(),
                "created": false,
            })),
            "tools.list_dir" => value_of(&parse::listing(text)),
            "tools.glob" => value_of(&parse::globbed(given("pattern"), text)),
            "tools.grep" => {
                let context = typed.arguments["context"].as_u64().unwrap_or(0);
                let context = usize::try_from(context).unwrap_or(usize::MAX);
                value_of(&parse::grepped(given("pattern"), context, text))
            }
            "tools.run_background" => Ok(Value::text(parse::process_id(text).ok_or_else(unread)?)),
            "tools.command_output" => {
                let (standing, output, next) = parse::process_output(text).ok_or_else(unread)?;
                let status = match standing {
                    parse::Standing::Running => self.enum_value("ProcessStatus", "running", None),
                    parse::Standing::Stopped => self.enum_value("ProcessStatus", "stopped", None),
                    parse::Standing::Exited(code) => {
                        let payload = value_of(&json!({ "code": code }))?;
                        self.enum_value("ProcessStatus", "Exited", Some(payload))
                    }
                }?;
                with(
                    &json!({ "output": output, "next_since": next }),
                    vec![("status", status)],
                )
            }
            "tools.web_search" => value_of(&parse::hits(text)),
            "tools.web_fetch" => value_of(&parse::page(given("url"), text)),
            "tools.browser_open"
            | "tools.browser_read"
            | "tools.browser_click"
            | "tools.browser_type"
            | "tools.browser_switch" => value_of(&parse::page_view(text)),
            "tools.browser_tabs" => value_of(&parse::tabs(text)),
            "tools.browser_download" => {
                let filename = typed.arguments["filename"].as_str();
                let saved = parse::downloaded(given("url"), filename, text).ok_or_else(unread)?;
                value_of(&saved)
            }
            "tools.preview_open" => {
                let url = parse::between(text, "The preview shows ", " in the Preview panel");
                value_of(&json!({ "url": url.unwrap_or_else(|| given("url")) }))
            }
            "tools.media_image" | "tools.media_video" | "tools.media_speak" => {
                let path = text.strip_prefix("saved ").ok_or_else(unread)?;
                value_of(&json!({ "path": path.trim_end() }))
            }
            "tools.mcp_resources" => value_of(&parse::mcp_listing(true, text)),
            "tools.mcp_prompts" => value_of(&parse::mcp_listing(false, text)),
            "tools.mcp_get_prompt" => self.transcript(&parse::prompt_messages(text)),
            "tools.run_script" => value_of(&json!({ "output": text, "summary": "" })),
            "tools.media_transcribe"
            | "tools.mcp_read_resource"
            | "tools.load_skill"
            | "tools.suggest_local_model" => Ok(Value::text(text)),
            // What is left does something and returns nothing.
            _ => Ok(Value::unit()),
        }
    }

    /// `ToolResult` of a call that ran and succeeded. A host with no program loaded has no enum
    /// value to give, and leaves its outcome out.
    fn any_result(&self, id: &str, name: &str, text: &str) -> Result<Value, HostError> {
        let outcome = self.enum_value("Outcome", "ok", None).ok();
        with(
            &json!({ "call_id": id, "name": name, "text": text }),
            outcome.map(|ok| ("outcome", ok)).into_iter().collect(),
        )
    }

    fn transcript(&self, messages: &[(&'static str, String)]) -> Result<Value, HostError> {
        let messages: Result<Vec<Value>, HostError> = messages
            .iter()
            .map(|(role, text)| {
                with(
                    &json!({ "text": text, "images": [], "tool_calls": [], "tool_call_id": null }),
                    vec![("role", self.enum_value("Role", role, None)?)],
                )
            })
            .collect();
        Value::list(messages?).map_err(|fault| invalid(format!("{fault:?}")))
    }

    /// `eval.run_tests`: the command runs as the agent's `run_command`, with every check of one,
    /// and its output is read as a report. An evaluation runs it only in its throwaway sandbox:
    /// without one the call is refused here, before the agent is asked.
    pub(super) fn run_tests(
        self: &Arc<Self>,
        frame: &::ratio::frame::FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        let given = |name: &str| {
            let found = op.args.iter().find(|(n, _)| &**n == name);
            found.map(|(_, v)| v).filter(|v| !v.is_none())
        };
        let Some(command) = given("command").and_then(Value::as_text) else {
            return ready(Err(invalid("`eval.run_tests`: `command` is missing")));
        };
        if self.headless && !self.throwaway_commands {
            return ready(Err(HostError::Denied {
                by: DeniedBy::Unattended,
                message: "`eval.run_tests`: this evaluation session has no throwaway sandbox to \
                          run the command in; it did not run"
                    .to_owned(),
            }));
        }
        let format = given("format")
            .and_then(|format| self.argument(format).as_str().map(str::to_owned))
            .unwrap_or_else(|| "auto".to_owned());
        let arguments = json!({
            "command": command,
            "timeout_s": self.timeout(given("timeout"), TESTS_SECONDS),
        });
        let call = match self.own_call(frame, "run_command", arguments.to_string(), None) {
            Ok(call) => call,
            Err(e) => return ready(Err(e)),
        };
        let id = call.id.clone();
        let done = self.run_dispatch(call, cx.clone(), false);
        let host = Arc::clone(self);
        self.spawn(async move {
            let done = done.await?;
            let ran = match done.outcome {
                CallOutcome::Ok | CallOutcome::Failed => parse::ran(&done.text),
                _ => None,
            };
            let Some(ran) = ran else {
                return match outcome_of(done, &id, "run_command") {
                    Err(e) => Err(e),
                    Ok(_) => Err(invalid(
                        "`eval.run_tests`: the command's result was replaced",
                    )),
                };
            };
            if ran.timed_out {
                return Err(HostError::Timeout { message: done.text });
            }
            let raw = match (ran.stdout.is_empty(), ran.stderr.is_empty()) {
                (_, true) => ran.stdout,
                (true, false) => ran.stderr,
                (false, false) => format!("{}\n{}", ran.stdout, ran.stderr),
            };
            let report = report::read(&format, &raw);
            let cases: Result<Vec<Value>, HostError> = report
                .cases
                .iter()
                .map(|case| {
                    let status = host.enum_value("TestStatus", case.status.name(), None)?;
                    let mut fields = json!({ "name": case.name });
                    if let Some(message) = &case.message {
                        fields["message"] = message.as_str().into();
                    }
                    with(&fields, vec![("status", status)])
                })
                .collect();
            let cases = Value::list(cases?).map_err(|fault| invalid(format!("{fault:?}")))?;
            with(&report.counts(ran.exit_code, &raw), vec![("cases", cases)])
        })
    }

    /// `context.load`, as the agent's `context_load` of one reference.
    pub(super) fn load_reference(
        self: &Arc<Self>,
        frame: &::ratio::frame::FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        let reference = op.args.iter().find(|(name, _)| &**name == "reference");
        let Some(reference) = reference.and_then(|(_, value)| value.as_text()) else {
            return ready(Err(invalid("`context.load`: `reference` is missing")));
        };
        let offered = self.tool_specs.iter().any(|s| s.name == "context_load");
        if self.dispatcher.is_some() && !offered {
            return ready(Err(not_offered("context_load")));
        }
        let refusal = format!("could not load {reference}: ");
        let done = self.agent_tool(
            frame,
            cx,
            "context_load",
            &json!({ "references": [reference] }),
        );
        Box::pin(async move {
            let text = done.await?;
            if text.starts_with(&refusal) {
                return Err(HostError::NotFound { message: text });
            }
            Ok(Value::text(&text))
        })
    }
}

/// What a program is told of a tool the session does not offer.
pub(super) fn not_offered(tool: &str) -> HostError {
    HostError::NotFound {
        message: format!("the session does not offer the tool `{tool}`"),
    }
}

/// Whether the host answers the built-in itself. `tools.tool_search` shows the schemas of the
/// frame's own tools, as `tools.offered` does, so it needs no tool of the frame's: the agent has
/// its own `tool_search` only where the session loads tools on demand.
pub(super) fn answers_itself(builtin: &str) -> bool {
    builtin == "tools.tool_search"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start of a PNG of `width` by `height` pixels, as a `data:` URL.
    fn png(width: u32, height: u32) -> String {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        format!("data:image/png;base64,{}", BASE64.encode(bytes))
    }

    #[test]
    fn a_picture_within_the_limits_is_an_image_and_one_over_them_is_refused_by_name() {
        assert!(image_of(&png(1280, 900)).is_ok());
        for (url, words) in [
            (png(4097, 10), "4097 by 10 pixels"),
            (png(4096, 4096), "4096 by 4096 pixels"),
            ("data:image/webp;base64,AAAA".to_owned(), "image/webp"),
        ] {
            let said = format!("{:?}", image_of(&url).expect_err("refused"));
            assert!(said.contains(words), "{said}");
            assert!(!said.contains("base64,"), "{said}");
        }
    }

    #[test]
    fn a_jpegs_size_is_read_from_its_frame_marker() {
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8, 0x03, 0x84, 0x05, 0x00,
        ];
        assert_eq!(dimensions("image/jpeg", &jpeg), Some((1280, 900)));
        assert_eq!(dimensions("image/jpeg", &jpeg[..6]), None);
    }

    #[test]
    fn a_duration_is_whole_seconds_rounded_up() {
        for (text, expected) in [
            ("120s", Some(120)),
            ("2m", Some(120)),
            ("1h", Some(3600)),
            ("1500ms", Some(2)),
            ("1us", Some(1)),
            ("0s", Some(0)),
            ("soon", None),
            ("5", None),
        ] {
            assert_eq!(seconds(text), expected, "{text}");
        }
    }

    #[test]
    fn a_missing_file_is_told_from_another_failure() {
        assert!(says_missing("error: a.txt: whatever (os error 2)"));
        assert!(says_missing(
            "error: no background process \"p1\"; none has been started"
        ));
        assert!(!says_missing("error: a.txt is a binary file"));
    }
}
