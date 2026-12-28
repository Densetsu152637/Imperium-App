//! What a hosted model is sent: every request, whoever makes it (a turn, a subagent, a summary,
//! a title, a classifier, a sampling call), goes through [`Filtered`], which leaves out the parts
//! of memory the user keeps private or local-only and masks secrets. The stored conversation is
//! never changed. Each send is recorded beside the journal (see [`sent_records`]).
//!
//! A client for a model comes from [`client_for`] and nowhere else, and an embedding request from
//! [`Hosted::embed`], so nothing is sent beside the filter (`tests/hosted_boundary.rs` keeps the
//! list of what talks to a model).
//!
//! Memory is left out in three steps. What a memory tool returns carries marks around the parts
//! kept here. What is about to be shortened, escaped, summarised or stored elsewhere loses those
//! parts first ([`settled`], [`settled_messages`]), judged by the call that made it when it has no
//! marks. Last, a request is compared with the kept entries themselves ([`kept`]).

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use imperium_api::ChatMessage;
use imperium_api::secrets::mask_hosted;
use imperium_models::{
    ChatClient, ChatClients, ChatFuture, ChatRequest, Endpoint, ModelError, RawRequest,
    RequestSeam, SeamFuture, SeamSupport, StreamDelta, TokenFuture, Tokenizer,
};
use imperium_protocol::methods::SentRecord;
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use serde_json::Value;

use crate::agent::{effective_call, sent_arguments, set_sent_arguments};
use crate::{ResolvedModel, SessionMemory};

mod kept;
mod sources;

pub use sources::KeptSources;

// Built in two pieces so that reading this file does not itself hold a marker.
const PREFIX: &str = concat!("<!--", "imperium:");
/// Says that a memory block's private and local-only parts are wrapped.
pub(crate) const MARKED: &str = concat!("<!--", "imperium:marked-->");
const OPEN: &str = concat!("<!--", "imperium:withheld-->");
const CLOSE: &str = concat!("<!--", "imperium:/withheld-->");
const LEFT_OUT: &str = concat!(
    "[memory the user keeps on this computer ",
    "was left out here]"
);
/// The same without its brackets, which a model may drop.
const LEFT_OUT_WORDS: &str = concat!(
    "memory the user keeps on this computer ",
    "was left out here"
);
const RUN_SCRIPT: &str = "run_script";
const INDEX_HEADER: &str = "Saved global memories:\n";
const BLOCK_OPEN: &str = "<environment-memory>";
const BLOCK_CLOSE: &str = "</environment-memory>";

/// Finds the secrets the daemon holds in a text.
pub type SecretSpans = Arc<dyn Fn(&str) -> Vec<Range<usize>> + Send + Sync>;

/// Where the daemon's secrets come from. An error refuses the request.
pub trait HostedSecrets: Send + Sync + fmt::Debug {
    fn spans(&self) -> Result<SecretSpans, String>;

    /// Where all memory is written down, the session's own or not: what of it the user keeps on
    /// this computer ([`stays_here`](imperium_memory::Entry::stays_here)) is sent to no model.
    fn kept(&self) -> Result<KeptSources, String>;
}

/// Told what the user should know of a request.
pub(crate) struct Notices(pub(crate) Box<dyn Fn(String) + Send + Sync>);

impl fmt::Debug for Notices {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Notices")
    }
}

/// What a session's requests to hosted models are filtered with and recorded in.
#[derive(Debug, Default)]
pub(crate) struct Hosted {
    pub(crate) secrets: OnceLock<Arc<dyn HostedSecrets>>,
    pub(crate) journal: OnceLock<PathBuf>,
    /// The session's own memory, which a branch may hold apart from the daemon's.
    pub(crate) memory: OnceLock<SessionMemory>,
    pub(crate) notices: OnceLock<Notices>,
    /// What the user typed into the session since it was loaded: theirs to send.
    typed: Mutex<Vec<String>>,
    /// The memories the user was told of already, by name.
    told: Mutex<HashSet<String>>,
}

/// How a notice opens that names memory left out of a request, and what stands before the names.
const LEFT_OUT_NOTICE: &str = "left out of what ";
const KEPT_MARKS: &str = "(private or local-only)";

/// `name` for a notice, so that [`without_names`] sees where the names end.
fn one_line(name: &str) -> String {
    name.replace(['"', '\\', '\n', '\r'], " ")
}

/// `text`, which may hold such notices, without the names in them: they are the user's to read.
fn without_names(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find(LEFT_OUT_NOTICE) {
        let (before, notice) = rest.split_at(open);
        out.push_str(before);
        let end = notice.find(['"', '\\', '\n']).unwrap_or(notice.len());
        let names = notice[..end].rfind(KEPT_MARKS);
        out.push_str(&notice[..names.map_or(end, |at| at + KEPT_MARKS.len())]);
        rest = &notice[end..];
    }
    out.push_str(rest);
    out
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Hosted {
    fn with(secrets: Arc<dyn HostedSecrets>, journal: Option<PathBuf>) -> Hosted {
        let hosted = Hosted::default();
        let _ = hosted.secrets.set(secrets);
        if let Some(journal) = journal {
            let _ = hosted.journal.set(journal);
        }
        hosted
    }

    /// Notes a message the user typed: what it says is not taken back out of it.
    pub(crate) fn typed(&self, text: &str) {
        lock(&self.typed).push(text.to_owned());
    }

    /// What a request made now is checked with. An error refuses the request.
    fn check(&self) -> Result<Check, ModelError> {
        let refused = |why: String| {
            ModelError::Decode(format!("the request was not sent to a hosted model: {why}"))
        };
        let (secrets, mut kept): (SecretSpans, _) = match self.secrets.get() {
            Some(secrets) => (
                secrets.spans().map_err(refused)?,
                secrets.kept().map_err(refused)?,
            ),
            None => (Arc::new(|_: &str| Vec::new()), KeptSources::default()),
        };
        if let Some(memory) = self.memory.get() {
            let mut own = KeptSources::default().store(memory.store.clone());
            if let Some(environment) = &memory.environment {
                own = own.environment("of this session", environment.file());
            }
            kept = kept.with(own);
        }
        let mut check = Check::of(secrets, kept.index().map_err(refused)?);
        if !check.kept.is_empty() {
            check.typed = kept::Typed::of(lock(&self.typed).clone());
        }
        Ok(check)
    }

    /// Tells the user what the last check left out, once.
    fn tell(&self, check: &Check, spec: &str) {
        let new: Vec<String> = {
            let mut told = lock(&self.told);
            let found = check.found.borrow();
            let new = found.iter().filter(|name| !told.contains(*name));
            let new = new.map(|name| one_line(name)).collect();
            told.extend(found.iter().cloned());
            new
        };
        if new.is_empty() {
            return;
        }
        let message = format!(
            "{LEFT_OUT_NOTICE}{spec} is sent: text of memory you keep on this computer \
             {KEPT_MARKS}: {}",
            new.join(", ")
        );
        match self.notices.get() {
            Some(notices) => (notices.0)(message),
            None => tracing::warn!("{message}"),
        }
    }

    /// The vectors of `texts` by an embedding model, which reads them as any hosted model reads
    /// a request unless it is on this computer.
    pub(crate) async fn embed(
        &self,
        endpoint: &Endpoint,
        model: &str,
        texts: &[String],
        timeout: std::time::Duration,
    ) -> Result<imperium_models::embed::Embeddings, String> {
        let texts = if imperium_models::is_this_machine(&endpoint.base_url) {
            Cow::Borrowed(texts)
        } else {
            let check = self.check().map_err(|error| error.to_string())?;
            let texts: Vec<String> = texts.iter().map(|text| check.text(text)).collect();
            self.tell(&check, model);
            Cow::Owned(texts)
        };
        imperium_models::embed::embed(endpoint, model, &texts, timeout).await
    }
}

/// [`Hosted::embed`] for a request the daemon makes outside a session's turns.
pub async fn embed(
    endpoint: &Endpoint,
    model: &str,
    texts: &[String],
    timeout: std::time::Duration,
    secrets: Arc<dyn HostedSecrets>,
) -> Result<imperium_models::embed::Embeddings, String> {
    Hosted::with(secrets, None)
        .embed(endpoint, model, texts, timeout)
        .await
}

/// `text` as `service`, which is not on this computer, may be sent it: what a hosted model is
/// sent of it.
pub fn text_for_hosted(
    text: &str,
    service: &str,
    secrets: Arc<dyn HostedSecrets>,
) -> Result<String, String> {
    let hosted = Hosted::with(secrets, None);
    let check = hosted.check().map_err(|error| error.to_string())?;
    let text = check.text(text);
    hosted.tell(&check, service);
    Ok(text)
}

/// The client `model` is called with at `endpoint`; `None` when no client is registered for its
/// kind. The one place a client is made for a call, so a model that is not on this computer has
/// the filter whoever calls it.
pub(crate) fn client_for(
    clients: &ChatClients,
    http: &reqwest::Client,
    model: &ResolvedModel,
    endpoint: Endpoint,
    hosted: Arc<Hosted>,
) -> Option<Arc<dyn ChatClient>> {
    let client = clients.build(&model.kind, http, endpoint)?;
    Some(if model.local {
        client
    } else {
        filtered(client, &model.spec, hosted)
    })
}

/// [`client_for`] for a call the daemon makes outside a session's turns. `journal` is the
/// session's the call is about, for the record.
pub fn model_client(
    model: &ResolvedModel,
    endpoint: Endpoint,
    secrets: Arc<dyn HostedSecrets>,
    journal: Option<PathBuf>,
) -> Option<Arc<dyn ChatClient>> {
    let hosted = Arc::new(Hosted::with(secrets, journal));
    client_for(
        &ChatClients::default(),
        &reqwest::Client::new(),
        model,
        endpoint,
        hosted,
    )
}

fn filtered(client: Arc<dyn ChatClient>, spec: &str, hosted: Arc<Hosted>) -> Arc<dyn ChatClient> {
    Arc::new(Filtered {
        inner: client,
        hosted,
        spec: spec.to_owned(),
    })
}

/// `text` unable to hold a marker of its own.
pub(crate) fn protect(text: &str) -> String {
    text.replace(PREFIX, "<!-- imperium:")
}

/// `text` as a part no hosted model is sent.
pub(crate) fn withhold(text: &str) -> String {
    format!("{OPEN}{text}{CLOSE}")
}

/// A memory block or memory tool result, saying that its parts are marked.
pub(crate) fn mark(text: String) -> String {
    format!("{text}\n{MARKED}")
}

/// `shown` (some or all of `Memory.md`, from `original`) with the sections the user keeps
/// private or local-only wrapped. When such a section is in it but cannot be delimited, all of
/// it is wrapped.
pub(crate) fn withhold_sections(shown: &str, original: &str) -> String {
    let shown = protect(shown);
    let mut spans = Vec::new();
    for section in imperium_memory::environment::sections(original) {
        if !section.private && section.share != imperium_memory::Share::LocalOnly {
            continue;
        }
        let heading = format!("## {}", section.name);
        let start = shown.match_indices(&heading).map(|(at, _)| at).find(|&at| {
            (at == 0 || shown[..at].ends_with('\n'))
                && shown[at + heading.len()..]
                    .chars()
                    .next()
                    .is_none_or(|next| next == '\n' || next == '\r')
        });
        match start {
            Some(start) => {
                let end = shown[start + heading.len()..]
                    .find("\n## ")
                    .map_or(shown.len(), |at| start + heading.len() + at);
                spans.push(start..end);
            }
            None => {
                let body = protect(section.body.trim());
                if !body.is_empty() && shown.contains(&body) {
                    return withhold(&shown);
                }
            }
        }
    }
    spans.sort_by_key(|span| span.start);
    let mut out = String::with_capacity(shown.len());
    let mut at = 0;
    for span in spans {
        if span.start < at {
            continue;
        }
        out.push_str(&shown[at..span.start]);
        out.push_str(&withhold(&shown[span.clone()]));
        at = span.end;
    }
    out.push_str(&shown[at..]);
    out
}

/// `text` without its wrapped parts; all of it goes when the markers do not pair up (a result
/// cut short, say).
pub(crate) fn strip(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find(OPEN) {
        out.push_str(&rest[..open]);
        rest = match rest[open..].find(CLOSE) {
            Some(close) => &rest[open + close + CLOSE.len()..],
            None => "",
        };
    }
    out.push_str(rest);
    if out.contains(CLOSE) {
        return LEFT_OUT.into();
    }
    out.replace(&format!("\n{MARKED}"), "").replace(MARKED, "")
}

/// A recalled block stored before its parts were marked: which of them are kept here is no
/// longer known, so all of it is left out.
fn drop_unmarked_recall(text: &str) -> String {
    const START: &str = "<relevant-memories>\nSaved memories that may bear on this message.";
    const END: &str = "</relevant-memories>";
    let mut text = text.to_owned();
    if let Some(start) = text.find(START) {
        let end = text[start..]
            .find(END)
            .map_or(text.len(), |at| start + at + END.len());
        text.replace_range(start..end, LEFT_OUT);
    }
    text
}

/// A system prompt stored before parts were marked, without its memory blocks.
fn drop_unmarked(text: &str) -> String {
    let mut text = text.to_owned();
    if let Some(start) = text.find(BLOCK_OPEN) {
        let end = text
            .rfind(BLOCK_CLOSE)
            .filter(|&at| at > start)
            .map_or(text.len(), |at| at + BLOCK_CLOSE.len());
        text.replace_range(start..end, LEFT_OUT);
    }
    if let Some(start) = text.find(INDEX_HEADER) {
        let from = start + INDEX_HEADER.len();
        let mut end = from;
        for line in text[from..].split_inclusive('\n') {
            if !line.starts_with("- ") {
                break;
            }
            end += line.len();
        }
        text.replace_range(from..end, &format!("{LEFT_OUT}\n"));
    }
    text
}

/// `text` with what its marks wrap, but not the marks.
fn bare(text: &str) -> String {
    text.replace(&format!("\n{MARKED}"), "")
        .replace(MARKED, "")
        .replace(OPEN, "")
        .replace(CLOSE, "")
}

/// Whether `content` is the result of a call that read memory, stored without saying which parts
/// of it stay on this computer.
fn unrecorded(tool: &str, arguments: &str, content: &str) -> bool {
    if content.contains(MARKED) {
        return false;
    }
    match tool {
        "memory_read" | "memory_search" => {
            !content.starts_with("No memories match.") && content != "Memory.md is empty."
        }
        // The program names the tools it calls, and its result counts them.
        RUN_SCRIPT => [arguments, content]
            .iter()
            .any(|text| text.contains("memory_read") || text.contains("memory_search")),
        _ => false,
    }
}

/// The `content` of the result of a call of `tool`, for whatever shortens, rewrites, quotes or
/// stores it: without the memory that stays on this computer. That is read again where it is
/// needed, never from a copy that no longer says what it is.
pub(crate) fn settled<'a>(tool: &str, arguments: &str, content: &'a str) -> Cow<'a, str> {
    if unrecorded(tool, arguments, content) {
        return LEFT_OUT.into();
    }
    if !content.contains(PREFIX) {
        return content.into();
    }
    let left = strip(content);
    if left.trim().is_empty() {
        LEFT_OUT.into()
    } else {
        left.into()
    }
}

/// The `output` of a call of `tool` for a program outside Imperium that drives a session.
pub fn result_for_others(tool: &str, output: &str) -> String {
    settled(tool, "", output).into_owned()
}

/// A text with tool results or notices in it for a program outside Imperium that drives a
/// session.
pub fn text_for_others(text: &str) -> String {
    without_names(&strip(text))
}

/// Why a call that writes is not run: its new text holds what stands for memory left out of a
/// request, so the user's own text would be written over. `None` for one that only keeps or takes
/// away what is there.
pub(crate) fn placeholder_refusal(arguments: &str) -> Option<&'static str> {
    fn count(value: &Value) -> usize {
        match value {
            Value::String(text) => text.matches(LEFT_OUT_WORDS).count(),
            Value::Array(items) => items.iter().map(count).sum(),
            Value::Object(map) => map.values().map(count).sum(),
            _ => 0,
        }
    }
    let (all, old) = match serde_json::from_str::<Value>(arguments) {
        Ok(value) => (count(&value), count(&value["old_string"])),
        Err(_) => (arguments.matches(LEFT_OUT_WORDS).count(), 0),
    };
    (all > 2 * old).then_some(
        "error: the text holds a note that stands where memory the user keeps on this computer was \
         left out of what you were sent, so it would replace the user's own text; nothing was \
         done. Leave that passage as it is and change only other parts, or ask the user.",
    )
}

/// What a program printed. Its text no longer shows where memory it read went, so all of it
/// stays on this computer when any of that does.
pub(crate) fn script_result(code: &str, output: String, read_kept: bool) -> String {
    if read_kept {
        mark(withhold(&bare(&output)))
    } else if unrecorded(RUN_SCRIPT, code, &output) {
        mark(output)
    } else {
        output
    }
}

/// Whether `result` holds a part that stays on this computer.
pub(crate) fn holds_kept(result: &str) -> bool {
    result.contains(OPEN) || result.contains(CLOSE)
}

/// A tool's `result` for a harness that can call a hosted model: without what stays on this
/// computer, and saying so.
pub(crate) fn for_open_harness(result: String) -> String {
    if !holds_kept(&result) {
        return result;
    }
    mark(format!(
        "{}\n({KEPT_FROM_HARNESS})",
        strip(&result).trim_end()
    ))
}

/// Why a harness is not given a memory.
pub(crate) const KEPT_FROM_HARNESS: &str = "memory the user keeps on this computer (private or \
     local-only) was left out: this harness can call a model that is not on it";

/// `messages` for whatever rewrites a conversation: without the memory that stays on this
/// computer. A result whose parts are not marked is judged by its call.
pub(crate) fn settled_messages(messages: &[ChatMessage]) -> Vec<ChatMessage> {
    let mut calls: HashMap<String, (String, String)> = HashMap::new();
    let mut messages = messages.to_vec();
    for message in &mut messages {
        match message {
            ChatMessage::System { content } => {
                if !content.contains(MARKED) {
                    *content = drop_unmarked(content);
                }
                *content = strip(content);
            }
            ChatMessage::User { content, .. } => {
                if !content.contains(MARKED) {
                    *content = drop_unmarked_recall(content);
                }
                *content = strip(content);
            }
            ChatMessage::Assistant {
                content,
                tool_calls,
            } => {
                if let Some(content) = content {
                    *content = strip(content);
                }
                for call in tool_calls {
                    let made = effective_call(call).function.clone();
                    calls.insert(call.id.clone(), (made.name, made.arguments));
                }
            }
            ChatMessage::Tool {
                tool_call_id,
                content,
            } => {
                let (tool, arguments) = calls
                    .get(tool_call_id.as_str())
                    .map_or(("", ""), |(tool, arguments)| {
                        (tool.as_str(), arguments.as_str())
                    });
                *content = settled(tool, arguments, content).into_owned();
            }
        }
    }
    messages
}

/// What one request is checked with.
pub(crate) struct Check {
    secrets: SecretSpans,
    kept: Arc<kept::Index>,
    typed: kept::Typed,
    /// The names of the memories text of which was found.
    found: RefCell<BTreeSet<String>>,
}

impl Check {
    fn of(secrets: SecretSpans, kept: Arc<kept::Index>) -> Check {
        Check {
            secrets,
            kept,
            typed: kept::Typed::default(),
            found: RefCell::default(),
        }
    }

    fn mask(&self, text: &str) -> String {
        mask_hosted(text, &*self.secrets).0.into_owned()
    }

    /// `text` as a hosted model may read it.
    fn text(&self, text: &str) -> String {
        self.mask(&self.without_kept(&strip(text)))
    }

    fn without_kept<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let found = self.kept.find(text, &self.typed);
        if found.is_empty() {
            return text.into();
        }
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for found in found {
            out.push_str(&text[at..found.span.start]);
            out.push_str(LEFT_OUT);
            at = found.span.end;
            let names = self.kept.names(&found).map(str::to_owned);
            self.found.borrow_mut().extend(names);
        }
        out.push_str(&text[at..]);
        out.into()
    }

    /// The arguments of a call, which stay readable as JSON when they were.
    fn arguments(&self, arguments: &str) -> String {
        if self.kept.find(arguments, &self.typed).is_empty() {
            return self.mask(arguments);
        }
        let Ok(mut value) = serde_json::from_str::<Value>(arguments) else {
            return self.mask(&self.without_kept(arguments));
        };
        self.json_kept(&mut value);
        let whole = value.to_string();
        match self.without_kept(&whole) {
            Cow::Borrowed(whole) => self.mask(whole),
            // What runs from one value into the next cannot be cut out of the JSON.
            Cow::Owned(_) => "{}".into(),
        }
    }

    fn json_kept(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.without_kept(text).into_owned(),
            Value::Array(items) => items.iter_mut().for_each(|item| self.json_kept(item)),
            Value::Object(map) => map.values_mut().for_each(|item| self.json_kept(item)),
            _ => {}
        }
    }

    fn json(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.text(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.json(item)),
            Value::Object(map) => map.values_mut().for_each(|item| self.json(item)),
            _ => {}
        }
    }
}

/// The messages a hosted model is sent for `messages`.
fn hosted_messages(messages: &[ChatMessage], check: &Check) -> Vec<ChatMessage> {
    let mut messages = settled_messages(messages);
    for message in &mut messages {
        match message {
            ChatMessage::System { content }
            | ChatMessage::User { content, .. }
            | ChatMessage::Tool { content, .. } => *content = check.text(content),
            ChatMessage::Assistant {
                content,
                tool_calls,
            } => {
                if let Some(content) = content {
                    *content = check.text(content);
                }
                for call in tool_calls {
                    let sent = check.arguments(sent_arguments(call));
                    set_sent_arguments(call, sent);
                }
            }
        }
    }
    messages
}

/// The record file beside a journal.
fn sent_path(journal: &Path) -> PathBuf {
    journal.with_extension("sent.json")
}

/// What hosted models were sent of the session whose journal is `journal`.
pub fn sent_records(journal: &Path) -> Vec<SentRecord> {
    std::fs::read(sent_path(journal))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Gives the branch at journal `child` the record of its parent.
pub fn inherit_sent(parent: &Path, child: &Path) -> std::io::Result<()> {
    match std::fs::copy(sent_path(parent), sent_path(child)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Where the record of the session whose journal is `journal` is kept.
pub fn sent_file(journal: &Path) -> PathBuf {
    sent_path(journal)
}

/// What switching a session to a hosted model would send it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SwitchPreview {
    /// Whether the conversation holds a message from the user; without one there is nothing to
    /// ask about.
    pub has_user_message: bool,
    /// What would leave, one sentence each.
    pub lines: Vec<String>,
}

/// The preview of the conversation stored beside `journal`, counted by running the same filter
/// a request goes through.
pub fn switch_preview(
    journal: &Path,
    secrets: &dyn HostedSecrets,
) -> Result<SwitchPreview, String> {
    let check = Check::of(secrets.spans()?, secrets.kept()?.index()?);
    let stored = match std::fs::read(crate::journal::messages_path(journal)) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
            .map_err(|error| format!("the conversation cannot be read: {error}"))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(error) => return Err(format!("the conversation cannot be read: {error}")),
    };
    let list = stored.as_array().or_else(|| stored["messages"].as_array());
    let messages: Vec<ChatMessage> = list
        .into_iter()
        .flatten()
        .filter_map(|message| serde_json::from_value(message.clone()).ok())
        .collect();
    let mut preview = preview_of(&messages, &check);
    // The conversation is saved as a turn ends; its message is in the journal from the start.
    if !preview.has_user_message
        && crate::journal_events(journal).iter().any(|event| {
            event.agent_id == ROOT_AGENT && matches!(event.event, SessionEvent::TurnStarted { .. })
        })
    {
        preview.has_user_message = true;
        preview.lines.insert(
            1,
            "A turn is not saved yet: its message and what it reads are sent too.".into(),
        );
    }
    Ok(preview)
}

fn preview_of(messages: &[ChatMessage], check: &Check) -> SwitchPreview {
    let sent = hosted_messages(messages, check);
    let texts = |messages: &[ChatMessage]| {
        let mut texts = Vec::new();
        for message in messages {
            match message {
                ChatMessage::System { content }
                | ChatMessage::User { content, .. }
                | ChatMessage::Tool { content, .. } => texts.push(content.clone()),
                ChatMessage::Assistant {
                    content,
                    tool_calls,
                } => {
                    texts.extend(content.clone());
                    texts.extend(
                        tool_calls
                            .iter()
                            .map(|call| sent_arguments(call).to_owned()),
                    );
                }
            }
        }
        texts
    };
    let (mut files, mut commands, mut images) = (0, 0, 0);
    for message in messages {
        match message {
            ChatMessage::User { images: shown, .. } => images += shown.len(),
            ChatMessage::Assistant { tool_calls, .. } => {
                for call in tool_calls {
                    let call = effective_call(call);
                    match call.function.name.as_str() {
                        "read_file" => files += 1,
                        "run_command" => commands += 1,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let count = |texts: &[String]| {
        texts
            .iter()
            .map(|text| text.matches(imperium_api::secrets::HOSTED_MASK).count())
            .sum::<usize>()
    };
    let out = texts(&sent);
    let masked = count(&out).saturating_sub(count(&texts(messages)));
    let lookalikes: usize = out
        .iter()
        .map(|text| {
            imperium_api::secrets::find(text)
                .iter()
                .filter(|finding| finding.certainty == imperium_api::secrets::Certainty::Heuristic)
                .count()
        })
        .sum();
    let characters: usize = out.iter().map(String::len).sum();
    SwitchPreview {
        has_user_message: messages
            .iter()
            .any(|message| matches!(message, ChatMessage::User { .. })),
        lines: vec![
            format!(
                "The conversation: {} messages, about {characters} characters.",
                messages.len()
            ),
            format!(
                "It contains {files} file reads, {commands} command outputs and {images} images."
            ),
            "Memories marked private or local-only are left out; what a model wrote about them in \
             its own words is sent."
                .into(),
            format!("Known secrets and credentials are masked in {masked} places."),
            format!("{lookalikes} passages look like secrets and are sent as they are."),
            "Other secrets may be in the text unnoticed.".into(),
        ],
    }
}

static WRITING: Mutex<()> = Mutex::new(());

/// Notes a send that was made elsewhere, such as on the computer a session was handed to.
pub fn record_sent(journal: &Path, spec: &str) -> std::io::Result<()> {
    record(journal, spec)
}

/// Notes that `spec` is being sent the conversation as far as it now goes.
fn record(journal: &Path, spec: &str) -> std::io::Result<()> {
    let _writing = WRITING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (provider, model) = spec.split_once(':').unwrap_or(("", spec));
    let events = crate::journal::journal_bytes(journal).map_or(0, |(bytes, _)| {
        bytes.iter().filter(|b| **b == b'\n').count() as u64
    });
    let now = utc(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs()));
    let mut records = sent_records(journal);
    match records
        .iter_mut()
        .find(|had| had.provider == provider && had.model == model)
    {
        Some(had) => {
            had.last_at = now;
            had.to_seq = had.to_seq.max(events);
        }
        None => records.push(SentRecord {
            provider: provider.into(),
            model: model.into(),
            first_at: now.clone(),
            last_at: now,
            from_seq: 0,
            to_seq: events,
        }),
    }
    let path = sent_path(journal);
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, serde_json::to_vec(&records)?)?;
    std::fs::rename(temporary, path)
}

/// Seconds since 1970 as `2026-12-27T10:00:00Z`.
fn utc(seconds: u64) -> String {
    let days = seconds / 86_400 + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    let rest = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

struct Filtered {
    inner: Arc<dyn ChatClient>,
    hosted: Arc<Hosted>,
    spec: String,
}

impl fmt::Debug for Filtered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Filtered").field(&self.inner).finish()
    }
}

impl Filtered {
    /// The request as it may be sent, with its record written first.
    fn prepare(&self, messages: &[ChatMessage]) -> Result<Vec<ChatMessage>, ModelError> {
        let check = self.hosted.check()?;
        let messages = hosted_messages(messages, &check);
        self.hosted.tell(&check, &self.spec);
        self.note()?;
        Ok(messages)
    }

    /// A text sent by itself, as it may be sent.
    fn text(&self, text: &str) -> Result<String, ModelError> {
        let check = self.hosted.check()?;
        let text = check.text(text);
        self.hosted.tell(&check, &self.spec);
        Ok(text)
    }

    /// Messages in the wire's shape, as they may be sent.
    fn json(&self, messages: &Value) -> Result<Value, ModelError> {
        let check = self.hosted.check()?;
        let mut messages = messages.clone();
        check.json(&mut messages);
        self.hosted.tell(&check, &self.spec);
        Ok(messages)
    }

    fn note(&self) -> Result<(), ModelError> {
        match self.hosted.journal.get() {
            Some(journal) => record(journal, &self.spec).map_err(|error| {
                ModelError::Decode(format!(
                    "the request was not sent: what a hosted model is sent could not be \
                     recorded ({error})"
                ))
            }),
            None => Ok(()),
        }
    }
}

fn with_messages<'a>(request: &ChatRequest<'a>, messages: &'a [ChatMessage]) -> ChatRequest<'a> {
    ChatRequest {
        model: request.model,
        messages,
        tools: request.tools,
        slot: request.slot,
        max_tokens: request.max_tokens,
        effort: request.effort,
    }
}

impl ChatClient for Filtered {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let messages = self.prepare(request.messages)?;
            self.inner
                .stream(with_messages(&request, &messages), on_text)
                .await
        })
    }

    fn stream_deltas<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let messages = self.prepare(request.messages)?;
            self.inner
                .stream_deltas(with_messages(&request, &messages), on_delta)
                .await
        })
    }

    fn first_use_notice(&self) -> Option<String> {
        self.inner.first_use_notice()
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        self.inner
            .tokenizer()
            .is_some()
            .then_some(self as &dyn Tokenizer)
    }

    fn seam_support(&self) -> SeamSupport {
        self.inner.seam_support()
    }

    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(async move {
            let messages = self.prepare(request.messages)?;
            self.inner
                .stream_seam(with_messages(&request, &messages), seam, on_delta)
                .await
        })
    }

    fn stream_raw<'a>(
        &'a self,
        request: RawRequest<'a>,
        seam: &'a RequestSeam,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(async move {
            let prompt = self.text(request.prompt)?;
            self.note()?;
            let request = RawRequest {
                model: request.model,
                prompt: &prompt,
                max_tokens: request.max_tokens,
                slot: request.slot,
            };
            self.inner.stream_raw(request, seam, on_text).await
        })
    }
}

/// Counting sends the text to the server too.
impl Tokenizer for Filtered {
    fn server(&self) -> &str {
        self.inner
            .tokenizer()
            .map_or("", |tokenizer| tokenizer.server())
    }

    fn count_tokens<'a>(&'a self, text: &'a str) -> TokenFuture<'a, u64> {
        Box::pin(async move {
            let text = self.text(text)?;
            match self.inner.tokenizer() {
                Some(tokenizer) => tokenizer.count_tokens(&text).await,
                None => Err(ModelError::Decode("no tokenizer".into())),
            }
        })
    }

    fn input_tokens<'a>(&'a self, messages: &'a Value) -> TokenFuture<'a, u64> {
        Box::pin(async move {
            let messages = self.json(messages)?;
            match self.inner.tokenizer() {
                Some(tokenizer) => tokenizer.input_tokens(&messages).await,
                None => Err(ModelError::Decode("no tokenizer".into())),
            }
        })
    }

    fn template_tokens<'a>(
        &'a self,
        messages: &'a Value,
        tools: &'a [Value],
    ) -> TokenFuture<'a, u64> {
        Box::pin(async move {
            let messages = self.json(messages)?;
            match self.inner.tokenizer() {
                Some(tokenizer) => tokenizer.template_tokens(&messages, tools).await,
                None => Err(ModelError::Decode("no tokenizer".into())),
            }
        })
    }

    fn context_window(&self) -> TokenFuture<'_, Option<u64>> {
        match self.inner.tokenizer() {
            Some(tokenizer) => tokenizer.context_window(),
            None => Box::pin(async { Ok(None) }),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod recall_tests {
    use super::*;

    #[test]
    fn an_unmarked_recall_block_is_left_out() {
        let old = "<relevant-memories>\nSaved memories that may bear on this message. x\n\n\
                   zebra-secret\n</relevant-memories>\n\nhello";
        let out = drop_unmarked_recall(old);
        assert!(!out.contains("zebra-secret"));
        assert!(out.ends_with("hello"));
    }

    #[test]
    fn a_withheld_recall_item_is_stripped() {
        let item = withhold(&protect("zebra-secret"));
        let block = mark(format!("<relevant-memories>\n{item}</relevant-memories>"));
        assert!(!strip(&block).contains("zebra-secret"));
    }
}
