//! Initiative: a persistent agent looks for work on its own (see
//! docs/14-projects-and-automation.md#initiative-implemented).
//!
//! Each persistent agent of an environment sets `off` (the default), `suggest` or `act`. Every
//! `initiative.review_every_min` the daemon checks whether a review is due for each agent that
//! has initiative. A review is the daemon sending the agent a message built from a template
//! ([`prompt`]) with facts only the daemon knows; the agent reads the environment's documents
//! itself and answers with tools: `suggest_work` and `work_digest` ([`tools`]) in `suggest`, and
//! `start_session` as well in `act`. It runs only while the machine is quiet and the user has not
//! been active in the environment (their sessions, or their chat with any agent of it), so it
//! never competes with the user.
//!
//! While a review's turn runs, the agent is in plan mode and the launcher refuses every tool
//! but reading, searching and recording ([`REVIEW_TOOLS`]), for the root agent and its subagents.
//! The restrictions end when the turn does, not when the daemon stops waiting for it.
//!
//! What an agent suggests is kept in `initiative.json` in the data folder, per agent, with the
//! sessions it started (for the daily limit). A suggestion becomes a session only when the user
//! starts it (`initiative.start`), or, in `act` mode, when the agent calls `start_session` during
//! a review, within `initiative.max_sessions_per_day` and `initiative.max_concurrent` (counted per
//! agent). Those sessions are tagged with who started them and why ([`StartedBy`]).
//!
//! This file holds the book's data and its file. The rest is split by responsibility:
//! [`schedule`] (when a review is due and may run), [`run`] (running one review), [`watch`]
//! (an agent's events), [`reviews`], [`suggestions`] and [`limits`] (what the book keeps),
//! [`checks`] (what an agent may cite, start and call) and [`rpc`] (the client methods).

/// What became of asking for a review slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taken {
    Yes,
    /// The agent holds one already.
    InFlight,
    /// A review on another local model runs.
    OtherModel,
    Full,
}

mod checks;
mod forge;
mod limits;
pub(crate) use limits::run_out;
mod prompt;
mod reviews;
mod rpc;
mod run;
mod schedule;
mod suggestions;
#[cfg(test)]
mod tests;
mod tools;
mod watch;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{Local, TimeZone};
use imperium_protocol::agents::NoteProposal;
use imperium_protocol::initiative::{Initiative, WorkDigest, WorkSuggestion};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

pub(crate) use tools::InitiativeTools;

pub(crate) use checks::{
    announce_started, check_agent_source, permit_start, review_restriction, with_source,
};
pub(crate) use limits::RunningGuard;
pub(crate) use rpc::{dismiss, get, review_now, start_suggestion};
pub(crate) use run::run_review;
pub(crate) use schedule::{Trigger, announce, notice, start, tick};
pub(crate) use watch::{follow_up_turn, initiative_turn, restore_review, watch_agent};

const DAY_MS: u64 = 86_400_000;
/// Suggestions waiting for the user, and handled ones kept to avoid repeating them.
const KEEP_OPEN: usize = 12;
const KEEP_CLOSED: usize = 20;
/// A handled suggestion is not suggested again for this long.
const REPEAT_AFTER_MS: u64 = 7 * DAY_MS;

/// The tools an agent may use during an initiative review, whoever calls them (the root agent or
/// a subagent it spawned): read and search the environment and the notes, plan, delegate reading,
/// and record suggestions. Everything else (writing, commands, the web, MCP tools, plugins,
/// memory writes, the app's own config) is refused for the length of the turn. `start_session`
/// is listed because `act` reviews use it; the launcher allows it only there.
pub(crate) const REVIEW_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "glob",
    "grep",
    "diagnostics",
    "update_plan",
    "context_load",
    "memory_search",
    "memory_read",
    "search_sessions",
    "spawn_agent",
    "await_tasks",
    "list_agents",
    "list_knowledge_agents",
    "ask_agent",
    "suggest_work",
    "work_digest",
    "read_suggestion",
    "start_session",
    // Only proposes during a review or a report turn.
    "agent_notes",
];

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A proposed note and the labels of the conversation that proposed it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingNote {
    #[serde(flatten)]
    proposal: NoteProposal,
    #[serde(default)]
    labels: u32,
}

/// Proposals kept per agent; the user decides on one before another is taken.
const KEEP_PROPOSALS: usize = 8;

/// What is kept for one agent.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct AgentBook {
    #[serde(default)]
    suggestions: Vec<WorkSuggestion>,
    /// Ids of the suggestions recorded with no forge text in front of the agent. Any other,
    /// one kept from before this list included, counts as written from it.
    #[serde(default)]
    own_suggestions: std::collections::BTreeSet<String>,
    /// Whether the kept digest was recorded with no forge text in front of the agent.
    #[serde(default)]
    own_digest: bool,
    /// Sessions that read back a suggestion written from forge text. The text stays in the
    /// conversation, so the mark does too, across reviews and restarts.
    #[serde(default)]
    read_forge_sessions: Vec<String>,
    /// Notes the agent proposed; none reaches a prompt until the user accepts it.
    #[serde(default)]
    note_proposals: Vec<PendingNote>,
    #[serde(default)]
    last_review_at: Option<u64>,
    #[serde(default)]
    last_digest_at: Option<u64>,
    #[serde(default)]
    digest: Option<WorkDigest>,
    #[serde(default)]
    last_error: Option<String>,
    /// Sessions the agent started on its own initiative, for the daily limit.
    #[serde(default)]
    started: Vec<Started>,
    /// Reports the daemon delivered to the agent about sessions it started on its own
    /// initiative, by the id of the message that carries each. The agent's turn on such a message
    /// is held to the review's restrictions, however long it waits.
    #[serde(default)]
    reports: Vec<Report>,
    /// The session a review is in flight on, from its start until its turn ends. It survives a
    /// restart, so a review that was stopped stays restricted.
    #[serde(default)]
    review_session: Option<String>,
    /// Reviews in a row that ran over their limit.
    #[serde(default)]
    timeouts: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Report {
    message_id: String,
    at: u64,
}

/// How long a report that is neither queued nor being answered is remembered, for the moments a
/// message is on its way from the sender to the agent's queue.
const REPORT_GRACE_MS: u64 = 10 * 60 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Started {
    at: u64,
    session_id: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    agents: BTreeMap<String, AgentBook>,
}

/// What a review did.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub suggestions: u32,
    pub digest: bool,
    pub reply: String,
}

/// A review in progress: what the agent may do in it, and what is needed to end it.
#[derive(Debug)]
pub(crate) struct Review {
    /// `suggest` or `act`: `act` only while the limits leave room.
    pub mode: Initiative,
    pub max_suggestions: u32,
    pub added: u32,
    pub digest_given: bool,
    /// Whether this review also asked for the work-left reminder.
    pub digest_attempted: bool,
    /// The review's own session.
    pub session_id: String,
    /// The review's own turn has started (not some other turn of the agent).
    pub started: bool,
    /// The id of the message that carries the review.
    pub message: String,
    /// Its deadline is ending it, and concludes it once nothing of it runs.
    pub closing: bool,
    pub reply: String,
    /// Told how the review ended.
    pub done: Option<oneshot::Sender<Result<Outcome, String>>>,
}

#[derive(Debug, Default)]
struct Live {
    reviews: HashMap<String, Review>,
    /// Review sessions of this run of the daemon: not listed with the user's sessions.
    review_sessions: HashSet<String>,
    running: HashMap<String, Arc<AtomicUsize>>,
    /// Starts allowed but not yet recorded with a session, by agent.
    pending: HashMap<String, u32>,
    /// Sessions started on an agent's own initiative, until the daemon stops.
    sessions: HashSet<String>,
    /// When the user last talked to an agent (a message that was not the daemon's).
    chats: HashMap<String, u64>,
    /// The message each agent's latest review was asked with.
    sent: HashMap<String, String>,
    /// Agents that were deleted: nothing is written for them again.
    forgotten: HashSet<String>,
    /// The issues and pull requests (`owner/name#12`) a running review was shown, by agent: the
    /// only ones it may cite as a source.
    forge: HashMap<String, HashSet<String>>,
}

#[derive(Debug)]
struct Inner {
    path: Option<PathBuf>,
    book: Mutex<File>,
    live: Mutex<Live>,
    /// The scheduled reviews in flight, one slot each: agent id to its local model, if any.
    slots: Mutex<HashMap<String, Option<String>>>,
    /// Held while the file is written, so writes do not overtake each other. Never held with
    /// `book` or `live` while writing.
    writing: Mutex<()>,
}

/// The suggestions, digests and started sessions of every persistent agent, and what is running.
#[derive(Debug, Clone)]
pub struct InitiativeBook {
    inner: Arc<Inner>,
}

fn local_day(at_ms: u64) -> Option<chrono::NaiveDate> {
    i64::try_from(at_ms)
        .ok()
        .and_then(|ms| Local.timestamp_millis_opt(ms).single())
        .map(|time| time.date_naive())
}

fn normal(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Keeps an accepted note proposal.
pub(crate) type Keep<'a> = dyn Fn(&NoteProposal, u32) -> Result<(), String> + 'a;

impl InitiativeBook {
    /// Reads `path`; a missing file starts empty, and an unreadable one is set aside (not
    /// overwritten) with a warning.
    pub fn load(path: PathBuf) -> Self {
        let file = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                let aside = path.with_extension("json.unreadable");
                tracing::warn!(path = %path.display(), %error, "the initiative file is unreadable; setting it aside");
                let _ = std::fs::rename(&path, aside);
                File::default()
            }),
            Err(_) => File::default(),
        };
        InitiativeBook {
            inner: Arc::new(Inner {
                path: Some(path),
                book: Mutex::new(file),
                live: Mutex::new(Live::default()),
                slots: Mutex::default(),
                writing: Mutex::new(()),
            }),
        }
    }

    /// Writes the file: a temporary file renamed over it. Call with no lock on `book` or `live`
    /// held; the state is read for the write after taking the write lock, so the last write has
    /// the latest state.
    fn save(inner: &Inner) {
        let Some(path) = &inner.path else { return };
        let _writing = lock(&inner.writing);
        let text = {
            let book = lock(&inner.book);
            serde_json::to_string_pretty(&*book)
        };
        let written = text.map_err(std::io::Error::other).and_then(|text| {
            let temporary = path.with_extension("json.tmp");
            imperium_api::fs::replace_file(path, &temporary, text)
        });
        if let Err(error) = written {
            tracing::warn!(path = %path.display(), %error, "could not save the initiative file");
        }
    }

    fn change<R>(&self, agent_id: &str, change: impl FnOnce(&mut AgentBook) -> R) -> R {
        let result = {
            let mut book = lock(&self.inner.book);
            change(book.agents.entry(agent_id.to_string()).or_default())
        };
        Self::save(&self.inner);
        result
    }

    fn read<R>(&self, agent_id: &str, read: impl FnOnce(&AgentBook) -> R) -> R {
        let book = lock(&self.inner.book);
        match book.agents.get(agent_id) {
            Some(agent) => read(agent),
            None => read(&AgentBook::default()),
        }
    }

    fn gone(&self, agent_id: &str) -> bool {
        lock(&self.inner.live).forgotten.contains(agent_id)
    }

    /// Forgets an agent that was deleted: its records go, and nothing is written for it again.
    pub(crate) fn forget_agent(&self, agent_id: &str) {
        let removed = {
            let mut book = lock(&self.inner.book);
            let mut live = lock(&self.inner.live);
            live.forgotten.insert(agent_id.to_string());
            live.reviews.remove(agent_id);
            live.chats.remove(agent_id);
            book.agents.remove(agent_id).is_some()
        };
        if removed {
            Self::save(&self.inner);
        }
    }

    /// Whether the agent's running review is the one `message` carries.
    pub(crate) fn is_review_of(&self, agent_id: &str, message: &str) -> bool {
        let live = self
            .inner
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        live.reviews
            .get(agent_id)
            .is_some_and(|review| review.message == message)
    }

    /// Takes that review over from the watcher, so its turn's end does not conclude it.
    pub(crate) fn close_review(&self, agent_id: &str, message: &str) -> bool {
        let mut live = self
            .inner
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        live.reviews
            .get_mut(agent_id)
            .filter(|review| review.message == message)
            .is_some_and(|review| {
                review.closing = true;
                true
            })
    }

    pub(crate) fn is_closing(&self, agent_id: &str) -> bool {
        let live = self
            .inner
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        live.reviews
            .get(agent_id)
            .is_some_and(|review| review.closing)
    }

    fn snapshot(&self, agent_id: &str) -> AgentBook {
        self.read(agent_id, Clone::clone)
    }
}

impl InitiativeBook {
    /// Keeps a note the agent may not write itself.
    pub(crate) fn propose_note(
        &self,
        agent_id: &str,
        text: &str,
        source: &str,
        labels: u32,
    ) -> Result<(), String> {
        if self.gone(agent_id) {
            return Err("the agent was deleted".to_string());
        }
        if self.read(agent_id, |agent| agent.note_proposals.len()) >= KEEP_PROPOSALS {
            return Err("too many proposed notes wait for the user already".to_string());
        }
        self.change(agent_id, |agent| {
            agent.note_proposals.push(PendingNote {
                proposal: NoteProposal {
                    id: crate::agent_store::notes::new_id(),
                    text: text.to_string(),
                    created_at: imperium_api::time::unix_ms(),
                    source: source.to_string(),
                },
                labels,
            });
        });
        Ok(())
    }

    pub(crate) fn note_proposals(&self, agent_id: &str) -> Vec<NoteProposal> {
        self.read(agent_id, |agent| {
            agent
                .note_proposals
                .iter()
                .map(|pending| pending.proposal.clone())
                .collect()
        })
    }

    /// Takes the user's decision on a proposal: `keep` stores it (and the proposal stays when
    /// that fails), otherwise it is dropped.
    pub(crate) fn decide_note(
        &self,
        agent_id: &str,
        proposal_id: &str,
        keep: Option<&Keep<'_>>,
    ) -> Result<(), String> {
        let pending = self
            .read(agent_id, |agent| {
                agent
                    .note_proposals
                    .iter()
                    .find(|pending| pending.proposal.id == proposal_id)
                    .cloned()
            })
            .ok_or("there is no proposed note with that id")?;
        if let Some(keep) = keep {
            keep(&pending.proposal, pending.labels)?;
        }
        self.change(agent_id, |agent| {
            agent
                .note_proposals
                .retain(|pending| pending.proposal.id != proposal_id);
        });
        Ok(())
    }
}
