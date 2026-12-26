//! The redaction pass over what a session would share: its events, conversation, turn index,
//! subagents' state and files. It replaces text inside them and never adds, drops or merges an
//! event or a message, so an index into one still points at the same place in the other.
//!
//! What it looks for is a [`RedactionClass`]: secrets (every value the daemon can reach,
//! [`known`], and anything with a credential's shape), credentials sent to a server, folders of
//! this computer, personal names and saved memories ([`find`]). The known values are gathered for
//! one call and dropped with it. Nothing here logs, and no result or error holds what was found.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::Instant;

use imperium_protocol::methods::{
    RedactionArtefact, RedactionClass, RedactionCount, RedactionOptions, RedactionReport,
    RedactionSpan, RedactionStrength,
};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use serde_json::{Map, Value};

use crate::state::DaemonState;
use find::{Field, Finder, Hit, MASK, Places};
use known::Known;

mod encoding;
mod find;
mod known;
#[cfg(test)]
mod tests;

/// Why nothing was redacted, and so nothing may be shared.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RedactionError {
    #[error("no session {0:?}")]
    NoSession(String),
    /// A source of known secrets, or a file of the session. The text names it only.
    #[error("{0} could not be read, so what it holds cannot be kept out of the export")]
    Unreadable(String),
    /// Replacing text left an event that is no longer one.
    #[error("{0} could not be redacted")]
    Unredactable(String),
}

/// A session's shared data with everything found replaced.
#[derive(Debug)]
pub struct RedactedSession {
    pub title: String,
    /// As many as the session has, in its order.
    pub events: Vec<AgentEvent>,
    /// The root conversation, as many messages as there were; `None` before the first turn ends.
    pub conversation: Option<Value>,
    /// The lines of the turn index.
    pub turns: Vec<Value>,
    /// Each subagent's saved state, by file name.
    pub agents: Vec<(String, Value)>,
    /// The files that may be shared, by the name to share them under.
    pub artefacts: Vec<(String, Vec<u8>)>,
    pub report: RedactionReport,
}

impl DaemonState {
    /// Session `id`, running or archived, redacted for sharing, with `artefacts` (names and
    /// contents) that would go with it. Fails when any source of known secrets cannot be read.
    /// It reads the secret store and the session's files, so call it off the async threads.
    pub fn redact_session(
        &self,
        id: &str,
        artefacts: Vec<(String, Vec<u8>)>,
        options: &RedactionOptions,
    ) -> Result<RedactedSession, RedactionError> {
        redact(self, id, artefacts, options, false)
    }

    /// What [`Self::redact_session`] would replace and where, with the redacted text around it.
    pub fn redaction_report(
        &self,
        id: &str,
        artefacts: Vec<(String, Vec<u8>)>,
        options: &RedactionOptions,
    ) -> Result<RedactionReport, RedactionError> {
        redact(self, id, artefacts, options, true).map(|redacted| redacted.report)
    }
}

fn redact(
    state: &DaemonState,
    id: &str,
    artefacts: Vec<(String, Vec<u8>)>,
    options: &RedactionOptions,
    dry_run: bool,
) -> Result<RedactedSession, RedactionError> {
    let started = Instant::now();
    let (mut title, events) = state
        .transcript_source(id)
        .ok_or_else(|| RedactionError::NoSession(id.to_string()))?;
    let files = SessionFiles::read(state, id)?;
    let known = Known::collect(state, id, &mentioned_servers(&events))?;
    let places = places(state, id);
    let mut pass = Pass {
        finder: Finder {
            known: &known,
            places: &places,
            keep_personal: options.keep_personal,
            keep_memories: options.keep_memories,
        },
        dry_run,
        counts: BTreeMap::new(),
        spans: Vec::new(),
    };

    pass.text("the title", &mut title, Field::Text);
    let events = pass.events(events)?;
    let mut conversation = files.conversation;
    match &mut conversation {
        Some(Value::Array(messages)) => {
            for (index, message) in messages.iter_mut().enumerate() {
                pass.value(&format!("message {index}"), message, Shape::Record);
            }
        }
        Some(other) => pass.value("the conversation", other, Shape::Record),
        None => {}
    }
    let mut turns = files.turns;
    for (index, turn) in turns.iter_mut().enumerate() {
        pass.value(&format!("turn {index}"), turn, Shape::Record);
    }
    let mut agents = files.agents;
    for (index, (name, agent)) in agents.iter_mut().enumerate() {
        let place = format!("subagent {index}");
        pass.text(&place, name, Field::Name);
        pass.value(&place, agent, Shape::Record);
    }
    let (artefacts, listed) = pass.artefacts(artefacts, &options.include_binary);

    let counts = pass
        .counts
        .into_iter()
        .map(|((class, strength), count)| RedactionCount {
            class,
            strength,
            count,
        })
        .collect();
    Ok(RedactedSession {
        title,
        events,
        conversation,
        turns,
        agents,
        artefacts,
        report: RedactionReport {
            counts,
            artefacts: listed,
            too_short: known.too_short(),
            spans: pass.spans,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        },
    })
}

/// What the engine keeps beside a session's journal that is shared with it.
struct SessionFiles {
    conversation: Option<Value>,
    turns: Vec<Value>,
    agents: Vec<(String, Value)>,
}

impl SessionFiles {
    fn read(state: &DaemonState, id: &str) -> Result<Self, RedactionError> {
        let journal = state
            .data_dir()
            .join("sessions")
            .join(format!("{id}.jsonl"));
        let conversation = read_text(
            &imperium_engine::messages_path(&journal),
            "the conversation",
        )?
        .map(|text| parse(&text, "the conversation"))
        .transpose()?;
        // A line cut short by a crash is skipped, as the engine does when it reads the index.
        let turns = read_text(&imperium_engine::turns_path(&journal), "the turn index")?
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        Ok(SessionFiles {
            conversation,
            turns,
            agents: read_agents(&imperium_engine::agents_dir(&journal))?,
        })
    }
}

/// Each subagent's readable state in `dir`, in name order.
fn read_agents(dir: &Path) -> Result<Vec<(String, Value)>, RedactionError> {
    const WHAT: &str = "the subagents' state";
    let unreadable = |_| RedactionError::Unreadable(WHAT.into());
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unreadable(error)),
    };
    let mut agents = Vec::new();
    for entry in entries {
        let path = entry.map_err(unreadable)?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
            && let Some(text) = read_text(&path, WHAT)?
        {
            agents.push((name.into_owned(), parse(&text, WHAT)?));
        }
    }
    agents.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(agents)
}

fn read_text(path: &Path, what: &str) -> Result<Option<String>, RedactionError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(RedactionError::Unreadable(what.into())),
    }
}

/// The parser's own message is left out: it can quote the text.
fn parse(text: &str, what: &str) -> Result<Value, RedactionError> {
    serde_json::from_str(text).map_err(|_| RedactionError::Unreadable(what.into()))
}

/// The MCP servers whose tools the session was offered or used, from the names of those tools
/// (`mcp__<server>__<tool>`). Either part may hold `__`, so every reading is a candidate.
fn mentioned_servers(events: &[AgentEvent]) -> BTreeSet<String> {
    let mut servers = BTreeSet::new();
    let mut add = |tool: &str| {
        if let Some(rest) = tool.strip_prefix("mcp__") {
            servers.extend(
                rest.match_indices("__")
                    .map(|(at, _)| rest[..at].to_string()),
            );
        }
    };
    for event in events {
        match &event.event {
            SessionEvent::ToolStarted { tool, .. }
            | SessionEvent::PermissionRequested { tool, .. } => add(tool),
            SessionEvent::ToolFinished {
                tool: Some(tool), ..
            } => add(tool),
            SessionEvent::ToolsLoaded { names, .. } => names.iter().for_each(|name| add(name)),
            SessionEvent::ExtensionLoaded { tools, .. } => tools.iter().for_each(|name| add(name)),
            _ => {}
        }
    }
    servers
}

/// This computer's folders and names, as far as the session can have seen them.
fn places(state: &DaemonState, id: &str) -> Places {
    let mut places = Places::default();
    if let Some(home) = imperium_policy::permissions::home_dir() {
        places.add_folder(&home, "~", "the home folder");
        if let Some(name) = Path::new(&home).file_name() {
            places.add_user(&name.to_string_lossy());
        }
    }
    for variable in ["USER", "USERNAME"] {
        if let Ok(name) = std::env::var(variable) {
            places.add_user(&name);
        }
    }
    if let Ok(name) = sysinfo::System::host_name() {
        places.add_computer(&name);
    }
    let paths = state.paths();
    for (folder, marker, what) in [
        (paths.data_dir(), "<data>", "Imperium's data folder"),
        (paths.config_dir(), "<config>", "Imperium's settings folder"),
    ] {
        places.add_folder(&folder.to_string_lossy(), marker, what);
    }
    let summary = match state.session(id) {
        Some(session) => Some(state.summary(&session)),
        None => state
            .archived_sessions()
            .into_iter()
            .find(|session| session.session_id == id),
    };
    if let Some(session) = summary {
        for worktree in &session.worktrees {
            places.add_folder(&worktree.path, "<worktree>", "a worktree");
            places.add_folder(&worktree.folder, "<env>", "a folder of the environment");
            places.add_folder(&worktree.repo, "<env>", "a folder of the environment");
        }
        let environment = session
            .environment_id
            .and_then(|environment| state.environments().get(&environment))
            .map(|environment| environment.folders)
            .unwrap_or_default();
        for folder in session.folders.iter().chain(&environment) {
            places.add_folder(folder, "<env>", "a folder of the environment");
        }
        places.add_folder(&session.project_dir, "<env>", "a folder of the environment");
    }
    places
}

/// Whose field names a JSON value has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// Imperium's own record: some of its fields are ids other records refer to.
    Record,
    /// Something a tool or a person wrote.
    Foreign,
}

impl Shape {
    /// How the strings of the field `key`, itself inside `parent`, are read.
    fn field(self, parent: &str, key: &str) -> Field {
        const NAMES: [&str; 27] = [
            "agent",
            "agent_id",
            "call_id",
            "cause",
            "finish",
            "fingerprint",
            "from",
            "harness",
            "id",
            "job_id",
            "kind",
            "method",
            "mime",
            "model",
            "names",
            "parent_call_id",
            "question_id",
            "role",
            "scope",
            "state",
            "status",
            "summary_model",
            "task_id",
            "to",
            "tool",
            "tool_call_id",
            "type",
        ];
        // `name` is a tool's only in a call; elsewhere it is a file's, a memory's or a person's.
        let name =
            NAMES.contains(&key) || key == "tools" || (key == "name" && parent == "function");
        if self == Shape::Record && name {
            Field::Name
        } else {
            Field::Text
        }
    }
}

/// One redaction of one session: what to look for, and what was found so far.
struct Pass<'a> {
    finder: Finder<'a>,
    /// Keep where each replacement was, with the text around it.
    dry_run: bool,
    counts: BTreeMap<(RedactionClass, RedactionStrength), u32>,
    spans: Vec<RedactionSpan>,
}

impl Pass<'_> {
    /// Notes `hits` of `text`, found at `place`.
    fn record(&mut self, place: &str, text: &str, hits: &[Hit]) {
        for hit in hits {
            *self.counts.entry((hit.class, hit.strength)).or_default() += 1;
        }
        if self.dry_run && !hits.is_empty() {
            let contexts = find::contexts(text, hits);
            self.spans
                .extend(
                    hits.iter()
                        .zip(contexts)
                        .map(|(hit, (before, after))| RedactionSpan {
                            place: place.to_string(),
                            class: hit.class,
                            strength: hit.strength,
                            what: hit.what.to_string(),
                            before,
                            after,
                        }),
                );
        }
    }

    fn text(&mut self, place: &str, text: &mut String, field: Field) {
        let hits = self.finder.hits(text, field);
        if !hits.is_empty() {
            self.record(place, text, &hits);
            *text = find::replace(text, &hits, &[text.len()]).concat();
        }
    }

    /// Every event redacted: streamed text as the reader joins it, then each event's own strings.
    fn events(&mut self, mut events: Vec<AgentEvent>) -> Result<Vec<AgentEvent>, RedactionError> {
        self.streams(&mut events);
        events
            .into_iter()
            .enumerate()
            .map(|(index, event)| {
                if streamed(&event.event).is_some() {
                    return Ok(event);
                }
                let place = format!("event {index}");
                let failed = |_| RedactionError::Unredactable(place.clone());
                let mut value = serde_json::to_value(event).map_err(failed)?;
                self.value(&place, &mut value, Shape::Record);
                serde_json::from_value(value).map_err(failed)
            })
            .collect()
    }

    /// Replies and reasoning stream in pieces, and a secret may be cut between two of them. Each
    /// unbroken stream of one agent is read as one text, and every piece keeps its place.
    fn streams(&mut self, events: &mut [AgentEvent]) {
        let mut open: HashMap<String, (Stream, Vec<usize>)> = HashMap::new();
        let mut done: Vec<Vec<usize>> = Vec::new();
        for (index, event) in events.iter().enumerate() {
            let stream = streamed(&event.event).map(|(stream, _)| stream);
            // Any other event of the agent ends its stream, as it ends the reply in an export.
            if let Some((kind, _)) = open.get(&event.agent_id)
                && Some(*kind) != stream
            {
                done.extend(open.remove(&event.agent_id).map(|(_, pieces)| pieces));
            }
            if let Some(stream) = stream {
                open.entry(event.agent_id.clone())
                    .or_insert_with(|| (stream, Vec::new()))
                    .1
                    .push(index);
            }
        }
        done.extend(open.into_values().map(|(_, pieces)| pieces));
        // In the order of the events, so a report reads the same each time.
        done.sort();
        for pieces in done {
            self.stream(events, &pieces);
        }
    }

    fn stream(&mut self, events: &mut [AgentEvent], pieces: &[usize]) {
        let Some(first) = pieces.first() else { return };
        let mut joined = String::new();
        let mut lengths = Vec::with_capacity(pieces.len());
        for index in pieces {
            let text = streamed(&events[*index].event).map_or("", |(_, text)| text);
            joined.push_str(text);
            lengths.push(text.len());
        }
        let hits = self.finder.hits(&joined, Field::Text);
        if hits.is_empty() {
            return;
        }
        self.record(&format!("event {first}"), &joined, &hits);
        let redacted = find::replace(&joined, &hits, &lengths);
        for (index, piece) in pieces.iter().zip(redacted) {
            if let SessionEvent::TextDelta { text } | SessionEvent::ThinkingDelta { text, .. } =
                &mut events[*index].event
            {
                *text = piece;
            }
        }
    }

    fn value(&mut self, place: &str, value: &mut Value, shape: Shape) {
        self.nested(place, value, shape, ("", Field::Text));
    }

    /// `value`, held by the field `within` (its name, and how its strings are read).
    fn nested(&mut self, place: &str, value: &mut Value, shape: Shape, within: (&str, Field)) {
        let (parent, field) = within;
        match value {
            Value::String(text) => self.string(place, text, field),
            Value::Array(items) => {
                for item in items {
                    self.nested(place, item, shape, within);
                }
            }
            Value::Object(fields) => {
                let mut redacted = Map::new();
                for (mut key, mut value) in std::mem::take(fields) {
                    if is_credential_header(&key) {
                        self.header(place, &mut value);
                    } else {
                        let field = shape.field(parent, &key);
                        self.nested(place, &mut value, shape, (key.as_str(), field));
                    }
                    self.text(place, &mut key, Field::Name);
                    // Two keys may be left with one name; neither field is dropped.
                    while redacted.contains_key(&key) {
                        key.push('\'');
                    }
                    redacted.insert(key, value);
                }
                *fields = redacted;
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    /// A string that is itself a JSON document, such as a tool call's arguments, is read as one
    /// first: a value in it may be broken up by escapes.
    fn string(&mut self, place: &str, text: &mut String, field: Field) {
        if field == Field::Text
            && text.trim_start().starts_with(['{', '['])
            && let Ok(document) = serde_json::from_str::<Value>(text)
        {
            let mut redacted = document.clone();
            self.value(place, &mut redacted, Shape::Foreign);
            if redacted != document {
                *text = redacted.to_string();
            }
        }
        self.text(place, text, field);
    }

    /// Replaces every string of a header that authenticates a request.
    fn header(&mut self, place: &str, value: &mut Value) {
        match value {
            Value::String(text) if !text.is_empty() && *text != MASK => {
                let hits = [find::remote(0..text.len(), "an Authorization header")];
                self.record(place, text, &hits);
                *text = MASK.to_string();
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.header(place, item)),
            Value::Object(fields) => fields
                .values_mut()
                .for_each(|value| self.header(place, value)),
            _ => {}
        }
    }

    /// The artefacts that may be shared, and what was done with each.
    fn artefacts(
        &mut self,
        artefacts: Vec<(String, Vec<u8>)>,
        chosen: &[String],
    ) -> (Vec<(String, Vec<u8>)>, Vec<RedactionArtefact>) {
        let mut shared = Vec::new();
        let mut listed = Vec::new();
        for (index, (given, bytes)) in artefacts.into_iter().enumerate() {
            let name = self.artefact_name(index, &given);
            let place = format!("artefact {name}");
            let (binary, content) = match readable(bytes) {
                Ok(mut text) => {
                    self.text(&place, &mut text, Field::Text);
                    (false, Ok(text.into_bytes()))
                }
                Err(_) if !chosen.contains(&given) => {
                    (true, Err("it is not text, so it is left out unless chosen"))
                }
                Err(bytes) if self.finder.in_bytes(&bytes) => (true, Err("it holds a secret")),
                Err(bytes) => (true, Ok(bytes)),
            };
            listed.push(RedactionArtefact {
                name: name.clone(),
                binary,
                included: content.is_ok(),
                reason: content.as_ref().err().map(ToString::to_string),
            });
            shared.extend(content.ok().map(|bytes| (name, bytes)));
        }
        (shared, listed)
    }

    /// The name to share the artefact under: its own, or a made one when that holds anything.
    fn artefact_name(&mut self, index: usize, given: &str) -> String {
        let hits = self.finder.hits(given, Field::Text);
        let Some(last) = hits.last() else {
            return given.to_string();
        };
        self.record(&format!("the name of artefact {index}"), given, &hits);
        let extension = given
            .rsplit_once('.')
            .filter(|(stem, _)| stem.len() >= last.span.end)
            .map(|(_, extension)| extension)
            .filter(|extension| {
                !extension.is_empty() && extension.bytes().all(|b| b.is_ascii_alphanumeric())
            });
        match extension {
            Some(extension) => format!("artefact-{index}.{extension}"),
            None => format!("artefact-{index}"),
        }
    }
}

/// Which text an agent streams in pieces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stream {
    Reply,
    Reasoning,
}

/// The piece of streamed text `event` is, if it is one.
fn streamed(event: &SessionEvent) -> Option<(Stream, &str)> {
    match event {
        SessionEvent::TextDelta { text } => Some((Stream::Reply, text)),
        SessionEvent::ThinkingDelta { text, .. } => Some((Stream::Reasoning, text)),
        _ => None,
    }
}

/// Whether a header called `name` authenticates the request it is on.
fn is_credential_header(name: &str) -> bool {
    [
        "authorization",
        "proxy-authorization",
        "cookie",
        "set-cookie",
        "x-api-key",
    ]
    .iter()
    .any(|header| name.eq_ignore_ascii_case(header))
}

/// `bytes` as text, or given back when they are not: text is UTF-8 with no NUL near its start.
fn readable(bytes: Vec<u8>) -> Result<String, Vec<u8>> {
    const LOOKED_AT: usize = 8 * 1024;
    if bytes.iter().take(LOOKED_AT).any(|byte| *byte == 0) {
        return Err(bytes);
    }
    String::from_utf8(bytes).map_err(std::string::FromUtf8Error::into_bytes)
}
