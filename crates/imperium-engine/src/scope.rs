//! Scopes: the unit of work that material in a conversation belongs to.
//!
//! A scope is opened and closed by a [`ScopePolicy`] reading events (a plan changed, a subagent
//! finished, the model began or ended a task, a user turn began). Everything an agent adds to its
//! conversation while a scope is open (a tool result, a manifest, a memory, an instruction file,
//! a subagent report) is tagged with the innermost open scope. This stage is bookkeeping only:
//! nothing leaves the conversation, and with the setting off a [`ScopeBook`] ignores every call,
//! so a conversation is exactly what it was.
//!
//! Scope ids are `u32`, never reused within a session, and never derived from message indexes
//! (those shift when a compaction rebuilds the conversation). Scopes nest one level at most.
//!
//! Two things keep a closed scope's results in the conversation: the user pinned it (or a result
//! in it), and an unfinished step of the plan depends on the step it belongs to. Steps are matched
//! by their engine-side id, so a retitled step is a new one and the old one's scope is let go.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::plan::{PlanIds, StepId};
use crate::scope_eject::{self, IndexLine};
use crate::scope_store::Pins;
use imperium_protocol::session::StepStatus;

/// A scope's id. `0` is [`UNSCOPED`].
pub(crate) type ScopeId = u32;

/// The id of material that belongs to no scope: never ejected.
pub(crate) const UNSCOPED: ScopeId = 0;

/// Most scopes one session opens; a runaway agent opens no more.
pub(crate) const MAX_SCOPES: usize = 512;

/// Most scopes open at once: a step inside a turn, or inside an explicit task.
const MAX_DEPTH: usize = 2;

/// What opened a scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScopeKind {
    /// A plan step that is in progress.
    PlanStep { step_id: StepId },
    /// A finished subagent task: its report is the scope's material.
    Subagent { task_id: String },
    /// The model opened it with `begin_task`.
    Explicit,
    /// One user turn.
    Turn,
}

/// Where a scope is in its life. `Pinned` is closed, and kept by the user's pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeState {
    Open,
    Closed,
    Ejected,
    Pinned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) id: ScopeId,
    pub(crate) kind: ScopeKind,
    pub(crate) title: String,
    /// The length of the conversation when the scope opened.
    pub(crate) opened_at_message: usize,
    pub(crate) closed_at_message: Option<usize>,
    pub(crate) state: ScopeState,
    /// The scope that was open when this one opened.
    pub(crate) parent: Option<ScopeId>,
}

impl Scope {
    fn is_open(&self) -> bool {
        self.state == ScopeState::Open
    }
}

/// Something that happened in the conversation that may begin or end a scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScopeEvent {
    /// `update_plan` ran: the steps with their ids now.
    PlanChanged(Vec<PlanStepView>),
    /// A subagent task finished; its report is in the conversation.
    SubagentFinished { task_id: String, title: String },
    /// The model called `begin_task`.
    BeginTask { title: String },
    /// The model called `end_task`.
    EndTask,
    /// A user turn began.
    UserTurn { title: String },
}

/// One plan step as a policy sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlanStepView {
    pub(crate) id: StepId,
    pub(crate) title: String,
    pub(crate) status: StepStatus,
}

impl PlanStepView {
    /// The steps of `ids` in plan order.
    pub(crate) fn of(ids: &PlanIds) -> Vec<PlanStepView> {
        ids.steps()
            .iter()
            .map(|step| PlanStepView {
                id: step.id,
                title: step.title.clone(),
                status: step.status,
            })
            .collect()
    }
}

/// A boundary a policy found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Boundary {
    Open {
        kind: ScopeKind,
        title: String,
    },
    Close {
        scope: ScopeId,
    },
    /// A scope that opens and closes at once: the event's own material is all it holds.
    Instant {
        kind: ScopeKind,
        title: String,
    },
}

/// Finds where scopes begin and end. A policy reads an event and the scopes open now and says
/// what to close and open; the [`ScopeBook`] applies it. Closes come before opens.
pub(crate) trait ScopePolicy: Send + Sync {
    fn boundaries(&self, event: &ScopeEvent, open: &[Scope]) -> Vec<Boundary>;
}

/// A scope per plan step: opens when a step goes in progress, closes when it is done or skipped
/// or when the step is gone (a retitled step is a new step: the old scope closes and a new one
/// opens for the new title).
pub(crate) struct PlanStepPolicy;

impl ScopePolicy for PlanStepPolicy {
    fn boundaries(&self, event: &ScopeEvent, open: &[Scope]) -> Vec<Boundary> {
        let ScopeEvent::PlanChanged(steps) = event else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut still_open = Vec::new();
        for scope in open {
            let ScopeKind::PlanStep { step_id } = scope.kind else {
                continue;
            };
            match steps.iter().find(|step| step.id == step_id) {
                Some(step) if !matches!(step.status, StepStatus::Done | StepStatus::Skipped) => {
                    still_open.push(step_id);
                }
                _ => out.push(Boundary::Close { scope: scope.id }),
            }
        }
        for step in steps {
            if step.status == StepStatus::InProgress && !still_open.contains(&step.id) {
                out.push(Boundary::Open {
                    kind: ScopeKind::PlanStep { step_id: step.id },
                    title: step.title.clone(),
                });
            }
        }
        out
    }
}

/// A scope per finished subagent task, holding its report.
pub(crate) struct SubagentPolicy;

impl ScopePolicy for SubagentPolicy {
    fn boundaries(&self, event: &ScopeEvent, _open: &[Scope]) -> Vec<Boundary> {
        match event {
            ScopeEvent::SubagentFinished { task_id, title } => vec![Boundary::Instant {
                kind: ScopeKind::Subagent {
                    task_id: task_id.clone(),
                },
                title: title.clone(),
            }],
            _ => Vec::new(),
        }
    }
}

/// A scope the model opens with `begin_task` and closes with `end_task`. `end_task` with no
/// explicit scope open does nothing here; the tool (a later stage) answers with an error.
pub(crate) struct ExplicitPolicy;

impl ScopePolicy for ExplicitPolicy {
    fn boundaries(&self, event: &ScopeEvent, open: &[Scope]) -> Vec<Boundary> {
        match event {
            ScopeEvent::BeginTask { title } => vec![Boundary::Open {
                kind: ScopeKind::Explicit,
                title: title.clone(),
            }],
            ScopeEvent::EndTask => open
                .iter()
                .rev()
                .find(|scope| scope.kind == ScopeKind::Explicit)
                .map(|scope| vec![Boundary::Close { scope: scope.id }])
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }
}

/// A scope per user turn: a turn closes the one before it. User turns do not nest. This ships
/// as a tested policy only; it is not in the default set (see [`default_policies`]).
pub(crate) struct TurnPolicy;

impl ScopePolicy for TurnPolicy {
    fn boundaries(&self, event: &ScopeEvent, open: &[Scope]) -> Vec<Boundary> {
        let ScopeEvent::UserTurn { title } = event else {
            return Vec::new();
        };
        let mut out: Vec<Boundary> = open
            .iter()
            .filter(|scope| scope.kind == ScopeKind::Turn)
            .map(|scope| Boundary::Close { scope: scope.id })
            .collect();
        out.push(Boundary::Open {
            kind: ScopeKind::Turn,
            title: title.clone(),
        });
        out
    }
}

/// The default policies: plan step, subagent and explicit.
pub(crate) fn default_policies() -> Vec<Box<dyn ScopePolicy>> {
    vec![
        Box::new(PlanStepPolicy),
        Box::new(SubagentPolicy),
        Box::new(ExplicitPolicy),
    ]
}

/// A change the book made, for the caller to report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeChange {
    Opened(ScopeId),
    Closed(ScopeId),
}

/// One agent's scopes and which message (or part of one) belongs to which.
pub(crate) struct ScopeBook {
    enabled: bool,
    /// Set for a knowledge agent's loading run ([`ScopeBook::keep_corpus`]).
    corpus: bool,
    scopes: Vec<Scope>,
    /// Message index to scope. A message with parts (a user message with a preamble) may also
    /// have entries in `part_scope`.
    scope_of: HashMap<usize, ScopeId>,
    /// `(message index, part index)` to scope.
    part_scope: HashMap<(usize, usize), ScopeId>,
    /// The largest id given so far.
    last_id: ScopeId,
    policies: Vec<Box<dyn ScopePolicy>>,
    /// Closed scopes not to eject: until the conversation is this long, or for good (`None`).
    held: HashMap<ScopeId, Option<usize>>,
    /// The scope index: a line per ejected scope, oldest first.
    index: Vec<IndexLine>,
    /// The scopes ejected: by this book, or (restored) those the store holds as ejected. A
    /// result counts as ejected only when it names one of these.
    ejected: BTreeSet<ScopeId>,
    /// Every fingerprint each ejected id was stored with, in this session and (restored) as the
    /// journal's `scope_ejected` events say. More than one means the id was given to two scopes.
    fingerprints: HashMap<ScopeId, BTreeSet<String>>,
    /// What the user pinned, as the agent last read it from the store.
    pins: Pins,
    /// The scopes of steps an unfinished step of the plan depends on, with the step of each.
    needed: BTreeMap<ScopeId, StepId>,
}

/// Where a compaction put the messages it kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Kept {
    /// The results kept out of the summarised part, from their old index to their new one.
    pub(crate) moved: HashMap<usize, usize>,
    /// The messages put between the summary and the first message kept whole.
    pub(crate) added: usize,
}

impl ScopeBook {
    /// A book. With `enabled` false every method does nothing and every lookup says
    /// [`UNSCOPED`]: that is the setting's off-gate.
    pub(crate) fn new(enabled: bool, policies: Vec<Box<dyn ScopePolicy>>) -> ScopeBook {
        ScopeBook {
            enabled,
            corpus: false,
            scopes: Vec::new(),
            scope_of: HashMap::new(),
            part_scope: HashMap::new(),
            last_id: UNSCOPED,
            policies,
            held: HashMap::new(),
            index: Vec::new(),
            ejected: BTreeSet::new(),
            fingerprints: HashMap::new(),
            pins: Pins::default(),
            needed: BTreeMap::new(),
        }
    }

    /// A book for a restored conversation. Scopes that were open are not brought back: there is
    /// no store yet, and an open scope is closed (nothing is ejected) at the restore point. New
    /// ids start above `floor` (the largest id the store holds) so an id is never reused.
    /// `ejected`: the scopes the store holds as ejected. A plan step that is in progress gets a
    /// new scope starting at `at`.
    pub(crate) fn restore(
        enabled: bool,
        policies: Vec<Box<dyn ScopePolicy>>,
        plan: &PlanIds,
        floor: ScopeId,
        ejected: BTreeSet<ScopeId>,
        at: usize,
    ) -> ScopeBook {
        let mut book = ScopeBook::new(enabled, policies);
        book.last_id = floor;
        if enabled {
            book.ejected = ejected;
        }
        if enabled {
            book.handle(&ScopeEvent::PlanChanged(PlanStepView::of(plan)), at);
        }
        book
    }

    /// The step an open scope was linked to, found again after a restore by exact title:
    /// `None` when no step has that title, and the material is then [`UNSCOPED`].
    pub(crate) fn relink(title: &str, plan: &PlanIds) -> Option<StepId> {
        plan.id_of(title)
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// From here on no scope opens, so nothing tagged now can ever leave: a knowledge agent
    /// loading the corpus it is kept for. Task scopes stay on for it otherwise.
    pub(crate) fn keep_corpus(&mut self) {
        self.corpus = true;
    }

    /// Whether this book keeps a corpus whole ([`ScopeBook::keep_corpus`]).
    pub(crate) fn keeps_corpus(&self) -> bool {
        self.corpus
    }

    pub(crate) fn scopes(&self) -> &[Scope] {
        &self.scopes
    }

    pub(crate) fn scope(&self, id: ScopeId) -> Option<&Scope> {
        self.scopes.iter().find(|scope| scope.id == id)
    }

    /// The open scopes, outermost first.
    pub(crate) fn open_scopes(&self) -> Vec<Scope> {
        self.scopes
            .iter()
            .filter(|scope| scope.is_open())
            .cloned()
            .collect()
    }

    /// The innermost open scope: where new material goes.
    pub(crate) fn current(&self) -> ScopeId {
        if !self.enabled {
            return UNSCOPED;
        }
        self.scopes
            .iter()
            .rev()
            .find(|scope| scope.is_open())
            .map_or(UNSCOPED, |scope| scope.id)
    }

    /// Reads `event` with every policy and applies what they find; `at` is the conversation's
    /// length now. Returns what changed.
    pub(crate) fn handle(&mut self, event: &ScopeEvent, at: usize) -> Vec<ScopeChange> {
        if !self.enabled || self.corpus {
            return Vec::new();
        }
        let open = self.open_scopes();
        let mut boundaries = Vec::new();
        for policy in &self.policies {
            boundaries.extend(policy.boundaries(event, &open));
        }
        // Closes first, so a scope that ends and one that begins at the same event do not
        // count as nested.
        let mut changes = Vec::new();
        for boundary in &boundaries {
            if let Boundary::Close { scope } = boundary {
                changes.extend(self.close(*scope, at).into_iter().map(ScopeChange::Closed));
            }
        }
        for boundary in boundaries {
            match boundary {
                Boundary::Open { kind, title } => {
                    if let Some(id) = self.open(kind, title, at) {
                        changes.push(ScopeChange::Opened(id));
                    }
                }
                Boundary::Instant { kind, title } => {
                    if let Some(id) = self.open(kind, title, at) {
                        self.close(id, at);
                        changes.push(ScopeChange::Opened(id));
                        changes.push(ScopeChange::Closed(id));
                    }
                }
                Boundary::Close { .. } => {}
            }
        }
        changes
    }

    fn open(&mut self, kind: ScopeKind, title: String, at: usize) -> Option<ScopeId> {
        if self.scopes.len() >= MAX_SCOPES || self.open_scopes().len() >= MAX_DEPTH {
            return None;
        }
        let parent = Some(self.current()).filter(|id| *id != UNSCOPED);
        // A floor at the top of the range means the ids ran out: no scope opens.
        let id = self.last_id.checked_add(1)?;
        self.last_id = id;
        self.scopes.push(Scope {
            id,
            kind,
            title,
            opened_at_message: at,
            closed_at_message: None,
            state: ScopeState::Open,
            parent,
        });
        Some(id)
    }

    /// Closes `id` and any scope inside it at `at`; the ids closed, inner scopes first (none
    /// when `id` was not open).
    fn close(&mut self, id: ScopeId, at: usize) -> Vec<ScopeId> {
        let Some(found) = self.scopes.iter().position(|scope| scope.id == id) else {
            return Vec::new();
        };
        if !self.scopes[found].is_open() {
            return Vec::new();
        }
        let inner: Vec<ScopeId> = self
            .scopes
            .iter()
            .filter(|scope| scope.is_open() && scope.parent == Some(id))
            .map(|scope| scope.id)
            .collect();
        let mut closed: Vec<ScopeId> = inner
            .into_iter()
            .flat_map(|inner| self.close(inner, at))
            .collect();
        let pinned = self.is_pinned(id);
        let scope = &mut self.scopes[found];
        scope.state = if pinned {
            ScopeState::Pinned
        } else {
            ScopeState::Closed
        };
        scope.closed_at_message = Some(at);
        closed.push(id);
        closed
    }

    /// Tags the message at `index` with the innermost open scope. Nothing is tagged when the
    /// book is off or no scope is open.
    pub(crate) fn tag(&mut self, index: usize) {
        let id = self.current();
        if id != UNSCOPED {
            self.scope_of.insert(index, id);
        }
    }

    /// Tags one part of the message at `index`.
    pub(crate) fn tag_part(&mut self, index: usize, part: usize) {
        let id = self.current();
        if id != UNSCOPED {
            self.part_scope.insert((index, part), id);
        }
    }

    /// Tags the message at `index` with `id` (a subagent's report belongs to its own scope,
    /// which closed at once).
    pub(crate) fn tag_with(&mut self, index: usize, id: ScopeId) {
        if self.enabled && self.scope(id).is_some() {
            self.scope_of.insert(index, id);
        }
    }

    /// The scope of the message at `index`.
    pub(crate) fn scope_of(&self, index: usize) -> ScopeId {
        self.scope_of.get(&index).copied().unwrap_or(UNSCOPED)
    }

    /// The scope of one part of the message at `index`; the message's own when the part has none.
    pub(crate) fn part_scope(&self, index: usize, part: usize) -> ScopeId {
        self.part_scope
            .get(&(index, part))
            .copied()
            .unwrap_or_else(|| self.scope_of(index))
    }

    /// Forgets the tags of messages at or after `from` (the conversation was cut back).
    pub(crate) fn truncate(&mut self, from: usize) {
        self.scope_of.retain(|index, _| *index < from);
        self.part_scope.retain(|(index, _), _| *index < from);
    }

    /// The largest scope id given: a store scan raises the floor of a restored book from here.
    pub(crate) fn last_id(&self) -> ScopeId {
        self.last_id
    }

    /// The messages tagged with `id`, in order.
    pub(crate) fn tagged(&self, id: ScopeId) -> Vec<usize> {
        let mut tagged: Vec<usize> = self
            .scope_of
            .iter()
            .filter(|(_, scope)| **scope == id)
            .map(|(index, _)| *index)
            .collect();
        tagged.sort_unstable();
        tagged
    }

    pub(crate) fn set_state(&mut self, id: ScopeId, state: ScopeState) {
        if let Some(scope) = self.scopes.iter_mut().find(|scope| scope.id == id) {
            scope.state = state;
            if state == ScopeState::Ejected {
                self.ejected.insert(id);
            }
        }
    }

    /// The scopes ejected, by this book or (restored) as the store holds them.
    pub(crate) fn ejected(&self) -> &BTreeSet<ScopeId> {
        &self.ejected
    }

    /// Records that scope `id` was stored with `fingerprint` (an ejection, or one the journal
    /// names). Every fingerprint is kept, so a second scope given the same id is known.
    pub(crate) fn record_fingerprint(&mut self, id: ScopeId, fingerprint: &str) {
        if self.enabled && id != UNSCOPED && !fingerprint.is_empty() {
            self.fingerprints
                .entry(id)
                .or_default()
                .insert(fingerprint.to_string());
        }
    }

    /// Every fingerprint scope `id` was recorded with; empty when none was.
    pub(crate) fn fingerprints(&self, id: ScopeId) -> BTreeSet<String> {
        self.fingerprints.get(&id).cloned().unwrap_or_default()
    }

    /// Takes up what the user pinned: a closed scope that is pinned (or sits in a pinned one) is
    /// kept, and one that no longer is may go again.
    pub(crate) fn set_pins(&mut self, pins: Pins) {
        if !self.enabled {
            return;
        }
        self.pins = pins;
        let states: Vec<ScopeState> = self
            .scopes
            .iter()
            .map(|scope| match scope.state {
                ScopeState::Closed | ScopeState::Pinned if self.is_pinned(scope.id) => {
                    ScopeState::Pinned
                }
                ScopeState::Pinned => ScopeState::Closed,
                state => state,
            })
            .collect();
        for (scope, state) in self.scopes.iter_mut().zip(states) {
            scope.state = state;
        }
    }

    /// What the user pinned, as [`Self::set_pins`] last took it up.
    pub(crate) fn pins(&self) -> &Pins {
        &self.pins
    }

    /// Whether the user pinned scope `id` or the scope it sits in.
    pub(crate) fn is_pinned(&self, id: ScopeId) -> bool {
        self.pins.scopes.contains_key(&id)
            || self
                .scope(id)
                .and_then(|scope| scope.parent)
                .is_some_and(|parent| self.pins.scopes.contains_key(&parent))
    }

    /// Whether the user pinned the result of call `call`: by its id, or with its scope.
    pub(crate) fn is_pinned_call(&self, call: &str) -> bool {
        self.pins.results.contains(call)
            || self.pins.scopes.values().any(|calls| calls.contains(call))
    }

    /// Finds the scopes an unfinished step of `plan` depends on, which stay in the conversation
    /// until that step finishes or drops the dependency. Returns the titles of the scopes let go
    /// because their step is no longer in the plan (retitled or removed), for the user to be told.
    pub(crate) fn follow_plan(&mut self, plan: &PlanIds) -> Vec<String> {
        if !self.enabled {
            return Vec::new();
        }
        let wanted: BTreeSet<StepId> = plan
            .steps()
            .iter()
            .filter(|step| !matches!(step.status, StepStatus::Done | StepStatus::Skipped))
            .flat_map(|step| step.depends_on.iter().copied())
            .collect();
        let needed: BTreeMap<ScopeId, StepId> = self
            .scopes
            .iter()
            .filter(|scope| scope.state != ScopeState::Ejected)
            .filter_map(|scope| match scope.kind {
                ScopeKind::PlanStep { step_id } if wanted.contains(&step_id) => {
                    Some((scope.id, step_id))
                }
                _ => None,
            })
            .collect();
        let before = std::mem::replace(&mut self.needed, needed);
        before
            .into_iter()
            .filter(|(id, step)| !self.needed.contains_key(id) && plan.step(*step).is_none())
            .filter_map(|(id, _)| self.scope(id).map(|scope| scope.title.clone()))
            .collect()
    }

    /// Whether an unfinished step of the plan depends on the step of scope `id`, or of the scope
    /// it sits in: what a task or a subagent found inside a step is that step's result too.
    pub(crate) fn is_needed(&self, id: ScopeId) -> bool {
        self.needed.contains_key(&id)
            || self
                .scope(id)
                .and_then(|scope| scope.parent)
                .is_some_and(|parent| self.needed.contains_key(&parent))
    }

    /// Whether scope `id` is over: closed, and neither pinned nor needed by the plan.
    pub(crate) fn is_over(&self, id: ScopeId) -> bool {
        !self.is_needed(id)
            && self.scope(id).is_some_and(|scope| {
                matches!(scope.state, ScopeState::Closed | ScopeState::Ejected)
            })
    }

    /// Keeps closed scope `id` from being ejected: until the conversation is `until` messages
    /// long (a failed summary is tried again once it has grown), or for good with `None`.
    pub(crate) fn hold(&mut self, id: ScopeId, until: Option<usize>) {
        self.held.insert(id, until);
    }

    /// Whether `id` is held back while the conversation is `len` messages long.
    pub(crate) fn is_held(&self, id: ScopeId, len: usize) -> bool {
        match self.held.get(&id) {
            None => false,
            Some(None) => true,
            Some(Some(until)) => len < *until,
        }
    }

    /// Moves the tags after a compaction replaced `messages[1..cut]` with a summary
    /// ([`crate::compact::rebuild`]): a message kept moves down to its new index, and one that
    /// was summarised loses its tag (it is gone). `merged`: the summary went into the first
    /// kept message, `messages[cut]`, which is the user's and so carries no tag of its own; its
    /// parts' tags are dropped, since the summary's parts now come before them. `kept`: the
    /// results kept out of the summarised part ([`crate::compact::rebuild_keeping`]), which keep
    /// their tags. A scope that straddles the cut keeps the tags of what is left of it.
    pub(crate) fn rebuilt(&mut self, cut: usize, merged: bool, kept: &Kept) {
        // The first message copied as it was, and where it lands (after the system prompt, the
        // summary's message and the results kept).
        let first = if merged { cut + 1 } else { cut };
        let added = kept.added;
        let moved = move |index: usize| index.checked_sub(first).map(|offset| offset + 2 + added);
        self.scope_of = std::mem::take(&mut self.scope_of)
            .into_iter()
            .filter_map(|(index, id)| {
                kept.moved
                    .get(&index)
                    .copied()
                    .or_else(|| moved(index))
                    .map(|index| (index, id))
            })
            .collect();
        self.part_scope = std::mem::take(&mut self.part_scope)
            .into_iter()
            .filter_map(|((index, part), id)| moved(index).map(|index| ((index, part), id)))
            .collect();
        // Positions are conversation lengths: one in the summarised part is now the summary.
        let length = move |at: usize| moved(at).unwrap_or(2);
        for scope in &mut self.scopes {
            scope.opened_at_message = length(scope.opened_at_message);
            scope.closed_at_message = scope.closed_at_message.map(length);
        }
        for until in self.held.values_mut().flatten() {
            *until = length(*until);
        }
    }

    /// Moves the tags after messages were removed or put in: `moved` says where each old
    /// message went, `None` when it is gone.
    pub(crate) fn removed(&mut self, moved: &[Option<usize>]) {
        let at = |index: usize| moved.get(index).copied().flatten();
        self.scope_of = std::mem::take(&mut self.scope_of)
            .into_iter()
            .filter_map(|(index, id)| at(index).map(|index| (index, id)))
            .collect();
        self.part_scope = std::mem::take(&mut self.part_scope)
            .into_iter()
            .filter_map(|((index, part), id)| at(index).map(|index| ((index, part), id)))
            .collect();
        // Positions are conversation lengths: after the last message kept before them.
        let length = |len: usize| {
            moved[..len.min(moved.len())]
                .iter()
                .rev()
                .find_map(|new| *new)
                .map_or(0, |new| new + 1)
        };
        for scope in &mut self.scopes {
            scope.opened_at_message = length(scope.opened_at_message);
            scope.closed_at_message = scope.closed_at_message.map(length);
        }
        for until in self.held.values_mut().flatten() {
            *until = length(*until);
        }
    }

    /// Adds a line to the scope index (the newest [`scope_eject::MAX_INDEX`] are kept).
    pub(crate) fn record_index(&mut self, line: IndexLine) {
        if self.enabled {
            scope_eject::record(&mut self.index, line);
        }
    }

    /// The scope index, oldest first.
    pub(crate) fn index(&self) -> &[IndexLine] {
        &self.index
    }

    /// The scope index a restored conversation holds.
    pub(crate) fn set_index(&mut self, lines: Vec<IndexLine>) {
        if self.enabled {
            self.index = lines;
        }
    }
}

#[cfg(test)]
mod tests {
    use imperium_protocol::session::{Plan, PlanStep};

    use super::*;

    #[test]
    fn a_book_keeping_a_corpus_stays_on_and_tags_nothing() {
        let mut book = ScopeBook::new(true, default_policies());
        book.keep_corpus();
        assert!(book.enabled());
        let mut ids = PlanIds::default();
        let event = changed(&mut ids, &[("load", StepStatus::InProgress)]);
        book.handle(&event, 0);
        assert!(book.scopes().is_empty());
        book.tag(3);
        assert_eq!(book.scope_of(3), UNSCOPED);
    }

    fn plan(steps: &[(&str, StepStatus)]) -> Plan {
        Plan {
            goal: "g".into(),
            steps: steps
                .iter()
                .map(|(title, status)| PlanStep {
                    title: (*title).into(),
                    status: *status,
                    depends_on: Vec::new(),
                    owner: None,
                    acceptance: None,
                })
                .collect(),
            assumptions: Vec::new(),
            open_questions: Vec::new(),
        }
    }

    /// A scripted conversation: each plan update, then the tool results that follow it.
    fn changed(ids: &mut PlanIds, steps: &[(&str, StepStatus)]) -> ScopeEvent {
        ids.ingest(&plan(steps));
        ScopeEvent::PlanChanged(PlanStepView::of(ids))
    }

    #[test]
    fn a_plan_step_scope_opens_in_progress_and_closes_done() {
        let mut ids = PlanIds::default();
        let mut book = ScopeBook::new(true, default_policies());
        // message 0 is the user's; the plan call and result are 1 and 2.
        let event = changed(
            &mut ids,
            &[
                ("read", StepStatus::InProgress),
                ("write", StepStatus::Pending),
            ],
        );
        let changes = book.handle(&event, 3);
        assert_eq!(changes, vec![ScopeChange::Opened(1)]);
        book.tag(3); // a tool result of "read"
        book.tag(4);
        let event = changed(
            &mut ids,
            &[
                ("read", StepStatus::Done),
                ("write", StepStatus::InProgress),
            ],
        );
        let changes = book.handle(&event, 6);
        assert_eq!(
            changes,
            vec![ScopeChange::Closed(1), ScopeChange::Opened(2)]
        );
        book.tag(7);
        assert_eq!(
            (
                book.scope_of(3),
                book.scope_of(4),
                book.scope_of(5),
                book.scope_of(7)
            ),
            (1, 1, UNSCOPED, 2)
        );
        let first = book.scope(1).unwrap();
        assert_eq!(first.state, ScopeState::Closed);
        assert_eq!(first.closed_at_message, Some(6));
        assert_eq!(first.title, "read");
        assert_eq!(book.current(), 2);
    }

    #[test]
    fn a_skipped_step_closes_and_a_retitle_while_in_progress_swaps_the_scope() {
        let mut ids = PlanIds::default();
        let mut book = ScopeBook::new(true, default_policies());
        let event = changed(&mut ids, &[("a", StepStatus::InProgress)]);
        book.handle(&event, 1);
        let event = changed(&mut ids, &[("a renamed", StepStatus::InProgress)]);
        let changes = book.handle(&event, 4);
        assert_eq!(
            changes,
            vec![ScopeChange::Closed(1), ScopeChange::Opened(2)]
        );
        assert_eq!(book.scope(2).unwrap().title, "a renamed");
        let event = changed(&mut ids, &[("a renamed", StepStatus::Skipped)]);
        assert_eq!(book.handle(&event, 6), vec![ScopeChange::Closed(2)]);
        assert_eq!(book.current(), UNSCOPED);
        // The same plan again changes nothing.
        let again = changed(&mut ids, &[("a renamed", StepStatus::Skipped)]);
        assert!(book.handle(&again, 7).is_empty());
    }

    #[test]
    fn a_step_in_progress_twice_keeps_its_one_scope() {
        let mut ids = PlanIds::default();
        let mut book = ScopeBook::new(true, default_policies());
        let event = changed(&mut ids, &[("a", StepStatus::InProgress)]);
        book.handle(&event, 1);
        let event = changed(
            &mut ids,
            &[("a", StepStatus::InProgress), ("b", StepStatus::Pending)],
        );
        assert!(book.handle(&event, 3).is_empty());
        assert_eq!(book.scopes().len(), 1);
    }

    #[test]
    fn a_finished_subagent_leaves_a_closed_scope_holding_its_report() {
        let mut book = ScopeBook::new(true, default_policies());
        let changes = book.handle(
            &ScopeEvent::SubagentFinished {
                task_id: "t-9".into(),
                title: "survey the tests".into(),
            },
            5,
        );
        assert_eq!(
            changes,
            vec![ScopeChange::Opened(1), ScopeChange::Closed(1)]
        );
        book.tag_with(5, 1);
        assert_eq!(book.scope_of(5), 1);
        let scope = book.scope(1).unwrap();
        assert_eq!(scope.state, ScopeState::Closed);
        assert_eq!(
            scope.kind,
            ScopeKind::Subagent {
                task_id: "t-9".into()
            }
        );
        // Later material is not in it.
        book.tag(6);
        assert_eq!(book.scope_of(6), UNSCOPED);
    }

    #[test]
    fn begin_and_end_task_bound_an_explicit_scope() {
        let mut book = ScopeBook::new(true, default_policies());
        // end_task with nothing open does nothing.
        assert!(book.handle(&ScopeEvent::EndTask, 1).is_empty());
        book.handle(
            &ScopeEvent::BeginTask {
                title: "fix it".into(),
            },
            2,
        );
        book.tag(3);
        book.tag_part(4, 1);
        assert_eq!(book.part_scope(4, 1), 1);
        assert_eq!(book.part_scope(4, 0), UNSCOPED);
        assert_eq!(
            book.handle(&ScopeEvent::EndTask, 5),
            vec![ScopeChange::Closed(1)]
        );
        book.tag(6);
        assert_eq!((book.scope_of(3), book.scope_of(6)), (1, UNSCOPED));
        assert!(book.handle(&ScopeEvent::EndTask, 7).is_empty());
    }

    #[test]
    fn a_turn_scope_replaces_the_one_before_it() {
        let mut book = ScopeBook::new(true, vec![Box::new(TurnPolicy)]);
        book.handle(
            &ScopeEvent::UserTurn {
                title: "one".into(),
            },
            0,
        );
        book.tag(1);
        let changes = book.handle(
            &ScopeEvent::UserTurn {
                title: "two".into(),
            },
            3,
        );
        assert_eq!(
            changes,
            vec![ScopeChange::Closed(1), ScopeChange::Opened(2)]
        );
        book.tag(4);
        assert_eq!((book.scope_of(1), book.scope_of(4)), (1, 2));
        // Turns do not nest, and the default set does not hold the policy.
        assert_eq!(book.open_scopes().len(), 1);
        let mut default = ScopeBook::new(true, default_policies());
        assert!(
            default
                .handle(&ScopeEvent::UserTurn { title: "x".into() }, 0)
                .is_empty()
        );
    }

    #[test]
    fn scopes_nest_one_level_and_material_goes_to_the_innermost() {
        let mut ids = PlanIds::default();
        let mut book = ScopeBook::new(true, default_policies());
        book.handle(
            &ScopeEvent::BeginTask {
                title: "outer".into(),
            },
            0,
        );
        let event = changed(&mut ids, &[("inner", StepStatus::InProgress)]);
        book.handle(&event, 2);
        assert_eq!(book.scope(2).unwrap().parent, Some(1));
        book.tag(3);
        assert_eq!(book.scope_of(3), 2);
        // A third level is refused: the material stays in the innermost scope.
        book.handle(
            &ScopeEvent::BeginTask {
                title: "too deep".into(),
            },
            4,
        );
        assert_eq!(book.scopes().len(), 2);
        // Closing the outer scope closes the inner one.
        let changes = book.handle(&ScopeEvent::EndTask, 6);
        assert_eq!(
            changes,
            vec![ScopeChange::Closed(2), ScopeChange::Closed(1)]
        );
        assert_eq!(book.scope(2).unwrap().state, ScopeState::Closed);
        assert_eq!(book.current(), UNSCOPED);
    }

    #[test]
    fn ids_are_not_reused_and_a_session_opens_a_bounded_number() {
        let mut book = ScopeBook::new(true, default_policies());
        for n in 0..MAX_SCOPES + 5 {
            book.handle(
                &ScopeEvent::BeginTask {
                    title: format!("t{n}"),
                },
                n,
            );
            book.handle(&ScopeEvent::EndTask, n);
        }
        assert_eq!(book.scopes().len(), MAX_SCOPES);
        let ids: Vec<ScopeId> = book.scopes().iter().map(|scope| scope.id).collect();
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(book.last_id(), MAX_SCOPES as ScopeId);
    }

    #[test]
    fn a_book_that_is_off_ignores_everything() {
        let mut ids = PlanIds::default();
        let mut book = ScopeBook::new(false, default_policies());
        let event = changed(&mut ids, &[("a", StepStatus::InProgress)]);
        assert!(book.handle(&event, 1).is_empty());
        book.handle(&ScopeEvent::BeginTask { title: "x".into() }, 2);
        book.tag(3);
        book.tag_part(3, 0);
        book.tag_with(3, 1);
        assert!(book.scopes().is_empty());
        assert_eq!(
            (book.scope_of(3), book.part_scope(3, 0), book.current()),
            (0, 0, 0)
        );
        assert!(!book.enabled());
    }

    #[test]
    fn truncating_forgets_the_tags_after_the_cut() {
        let mut book = ScopeBook::new(true, default_policies());
        book.handle(&ScopeEvent::BeginTask { title: "t".into() }, 0);
        book.tag(1);
        book.tag(5);
        book.tag_part(6, 0);
        book.truncate(4);
        assert_eq!(
            (book.scope_of(1), book.scope_of(5), book.part_scope(6, 0)),
            (1, 0, 0)
        );
    }

    #[test]
    fn a_floor_at_the_top_of_the_range_opens_no_scope_and_never_wraps() {
        let mut ids = PlanIds::default();
        ids.ingest(&plan(&[("a", StepStatus::InProgress)]));
        let mut book = ScopeBook::restore(
            true,
            default_policies(),
            &ids,
            ScopeId::MAX,
            BTreeSet::new(),
            3,
        );
        assert!(book.scopes().is_empty());
        assert!(
            book.handle(&ScopeEvent::BeginTask { title: "t".into() }, 4)
                .is_empty()
        );
        assert_eq!((book.current(), book.last_id()), (UNSCOPED, ScopeId::MAX));
    }

    #[test]
    fn a_restore_with_no_store_starts_a_new_scope_above_every_known_id() {
        let mut ids = PlanIds::default();
        ids.ingest(&plan(&[
            ("a", StepStatus::Done),
            ("b", StepStatus::InProgress),
        ]));
        let book = ScopeBook::restore(true, default_policies(), &ids, 41, BTreeSet::new(), 12);
        let scope = &book.scopes()[0];
        assert_eq!(book.scopes().len(), 1);
        assert_eq!(scope.id, 42);
        assert_eq!(scope.title, "b");
        assert_eq!(scope.opened_at_message, 12);
        // Nothing from before the restore is tagged: it is Unscoped.
        assert_eq!(book.scope_of(3), UNSCOPED);
        // No step in progress: no scope.
        let mut idle = PlanIds::default();
        idle.ingest(&plan(&[("a", StepStatus::Done)]));
        assert!(
            ScopeBook::restore(true, default_policies(), &idle, 0, BTreeSet::new(), 4)
                .scopes()
                .is_empty()
        );
        // A restored book that is off holds nothing.
        assert!(
            ScopeBook::restore(false, default_policies(), &ids, 0, BTreeSet::new(), 4)
                .scopes()
                .is_empty()
        );
    }

    #[test]
    fn a_compaction_moves_the_tags_of_what_it_keeps_and_drops_the_rest() {
        let mut book = ScopeBook::new(true, default_policies());
        book.handle(&ScopeEvent::BeginTask { title: "t".into() }, 3);
        // 4 and 6 are summarised away; 9 and 10 are kept. The scope straddles the cut.
        for index in [4, 6, 9, 10] {
            book.tag(index);
        }
        book.tag_part(8, 1);
        book.hold(1, Some(12));
        // The summary went into message 8 (a user message), so 9 is now 2.
        book.rebuilt(8, true, &Kept::default());
        assert_eq!(book.tagged(1), [2, 3]);
        assert_eq!(book.part_scope(1, 1), UNSCOPED);
        assert_eq!(book.scope(1).unwrap().opened_at_message, 2);
        assert!(book.is_held(1, 4) && !book.is_held(1, 5));
        // Without a merge, the first kept message is 2.
        let mut book = ScopeBook::new(true, default_policies());
        book.handle(&ScopeEvent::BeginTask { title: "t".into() }, 1);
        book.tag(5);
        book.tag_part(5, 0);
        book.rebuilt(5, false, &Kept::default());
        assert_eq!((book.tagged(1), book.part_scope(2, 0)), (vec![2], 1));
        assert!(!book.is_held(1, 0));
        book.hold(1, None);
        assert!(book.is_held(1, 1_000));
    }

    #[test]
    fn a_kept_result_keeps_its_tag_through_a_compaction() {
        let mut book = ScopeBook::new(true, default_policies());
        book.handle(&ScopeEvent::BeginTask { title: "t".into() }, 1);
        for index in [3, 5, 9] {
            book.tag(index);
        }
        // Message 5 was kept, with its call before it: summary 1, call 2, result 3, then 8 on.
        let kept = Kept {
            moved: HashMap::from([(5, 3)]),
            added: 2,
        };
        book.rebuilt(8, false, &kept);
        assert_eq!(book.tagged(1), [3, 5]);
    }

    /// A plan whose third step depends on the first, with the first's status.
    fn dependent(first: &str, status: StepStatus, third: StepStatus, on: &str) -> Plan {
        let mut plan = plan(&[
            (first, status),
            ("think", StepStatus::Pending),
            ("report", third),
        ]);
        plan.steps[2].depends_on = vec![on.into()];
        plan
    }

    fn follow(book: &mut ScopeBook, ids: &mut PlanIds, plan: &Plan) -> Vec<String> {
        ids.ingest(plan);
        book.handle(&ScopeEvent::PlanChanged(PlanStepView::of(ids)), 1);
        book.follow_plan(ids)
    }

    #[test]
    fn a_step_another_unfinished_step_depends_on_is_kept_until_that_step_ends() {
        use StepStatus::{Done, InProgress, Pending};
        let mut ids = PlanIds::default();
        let mut book = ScopeBook::new(true, default_policies());
        follow(
            &mut book,
            &mut ids,
            &dependent("read", InProgress, Pending, "read"),
        );
        assert!(
            follow(
                &mut book,
                &mut ids,
                &dependent("read", Done, Pending, "read")
            )
            .is_empty()
        );
        assert_eq!(book.scope(1).unwrap().state, ScopeState::Closed);
        assert!(book.is_needed(1) && !book.is_over(1));
        // Still needed while the dependent step runs, and let go without a word when it is done.
        follow(
            &mut book,
            &mut ids,
            &dependent("read", Done, InProgress, "read"),
        );
        assert!(book.is_needed(1));
        assert!(follow(&mut book, &mut ids, &dependent("read", Done, Done, "read")).is_empty());
        assert!(!book.is_needed(1) && book.is_over(1));
    }

    #[test]
    fn a_task_and_a_subagents_report_inside_a_needed_step_are_kept_with_it() {
        use StepStatus::{Done, InProgress, Pending};
        // The step's scope is 1, the task's 2 and the report's 3.
        let with_nested = |on: &str| {
            let mut ids = PlanIds::default();
            let mut book = ScopeBook::new(true, default_policies());
            follow(
                &mut book,
                &mut ids,
                &dependent("read", InProgress, Pending, on),
            );
            let task = ScopeEvent::BeginTask {
                title: "look".into(),
            };
            book.handle(&task, 1);
            book.handle(&ScopeEvent::EndTask, 2);
            let report = ScopeEvent::SubagentFinished {
                task_id: "t1".into(),
                title: "subagent t1".into(),
            };
            book.handle(&report, 3);
            for id in [2, 3] {
                let scope = book.scope(id).unwrap();
                assert_eq!(
                    (scope.parent, scope.state),
                    (Some(1), ScopeState::Closed),
                    "{id}"
                );
            }
            (ids, book)
        };
        let (mut ids, mut book) = with_nested("read");
        // Kept while the step itself runs, and once it is done.
        for status in [InProgress, Done] {
            follow(
                &mut book,
                &mut ids,
                &dependent("read", status, Pending, "read"),
            );
            for id in [2, 3] {
                assert!(book.is_needed(id) && !book.is_over(id), "{id}");
            }
        }
        follow(&mut book, &mut ids, &dependent("read", Done, Done, "read"));
        for id in [2, 3] {
            assert!(!book.is_needed(id) && book.is_over(id), "{id}");
        }
        // Inside a step nothing depends on, they go as before.
        let (_, book) = with_nested("think");
        for id in [2, 3] {
            assert!(!book.is_needed(id) && book.is_over(id), "{id}");
        }
    }

    #[test]
    fn a_retitled_step_is_a_new_step_and_lets_the_old_scope_go_with_a_notice() {
        use StepStatus::{Done, InProgress, Pending};
        let mut ids = PlanIds::default();
        let mut book = ScopeBook::new(true, default_policies());
        follow(
            &mut book,
            &mut ids,
            &dependent("read", InProgress, Pending, "read"),
        );
        follow(
            &mut book,
            &mut ids,
            &dependent("read", Done, Pending, "read"),
        );
        assert!(book.is_needed(1));
        // The dependency names the new title, which is another step.
        let released = follow(
            &mut book,
            &mut ids,
            &dependent("read it all", Done, Pending, "read it all"),
        );
        assert_eq!(released, ["read"]);
        assert!(!book.is_needed(1));
        // Told once.
        let again = dependent("read it all", Done, Pending, "read it all");
        assert!(follow(&mut book, &mut ids, &again).is_empty());
    }

    #[test]
    fn a_pinned_scope_closes_pinned_and_may_go_once_unpinned() {
        let pins = |scopes: &[ScopeId]| Pins {
            scopes: scopes.iter().map(|id| (*id, BTreeSet::new())).collect(),
            results: BTreeSet::from(["call-9".to_string()]),
        };
        let mut book = ScopeBook::new(true, default_policies());
        book.handle(&ScopeEvent::BeginTask { title: "t".into() }, 0);
        // Pinned while it is open; a step inside it is kept with it.
        book.set_pins(pins(&[1]));
        let mut ids = PlanIds::default();
        let event = changed(&mut ids, &[("inner", StepStatus::InProgress)]);
        book.handle(&event, 1);
        assert_eq!(book.scope(1).unwrap().state, ScopeState::Open);
        book.handle(&ScopeEvent::EndTask, 2);
        for id in [1, 2] {
            assert_eq!(book.scope(id).unwrap().state, ScopeState::Pinned, "{id}");
            assert!(!book.is_over(id));
        }
        assert!(book.is_pinned_call("call-9") && !book.is_pinned_call("call-1"));
        book.set_pins(pins(&[]));
        assert_eq!(book.scope(1).unwrap().state, ScopeState::Closed);
        // A closed scope can be pinned too; one that left already stays out.
        book.set_state(2, ScopeState::Ejected);
        book.set_pins(pins(&[1, 2]));
        assert_eq!(book.scope(1).unwrap().state, ScopeState::Pinned);
        assert_eq!(book.scope(2).unwrap().state, ScopeState::Ejected);
        // A book that is off takes up nothing.
        let mut off = ScopeBook::new(false, default_policies());
        off.set_pins(pins(&[1]));
        assert!(!off.is_pinned(1) && !off.is_pinned_call("call-9"));
    }

    #[test]
    fn an_open_scope_is_relinked_by_exact_title_or_falls_back_to_unscoped() {
        let mut ids = PlanIds::default();
        ids.ingest(&plan(&[("read the file", StepStatus::InProgress)]));
        assert_eq!(
            ScopeBook::relink("read the file", &ids),
            Some(ids.steps()[0].id)
        );
        assert_eq!(ScopeBook::relink("Read the file", &ids), None);
        assert_eq!(ScopeBook::relink("something else", &ids), None);
    }
}
