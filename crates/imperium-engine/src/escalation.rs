//! The escalation hook point (Princeps plan D6, stage 5; the Consul escalation workflow's
//! mechanism): a ledger of the rejections each subagent task collects within one turn, the
//! [`EscalationHook`] the engine calls when one task reaches the user's threshold, and the
//! takeover the hook may ask for.
//!
//! **Escalation is a takeover, not a model upgrade.** A takeover resumes *that task* under a
//! harness profile from its current state: the same conversation, the same model, and tools,
//! permission mode, budget and location that are the task's own, narrowed by the profile and
//! never widened. It happens at most once per task. Nothing here is a setting an agent can
//! change: the binding comes from the user's own `config.toml` (`[escalation]`, see
//! `imperium-config`), and with nothing bound the ledger records nothing, emits nothing and the
//! engine behaves as it did before this module existed.
//!
//! **The ledger is the journal's.** Counts and the once-only takeover belong to a task's
//! [lineage](Escalation::lineage), not to its id, so a task spawned again with the same brief
//! inherits both. Everything the ledger holds is also a session event, and a session that is
//! resumed, forked or branched rebuilds it from the events it starts with.
//!
//! What counts: only the kinds the binding lists. A `critic_rejected` counts only when the
//! verdict comes from a task the engine itself started as a critic for that task (the
//! `critiques` argument of `spawn_agent`), read from the critic's structured result; text in a
//! tool result, a file or another agent's report is never read for a verdict.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};

use imperium_api::PermissionMode;
use imperium_config::EscalationSettings;
use imperium_extensions::AgentDef;
use imperium_protocol::escalation::{
    CriticOutcome, EscalationCap, EscalationCapScope, EscalationProfile,
};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, RejectionKind, SessionEvent};
use imperium_protocol::subagent_result::SubagentResult;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::agents::AgentStore;

/// The deepest delegation a lineage follows; a journal could name a task as its own parent.
const MAX_LINEAGE_DEPTH: usize = 32;
/// Most takeovers one root turn starts, and most a session does.
pub(crate) const TAKEOVERS_PER_TURN: u32 = 2;
pub(crate) const TAKEOVERS_PER_SESSION: u32 = 5;
/// Most model calls of a takeover when the user set no `agents.max_steps` to cap it.
pub(crate) const TAKEOVER_STEPS: u32 = 50;

/// What the user bound: the profile that takes over, the kinds that count and the threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub profile: String,
    pub kinds: Vec<RejectionKind>,
    /// Counted rejections of one task within one turn that fire the hook.
    pub threshold: u32,
}

impl Binding {
    /// The binding `settings` hold, `None` when the user bound nothing (the default).
    pub fn from_settings(settings: &EscalationSettings) -> Option<Binding> {
        if !settings.bound() {
            return None;
        }
        let mut kinds: Vec<RejectionKind> = settings
            .kinds
            .iter()
            .filter_map(|kind| RejectionKind::parse(kind))
            .collect();
        kinds.sort();
        kinds.dedup();
        (!kinds.is_empty()).then(|| Binding {
            profile: settings.profile.trim().to_string(),
            kinds,
            threshold: settings.threshold.max(1),
        })
    }
}

/// What the hook is told about a task that reached the threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskState {
    pub task_id: String,
    /// The kinds of the task's counted rejections in the running turn, oldest first.
    pub rejections: Vec<RejectionKind>,
    /// The tools the task has now: a takeover's tools are a subset of these.
    pub tools: Vec<String>,
    /// The permission mode the task runs in, which a takeover keeps.
    pub mode: PermissionMode,
    /// Whether the task's model runs on this machine, which a takeover keeps.
    pub local: bool,
}

/// What a hook asks for: the profile that takes the task over and the first message it is
/// given. It names nothing else: tools, permission mode, budget, location and model are the
/// task's own, and a takeover can only keep or narrow them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Takeover {
    pub profile: String,
    pub brief: String,
}

/// Decides at the threshold whether a task is taken over. `None` lets it continue.
pub trait EscalationHook: Send + Sync + fmt::Debug {
    fn on_threshold(&self, task: &TaskState) -> Option<Takeover>;
}

/// The hook used when a binding is set and nothing else is: it always takes over, as the profile
/// the user bound, with a brief that holds structured fields only.
#[derive(Debug)]
pub struct BoundHook {
    profile: String,
}

impl BoundHook {
    pub fn new(binding: &Binding) -> Self {
        BoundHook {
            profile: binding.profile.clone(),
        }
    }
}

impl EscalationHook for BoundHook {
    fn on_threshold(&self, task: &TaskState) -> Option<Takeover> {
        Some(Takeover {
            profile: self.profile.clone(),
            brief: takeover_brief(task, &self.profile),
        })
    }
}

/// The takeover's first message. Structured fields only (the task, the kinds and the profile):
/// no verdict reason, tool output or other text a rejected task's work held is copied into it.
pub fn takeover_brief(task: &TaskState, profile: &str) -> String {
    let counts = |kind: RejectionKind| task.rejections.iter().filter(|seen| **seen == kind).count();
    format!(
        "<escalation-takeover>\n\
         task: {}\n\
         profile: {profile}\n\
         counted_rejections: {} (approval_declined {}, tool_failed {}, critic_rejected {})\n\
         </escalation-takeover>\n\
         The user asked for this task to be taken over after it collected those rejections in \
         one turn. You continue it from where it stands, with its conversation and its tools \
         (never more) and the same permission mode. An action the user declined stays denied: do \
         not ask for it again. Finish the work, or ask a question when you are unsure.",
        task.task_id,
        task.rejections.len(),
        counts(RejectionKind::ApprovalDeclined),
        counts(RejectionKind::ToolFailed),
        counts(RejectionKind::CriticRejected),
    )
}

/// What a session is given to enable escalation.
#[derive(Debug, Clone)]
pub struct EscalationConfig {
    pub binding: Binding,
    /// The profiles a takeover may run as: the user's own agent files and the built-in ones,
    /// never a project's or a plugin's. A takeover of a profile not in this list is refused.
    pub profiles: Vec<AgentDef>,
    /// Decides at the threshold; the bound profile always takes over when `None`.
    pub hook: Option<Arc<dyn EscalationHook>>,
}

/// A counted rejection, as the ledger saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Counted {
    /// What the task was asked to do; the count is this lineage's.
    pub lineage: String,
    /// The root turn it was counted in.
    pub turn: u32,
    /// The lineage's counted rejections in that turn, this one included.
    pub count: u32,
    pub threshold: u32,
    /// Set when this rejection reached the threshold: the kinds counted so far.
    pub fire: Option<Vec<RejectionKind>>,
}

/// What the ledger holds. Tasks are keyed by lineage, except `pending` and `critics`, which name
/// the one task that waits or reviews.
#[derive(Default)]
struct State {
    counts: HashMap<String, Entry>,
    /// Lineages that have been taken over (or have a takeover waiting): never again.
    taken: HashSet<String>,
    pending: HashMap<String, Takeover>,
    /// The engine's critics: critic task id -> the task it critiques. Only `spawn_agent` writes
    /// this, never text a model produced.
    critics: HashMap<String, String>,
    /// The takeovers started in each root turn, and in the session.
    per_turn: HashMap<u32, u32>,
    total: u32,
    /// Takeovers not yet handed back: task id -> lineage.
    active: HashMap<String, String>,
    /// Taken-over tasks the user cancelled, until their run ends.
    cancelled: HashSet<String>,
    /// The calls of each task whose approval was not given: tool and arguments.
    declined: HashSet<(String, String, String)>,
    /// Takeovers that asked a question and wait for its answer: which asking, and the profile
    /// the answering run goes on as.
    asked: HashMap<String, (u64, AgentDef)>,
    asks: u64,
}

impl State {
    /// What `history` left: the inverse of the events the engine emits as it records.
    /// `lineage` names a task's lineage where an older journal does not.
    fn replay(
        history: &[AgentEvent],
        kinds: &[RejectionKind],
        lineage: impl Fn(&str) -> String,
    ) -> State {
        let mut state = State::default();
        let mut root_turns: u32 = 0;
        for AgentEvent { agent_id, event } in history {
            match event {
                SessionEvent::TurnStarted { .. } if agent_id == ROOT_AGENT => root_turns += 1,
                SessionEvent::AgentRejected {
                    task_id,
                    kind,
                    lineage: named,
                    turn,
                    ..
                } if kinds.contains(kind) => {
                    let key = if named.is_empty() {
                        lineage(task_id)
                    } else {
                        named.clone()
                    };
                    let turn = if *turn == 0 { root_turns } else { *turn };
                    let entry = state.counts.entry(key).or_default();
                    // Two tasks of a lineage may have emitted out of order at a turn's start;
                    // the later turn's count stands.
                    if turn >= entry.turn {
                        entry.count(turn, *kind);
                    }
                }
                SessionEvent::CriticStarted { task_id, critiques } => {
                    state.critics.insert(task_id.clone(), critiques.clone());
                }
                SessionEvent::EscalationTakeover(takeover) => {
                    state.taken.insert(takeover.lineage.clone());
                    state.started(takeover.turn);
                    state
                        .active
                        .insert(takeover.task_id.clone(), takeover.lineage.clone());
                }
                SessionEvent::EscalationHandback(handback) => {
                    state.active.remove(&handback.task_id);
                }
                _ => {}
            }
        }
        state
    }

    /// Counts a takeover started in root turn `turn`.
    fn started(&mut self, turn: u32) {
        *self.per_turn.entry(turn).or_default() += 1;
        self.total += 1;
    }

    /// The cap a takeover in root turn `turn` would pass, if any.
    fn cap(&self, turn: u32) -> Option<EscalationCap> {
        let in_turn = self.per_turn.get(&turn).copied().unwrap_or(0);
        if in_turn >= TAKEOVERS_PER_TURN {
            return Some(EscalationCap {
                scope: EscalationCapScope::Turn,
                limit: TAKEOVERS_PER_TURN,
                used: in_turn,
            });
        }
        (self.total >= TAKEOVERS_PER_SESSION).then_some(EscalationCap {
            scope: EscalationCapScope::Session,
            limit: TAKEOVERS_PER_SESSION,
            used: self.total,
        })
    }
}

/// A lineage's counted rejections in the latest turn that had one.
#[derive(Default)]
struct Entry {
    turn: u32,
    kinds: Vec<RejectionKind>,
}

impl Entry {
    /// Counts `kind` in `turn`; a later turn than the last one starts the count again.
    fn count(&mut self, turn: u32, kind: RejectionKind) {
        if turn > self.turn {
            self.turn = turn;
            self.kinds.clear();
        }
        self.kinds.push(kind);
    }
}

/// The session's escalation state: the binding, the ledger and the takeovers waiting to run.
pub(crate) struct Escalation {
    config: Option<EscalationConfig>,
    /// The session's agents: a task's brief and parent, and the root's turns.
    agents: Arc<AgentStore>,
    state: Mutex<State>,
    /// Wakes the waits of a taken-over task when one is cancelled.
    cancels: watch::Sender<()>,
}

impl fmt::Debug for Escalation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Escalation")
            .field("bound", &self.config.is_some())
            .finish()
    }
}

impl Escalation {
    /// The state of a session whose agents are `agents` and whose events so far are `history`
    /// (empty for a new one).
    pub(crate) fn new(
        config: Option<EscalationConfig>,
        agents: Arc<AgentStore>,
        history: &[AgentEvent],
    ) -> Self {
        let state = config.as_ref().map_or_else(State::default, |config| {
            State::replay(history, &config.binding.kinds, |task| {
                lineage_in(&agents, task)
            })
        });
        Escalation {
            config,
            agents,
            state: Mutex::new(state),
            cancels: watch::Sender::new(()),
        }
    }

    /// The takeovers an earlier run started and never handed back (task id and lineage). They
    /// are forgotten here: the caller hands each back as an error, once.
    pub(crate) fn take_orphans(&self) -> Vec<(String, String)> {
        let mut orphans: Vec<_> = self.lock().active.drain().collect();
        orphans.sort();
        orphans
    }

    /// Ends the takeover of `task`: its lineage the first time, `None` when none is open, so
    /// every takeover is handed back exactly once. A takeover still waiting is dropped.
    pub(crate) fn hand_back(&self, task: &str) -> Option<String> {
        let mut state = self.lock();
        let lineage = state.active.remove(task)?;
        state.pending.remove(task);
        state.asked.remove(task);
        Some(lineage)
    }

    /// Keeps the takeover of `task` open while its question waits for an answer; the id names
    /// this asking.
    pub(crate) fn ask(&self, task: &str, profile: AgentDef) -> u64 {
        let mut state = self.lock();
        state.asks += 1;
        let ask = state.asks;
        state.asked.insert(task.to_string(), (ask, profile));
        ask
    }

    /// Whether a takeover of `task` waits for an answer.
    pub(crate) fn waiting(&self, task: &str) -> bool {
        self.config.is_some() && self.lock().asked.contains_key(task)
    }

    /// The question of `task` is answered: the profile its takeover goes on as.
    pub(crate) fn answer(&self, task: &str) -> Option<AgentDef> {
        self.lock().asked.remove(task).map(|(_, profile)| profile)
    }

    /// Gives up on the asking `ask` of `task`; `false` when it was answered or is over.
    pub(crate) fn expire_question(&self, task: &str, ask: u64) -> bool {
        let mut state = self.lock();
        if state.asked.get(task).is_none_or(|(open, _)| *open != ask) {
            return false;
        }
        state.asked.remove(task);
        true
    }

    /// Cancels the open takeover of `task`: it takes no further step. `false` when the task
    /// has none.
    pub(crate) fn cancel(&self, task: &str) -> bool {
        {
            let mut state = self.lock();
            if !state.active.contains_key(task) {
                return false;
            }
            state.pending.remove(task);
            state.cancelled.insert(task.to_string());
        }
        self.cancels.send_replace(());
        true
    }

    pub(crate) fn is_cancelled(&self, task: &str) -> bool {
        self.config.is_some() && self.lock().cancelled.contains(task)
    }

    /// The run of a cancelled task is over: a later resume is not cancelled by it.
    pub(crate) fn clear_cancel(&self, task: &str) {
        self.lock().cancelled.remove(task);
    }

    /// Resolves once the takeover of `task` is cancelled.
    pub(crate) async fn until_cancelled(&self, task: &str) {
        let mut cancels = self.cancels.subscribe();
        while !self.is_cancelled(task) {
            if cancels.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Notes a call of `task` whose approval was not given.
    pub(crate) fn note_declined(&self, task: &str, tool: &str, arguments: &str) {
        if self.config.is_some() {
            let call = (task.to_string(), tool.to_string(), canonical(arguments));
            self.lock().declined.insert(call);
        }
    }

    /// Whether `task` was taken over, or a takeover of it waits.
    pub(crate) fn taken_over(&self, task: &str) -> bool {
        if self.config.is_none() {
            return false;
        }
        // Before the lock: the lineage reads the agent store.
        let lineage = self.lineage(task);
        self.lock().taken.contains(&lineage)
    }

    /// Whether that very call of `task` was declined before.
    pub(crate) fn was_declined(&self, task: &str, tool: &str, arguments: &str) -> bool {
        let call = (task.to_string(), tool.to_string(), canonical(arguments));
        self.config.is_some() && self.lock().declined.contains(&call)
    }

    /// What `task` was asked to do: a hash over its brief and those of the tasks that delegated
    /// it, down from the root. A task spawned again by the same delegator with the same brief
    /// (whatever its spacing) has the same one; a different brief has another.
    pub(crate) fn lineage(&self, task: &str) -> String {
        lineage_in(&self.agents, task)
    }

    /// Whether the user bound escalation. With no binding the ledger is inert.
    pub(crate) fn bound(&self) -> bool {
        self.config.is_some()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Records a rejection of `task`. `None` when it does not count: nothing is bound, the kind
    /// is not one the user listed, or its lineage was already taken over (the
    /// takeover's own rejections never escalate again).
    pub(crate) fn record(&self, task: &str, kind: RejectionKind) -> Option<Counted> {
        let config = self.config.as_ref()?;
        if !config.binding.kinds.contains(&kind) {
            return None;
        }
        let lineage = self.lineage(task);
        // The root's turns are counted from its `turn_started` events, live and replayed alike.
        let running = self.agents.summary(ROOT_AGENT).map_or(0, |root| root.turns);
        let mut state = self.lock();
        if state.taken.contains(&lineage) {
            return None;
        }
        let entry = state.counts.entry(lineage.clone()).or_default();
        entry.count(running, kind);
        let count = u32::try_from(entry.kinds.len()).unwrap_or(u32::MAX);
        let threshold = config.binding.threshold;
        Some(Counted {
            lineage,
            turn: entry.turn,
            count,
            threshold,
            // The hook fires when the count reaches the threshold, once for the turn.
            fire: (count == threshold).then(|| entry.kinds.clone()),
        })
    }

    /// Notes that `critic` is a critic the engine started for `target`; `false` when nothing is
    /// bound, so there is nothing to note.
    pub(crate) fn register_critic(&self, critic: &str, target: &str) -> bool {
        if self.config.is_none() {
            return false;
        }
        self.lock()
            .critics
            .insert(critic.to_string(), target.to_string());
        true
    }

    /// The task the engine's critic `critic` critiques, `None` for any other task.
    pub(crate) fn critic_target(&self, critic: &str) -> Option<String> {
        self.lock().critics.get(critic).cloned()
    }

    /// Asks the hook about a task that reached the threshold. A takeover it asks for is kept
    /// for [`Escalation::take_pending`] and its lineage is marked: it is never offered again.
    /// Returns what happened, for a notice. `profile` finds a profile of the allowed list.
    pub(crate) fn offer(&self, task: &TaskState) -> Offered {
        let Some(config) = &self.config else {
            return Offered::Continue;
        };
        let lineage = self.lineage(&task.task_id);
        let mut state = self.lock();
        if state.taken.contains(&lineage) {
            return Offered::Continue;
        }
        let takeover = match &config.hook {
            Some(hook) => hook.on_threshold(task),
            None => BoundHook::new(&config.binding).on_threshold(task),
        };
        let Some(takeover) = takeover else {
            return Offered::Continue;
        };
        let Some(profile) = config
            .profiles
            .iter()
            .find(|profile| profile.name == takeover.profile)
        else {
            return Offered::Refused(format!(
                "escalation: the profile {:?} is not one of your own agent files or a built-in \
                 profile, so {} was not taken over",
                takeover.profile, task.task_id
            ));
        };
        let turn = state.counts.get(&lineage).map_or(0, |entry| entry.turn);
        if let Some(cap) = state.cap(turn) {
            return Offered::Capped(cap);
        }
        state.started(turn);
        state.active.insert(task.task_id.clone(), lineage.clone());
        state.taken.insert(lineage);
        let profile = profile_identity(profile);
        state.pending.insert(task.task_id.clone(), takeover);
        Offered::Takeover(profile)
    }

    /// Whether a takeover of `task` waits to start.
    pub(crate) fn due(&self, task: &str) -> bool {
        self.config.is_some() && self.lock().pending.contains_key(task)
    }

    /// The takeover of `task` that waits to start, with the profile it runs as.
    pub(crate) fn take_pending(&self, task: &str) -> Option<(Takeover, AgentDef)> {
        let config = self.config.as_ref()?;
        let takeover = self.lock().pending.remove(task)?;
        let profile = config
            .profiles
            .iter()
            .find(|profile| profile.name == takeover.profile)?
            .clone();
        Some((takeover, profile))
    }

    /// Whether `task`'s lineage has been taken over.
    #[cfg(test)]
    pub(crate) fn taken_over(&self, task: &str) -> bool {
        self.lock().taken.contains(&self.lineage(task))
    }
}

/// See [`Escalation::lineage`]. A task the store does not know is its own lineage.
fn lineage_in(agents: &AgentStore, task: &str) -> String {
    let mut briefs = Vec::new();
    let mut at = task.to_string();
    while at != ROOT_AGENT && briefs.len() < MAX_LINEAGE_DEPTH {
        let Some(summary) = agents.summary(&at) else {
            break;
        };
        briefs.push(summary.task);
        at = summary.parent.unwrap_or_else(|| ROOT_AGENT.to_string());
    }
    if briefs.is_empty() {
        return task.to_string();
    }
    briefs.iter().rev().fold(String::new(), |above, brief| {
        let words: Vec<&str> = brief.split_whitespace().collect();
        // `above` is hex or empty, so the line break keeps it apart from the brief.
        let mut hash = sha256(&format!("{above}\n{}", words.join(" ")));
        hash.truncate(32);
        hash
    })
}

/// `arguments` with its JSON spacing made the same.
fn canonical(arguments: &str) -> String {
    serde_json::from_str::<serde_json::Value>(arguments)
        .map_or_else(|_| arguments.to_string(), |value| value.to_string())
}

/// The SHA-256 of `text`, in hex.
fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `profile` as events name it: where it comes from and a hash of what a takeover takes from it.
fn profile_identity(profile: &AgentDef) -> EscalationProfile {
    let said = serde_json::json!([
        profile.harness,
        profile.no_tools,
        profile.tools,
        profile.prompt
    ]);
    EscalationProfile {
        name: profile.name.clone(),
        source: profile.origin.clone(),
        hash: sha256(&said.to_string()),
    }
}

/// What a critic's structured result says of the task it reviewed, never its prose.
pub(crate) fn critic_outcome(result: Option<&SubagentResult>) -> CriticOutcome {
    let verdicts = result.map_or(&[][..], |result| result.verdicts.as_slice());
    if verdicts.iter().any(|verdict| verdict.pass == Some(false)) {
        CriticOutcome::Rejected
    } else if !verdicts.is_empty() && verdicts.iter().all(|verdict| verdict.pass == Some(true)) {
        CriticOutcome::Accepted
    } else {
        CriticOutcome::Unclear
    }
}

/// What the hook decided for a task at the threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Offered {
    /// The task goes on as it was.
    Continue,
    /// A takeover as this profile was queued.
    Takeover(EscalationProfile),
    /// The hook asked for a takeover the engine refuses; the text says why.
    Refused(String),
    /// The turn or the session has had all the takeovers it may.
    Capped(EscalationCap),
}

/// The tools a takeover leaves the task: the profile's own list narrowed to the tools the task
/// has now (`current`), so a profile can never add one; `None` (the profile lists none) keeps
/// the task's.
pub(crate) fn narrowed_tools(
    current: &[String],
    profile: Option<&[String]>,
) -> Option<Vec<String>> {
    let listed = profile?;
    let mut kept: Vec<String> = Vec::new();
    for item in listed {
        for name in imperium_extensions::agents::resolve_tool(item, current) {
            if !kept.iter().any(|tool| tool == name) {
                kept.push(name.to_string());
            }
        }
    }
    Some(kept)
}

#[cfg(test)]
mod tests;
