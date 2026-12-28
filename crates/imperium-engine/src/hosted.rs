//! What a hosted model is sent: every request, whoever makes it (a turn, a subagent, a summary,
//! a title, a classifier, a sampling call), goes through [`Filtered`], which leaves out the parts
//! of memory the user keeps private or local-only and masks secrets. The stored conversation is
//! never changed. Each send is recorded beside the journal (see [`sent_records`]).

use std::collections::HashSet;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use imperium_api::ChatMessage;
use imperium_api::secrets::mask_hosted;
use imperium_models::{
    ChatClient, ChatFuture, ChatRequest, ModelError, RawRequest, RequestSeam, SeamFuture,
    SeamSupport, StreamDelta, TokenFuture, Tokenizer,
};
use imperium_protocol::methods::SentRecord;
use serde_json::Value;

use crate::agent::{effective_call, sent_arguments, set_sent_arguments};

// Built in two pieces so that reading this file does not itself hold a marker.
const PREFIX: &str = concat!("<!--", "imperium:");
/// Says that a memory block's private and local-only parts are wrapped.
pub(crate) const MARKED: &str = concat!("<!--", "imperium:marked-->");
const OPEN: &str = concat!("<!--", "imperium:withheld-->");
const CLOSE: &str = concat!("<!--", "imperium:/withheld-->");
const LEFT_OUT: &str = "[memory left out for a hosted model]";
const INDEX_HEADER: &str = "Saved global memories:\n";
const BLOCK_OPEN: &str = "<environment-memory>";
const BLOCK_CLOSE: &str = "</environment-memory>";

/// Finds the secrets the daemon holds in a text.
pub type SecretSpans = Arc<dyn Fn(&str) -> Vec<Range<usize>> + Send + Sync>;

/// Where the daemon's secrets come from. An error refuses the request.
pub trait HostedSecrets: Send + Sync + fmt::Debug {
    fn spans(&self) -> Result<SecretSpans, String>;
}

/// What a session's requests to hosted models are filtered with and recorded in.
#[derive(Debug, Default)]
pub(crate) struct Hosted {
    pub(crate) secrets: OnceLock<Arc<dyn HostedSecrets>>,
    pub(crate) journal: OnceLock<PathBuf>,
}

impl Hosted {
    fn spans(&self) -> Result<SecretSpans, ModelError> {
        match self.secrets.get() {
            Some(secrets) => secrets.spans().map_err(|why| {
                ModelError::Decode(format!("the request was not sent to a hosted model: {why}"))
            }),
            None => Ok(Arc::new(|_: &str| Vec::new())),
        }
    }
}

/// `client` for a model that is not on this computer. `journal` is the session's, for the record.
pub fn hosted_client(
    client: Arc<dyn ChatClient>,
    spec: &str,
    secrets: Arc<dyn HostedSecrets>,
    journal: Option<PathBuf>,
) -> Arc<dyn ChatClient> {
    let hosted = Hosted::default();
    let _ = hosted.secrets.set(secrets);
    if let Some(journal) = journal {
        let _ = hosted.journal.set(journal);
    }
    filtered(client, spec, Arc::new(hosted))
}

pub(crate) fn filtered(
    client: Arc<dyn ChatClient>,
    spec: &str,
    hosted: Arc<Hosted>,
) -> Arc<dyn ChatClient> {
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

/// The messages a hosted model is sent for `messages`.
pub(crate) fn hosted_messages(
    messages: &[ChatMessage],
    known: &dyn Fn(&str) -> Vec<Range<usize>>,
) -> Vec<ChatMessage> {
    let mask = |text: &str| mask_hosted(text, known).0.into_owned();
    let mut memory_calls = HashSet::new();
    let mut messages = messages.to_vec();
    for message in &mut messages {
        match message {
            ChatMessage::System { content } => {
                if !content.contains(MARKED) {
                    *content = drop_unmarked(content);
                }
                *content = mask(&strip(content));
            }
            ChatMessage::User { content, .. } => {
                if !content.contains(MARKED) {
                    *content = drop_unmarked_recall(content);
                }
                *content = mask(&strip(content));
            }
            ChatMessage::Assistant {
                content,
                tool_calls,
            } => {
                if let Some(content) = content {
                    *content = mask(&strip(content));
                }
                for call in tool_calls {
                    let recalls = matches!(
                        effective_call(call).function.name.as_str(),
                        "memory_read" | "memory_search"
                    );
                    if recalls {
                        memory_calls.insert(call.id.clone());
                    }
                    let masked = mask(sent_arguments(call));
                    set_sent_arguments(call, masked);
                }
            }
            ChatMessage::Tool {
                tool_call_id,
                content,
            } => {
                let unrecorded = memory_calls.contains(tool_call_id.as_str())
                    && !content.contains(MARKED)
                    && !content.starts_with("No memories match.")
                    && content != "Memory.md is empty.";
                *content = if unrecorded {
                    LEFT_OUT.into()
                } else {
                    mask(&strip(content))
                };
            }
        }
    }
    messages
}

fn mask_json(value: &mut Value, known: &dyn Fn(&str) -> Vec<Range<usize>>) {
    match value {
        Value::String(text) => *text = mask_hosted(&strip(text), known).0.into_owned(),
        Value::Array(items) => items.iter_mut().for_each(|item| mask_json(item, known)),
        Value::Object(map) => map.values_mut().for_each(|item| mask_json(item, known)),
        _ => {}
    }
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
    let known = secrets.spans()?;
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
    Ok(preview_of(&messages, &*known))
}

fn preview_of(
    messages: &[ChatMessage],
    known: &dyn Fn(&str) -> Vec<Range<usize>>,
) -> SwitchPreview {
    let sent = hosted_messages(messages, known);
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
            "Memories marked private or local-only are left out.".into(),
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
        let spans = self.hosted.spans()?;
        let messages = hosted_messages(messages, &*spans);
        self.note()?;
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
            let spans = self.hosted.spans()?;
            let prompt = mask_hosted(&strip(request.prompt), &*spans).0.into_owned();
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
            let spans = self.hosted.spans()?;
            let text = mask_hosted(&strip(text), &*spans).0.into_owned();
            match self.inner.tokenizer() {
                Some(tokenizer) => tokenizer.count_tokens(&text).await,
                None => Err(ModelError::Decode("no tokenizer".into())),
            }
        })
    }

    fn input_tokens<'a>(&'a self, messages: &'a Value) -> TokenFuture<'a, u64> {
        Box::pin(async move {
            let spans = self.hosted.spans()?;
            let mut messages = messages.clone();
            mask_json(&mut messages, &*spans);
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
            let spans = self.hosted.spans()?;
            let mut messages = messages.clone();
            mask_json(&mut messages, &*spans);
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
