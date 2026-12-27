//! The agent's side of task scopes: reading `update_plan` and subagent reports into the scope
//! book, tagging what the conversation takes in, and finding what must stay in it: what the user
//! pinned and what an unfinished plan step needs. With `harness.task_scope` off the book is
//! disabled and every method here returns at once.

use std::collections::BTreeSet;

use imperium_api::{ChatMessage, ToolCall};
use imperium_protocol::session::{Plan, SessionEvent};

use super::Agent;
use crate::breakdown::Category;
use crate::plan::PlanIds;
use crate::scope::{self, PlanStepView, ScopeBook, ScopeChange, ScopeEvent, ScopeId, ScopeKind};
use crate::scope_eject::clean_line;
use crate::session::lock;

/// The tool results that stay in the conversation, by message index.
#[derive(Debug, Default)]
pub(super) struct Held {
    /// What the user pinned.
    pub(super) pinned: BTreeSet<usize>,
    /// What an unfinished plan step needs, beside those.
    pub(super) needed: BTreeSet<usize>,
}

impl Agent {
    /// The plan a tool call set, when it was an `update_plan` call that worked.
    pub(super) fn plan_set_by(call: &ToolCall, output: &str) -> Option<Plan> {
        crate::plan::plan_from_result(call, output)
    }

    /// Records the tool result just pushed (the last message). A plan update moves the scopes
    /// (its own result belongs to no scope, like the plan itself); anything else is tagged with
    /// the scope that is open.
    pub(super) fn scope_tool_result(&mut self, plan: Option<Plan>) {
        if !self.scopes.enabled() {
            return;
        }
        let at = self.messages.len();
        let Some(plan) = plan else {
            self.scopes.tag(at - 1);
            return;
        };
        let ingested = self.plan_ids.ingest(&plan);
        for (step, dependency) in ingested.dropped {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "plan step \"{step}\" depends on \"{dependency}\", which is not a step: ignored"
                ),
            });
        }
        let event = ScopeEvent::PlanChanged(PlanStepView::of(&self.plan_ids));
        let changes = self.scopes.handle(&event, at);
        self.announce_scopes(&changes);
        for title in self.scopes.follow_plan(&self.plan_ids) {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "plan step \"{}\" is no longer in the plan (a retitled step is a new step), so \
                     its results are not kept any longer for the steps that depended on it",
                    crate::scope_eject::clean_line(&title, 120)
                ),
            });
        }
    }

    /// Takes up what the user pinned since the last look. The results a pinned scope holds are
    /// noted with the pin, so a restored conversation, which has lost its scopes, still knows
    /// them.
    pub(super) fn sync_pins(&mut self) {
        if !self.scopes.enabled() {
            return;
        }
        let store = self.scope_store();
        let mut pins = store.pins();
        let pinned: Vec<ScopeId> = pins.scopes.keys().copied().collect();
        for id in pinned {
            let calls = self.calls_of_scope(id);
            if pins
                .scopes
                .get(&id)
                .is_some_and(|known| calls.is_subset(known))
            {
                continue;
            }
            match store.note_pinned_calls(id, &calls) {
                Ok(noted) => pins = noted,
                Err(error) => {
                    tracing::warn!(%error, "the results of a pinned scope could not be noted");
                    // Kept for as long as this agent runs.
                    if let Some(known) = pins.scopes.get_mut(&id) {
                        known.extend(calls);
                    }
                }
            }
        }
        self.scopes.set_pins(pins);
    }

    /// The ids of the calls whose results scope `id`, or a scope inside it, still holds in the
    /// conversation.
    fn calls_of_scope(&self, id: ScopeId) -> BTreeSet<String> {
        self.scopes
            .scopes()
            .iter()
            .filter(|scope| scope.id == id || scope.parent == Some(id))
            .flat_map(|scope| self.scopes.tagged(scope.id))
            .filter_map(|index| self.held_call(index))
            .map(str::to_string)
            .collect()
    }

    /// The id of the call the result at `index` answers, when it is a result that can be kept:
    /// not one that already left the conversation, nor one that stays by itself (the plan, the
    /// state, a skill).
    fn held_call(&self, index: usize) -> Option<&str> {
        let Some(ChatMessage::Tool {
            tool_call_id,
            content,
        }) = self.messages.get(index)
        else {
            return None;
        };
        let gone =
            self.already_ejected(content) || content.starts_with(crate::compact::CLEARED_PREFIX);
        (!gone && crate::scope_eject::may_leave(&self.messages, index, tool_call_id))
            .then_some(tool_call_id.as_str())
    }

    /// Whether the user pinned the result at `index`, by itself or with its scope.
    pub(super) fn is_pinned_result(&self, index: usize) -> bool {
        self.held_call(index).is_some_and(|call| {
            self.scopes.is_pinned_call(call) || self.scopes.is_pinned(self.scopes.scope_of(index))
        })
    }

    /// The results that stay in the conversation. None with task scopes off.
    pub(super) fn held_results(&self) -> Held {
        let mut held = Held::default();
        if !self.scopes.enabled() {
            return held;
        }
        for index in 0..self.messages.len() {
            if self.is_pinned_result(index) {
                held.pinned.insert(index);
            } else if self.scopes.is_needed(self.scopes.scope_of(index))
                && self.held_call(index).is_some()
            {
                held.needed.insert(index);
            }
        }
        held
    }

    /// The results a compaction keeps as they are, within `room` tokens (`measured`: the tokens
    /// of each message), and the tokens they take: the pinned ones first, then what the plan
    /// needs, newest first in each. The user is told of what does not fit.
    pub(super) fn keep_through(&self, measured: &[u64], room: u64) -> (BTreeSet<usize>, u64) {
        let held = self.held_results();
        let mut keep = BTreeSet::new();
        let mut taken = 0u64;
        let mut left_out = 0usize;
        for index in held.pinned.iter().rev().chain(held.needed.iter().rev()) {
            // The call it answers comes along.
            let tokens = measured.get(*index).copied().unwrap_or(0)
                + crate::compact::MESSAGE_FORMATTING
                + crate::scope_eject::call_tokens(&self.messages, *index);
            if taken.saturating_add(tokens) > room {
                left_out += 1;
                continue;
            }
            taken += tokens;
            keep.insert(*index);
        }
        if left_out > 0 {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "{left_out} tool results that are pinned, or that a later plan step needs, do \
                     not fit beside the summary in this model's context window: they are kept \
                     only while they are among the most recent messages, and summarised otherwise"
                ),
            });
        }
        (keep, taken)
    }

    /// The workflow context in the messages before `cut` that a compaction carries
    /// ([`crate::compact::pinned_context`]); with task scopes on, without the references loaded
    /// for a piece of work that is over. A result that holds a required reference is never one of
    /// those: the gate counts it as loaded, so only the fit to the window may leave it out.
    pub(super) fn carried_context(&self, cut: usize) -> String {
        if !self.scopes.enabled() {
            return crate::compact::pinned_context(&self.messages, &self.spans, cut);
        }
        let required = lock(&self.required).clone();
        crate::compact::pinned_context_without(&self.messages, &self.spans, cut, &|index| {
            let (tool_call, content) = match self.messages.get(index) {
                Some(ChatMessage::Tool {
                    tool_call_id,
                    content,
                }) => (tool_call_id.as_str(), content.as_str()),
                _ => return false,
            };
            self.scopes.is_over(self.scopes.scope_of(index))
                && !self.scopes.is_pinned_call(tool_call)
                && !crate::compact::kept::holds_any(content, &required)
        })
    }

    /// Tags the parts of the user message at `index` that carry loaded context: manifests and
    /// recalled memories. The user's own text belongs to no scope.
    pub(super) fn scope_user_parts(&mut self, index: usize) {
        if !self.scopes.enabled() {
            return;
        }
        let parts: Vec<usize> = self
            .spans
            .get(&index)
            .map(|spans| {
                spans
                    .iter()
                    .enumerate()
                    .filter(|(_, (category, _))| {
                        matches!(category, Category::Manifest | Category::Memories)
                    })
                    .map(|(part, _)| part)
                    .collect()
            })
            .unwrap_or_default();
        for part in parts {
            self.scopes.tag_part(index, part);
        }
    }

    /// Tags every message from `first` on (instruction files loaded after a tool round).
    pub(super) fn scope_messages_from(&mut self, first: usize) {
        for index in first..self.messages.len() {
            self.scopes.tag(index);
        }
    }

    /// After `await_tasks` returned its reports as the last message: each subagent that
    /// finished gets a closed scope, and the message is tagged with the last of them.
    pub(super) fn scope_reports(&mut self) {
        let finished = std::mem::take(&mut self.finished_tasks);
        if !self.scopes.enabled() || finished.is_empty() {
            return;
        }
        let at = self.messages.len();
        let mut last: Option<ScopeId> = None;
        for task_id in finished {
            let title = format!("subagent {task_id}");
            let changes = self
                .scopes
                .handle(&ScopeEvent::SubagentFinished { task_id, title }, at);
            self.announce_scopes(&changes);
            if let Some(ScopeChange::Opened(id)) = changes.first() {
                last = Some(*id);
            }
        }
        if let Some(id) = last {
            self.scopes.tag_with(at - 1, id);
        }
    }

    /// Rebuilds the ids and scopes of a restored conversation. Scopes that were open are not
    /// brought back; a plan step in progress gets a new scope starting here, with an id above
    /// every id the book and this agent's store hold. The scopes the store holds as ejected are
    /// the book's ejected ones, and the scope index is read back from the conversation's index
    /// and summary blocks for those scopes only.
    pub(super) fn restore_scopes(&mut self) {
        let enabled = self.scopes.enabled();
        self.plan_ids = PlanIds::replay(&self.messages, self.plan_ids.max_id());
        let (floor, ejected) = if enabled {
            (
                self.scopes
                    .last_id()
                    .max(self.ejected_floor())
                    .max(self.scope_store().pins().max_known_scope())
                    .max(self.scope_journal_floor),
                self.scope_store().ejected_ids(),
            )
        } else {
            (self.scopes.last_id(), Default::default())
        };
        let index = if enabled {
            crate::scope_eject::index_from(&self.messages, &self.scope_agent(), &ejected)
        } else {
            Vec::new()
        };
        self.scopes = ScopeBook::restore(
            enabled,
            scope::default_policies(),
            &self.plan_ids,
            floor,
            ejected,
            self.messages.len(),
        );
        self.scopes.set_index(index);
        self.scopes.follow_plan(&self.plan_ids);
        self.sync_pins();
        self.raise_cull_floor();
    }

    /// Tells clients of the scopes that opened or closed. The events name the scope and say no
    /// more of it than its title.
    pub(super) fn announce_scopes(&self, changes: &[ScopeChange]) {
        for change in changes {
            let (ScopeChange::Opened(id) | ScopeChange::Closed(id)) = *change;
            let Some(scope) = self.scopes.scope(id) else {
                continue;
            };
            let name = crate::scope_store::ScopeRef::new(self.scope_agent(), id).to_string();
            if matches!(change, ScopeChange::Opened(_)) {
                self.emit(SessionEvent::ScopeOpened {
                    agent: self.id.clone(),
                    id: name.clone(),
                    title: clean_line(&scope.title, 120),
                    kind: match scope.kind {
                        ScopeKind::PlanStep { .. } => "plan_step",
                        ScopeKind::Subagent { .. } => "subagent",
                        ScopeKind::Explicit => "explicit",
                        ScopeKind::Turn => "turn",
                    }
                    .into(),
                });
                // A scope that opened and closed at once has no `Closed` change of its own.
                if scope.state == crate::scope::ScopeState::Open || changes.len() > 1 {
                    continue;
                }
            }
            self.emit(SessionEvent::ScopeClosed {
                id: name,
                ejected_tokens: 0,
                summary_tokens: 0,
            });
        }
    }
}
