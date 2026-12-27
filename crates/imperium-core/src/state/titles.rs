//! Session titles. After a session's first exchange it is given a short title, written by a
//! model that is cheap to ask now: the session's own model when it is local and loaded with a
//! free slot, another local model that is, or the session's hosted model. No model is loaded for
//! a title (the runtime refuses the call if the model was swapped out since it was chosen,
//! `LocalModels::acquire_loaded`), and the turn never waits for one; without a model at hand (and for background
//! sessions and project agents, which call models only when the machine is quiet) the title is
//! the first message's first words. A title the user gave (`session.control` `rename`) is never
//! replaced.

use std::sync::Arc;
use std::time::Duration;

use imperium_api::ChatMessage;
use imperium_api::{AcquireError, Availability, LocalModels, LocalRequest, Priority};
use imperium_engine::{ChatClients, ChatRequest, Endpoint, ResolvedModel, Session};
use imperium_protocol::methods::SESSION_UPDATED;
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use tokio::sync::broadcast;

use super::DaemonState;

/// Words a title has at most; a model's longer answer is cut.
const MAX_WORDS: usize = 6;
/// Characters a title has at most.
const MAX_CHARS: usize = 60;
/// A model's answer with more words or characters than this is not a title that ran long but a
/// remark, and is not used.
const ANSWER_WORDS: usize = 12;
const ANSWER_CHARS: usize = 100;
/// How an answer starts when the model talks about the request, refuses, or asks for more
/// instead of naming the conversation (lowercase, straight apostrophes).
const REMARK_STARTS: &[&str] = &[
    "i ",
    "i'm ",
    "i'll ",
    "i've ",
    "i'd ",
    "i am ",
    "we need ",
    "we are asked",
    "sorry,",
    "apologies",
    "unfortunately",
    "as an ai",
    "sure,",
    "sure!",
    "sure.",
    "okay,",
    "ok,",
    "certainly",
    "of course",
    "here is ",
    "here's ",
    "let me ",
    "the user is",
    "the user has",
    "the user wants",
    "the user asked",
    "the user's ",
    "the user message",
    "the user did",
    "the conversation is",
    "the conversation was",
    "the conversation lacks",
    "the conversation has",
    "the conversation does",
    "the conversation only",
    "the conversation above",
    "the conversation below",
    "the conversation contains",
    "the conversation appears",
    "this conversation",
    "this chat",
    "this is a",
    "this appears",
    "this seems",
    "it seems",
    "it appears",
    "it looks like",
    "based on ",
    "there is no",
    "there's no",
    "no title can",
    "no title could",
    "no title is",
    "no title was",
    "no conversation to",
    "no conversation was",
    "not enough context",
    "not enough information",
    "you haven't",
    "you have not",
    "you've ",
    "your message",
    "please provide",
    "please share",
    "lo siento",
    "je suis désolé",
    "désolé,",
    "es tut mir leid",
    "entschuldigung,",
    "desculpe,",
    "извините",
    "抱歉",
    "对不起",
    "我无法",
    "申し訳",
    "すみません",
    "죄송",
];
/// Openers that are a request to the user when the answer ends as a sentence or a question,
/// and a title otherwise.
const REQUEST_STARTS: &[&str] = &["can you", "could you"];
/// Phrases that mark an answer as being about the request wherever they stand.
const REMARK_PHRASES: &[&str] = &["a title for", "title for this", "as an ai language model"];
/// How much of the first message and reply the model reads.
const EXCHANGE_CHARS: usize = 1500;
/// Tokens the model may write; thinking models need room before the answer.
const REPLY_TOKENS: u32 = 256;
/// A title that takes longer is not worth waiting for.
const TIMEOUT: Duration = Duration::from_secs(60);

const INSTRUCTIONS: &str = "You name chat sessions. Reply with only a title of 3 to 6 words \
    that says what the conversation below is about: no quotes, no trailing punctuation, nothing \
    else.";

impl DaemonState {
    /// Sets a session's title, records it with the session so it survives a restart, and tells
    /// every client. A generated title (`by_user` false) is dropped when the session already has
    /// a title. An empty title from the user clears it, so the session is titled automatically
    /// again. False when there is no such session or the title was dropped.
    pub fn set_title(&self, id: &str, title: &str, by_user: bool) -> std::io::Result<bool> {
        let title = clean(title);
        let Some(session) = self.session(id) else {
            return if by_user {
                self.rename_archived(id, title)
            } else {
                Ok(false)
            };
        };
        {
            let mut placements = self
                .placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let placement = placements.entry(id.to_string()).or_default();
            if !by_user && placement.title.is_some() {
                return Ok(false);
            }
            placement.title = title.clone();
            placement.title_by_user = by_user && title.is_some();
        }
        self.record_title(id, title.as_deref(), by_user)?;
        if by_user
            && title.is_none()
            && let Some(me) = self.me.upgrade()
        {
            // Titled again after the next exchange.
            watch(&me, id.to_string(), session.subscribe());
        }
        self.announce(SESSION_UPDATED, self.summary(&session));
        Ok(true)
    }

    /// Writes the title to the session's meta file. Sessions that are not remembered (project
    /// agents) have none; their title lasts until the daemon stops. One locked read-modify-write
    /// ([`DaemonState::modify_meta`]): a title generated while the session is archived keeps
    /// the record's `archived`, which a write from an earlier read would drop, leaving a
    /// temporary environment behind and the session resumed as live at the next start.
    pub(super) fn record_title(
        &self,
        id: &str,
        title: Option<&str>,
        by_user: bool,
    ) -> std::io::Result<()> {
        self.modify_meta(id, |meta| {
            meta.insert("title".into(), title.into());
            meta.insert("title_by_user".into(), (by_user && title.is_some()).into());
        })
        .map(|_| ())
    }

    /// The local runtime, as models are asked through it.
    pub(crate) fn local_models_handle(&self) -> Option<Arc<dyn LocalModels>> {
        self.local.get().map(|local| {
            let supervisor: Arc<dyn LocalModels> = local.supervisor.clone();
            supervisor
        })
    }

    /// The model to write a session's title, if one costs nothing to ask now (see the module
    /// documentation).
    fn title_model(&self, session: &Session) -> Option<ResolvedModel> {
        // Background work (schedules, project agents and what they start) calls models only
        // when the machine is quiet; a title is not worth one.
        let project_agent = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session.id())
            .is_some_and(|placement| placement.project_agent || placement.persistent);
        if session.is_background() || project_agent {
            return None;
        }
        let own = session
            .model()
            // A model the user switched off (a resumed or running session may still be on one)
            // is not asked for a title.
            .and_then(|spec| self.resolve_usable_model(Some(&spec)).ok());
        let local = self.local_models_handle();
        let loaded = |model: &ResolvedModel| {
            model.local
                && local
                    .as_ref()
                    .is_some_and(|local| local.availability(&model.model) == Availability::Loaded)
        };
        if let Some(own) = own.as_ref().filter(|own| loaded(own)) {
            return Some(own.clone());
        }
        if let Some(other) = self
            .catalog()
            .into_iter()
            .map(|entry| entry.model)
            .find(|model| loaded(model))
        {
            return Some(other);
        }
        own.filter(|own| !own.local)
    }
}

/// Watches a session for the end of its first exchange, then titles it in the background.
pub(super) fn watch(
    state: &Arc<DaemonState>,
    session_id: String,
    mut events: broadcast::Receiver<AgentEvent>,
) {
    let daemon = Arc::downgrade(state);
    tokio::spawn(async move {
        let mut message: Option<String> = None;
        let mut reply = String::new();
        loop {
            let event = match events.recv().await {
                Ok(event) => event,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            if event.agent_id != ROOT_AGENT {
                continue;
            }
            match event.event {
                SessionEvent::TurnStarted { text, .. } => {
                    if message.is_none() {
                        message = Some(text);
                    }
                }
                SessionEvent::TextDelta { .. } => collect_reply(&mut reply, event.event),
                SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => break,
                _ => {}
            }
        }
        let Some(state) = daemon.upgrade() else {
            return;
        };
        // A workflow run is listed by its workflow and its first message is its arguments: a
        // title model call would be one outside the run's caps.
        let run = state.session(&session_id).is_some_and(|session| {
            state.summary(&session).kind.as_deref()
                == Some(imperium_protocol::methods::WORKFLOW_SESSION_KIND)
        });
        if run {
            return;
        }
        let message = message.unwrap_or_default();
        let title = match generate(&state, &session_id, &message, &reply).await {
            Some(title) => title,
            None => from_first_message(&message),
        };
        if title.is_empty() {
            return;
        }
        if let Err(error) = state.set_title(&session_id, &title, false) {
            tracing::warn!(session = %session_id, %error, "could not record the session's title");
        }
    });
}

/// Adds the reply text of `event` to what a title is written from: the reply only, never a
/// model's reasoning (`thinking_delta`), which is display-only.
fn collect_reply(reply: &mut String, event: SessionEvent) {
    if let SessionEvent::TextDelta { text } = event
        && reply.len() < EXCHANGE_CHARS
    {
        reply.push_str(&text);
    }
}

/// A title written by a model, when one costs nothing to ask and answers sensibly.
async fn generate(
    state: &DaemonState,
    session_id: &str,
    message: &str,
    reply: &str,
) -> Option<String> {
    let session = state.session(session_id)?;
    let model = state.title_model(&session)?;
    drop(session);
    // A first exchange that read labelled (secret) data is never written up by a model, local
    // or hosted: the title is then the first message's words (the user's own).
    if state.session_labelled(session_id) {
        return None;
    }
    let exchange = format!(
        "User: {}\n\nAssistant: {}",
        cut(message, EXCHANGE_CHARS),
        cut(reply, EXCHANGE_CHARS)
    );
    let messages = [
        ChatMessage::System {
            content: INSTRUCTIONS.into(),
        },
        ChatMessage::User {
            content: exchange,
            images: Vec::new(),
        },
    ];
    // A used-up budget stops a paid title call before it is made.
    if model.kind == imperium_config::IMPERIUM_KIND
        && !crate::budgets::stops_for(state, None, Some(&model.spec)).is_empty()
    {
        return None;
    }
    let holder = format!("{session_id}:title");
    let call = async {
        let (endpoint, lease) = if model.local {
            let local = state.local_models_handle()?;
            // Checked loaded just now, but a swap-out may come first: the runtime then refuses
            // rather than load it, and the first words make the title. Ranked below the user's
            // calls.
            let lease = local
                .acquire_loaded(
                    &model.model,
                    &holder,
                    LocalRequest {
                        priority: Priority::Background,
                        prompt_tokens: Some(512),
                        uncapped: false,
                        extra_reply: 0,
                        expected_prompt: None,
                    },
                )
                .await;
            let lease = match lease {
                Ok(lease) => lease,
                Err(AcquireError::NotLoaded(_)) => {
                    tracing::debug!(session = %session_id, model = %model.model, "the title model was swapped out; the title is the first words");
                    return None;
                }
                Err(error) => {
                    tracing::info!(session = %session_id, %error, "no generated title");
                    return None;
                }
            };
            let endpoint = Endpoint {
                base_url: lease.base_url.clone(),
                api_key: None,
            };
            (endpoint, Some(lease))
        } else {
            (model.endpoint.clone(), None)
        };
        let mut client =
            ChatClients::default().build(&model.kind, &reqwest::Client::new(), endpoint)?;
        // A title written by a hosted model is filtered and recorded as the session's turns are.
        if !model.local {
            let secrets = crate::export::redaction::SessionSecrets {
                state: state.me.clone(),
                session_id: session_id.to_string(),
            };
            client = imperium_engine::hosted_client(
                client,
                &model.spec,
                Arc::new(secrets),
                Some(state.journal_path(session_id)),
            );
        }
        let max_tokens = lease
            .as_ref()
            .and_then(|lease| lease.max_tokens)
            .map_or(REPLY_TOKENS, |cap| cap.min(REPLY_TOKENS));
        let request = ChatRequest {
            model: &model.model,
            messages: &messages,
            tools: &[],
            slot: lease.as_ref().and_then(|lease| lease.slot),
            max_tokens: Some(max_tokens),
            effort: None,
        };
        // A title needs no deliberation: a local model writes it without thinking first.
        let seam = imperium_models::RequestSeam {
            thinking_off: model.local,
            ..imperium_models::RequestSeam::default()
        };
        // A title on an Imperium Cloud model is held against the caps like any other call.
        let held = crate::cloud::caps::reserve(
            state,
            session_id,
            &model.spec,
            serde_json::to_vec(&messages).map_or(0, |body| body.len() as u64 / 2),
            request.max_tokens,
        )
        .map_err(|stop| tracing::info!(session = %session_id, %stop, "no generated title"))
        .ok()?;
        let completion = client
            .stream_seam(request, &seam, &mut |_| {})
            .await
            .map(|sent| sent.completion);
        if let Some(hold) = held.hold {
            let charged = match &completion {
                Ok(done) => done.usage.and_then(|usage| usage.charged),
                Err(error) => error.charged(),
            };
            crate::cloud::caps::release(state, hold, charged.map(|charged| charged.micro));
        }
        drop(lease);
        // A title on an Imperium Cloud model is a charged call: it is booked like the
        // session's own calls, and a used-up budget stops it before it is made (above).
        if model.kind == imperium_config::IMPERIUM_KIND {
            let (usage, unknown) = match &completion {
                Ok(done) => (done.usage.unwrap_or_default(), false),
                Err(error) => (
                    imperium_api::Usage {
                        charged: error.charged(),
                        ..imperium_api::Usage::default()
                    },
                    error.cost_unknown(),
                ),
            };
            if usage.charged.is_some() || unknown || usage.prompt_tokens > 0 {
                crate::budgets::record(
                    state,
                    &crate::budgets::CallUsage {
                        environment_id: None,
                        source: state.budgets().source_of(session_id),
                        spec: model.spec.clone(),
                        tokens: usage.prompt_tokens.saturating_add(usage.completion_tokens),
                        cost_usd: usage.cost(model.pricing.as_ref()),
                        currency: usage.charged.map(|c| c.currency.code().to_string()),
                        ..Default::default()
                    },
                    Some(session_id),
                );
            }
        }
        match completion {
            Ok(completion) => Some(completion.text),
            Err(error) => {
                tracing::info!(session = %session_id, %error, "no generated title");
                None
            }
        }
    };
    let text = tokio::time::timeout(TIMEOUT, call).await.ok()??;
    clean(&from_answer(&text))
}

/// The title in a model's answer, with any reasoning, label, or quotes removed. Empty when
/// the answer is not a title (more than one line, a long or second sentence, a remark about
/// the request, a refusal): the session is then titled from the first message.
fn from_answer(text: &str) -> String {
    let text = match text.rfind("</think>") {
        Some(end) => &text[end + "</think>".len()..],
        None => text,
    };
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let line = lines.next().unwrap_or_default();
    if lines.next().is_some() {
        return String::new();
    }
    // Code marks go wherever they stand: a title is plain text.
    let line = line.replace('`', "");
    let wrapping =
        |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '*' | '#' | '“' | '”' | '。');
    let line = line.trim_matches(wrapping);
    let line = line
        .strip_prefix("Title:")
        .or_else(|| line.strip_prefix("title:"))
        .unwrap_or(line)
        .trim_matches(wrapping);
    if !looks_like_a_title(line) {
        return String::new();
    }
    shorten(line)
}

/// Whether `line` reads as the name of a conversation and not as something said about it.
fn looks_like_a_title(line: &str) -> bool {
    if line.split_whitespace().count() > ANSWER_WORDS
        || line.chars().count() > ANSWER_CHARS
        || line.starts_with("<think")
        || line.ends_with([':', '：'])
        || line.contains('。')
    {
        return false;
    }
    // A second sentence: a word of more than three letters ends one ("vs." and "Dr." do
    // not), a capital follows, and each side has two words or more ("Yahoo! Finance" has not)
    // unless the line itself ends as a question or an exclamation ("Hello! How can I help?").
    let words: Vec<&str> = line.split_whitespace().collect();
    let two_sentences = words.windows(2).enumerate().any(|(at, pair)| {
        (at >= 1 || line.ends_with(['?', '!']))
            && at + 2 < words.len()
            && pair[1].starts_with(char::is_uppercase)
            && pair[0]
                .strip_suffix(['.', '!', '?'])
                .is_some_and(|stem| stem.chars().filter(|c| c.is_alphabetic()).count() > 3)
    });
    let lower = line.to_lowercase().replace('’', "'");
    !two_sentences
        && !REMARK_STARTS.iter().any(|start| lower.starts_with(start))
        && !REMARK_PHRASES.iter().any(|phrase| lower.contains(phrase))
        && !(lower.ends_with(['?', '.'])
            && REQUEST_STARTS.iter().any(|start| lower.starts_with(start)))
}

/// A title from a session's first message, for when no model writes one: its first words.
pub(super) fn from_first_message(message: &str) -> String {
    let line = message
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let title = shorten(line);
    let mut chars = title.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// At most [`MAX_WORDS`] words and [`MAX_CHARS`] characters, cut at a word, without trailing
/// punctuation.
fn shorten(text: &str) -> String {
    let mut title = String::new();
    for word in text.split_whitespace().take(MAX_WORDS) {
        if title.chars().count() + word.chars().count() + 1 > MAX_CHARS {
            if title.is_empty() {
                title = word.chars().take(MAX_CHARS).collect();
            }
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    title
        .trim_end_matches(|c: char| c.is_ascii_punctuation() && c != ')' && c != '"')
        .to_string()
}

/// A title as it is kept: trimmed, on one line, and not empty.
fn clean(title: &str) -> Option<String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title.chars().take(200).collect();
    (!title.is_empty()).then_some(title)
}

fn cut(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_message_gives_its_first_words() {
        assert_eq!(
            from_first_message(
                "\n  fix the login bug in auth.rs, it fails on empty passwords\nmore"
            ),
            "Fix the login bug in auth.rs"
        );
        assert_eq!(from_first_message("hello?"), "Hello");
        assert_eq!(from_first_message("   "), "");
    }

    #[test]
    fn the_reply_a_title_is_written_from_leaves_reasoning_out() {
        let mut reply = String::new();
        for event in [
            SessionEvent::ThinkingDelta {
                text: "zanzibar deliberation".into(),
                at_ms: None,
            },
            SessionEvent::ThinkingFinished { duration_ms: 5 },
            SessionEvent::TextDelta {
                text: "Fixed it.".into(),
            },
        ] {
            collect_reply(&mut reply, event);
        }
        assert_eq!(reply, "Fixed it.");
    }

    #[test]
    fn a_long_word_is_cut_to_the_limit() {
        let word = "x".repeat(100);
        assert_eq!(from_first_message(&word).chars().count(), MAX_CHARS);
    }

    #[test]
    fn a_model_answer_loses_reasoning_labels_and_quotes() {
        assert_eq!(
            from_answer("<think>hmm</think>\n\n\"Fixing the login bug.\""),
            "Fixing the login bug"
        );
        assert_eq!(
            from_answer("Title: Rust build caching\n"),
            "Rust build caching"
        );
        assert_eq!(
            from_answer("A very long answer that keeps going past six words"),
            "A very long answer that keeps"
        );
    }

    #[test]
    fn a_remark_about_the_request_is_not_a_title() {
        for answer in [
            "The user is just saying hello, so there is no topic to name yet.",
            "The conversation below contains only a greeting",
            "I cannot determine a topic from this conversation.",
            "I’m sorry, but I can't help with that.",
            "Sure, here is a title: Login bug",
            "Here's a title for the conversation:",
            "Could you share more about what you need?",
            "There is no conversation to summarise.",
            "Greeting only. No topic was discussed",
            "Login bug\nThis title reflects the request.",
            "This request asks me to name a chat session but it holds nothing much at all",
            "<think>the user wants a title",
            "抱歉，我无法为此对话命名。",
            "Lo siento, no puedo ayudar.",
            "Hello! How can I help you today?",
            "Could you please provide more details.",
            "No conversation was provided",
            "The conversation was just a greeting",
            "The conversation lacks a topic",
        ] {
            assert_eq!(from_answer(answer), "", "{answer}");
        }
        // The fallback is the start of the user's message.
        assert_eq!(
            clean(&from_answer("I need more context to name this.")),
            None
        );
    }

    #[test]
    fn titles_in_several_languages_are_kept() {
        for title in [
            "Fixing the login bug",
            "I/O error handling",
            "Node.js upgrade plan",
            "Go vs. Rust comparison",
            "Why does the build fail",
            "Fix the title bar",
            "Corrección del error de inicio",
            "Réparer la connexion à l'API",
            "Fehler beim Anmelden beheben",
            "Исправление ошибки входа",
            "修复登录页面的错误",
            "ログイン画面の不具合修正",
            "로그인 오류 수정",
        ] {
            assert_eq!(from_answer(title), title);
        }
        assert_eq!(from_answer("**修复登录错误。**"), "修复登录错误");
        for (answer, title) in [
            ("Can you run Rust on a Pi", "Can you run Rust on a"),
            ("Could you use Rust here", "Could you use Rust here"),
            (
                "Not enough memory on startup",
                "Not enough memory on startup",
            ),
            ("No title bar on Windows", "No title bar on Windows"),
            (
                "The conversation list scrolls",
                "The conversation list scrolls",
            ),
            ("Acme Corp. invoice export", "Acme Corp. invoice export"),
            ("Yahoo! Finance scraper", "Yahoo! Finance scraper"),
            ("`<Button>` click handler", "<Button> click handler"),
        ] {
            assert_eq!(from_answer(answer), title, "{answer}");
        }
    }

    #[test]
    fn titles_are_kept_on_one_line() {
        assert_eq!(clean("  Two\nlines "), Some("Two lines".into()));
        assert_eq!(clean(" \n "), None);
    }
}
