//! The agent's side of ejection (see [`crate::scope_eject`]): before each model call, the tool
//! results of every closed scope that may go are stored whole, summarised and replaced by the
//! summary block and stubs. With `harness.task_scope` off nothing here runs. Forks and
//! single-call agents never eject.

use super::*;
use crate::scope::{ScopeId, ScopeKind, ScopeState};
use crate::scope_eject::{self, IndexLine, Lookup, Summary, Verdict};
use crate::scope_store::{AgentKey, ScopeRef, ScopeStore, StoredScope};

impl Agent {
    /// The key this agent's scopes are kept and named under: the root agent's are bare, a
    /// subagent's carry its task id.
    pub(super) fn scope_agent(&self) -> AgentKey {
        AgentKey::of_agent(&self.id)
    }

    /// This agent's part of the session's scope store.
    pub(super) fn scope_store(&self) -> ScopeStore {
        let limits = self.scope_limits();
        ScopeStore::at(self.shared.scopes_dir.clone())
            .with_limits(limits.store_bytes, limits.scope_bytes)
            .for_agent(self.scope_agent())
    }

    /// Keeps what this agent loads from here on in no scope (a knowledge agent's loading run).
    pub(super) fn keep_corpus(&mut self) {
        self.scopes.keep_corpus();
    }

    /// The sizes that bound this agent's ejection (`harness.task_scope_*`).
    fn scope_limits(&self) -> scope_eject::ScopeLimits {
        scope_eject::ScopeLimits::from_settings(&self.shared.harness)
    }

    /// Whether a tool result is one this agent's ejection wrote (a stub or a summary block of a
    /// scope its book ejected). Always false with task scopes off.
    pub(super) fn already_ejected(&self, content: &str) -> bool {
        self.scopes.enabled()
            && scope_eject::is_ejected(content, &self.scope_agent(), self.scopes.ejected())
    }

    /// `text` taken in from outside, made safe while task scopes are on ([`scope_eject::defang`]).
    pub(super) fn defang_incoming(&self, text: String) -> String {
        crate::turn_message::defang_text(self.scopes.enabled(), text)
    }

    /// Ejects every closed scope that may go now. A failed summary leaves its scope whole and is
    /// tried again once the conversation has grown; a scope too small to be worth a summary, or
    /// one no available model may read, stays for good.
    pub(super) async fn eject_closed_scopes(&mut self) {
        if !self.scopes.enabled() || self.single_call || self.fork.is_some() {
            return;
        }
        self.sync_pins();
        let len = self.messages.len();
        let ready: Vec<ScopeId> = self
            .scopes
            .scopes()
            .iter()
            .filter(|scope| {
                scope.state == ScopeState::Closed
                    && !self.scopes.is_needed(scope.id)
                    && !self.scopes.is_held(scope.id, len)
            })
            .map(|scope| scope.id)
            .collect();
        for id in ready {
            self.eject_scope(id).await;
        }
    }

    async fn eject_scope(&mut self, id: ScopeId) {
        let Some(scope) = self.scopes.scope(id).cloned() else {
            return;
        };
        // A result the user pinned stays when the rest of its scope goes.
        let mut tagged = self.scopes.tagged(id);
        let all = tagged.len();
        tagged.retain(|index| !self.is_pinned_result(*index));
        let pinned_in_it = tagged.len() < all;
        if !scope_eject::eligible(&scope, &self.messages, &tagged) {
            return;
        }
        let subagent = matches!(scope.kind, ScopeKind::Subagent { .. });
        // In a block of its own, so nothing borrowed here is held across the summary call.
        let material = {
            let agent = self.scope_agent();
            let ejected =
                |content: &str| scope_eject::is_ejected(content, &agent, self.scopes.ejected());
            let provided = |name: &str| self.provider_for(name).is_some();
            scope_eject::material(
                &self.messages,
                &tagged,
                subagent,
                self.labelled != 0,
                &Lookup {
                    ejected: &ejected,
                    provided: &provided,
                },
            )
        };
        // The summary is written by the agent's own model, when it may read the material.
        let own = self.model.clone();
        let model = match scope_eject::decide(
            &material,
            &scope.title,
            &[&own],
            self.scope_limits().min_tokens,
        ) {
            Verdict::Keep => {
                // Too little is left to be worth a summary, unless a pin in it is taken back.
                if !pinned_in_it {
                    self.scopes.hold(id, None);
                }
                return;
            }
            Verdict::Refuse(message) => {
                self.scopes.hold(id, None);
                self.emit(SessionEvent::Notice { message });
                return;
            }
            Verdict::Summarise(model) => model.clone(),
        };
        let outcome = scope_eject::outcome(&scope, &self.plan_ids);
        let request = scope_eject::summary_request(
            &scope.title,
            &material.parts,
            self.scope_limits().summary_words(),
            scope_eject::material_chars(model.context_window),
        );
        let failure = match self.complete_summary(&model, &request).await {
            Ok(Ok(text)) => {
                // Pinned while the summary was written: looked at again before the next call.
                self.sync_pins();
                if material
                    .indices
                    .iter()
                    .any(|index| self.is_pinned_result(*index))
                {
                    return;
                }
                self.replace_scope(&scope, &material, outcome, &text);
                return;
            }
            Ok(Err(error)) => Some(format!(
                "the results of the finished work \"{}\" stay in the conversation for now: \
                 {}: {error}",
                scope_eject::clean_line(&scope.title, 120),
                model.spec
            )),
            // The session was stopped: nothing to tell.
            Err(_) => None,
        };
        let len = self.messages.len();
        self.scopes
            .hold(id, Some(len + scope_eject::RETRY_AFTER_MESSAGES));
        if let Some(message) = failure {
            self.emit(SessionEvent::Notice { message });
        }
    }

    /// Stores `scope`'s `material` whole, then puts the summary block and stubs in place of its
    /// results. The store is written first, so a crash between the two leaves a stored copy and
    /// the conversation whole, never neither. A store that refuses (a link, the size cap) leaves
    /// the scope in the conversation, and the user is told.
    fn replace_scope(
        &mut self,
        scope: &crate::scope::Scope,
        material: &scope_eject::Material,
        outcome: &str,
        summary: &str,
    ) {
        let mut stored = scope.clone();
        stored.state = ScopeState::Ejected;
        let store = self.scope_store();
        let record = StoredScope::new(&stored, material.parts.clone());
        if let Err(error) = store.put(&record) {
            self.scopes.hold(scope.id, None);
            self.emit(SessionEvent::Notice {
                message: format!(
                    "the results of the finished work \"{}\" stay in the conversation: they could \
                     not be stored ({error})",
                    scope_eject::clean_line(&scope.title, 120)
                ),
            });
            return;
        }
        let labels = material.labels();
        let id = ScopeRef::new(store.agent().clone(), scope.id);
        let name = id.to_string();
        let block = scope_eject::summary_block(&Summary {
            id: &id,
            title: &scope.title,
            outcome,
            ejected_tokens: material.tokens(),
            labels: &labels,
            untrusted: material.untrusted(),
            text: summary,
            max_tokens: self.scope_limits().summary_tokens,
            files: &material.files,
            fingerprint: &record.fingerprint,
        });
        let summary_tokens = crate::breakdown::estimate_tokens(&block);
        scope_eject::apply(&mut self.messages, &material.indices, &block, &id);
        for index in &material.indices {
            self.spans.remove(index);
        }
        self.scopes.set_state(scope.id, ScopeState::Ejected);
        self.scopes.record_index(
            IndexLine::new(
                id,
                &scope.title,
                outcome,
                &labels,
                material.untrusted(),
                &scope_eject::clean_summary(summary, self.scope_limits().summary_tokens),
            )
            .with_fingerprint(&record.fingerprint),
        );
        // Journalled, so a resumed session knows every copy the id was stored as.
        self.scopes
            .record_fingerprint(scope.id, &record.fingerprint);
        self.emit(SessionEvent::ScopeEjected {
            scope: name.clone(),
            fingerprint: record.fingerprint.clone(),
        });
        self.emit(SessionEvent::ScopeClosed {
            id: name,
            ejected_tokens: material.tokens(),
            summary_tokens,
        });
        // The prompt changed from the first replaced result: the reported size no longer holds.
        self.last_reported = None;
        self.last_call = None;
        self.checkpoint();
    }

    /// Reads back from the journal every fingerprint this agent's scopes were stored with (its
    /// `scope_ejected` events), after [`Agent::restore`] rebuilt the scope book.
    /// The largest id among them also becomes a floor for new scope ids: when it is above what
    /// the book has given out (the store was lost, so the restored book started too low), the
    /// book is rebuilt above it, so while the journal survives an id is never given out twice.
    pub(crate) fn restore_scope_fingerprints(&mut self, history: &[AgentEvent]) {
        if !self.scopes.enabled() {
            return;
        }
        let own = self.scope_agent();
        self.program_scope_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .restore(history, &self.id);
        let journalled = crate::scope_recall::journalled_fingerprints(history, &self.id, &own);
        let floor = crate::scope_recall::journalled_floor(&journalled);
        if floor > self.scope_journal_floor {
            self.scope_journal_floor = floor;
            if floor >= self.scopes.last_id() {
                // Nothing was tagged since the restore, so the book can be built again.
                self.restore_scopes();
            }
        }
        for (id, fingerprint) in journalled {
            self.scopes.record_fingerprint(id, &fingerprint);
        }
    }

    /// The id a restored conversation's new scopes start above: the largest this agent's store
    /// holds (an orphan an interrupted ejection left included).
    pub(super) fn ejected_floor(&self) -> ScopeId {
        scope_eject::restored_floor(&self.messages, &self.scope_store())
    }
}
