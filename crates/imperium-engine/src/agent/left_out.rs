//! What an agent does about loaded reference text a compaction left out: it may be loaded again,
//! and what the workflow requires must be. What counts as loaded is the agent's own record, which is
//! kept with a stopped turn.

use serde::Serialize;

use super::*;
use crate::compact::kept;

/// What the workflow gate knows in the middle of a turn, kept with a stopped one: after a restart
/// the turn goes on without a new manifest, which would arm the gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GateRecord {
    /// What the turn's manifest requires, in its order.
    required: Vec<String>,
    /// The references that count as loaded.
    loaded: Vec<String>,
}

impl Agent {
    /// The references whose text the conversation holds now: what [`Self::give_up`] compares
    /// with once a compaction has rebuilt it.
    pub(super) fn references_in_view(&self) -> Vec<String> {
        let pinned = compact::pinned_context(&self.messages, &self.spans, self.messages.len());
        kept::held_references(&pinned)
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    /// After a compaction that left loaded reference text out: what it was may be loaded again,
    /// and a notice says so. A reference that is no longer in the conversation does not count as
    /// loaded, so the workflow gate asks again for a required one. `before` is what the
    /// conversation held until then: whatever of it is gone is reported, however it left.
    pub(super) fn give_up(&mut self, references: &kept::References, before: &[String]) {
        // The list of the other rules went with the messages, or may have.
        self.catalogue_given.store(false, Ordering::SeqCst);
        if references.dropped_skill {
            let loaded = lock(&self.shared.loaded_skills);
            lock(&self.skills_left_out).extend(
                loaded
                    .iter()
                    .filter(|(agent, _)| *agent == self.id)
                    .cloned(),
            );
        }
        if references.dropped_instructions {
            self.instructions = None;
        }
        // One loaded again since may still be among the kept messages.
        let pinned = compact::pinned_context(&self.messages, &self.spans, self.messages.len());
        let held = kept::held_references(&pinned);
        let mut gone: Vec<String> = Vec::new();
        for name in references.dropped_references.iter().chain(before) {
            if !held.contains(&name.as_str()) && !gone.contains(name) {
                gone.push(name.clone());
            }
        }
        self.demand_again(&gone);
        if !references.dropped.is_empty() {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "left {} loaded reference(s) out of the conversation to keep room for the task; \
                     the agent can load them again",
                    references.dropped.len()
                ),
            });
        }
    }

    /// A Ratio turn's request went out without these required references: the conversation it was
    /// made from had to be shortened. Nothing is said of the ones the gate asks for already.
    pub(super) fn rules_left_out(&self, references: &[String]) {
        let gone: Vec<String> = {
            let unloaded = lock(&self.unloaded);
            references
                .iter()
                .filter(|reference| !unloaded.contains(reference))
                .cloned()
                .collect()
        };
        self.demand_again(&gone);
    }

    /// Takes `references` off what is loaded, and says so when the workflow requires any of them.
    pub(super) fn demand_again(&self, references: &[String]) {
        let again = self.forget_loaded(references);
        if again == 0 {
            return;
        }
        self.emit(SessionEvent::Notice {
            message: format!(
                "{again} of the workflow's required references did not fit beside the task; \
                 the agent has to load them again{}",
                if self.shared.enforce == Enforce::RequiredBeforeAction {
                    " before it writes or runs commands"
                } else {
                    ""
                }
            ),
        });
    }

    /// What the gate knows now, to keep with a stopped turn.
    pub(super) fn gate_record(&self) -> GateRecord {
        let mut loaded: Vec<String> = lock(&self.loaded).iter().cloned().collect();
        loaded.sort();
        GateRecord {
            required: lock(&self.required).clone(),
            loaded,
        }
    }

    /// Arms the gate for a stopped turn that goes on after a restart. A required reference counts
    /// as loaded only when the `record` says so and the conversation holds it (a program's result
    /// may not have reached it). Without a record, all that the latest manifest in `history`
    /// requires is asked for again.
    pub(crate) fn restore_gate(&self, record: Option<GateRecord>, history: &[AgentEvent]) {
        let GateRecord { required, loaded } = record.unwrap_or_else(|| GateRecord {
            required: self.last_required(history),
            loaded: Vec::new(),
        });
        let pinned = compact::pinned_context(&self.messages, &self.spans, self.messages.len());
        let held = kept::held_references(&pinned);
        let loaded: HashSet<String> = loaded
            .into_iter()
            .filter(|reference| held.contains(&reference.as_str()))
            .collect();
        *lock(&self.unloaded) = still_unloaded(required.iter().map(String::as_str), &loaded);
        *lock(&self.loaded) = loaded;
        *lock(&self.required) = required;
    }

    /// What the latest manifest this agent was given requires, as the journal says.
    fn last_required(&self, history: &[AgentEvent]) -> Vec<String> {
        history
            .iter()
            .rev()
            .filter(|event| event.agent_id == self.id)
            .find_map(|event| match &event.event {
                SessionEvent::ContextManifest { items, .. } => Some(
                    items
                        .iter()
                        .filter(|item| item.required)
                        .map(|item| item.reference.clone())
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// `references` are no longer in the conversation: they do not count as loaded, and the ones
    /// the latest manifest requires hold the next write or command until they are loaded again.
    /// Returns how many of them those are.
    fn forget_loaded(&self, references: &[String]) -> usize {
        lock(&self.loaded).retain(|reference| !references.contains(reference));
        let required = lock(&self.required);
        let again: Vec<&String> = required
            .iter()
            .filter(|reference| references.contains(*reference))
            .collect();
        let mut unloaded = lock(&self.unloaded);
        for reference in &again {
            if !unloaded.contains(*reference) {
                unloaded.push((*reference).clone());
            }
        }
        again.len()
    }
}
