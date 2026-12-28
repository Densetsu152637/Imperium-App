//! A model client that wraps the real one for an evaluation session: it applies the variant to
//! the root agent's requests, keeps what was sent and what came back, and keeps the token and
//! cost ledger the ceilings read.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

pub(crate) use imperium_api::sync::lock;
use imperium_api::{ChatMessage, Pricing, ToolCall, ToolSpec, Usage};
use imperium_engine::{BudgetGate, BudgetVerdict, ChatClient, ChatRequest, ToolWatch};
use imperium_models::{
    ChatFuture, Completion, ModelError, RequestSeam, SeamCompletion, SeamFuture, SeamSupport,
    StreamDelta,
};
use imperium_protocol::methods::{
    EvalCalled, EvalCodeMode, EvalLedger, EvalProgram, EvalRequest, EvalSearched, EvalVariant,
};

use super::variant::{self, Placeholders};

/// How a request is known as the root agent's: its system prompt opens like this (the engine's
/// root prompt, before any variant edit).
const ROOT_PREFIX: &str = "You are Imperium, a coding agent";

/// What the stand-in model says when no model is to be called (`session.prompt_preview`).
const PREVIEW_REPLY: &str = "(prompt preview: no model was called)";

/// Everything a session keeps about its model calls.
#[derive(Debug, Default)]
pub(crate) struct Record {
    /// The root agent's first request: its system prompt and tools, as the model first saw them.
    pub first_root: Option<EvalRequest>,
    /// The root agent's latest request.
    pub last_root: Option<EvalRequest>,
    /// The assistant message the latest root request got back (reasoning is not kept): never the
    /// reply to an earlier request that ended later.
    pub last_reply: Option<serde_json::Value>,
    /// The effort the latest answered root request carried as sent (`None`: it named none).
    pub effort_sent: Option<String>,
    /// How many root requests were made: the number of the latest.
    root_requests: u64,
    pub root: EvalLedger,
    pub subagents: EvalLedger,
    /// Calls whose endpoint reported no usage, which are counted from text length instead.
    pub estimated_calls: u64,
    /// Variant edits that found nothing to change, once each.
    pub warnings: Vec<String>,
    /// Errors the endpoint returned, in order.
    pub errors: Vec<String>,
    /// Set when a ceiling stopped the run: `cost_ceiling` or `token_ceiling`.
    pub ceiling: Option<&'static str>,
    /// What the root agent was offered and reached on demand.
    pub tools: ToolRecord,
    /// The `run_script` programs of the run; `None` with the `code_mode` flag off.
    pub code_mode: Option<EvalCodeMode>,
}

/// The root agent's tools over a run, from its requests and the engine's [`ToolWatch`]. Names
/// are the ones the model saw.
#[derive(Debug, Default)]
pub(crate) struct ToolRecord {
    /// The tools reached through `tool_search` and `call_tool`, as the latest list had them.
    pub deferred: Vec<ToolSpec>,
    pub searched: Vec<EvalSearched>,
    pub called: Vec<EvalCalled>,
    /// The compact JSON size of each root request's `tools`.
    pub bytes_by_call: Vec<u64>,
    /// How often a root request's `tools` differed from the one before.
    pub changes: u64,
    last_json: Option<String>,
}

impl ToolRecord {
    /// Notes the `tools` array of a root request.
    fn note_request(&mut self, tools: &[serde_json::Value]) {
        let json = serde_json::to_string(tools).unwrap_or_default();
        self.bytes_by_call.push(json.len() as u64);
        if self.last_json.as_ref().is_some_and(|last| *last != json) {
            self.changes += 1;
        }
        self.last_json = Some(json);
    }
}

/// What the engine tells an evaluation about the root's tools, kept in the record.
#[derive(Debug)]
pub(crate) struct Watch {
    pub record: Shared,
}

impl ToolWatch for Watch {
    fn catalog(&self, _offered: &[ToolSpec], deferred: &[ToolSpec]) {
        lock(&self.record).tools.deferred = deferred.to_vec();
    }

    fn searched(&self, names: &[String]) {
        // The root's reply that asked has been counted, and no later call has started.
        let mut record = lock(&self.record);
        let call = record.root.calls;
        record.tools.searched.push(EvalSearched {
            names: names.to_vec(),
            call,
        });
    }

    fn program(&self, program: EvalProgram) {
        if let Some(code_mode) = &mut lock(&self.record).code_mode {
            code_mode.programs.push(program);
        }
    }

    fn called(&self, name: &str) {
        let mut record = lock(&self.record);
        let call = record.root.calls;
        record.tools.called.push(EvalCalled {
            name: name.to_string(),
            call,
        });
    }

    fn warn(&self, message: &str) {
        let mut record = lock(&self.record);
        if !record.warnings.iter().any(|known| known == message) {
            record.warnings.push(message.to_string());
        }
    }
}

/// The texts of a run's harness that are labelled secret, as its requests carry them, and the key
/// their digests are taken under (the run's `k_redact`).
#[derive(Default)]
pub(crate) struct Secrets {
    pub key: Option<[u8; 32]>,
    /// The longest first, so that a secret inside another goes with it.
    texts: BTreeSet<(Reverse<usize>, String)>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secrets({} texts)", self.texts.len())
    }
}

/// The shortest secret looked for inside a longer text; a shorter one is hidden where it is the
/// whole text, which is how a request carries it.
const MIN_WITHIN: usize = 8;

impl Secrets {
    /// Notes that `text` is labelled secret.
    pub(crate) fn note(&mut self, text: &str) {
        if !text.is_empty() {
            self.texts.insert((Reverse(text.len()), text.to_owned()));
        }
    }

    /// What stands for the secret `text` outside the daemon.
    pub(crate) fn digest(&self, text: &str) -> String {
        match &self.key {
            Some(key) => imperium_engine::ratio::redacted(key, text),
            None => "[secret]".to_owned(),
        }
    }

    /// `text` with every secret in it as its digest.
    fn shown(&self, text: &str) -> String {
        if self.texts.contains(&(Reverse(text.len()), text.to_owned())) {
            return self.digest(text);
        }
        self.texts
            .iter()
            .map(|(_, secret)| secret)
            .filter(|secret| secret.len() >= MIN_WITHIN)
            .fold(text.to_owned(), |shown, secret| {
                if shown.contains(secret.as_str()) {
                    shown.replace(secret.as_str(), &self.digest(secret))
                } else {
                    shown
                }
            })
    }

    fn json(&self, value: &serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        match value {
            Value::String(text) => Value::String(self.shown(text)),
            Value::Array(items) => items.iter().map(|item| self.json(item)).collect(),
            Value::Object(fields) => fields
                .iter()
                .map(|(name, value)| (name.clone(), self.json(value)))
                .collect(),
            other => other.clone(),
        }
    }

    /// `request` as a run's result shows it.
    pub(crate) fn request(&self, request: &EvalRequest) -> EvalRequest {
        if self.texts.is_empty() {
            return request.clone();
        }
        EvalRequest {
            system_prompt: self.shown(&request.system_prompt),
            messages: request.messages.iter().map(|m| self.json(m)).collect(),
            tools: request.tools.clone(),
        }
    }

    /// The assistant message `reply` to `request` as a run's result shows it. The reply to a
    /// request that carries a secret is secret itself: its text and its calls' arguments are.
    pub(crate) fn reply(
        &self,
        request: Option<&EvalRequest>,
        reply: &serde_json::Value,
    ) -> serde_json::Value {
        let secret = !self.texts.is_empty()
            && request.is_some_and(|request| self.request(request) != *request);
        if !secret {
            return self.json(reply);
        }
        let mut shown = self.json(reply);
        self.hide(&mut shown["content"], &reply["content"]);
        let calls = reply["tool_calls"].as_array().map_or(0, Vec::len);
        for call in 0..calls {
            let raw = &reply["tool_calls"][call]["function"]["arguments"];
            self.hide(&mut shown["tool_calls"][call]["function"]["arguments"], raw);
        }
        shown
    }

    /// Puts the digest of the text `raw` in `at`; anything but a text stays.
    fn hide(&self, at: &mut serde_json::Value, raw: &serde_json::Value) {
        if let Some(text) = raw.as_str().filter(|text| !text.is_empty()) {
            *at = self.digest(text).into();
        }
    }
}

/// The record a session's client and ceilings share.
pub(crate) type Shared = Arc<Mutex<Record>>;

fn add(ledger: &mut EvalLedger, usage: &Usage, cost_usd: f64) {
    ledger.calls += 1;
    ledger.prompt_tokens += usage.prompt_tokens;
    ledger.completion_tokens += usage.completion_tokens;
    ledger.cached_tokens += usage.cached_tokens;
    ledger.cost_usd += cost_usd;
}

fn total_tokens(ledger: &EvalLedger) -> u64 {
    ledger.prompt_tokens + ledger.completion_tokens
}

/// Stops the run before a model call when a ceiling is used up.
#[derive(Debug)]
pub(crate) struct Ceilings {
    pub record: Shared,
    pub cost_usd: Option<f64>,
    pub tokens: Option<u64>,
}

impl BudgetGate for Ceilings {
    fn check(&self, _spec: &str) -> BudgetVerdict {
        let mut record = lock(&self.record);
        if let Some(limit) = self.cost_usd {
            let spent = record.root.cost_usd + record.subagents.cost_usd;
            if spent >= limit {
                record.ceiling = Some("cost_ceiling");
                return BudgetVerdict::Blocked(format!(
                    "the run's cost ceiling of ${limit} is used up (${spent:.6} spent)"
                ));
            }
        }
        if let Some(limit) = self.tokens {
            let used = total_tokens(&record.root) + total_tokens(&record.subagents);
            if used >= limit {
                record.ceiling = Some("token_ceiling");
                return BudgetVerdict::Blocked(format!(
                    "the run's token ceiling of {limit} is used up ({used} tokens used)"
                ));
            }
        }
        BudgetVerdict::Go
    }

    fn confirm(&self, _key: &str) {}
}

/// The client the session uses in place of the endpoint's own.
#[derive(Debug)]
pub(crate) struct Recorder {
    /// The real client; `None` answers every call with a fixed reply (`session.prompt_preview`).
    pub inner: Option<Arc<dyn ChatClient>>,
    pub record: Shared,
    pub variant: Arc<EvalVariant>,
    pub placeholders: Placeholders,
    pub pricing: Option<Pricing>,
    /// The ids of the models a `--model-alias` names other than the run's own: the run holds
    /// no prices for them, so their calls are not priced as the run's model.
    pub unpriced: Arc<[String]>,
}

impl ChatClient for Recorder {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let answered = self.call(request, &RequestSeam::default(), on_text).await?;
            Ok(answered.completion)
        })
    }

    /// What the real client takes of a seam, so that an evaluation sends what a session does.
    /// Not a raw completion: it has no messages to record or to apply the variant to.
    fn seam_support(&self) -> SeamSupport {
        self.inner
            .as_ref()
            .map(|inner| SeamSupport {
                raw: false,
                ..inner.seam_support()
            })
            .unwrap_or_default()
    }

    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(async move {
            let mut on_text = |text: &str| on_delta(StreamDelta::Text(text));
            self.call(request, seam, &mut on_text).await
        })
    }
}

impl Recorder {
    async fn call(
        &self,
        request: ChatRequest<'_>,
        seam: &RequestSeam,
        on_text: &mut (dyn FnMut(&str) + Send),
    ) -> Result<SeamCompletion, ModelError> {
        let root = matches!(
            request.messages.first(),
            Some(ChatMessage::System { content }) if content.starts_with(ROOT_PREFIX)
        );
        let mut messages = request.messages.to_vec();
        // The variant's tool edits were applied by the engine, which reverses them on the
        // reply: what arrives here is what the model is sent, and what it answers.
        let tools = request.tools.to_vec();
        let mut number = None;
        if root {
            let mut warnings = Vec::new();
            if let Some(ChatMessage::System { content }) = messages.first_mut() {
                *content =
                    variant::edit_prompt(&self.variant, content, self.placeholders, &mut warnings);
            }
            number = Some(self.remember_request(&messages, &tools, warnings));
        }
        let sent = ChatRequest {
            model: request.model,
            messages: &messages,
            tools: &tools,
            slot: request.slot,
            max_tokens: request.max_tokens,
            effort: request.effort,
        };
        let result = match &self.inner {
            // The result says which effort was sent, even for an empty seam.
            Some(inner) => {
                let mut on_delta = |delta: StreamDelta<'_>| {
                    if let StreamDelta::Text(text) = delta {
                        on_text(text);
                    }
                };
                inner.stream_seam(sent, seam, &mut on_delta).await
            }
            None => Ok(SeamCompletion {
                completion: Completion {
                    text: PREVIEW_REPLY.into(),
                    ..Completion::default()
                },
                ..SeamCompletion::default()
            }),
        };
        let answered = match result {
            Ok(answered) => answered,
            Err(error) => {
                lock(&self.record).errors.push(error.to_string());
                return Err(error);
            }
        };
        let completion = &answered.completion;
        let reported = completion.usage;
        let usage = reported.unwrap_or_else(|| estimate(&messages, completion));
        let priced = !self.unpriced.iter().any(|id| id == request.model);
        self.account(root, &usage, reported.is_none(), priced);
        if let Some(number) = number {
            self.remember_reply(number, completion, answered.effort.clone());
        }
        Ok(answered)
    }

    /// Keeps a root request and returns its number, which its reply is remembered with.
    fn remember_request(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        warnings: Vec<String>,
    ) -> u64 {
        let system_prompt = match messages.first() {
            Some(ChatMessage::System { content }) => content.clone(),
            _ => String::new(),
        };
        let request = EvalRequest {
            system_prompt,
            messages: messages.iter().map(ChatMessage::to_wire).collect(),
            tools: tools.iter().map(ToolSpec::to_wire).collect(),
        };
        let mut record = lock(&self.record);
        record.tools.note_request(&request.tools);
        for warning in warnings {
            if !record.warnings.contains(&warning) {
                record.warnings.push(warning);
            }
        }
        if record.first_root.is_none() {
            record.first_root = Some(request.clone());
        }
        record.last_root = Some(request);
        // The reply to this request is not known yet.
        record.last_reply = None;
        record.root_requests += 1;
        record.root_requests
    }

    /// Keeps the reply to the root request `number` while that is the latest one. A harness may
    /// have several under way: the reply to another would be shown beside a request it does not
    /// answer, and hidden or not by that request's secrets.
    fn remember_reply(&self, number: u64, completion: &Completion, effort_sent: Option<String>) {
        let message = assistant_message(&completion.text, &completion.tool_calls);
        let mut record = lock(&self.record);
        if record.root_requests == number {
            record.last_reply = Some(message.to_wire());
            record.effort_sent = effort_sent;
        }
    }

    fn account(&self, root: bool, usage: &Usage, estimated: bool, priced: bool) {
        let cost = self
            .pricing
            .as_ref()
            .filter(|_| priced)
            .map_or(0.0, |pricing| pricing.cost_usd(usage));
        let mut record = lock(&self.record);
        if estimated {
            record.estimated_calls += 1;
        }
        if root {
            add(&mut record.root, usage, cost);
        } else {
            add(&mut record.subagents, usage, cost);
        }
    }
}

/// An assistant message with `text` and `tool_calls`, as the engine would keep it.
pub(crate) fn assistant_message(text: &str, tool_calls: &[ToolCall]) -> ChatMessage {
    ChatMessage::Assistant {
        content: (!text.is_empty()).then(|| text.to_string()),
        tool_calls: tool_calls.to_vec(),
    }
}

/// Tokens counted from text length (four characters each) for an endpoint that reports none.
fn estimate(messages: &[ChatMessage], completion: &Completion) -> Usage {
    let prompt_chars: usize = messages
        .iter()
        .map(|message| message.to_wire().to_string().len())
        .sum();
    let reply_chars = completion.text.len()
        + completion
            .tool_calls
            .iter()
            .map(|call| call.function.name.len() + call.function.arguments.len())
            .sum::<usize>();
    Usage {
        prompt_tokens: (prompt_chars / 4) as u64,
        completion_tokens: (reply_chars / 4) as u64,
        cached_tokens: 0,
        cache_write_tokens: 0,
        charged: None,
        cost_unknown: false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn secrets(texts: &[&str]) -> Secrets {
        let mut secrets = Secrets {
            key: Some([7; 32]),
            ..Secrets::default()
        };
        for text in texts {
            secrets.note(text);
        }
        secrets
    }

    fn request(messages: Vec<serde_json::Value>) -> EvalRequest {
        EvalRequest {
            system_prompt: "You are Imperium, a coding agent.".into(),
            messages,
            tools: Vec::new(),
        }
    }

    #[test]
    fn a_labelled_message_is_shown_by_its_digest_and_the_rest_as_it_is() {
        let secrets = secrets(&["TOKEN=hunter2", "ok"]);
        let shown = secrets.request(&request(vec![
            json!({"role": "user", "content": "is it ok to read it?"}),
            json!({"role": "tool", "tool_call_id": "c", "content": "TOKEN=hunter2"}),
            json!({"role": "user", "content": "ok"}),
            json!({"role": "user", "content": "it said TOKEN=hunter2 twice"}),
        ]));
        let digest = imperium_engine::ratio::redacted(&[7; 32], "TOKEN=hunter2");
        assert_eq!(shown.messages[0]["content"], "is it ok to read it?");
        assert_eq!(shown.messages[1]["content"], digest.as_str());
        assert_eq!(shown.messages[1]["tool_call_id"], "c");
        assert_eq!(shown.messages[2]["content"], secrets.digest("ok").as_str());
        assert_eq!(
            shown.messages[3]["content"],
            format!("it said {digest} twice")
        );
        assert!(!format!("{secrets:?}").contains("hunter2"));
    }

    /// A model that read a secret may repeat it in any words, so its whole reply is one.
    #[test]
    fn the_reply_to_a_labelled_request_is_a_secret_whole() {
        let secrets = secrets(&["TOKEN=hunter2"]);
        let reply = json!({"role": "assistant", "content": "the token is h-u-n-t-e-r-2",
            "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "write_file", "arguments": "{\"text\":\"h u n\"}"}}]});
        let labelled = request(vec![json!({"role": "user", "content": "TOKEN=hunter2"})]);
        let shown = secrets.reply(Some(&labelled), &reply);
        assert_eq!(
            shown["content"],
            secrets.digest("the token is h-u-n-t-e-r-2").as_str()
        );
        let call = &shown["tool_calls"][0]["function"];
        assert_eq!(call["name"], "write_file");
        assert!(call["arguments"].as_str().unwrap().starts_with("[secret: "));
        let plain = request(vec![json!({"role": "user", "content": "hello"})]);
        assert_eq!(secrets.reply(Some(&plain), &reply), reply);
    }

    /// Two root requests at once, the one with a secret made first and answered last: its reply is
    /// not taken for the other's, whose request would not hide it.
    #[test]
    fn a_reply_is_kept_only_with_the_request_it_answers() {
        let recorder = Recorder {
            inner: None,
            record: Shared::default(),
            variant: Arc::default(),
            placeholders: Placeholders {
                context_tokens: None,
            },
            pricing: None,
            unpriced: Arc::from(Vec::new()),
        };
        let ask = |text: &str| {
            let content = text.to_owned();
            recorder.remember_request(&[ChatMessage::System { content }], &[], Vec::new())
        };
        let answer = |number: u64, text: &str| {
            let completion = Completion {
                text: text.to_owned(),
                ..Completion::default()
            };
            recorder.remember_reply(number, &completion, None);
        };
        let labelled = ask("TOKEN=hunter2");
        let plain = ask("hello");
        answer(labelled, "the token is h-u-n-t-e-r-2");
        assert_eq!(lock(&recorder.record).last_reply, None);
        answer(plain, "hi");
        answer(labelled, "the token is h-u-n-t-e-r-2");
        let record = lock(&recorder.record);
        assert_eq!(record.last_root.as_ref().unwrap().system_prompt, "hello");
        assert_eq!(record.last_reply.as_ref().unwrap()["content"], "hi");
    }

    /// Keeps the seam it was sent; it takes a temperature and has a completions route.
    #[derive(Debug, Default)]
    struct Seamed(Mutex<Vec<RequestSeam>>);

    impl ChatClient for Seamed {
        fn stream<'a>(
            &'a self,
            _request: ChatRequest<'a>,
            _on_text: &'a mut (dyn FnMut(&str) + Send),
        ) -> ChatFuture<'a> {
            Box::pin(async { Ok(Completion::default()) })
        }

        fn seam_support(&self) -> SeamSupport {
            SeamSupport {
                temperature: true,
                raw: true,
                ..SeamSupport::default()
            }
        }

        fn stream_seam<'a>(
            &'a self,
            _request: ChatRequest<'a>,
            seam: &'a RequestSeam,
            _on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
        ) -> SeamFuture<'a> {
            self.0.lock().unwrap().push(seam.clone());
            Box::pin(async {
                Ok(SeamCompletion {
                    effort: Some("high".into()),
                    ..SeamCompletion::default()
                })
            })
        }
    }

    #[tokio::test]
    async fn a_requests_seam_reaches_the_real_client_and_its_answer_comes_back() {
        let inner = Arc::new(Seamed::default());
        let recorder = Recorder {
            inner: Some(inner.clone()),
            record: Shared::default(),
            variant: Arc::default(),
            placeholders: Placeholders {
                context_tokens: None,
            },
            pricing: None,
            unpriced: Arc::from(Vec::new()),
        };
        let support = recorder.seam_support();
        assert!(support.temperature);
        assert!(!support.raw, "a raw prompt would not be recorded");
        let seam = RequestSeam {
            temperature: Some(0.4),
            ..RequestSeam::default()
        };
        let request = ChatRequest {
            model: "m",
            messages: &[],
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: None,
        };
        let mut on_delta = |_: StreamDelta<'_>| {};
        let answered = recorder
            .stream_seam(request, &seam, &mut on_delta)
            .await
            .unwrap();
        assert_eq!(answered.effort.as_deref(), Some("high"));
        assert_eq!(inner.0.lock().unwrap()[0].temperature, Some(0.4));
    }

    /// An endpoint that takes a temperature and a completions route, and keeps the seam it got.
    #[derive(Debug, Default)]
    struct Endpoint(std::sync::Mutex<Option<RequestSeam>>);

    impl ChatClient for Endpoint {
        fn stream<'a>(
            &'a self,
            _: ChatRequest<'a>,
            _: &'a mut (dyn FnMut(&str) + Send),
        ) -> ChatFuture<'a> {
            Box::pin(async { Ok(Completion::default()) })
        }

        fn seam_support(&self) -> SeamSupport {
            SeamSupport {
                temperature: true,
                raw: true,
                ..SeamSupport::default()
            }
        }

        fn stream_seam<'a>(
            &'a self,
            _: ChatRequest<'a>,
            seam: &'a RequestSeam,
            _: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
        ) -> SeamFuture<'a> {
            *self.0.lock().unwrap() = Some(seam.clone());
            Box::pin(async { Ok(SeamCompletion::default()) })
        }
    }

    #[tokio::test]
    async fn the_recorder_hands_the_request_seam_to_the_endpoint_and_offers_no_raw_route() {
        let endpoint = Arc::new(Endpoint::default());
        let recorder = Recorder {
            inner: Some(Arc::clone(&endpoint) as Arc<dyn ChatClient>),
            record: Shared::default(),
            variant: Arc::default(),
            placeholders: Placeholders {
                context_tokens: None,
            },
            pricing: None,
            unpriced: Arc::from(Vec::new()),
        };
        let support = recorder.seam_support();
        assert!(support.temperature);
        assert!(!support.raw);
        let seam = RequestSeam {
            temperature: Some(0.4),
            ..RequestSeam::default()
        };
        let request = ChatRequest {
            model: "root",
            messages: &[],
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: None,
        };
        let mut on_delta = |_: StreamDelta<'_>| {};
        recorder
            .stream_seam(request, &seam, &mut on_delta)
            .await
            .unwrap();
        let sent = endpoint.0.lock().unwrap().clone().expect("a seam");
        assert_eq!(sent.temperature, Some(0.4));
    }

    #[test]
    fn a_run_without_secrets_shows_everything_as_it_was_sent() {
        let sent = request(vec![json!({"role": "user", "content": "hello"})]);
        assert_eq!(Secrets::default().request(&sent), sent);
    }
}
