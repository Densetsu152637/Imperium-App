//! The caps a workflow run's session is held to. The daemon sets them once, before the run's
//! first turn; no model, program or package reads or raises them. They hold for every agent of
//! the session.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The most characters of a phase or log line a program reports.
pub const WORKFLOW_TEXT_CHARS: usize = 2000;

/// What a program said of its own progress. The text is untrusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowNote {
    Phase(String),
    Log(String),
}

/// Where a run's journal is, and how long ago the run started when it is being continued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunJournal {
    pub tape: std::path::PathBuf,
    pub resume_after: Option<Duration>,
}

/// The guard of a session's run. A resumed run gets a new one.
#[derive(Debug, Default)]
pub(crate) struct WorkflowCell(std::sync::RwLock<Option<Arc<WorkflowGuard>>>);

impl WorkflowCell {
    pub(crate) fn get(&self) -> Option<Arc<WorkflowGuard>> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Takes `guard` unless a run that is not stopped holds the session.
    pub(crate) fn set(&self, guard: Arc<WorkflowGuard>) {
        let mut held = self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.as_ref().is_none_or(|run| run.halted()) {
            *held = Some(guard);
        }
    }
}

/// Where a run's notes go: the daemon's event log.
pub type WorkflowSink = Box<dyn Fn(WorkflowNote) + Send + Sync>;

pub struct WorkflowGuard {
    /// The run's workflow name, the `@task` entry's title.
    pub name: String,
    /// The user's own choice for this run; off, a strong or named model is a local one.
    pub hosted_strong: bool,
    pub limit: u32,
    pub max_agents: u32,
    pub budget_tokens: u64,
    wall: Duration,
    journal: OnceLock<RunJournal>,
    /// Set when the run starts: a queued run's wall time does not run.
    deadline: OnceLock<Instant>,
    halted: AtomicBool,
    started: AtomicU32,
    running: AtomicU32,
    tokens: AtomicU64,
    sink: WorkflowSink,
}

impl std::fmt::Debug for WorkflowGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowGuard")
            .field("name", &self.name)
            .field("limit", &self.limit)
            .field("max_agents", &self.max_agents)
            .field("budget_tokens", &self.budget_tokens)
            .finish_non_exhaustive()
    }
}

/// One agent running at once, given back when it is dropped.
#[derive(Debug)]
pub struct WorkflowSlot(Arc<WorkflowGuard>);

impl Drop for WorkflowSlot {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
    }
}

impl WorkflowGuard {
    #[must_use]
    pub fn new(
        name: String,
        hosted_strong: bool,
        limit: u32,
        max_agents: u32,
        budget_tokens: u64,
        wall: Duration,
        sink: WorkflowSink,
    ) -> Self {
        Self {
            name,
            hosted_strong,
            limit,
            max_agents,
            budget_tokens,
            wall,
            journal: OnceLock::new(),
            deadline: OnceLock::new(),
            halted: AtomicBool::new(false),
            started: AtomicU32::new(0),
            running: AtomicU32::new(0),
            tokens: AtomicU64::new(0),
            sink,
        }
    }

    /// Journals the run's tape. For the daemon, before the run's first turn.
    pub fn set_journal(&self, journal: RunJournal) {
        let _ = self.journal.set(journal);
    }

    #[must_use]
    pub fn journal(&self) -> Option<RunJournal> {
        self.journal.get().cloned()
    }

    /// Counts what the run used before it was stopped: a resumed run does not start over.
    pub fn restore(&self, tokens: u64, started: u32) {
        self.tokens.store(tokens, Ordering::SeqCst);
        self.started.store(started, Ordering::SeqCst);
    }

    /// Tokens charged and agents started so far.
    #[must_use]
    pub fn used(&self) -> (u64, u32) {
        (
            self.tokens.load(Ordering::SeqCst),
            self.started.load(Ordering::SeqCst),
        )
    }

    /// Starts the run's wall time, once, and says when it ends.
    pub fn start(&self) -> Instant {
        *self.deadline.get_or_init(|| Instant::now() + self.wall)
    }

    /// Stops the run for good: no agent starts and no model call is made after this.
    pub fn halt(&self) {
        self.halted.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub fn halted(&self) -> bool {
        self.halted.load(Ordering::SeqCst)
    }

    /// Why no further agent may start now, `None` when one may.
    fn refusal(&self) -> Option<String> {
        if self.halted() {
            return Some("the workflow run was stopped".into());
        }
        let Some(deadline) = self.deadline.get() else {
            return Some("the workflow run is still queued".into());
        };
        if Instant::now() >= *deadline {
            return Some("the workflow run's wall time is used up".into());
        }
        if self.tokens.load(Ordering::SeqCst) >= self.budget_tokens {
            return Some("the workflow run's token budget is used up".into());
        }
        None
    }

    /// Counts one agent start, or says which cap refuses it.
    pub fn admit(self: &Arc<Self>) -> Result<WorkflowSlot, String> {
        let slot = self.admit_continued()?;
        let max = self.max_agents;
        self.started
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < max).then_some(n + 1)
            })
            .map_err(|_| format!("the workflow run has started its {max} agents"))?;
        Ok(slot)
    }

    /// Takes a place among the agents at once for one that was counted as a start already (a
    /// child of a resumed run): every cap holds but the one on starts.
    pub(crate) fn admit_continued(self: &Arc<Self>) -> Result<WorkflowSlot, String> {
        if let Some(why) = self.refusal() {
            return Err(why);
        }
        let limit = self.limit;
        self.running
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < limit).then_some(n + 1)
            })
            .map_err(|_| format!("the workflow run already has {limit} agents running at once"))?;
        Ok(WorkflowSlot(Arc::clone(self)))
    }

    /// Adds a model call's tokens; true once the budget is used up.
    pub fn charge(&self, tokens: u64) -> bool {
        let before = self.tokens.fetch_add(tokens, Ordering::SeqCst);
        before.saturating_add(tokens) >= self.budget_tokens
    }

    /// Takes a program's `session.emit("workflow", ...)` data: only `phase` and `log`, cut to
    /// [`WORKFLOW_TEXT_CHARS`]. Every other kind is the daemon's own to report.
    pub fn note(&self, data: &str) {
        if let Some(note) = parse_note(data) {
            (self.sink)(note);
        }
    }
}

fn parse_note(data: &str) -> Option<WorkflowNote> {
    let data: serde_json::Value = serde_json::from_str(data).ok()?;
    let text = |name: &str| {
        data[name]
            .as_str()
            .map(|s| s.chars().take(WORKFLOW_TEXT_CHARS).collect::<String>())
    };
    match data["kind"].as_str()? {
        "phase" => text("phase")
            .or_else(|| text("name"))
            .map(WorkflowNote::Phase),
        "log" => text("text")
            .or_else(|| text("message"))
            .map(WorkflowNote::Log),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard(limit: u32, max: u32, tokens: u64, wall: u64) -> Arc<WorkflowGuard> {
        let guard = queued(limit, max, tokens, wall);
        guard.start();
        guard
    }

    fn queued(limit: u32, max: u32, tokens: u64, wall: u64) -> Arc<WorkflowGuard> {
        Arc::new(WorkflowGuard::new(
            "std:x".into(),
            false,
            limit,
            max,
            tokens,
            Duration::from_secs(wall),
            Box::new(|_| {}),
        ))
    }

    #[test]
    fn a_queued_or_stopped_run_starts_no_agent() {
        let g = queued(8, 64, 100, 60);
        assert!(g.admit().unwrap_err().contains("queued"));
        g.start();
        let _a = g.admit().unwrap();
        g.halt();
        assert!(g.admit().unwrap_err().contains("stopped"));
    }

    #[test]
    fn the_caps_on_agents_hold() {
        let g = guard(2, 3, 100, 60);
        let a = g.admit().unwrap();
        let _b = g.admit().unwrap();
        assert!(g.admit().unwrap_err().contains("at once"));
        drop(a);
        let _c = g.admit().unwrap();
        drop(_c);
        assert!(g.admit().unwrap_err().contains("started its 3"));
    }

    #[test]
    fn a_resumed_child_takes_no_second_start() {
        let g = guard(8, 1, 100, 60);
        g.restore(0, 1);
        let _child = g.admit_continued().unwrap();
        assert!(g.admit().unwrap_err().contains("started its 1"));
        assert_eq!(g.used().1, 1);
    }

    #[test]
    fn a_child_taken_up_again_is_not_a_second_start() {
        let guard = guard(2, 3, 100, 60);
        guard.restore(0, 3);
        let first = guard.admit_continued().expect("counted before the restart");
        let _second = guard.admit_continued().expect("counted before the restart");
        assert!(
            guard.admit_continued().is_err(),
            "the running limit still holds"
        );
        drop(first);
        assert!(guard.admit().is_err(), "no new agent may start");
        assert_eq!(guard.used().1, 3);
    }

    #[test]
    fn tokens_and_wall_time_stop_new_agents() {
        let g = guard(8, 64, 100, 60);
        assert!(!g.charge(60));
        assert!(g.charge(40));
        assert!(g.admit().unwrap_err().contains("token budget"));
        assert!(
            guard(8, 64, 100, 0)
                .admit()
                .unwrap_err()
                .contains("wall time")
        );
    }

    #[test]
    fn a_program_reports_only_phases_and_logs() {
        assert_eq!(
            parse_note(r#"{"kind":"phase","phase":"Plan"}"#),
            Some(WorkflowNote::Phase("Plan".into()))
        );
        assert_eq!(
            parse_note(r#"{"kind":"run_finished","status":"completed"}"#),
            None
        );
        let long = format!(r#"{{"kind":"log","text":"{}"}}"#, "a".repeat(5000));
        assert!(matches!(parse_note(&long), Some(WorkflowNote::Log(t)) if t.len() == 2000));
    }
}

/// Starts a run of the named workflow with its JSON arguments and answers with the run's session
/// id: what the `run_workflow` tool calls. The daemon makes one for a single message a user client
/// offered it for ([`crate::Session::send_offering_workflow`]).
pub type WorkflowStarter = Arc<
    dyn Fn(
            String,
            serde_json::Value,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

/// What one message is offered: the tool's starter, and the question to put to the user first
/// when their words were not plainly an order. No "yes" means no tool.
#[derive(Clone)]
pub struct WorkflowOffer {
    pub starter: WorkflowStarter,
    pub ask: Option<String>,
}

impl std::fmt::Debug for WorkflowOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowOffer")
            .field("ask", &self.ask)
            .finish_non_exhaustive()
    }
}
