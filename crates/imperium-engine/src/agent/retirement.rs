//! The agent's side of retirement and summary collapse (see [`crate::scope_retire`]): what
//! leaves the conversation is added to the scope's store file first, so it can be recalled. A
//! failed read or write leaves everything in place and counts towards the culling breaker, so
//! compaction alone manages a session whose store does not work.

use super::*;
use crate::breakdown::{Category, estimate_tokens};
use crate::scope::{ScopeId, ScopeKind, ScopeState};
use crate::scope_eject::{self, IndexLine};
use crate::scope_retire::{self, HIGH_WATER, SPAN_BUDGET, SUMMARY_BUDGET};
use crate::scope_store::{Label, ScopeRef, StoredPart, StoredScope};

fn tokens_of(message: &ChatMessage) -> u64 {
    estimate_tokens(&serde_json::to_string(message).unwrap_or_default())
}

impl Agent {
    /// Keeps the ejected scopes within their budgets, halved above the high-water mark.
    pub(super) fn retire_scopes(&mut self, tools: &[(Category, String)]) {
        if !self.cull_active() {
            return;
        }
        let Some(window) = self.expected_window() else {
            return;
        };
        let share = if self.context_tokens(tools) as f64 >= HIGH_WATER * window as f64 {
            0.5
        } else {
            1.0
        };
        let budget = |fraction: f64| (window as f64 * fraction * share) as u64;
        // Newest first. A subagent's report is its stub in the parent: never retired as a span.
        let mut ejected: Vec<(ScopeId, bool)> = self
            .scopes
            .scopes()
            .iter()
            .filter(|scope| scope.state == ScopeState::Ejected)
            .map(|scope| {
                (
                    scope.id,
                    matches!(scope.kind, ScopeKind::Subagent { .. })
                        || self.scopes.is_pinned(scope.id)
                        || self.scopes.is_needed(scope.id),
                )
            })
            .collect();
        ejected.sort_by_key(|(id, _)| std::cmp::Reverse(*id));

        let sizes: Vec<(ScopeId, u64)> = ejected
            .iter()
            .filter(|(_, stays)| !stays)
            .filter_map(|(id, _)| {
                let span = self.span_of(*id);
                let tokens = span.iter().map(|at| tokens_of(&self.messages[*at])).sum();
                (!span.is_empty()).then_some((*id, tokens))
            })
            .collect();
        for id in scope_retire::over_budget(&sizes, budget(SPAN_BUDGET)) {
            if !self.cull_active() {
                return;
            }
            self.retire_scope(id);
        }

        let blocks: Vec<(ScopeId, u64)> = ejected
            .iter()
            .filter_map(|(id, _)| {
                let block = self.block_of(*id)?.1;
                (!block.contains("collapsed=\"true\"")).then(|| (*id, estimate_tokens(&block)))
            })
            .collect();
        for id in scope_retire::over_budget(&blocks, budget(SUMMARY_BUDGET)) {
            if !self.cull_active() {
                return;
            }
            self.collapse_block(id);
        }
    }

    fn scope_label(&self, id: ScopeId) -> String {
        ScopeRef::new(self.scope_agent(), id).to_string()
    }

    fn span_of(&self, id: ScopeId) -> std::collections::BTreeSet<usize> {
        scope_retire::removable(
            &self.messages,
            &|at| self.scopes.scope_of(at) == id,
            &|content| self.already_ejected(content),
        )
    }

    /// The summary block of scope `id` and the message holding it.
    fn block_of(&self, id: ScopeId) -> Option<(usize, String)> {
        let name = self.scope_label(id);
        self.messages
            .iter()
            .enumerate()
            .find_map(|(at, message)| match message {
                ChatMessage::Tool { content, .. } | ChatMessage::User { content, .. } => {
                    scope_retire::block_in(content, Some(&name))
                        .map(|block| (at, block.to_string()))
                }
                _ => None,
            })
    }

    /// Adds `texts` (a role and its content each) to the stored scope, under its labels.
    fn store_more(&mut self, id: ScopeId, texts: Vec<(&str, String)>) -> bool {
        let store = self.scope_store();
        let written = store.get(id).and_then(|found| {
            let Some(mut record) = found.filter(|record| !record.unverified) else {
                return Err(std::io::Error::other("the stored scope cannot be read"));
            };
            let label = record.labels().last().copied().unwrap_or(Label::Web);
            let untrusted = record.parts.iter().any(|part| part.untrusted);
            let local_only = record.parts.iter().any(|part| part.local_only);
            record
                .parts
                .extend(texts.into_iter().map(|(role, content)| StoredPart {
                    role: role.into(),
                    tool_name: None,
                    arguments: None,
                    content,
                    category: "assistant".into(),
                    label,
                    untrusted,
                    local_only,
                }));
            record.fingerprint = StoredScope::fingerprint(&record);
            store.put(&record).map(|()| record.fingerprint)
        });
        match written {
            Ok(fingerprint) => {
                self.scopes.record_fingerprint(id, &fingerprint);
                let name = self.scope_label(id);
                let line = self
                    .scopes
                    .index()
                    .iter()
                    .find(|line| line.id.id == id)
                    .cloned();
                if let Some(line) = line {
                    let line: IndexLine = line.with_fingerprint(&fingerprint);
                    self.scopes.record_index(line);
                }
                self.emit(SessionEvent::ScopeEjected {
                    scope: name,
                    fingerprint,
                });
                true
            }
            Err(error) => {
                self.culling.fail();
                tracing::warn!(%error, "a retired scope could not be stored");
                false
            }
        }
    }

    fn retire_scope(&mut self, id: ScopeId) {
        let remove = self.span_of(id);
        if remove.is_empty() {
            return;
        }
        let name = self.scope_label(id);
        let block = remove.iter().find_map(|at| match &self.messages[*at] {
            ChatMessage::Tool { content, .. } => {
                scope_retire::block_in(content, Some(&name)).map(str::to_string)
            }
            _ => None,
        });
        let texts = remove
            .iter()
            .map(|at| match &self.messages[*at] {
                ChatMessage::Tool {
                    tool_call_id,
                    content,
                } => {
                    let (tool, arguments) =
                        scope_eject::call_of(&self.messages, *at, tool_call_id).unwrap_or_default();
                    let left = crate::hosted::settled(&tool, &arguments, content);
                    ("tool", left.into_owned())
                }
                message => (
                    "assistant",
                    serde_json::to_string(message).unwrap_or_default(),
                ),
            })
            .collect();
        if !self.store_more(id, texts) {
            return;
        }
        let spliced = scope_retire::splice(
            &self.messages,
            &self.spans,
            &remove,
            block.as_deref(),
            self.model.local,
        );
        self.messages = spliced.messages;
        self.spans = spliced.spans;
        self.scopes.removed(&spliced.moved);
        self.compact_mark = None;
        self.conversation_shrank();
    }

    fn collapse_block(&mut self, id: ScopeId) {
        let Some((at, block)) = self.block_of(id) else {
            return;
        };
        if !self.store_more(id, vec![("summary", block.clone())]) {
            return;
        }
        let name = self.scope_label(id);
        let stub = scope_eject::stub(&ScopeRef::new(self.scope_agent(), id));
        match &mut self.messages[at] {
            ChatMessage::Tool { content, .. } => *content = content.replacen(&block, &stub, 1),
            ChatMessage::User { content, .. } => {
                *content = content.replacen(&block, &scope_retire::collapsed(&name), 1);
            }
            _ => return,
        }
        self.spans.remove(&at);
        self.conversation_shrank();
    }

    /// The prompt changed: the index stays findable and the reported size no longer holds.
    fn conversation_shrank(&mut self) {
        scope_eject::reattach_index(&mut self.messages, &mut self.spans, self.scopes.index());
        self.last_reported = None;
        self.last_call = None;
        self.forget_schemas();
        self.checkpoint();
    }
}
