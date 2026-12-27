//! What the user's own clients see of a session's task scopes (`scope.list`, `scope.read`),
//! worked out from the journal and the scope store, so it holds for a running session, an
//! archived one and after a daemon restart. Reading adds nothing to any conversation and writes
//! nothing. Only the user's local clients may call it; the daemon gates that.

use std::collections::BTreeSet;
use std::path::Path;

use imperium_protocol::methods::scopes::{
    ScopeEntry, ScopeListResult, ScopeReadResult, ScopeState,
};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};

use crate::scope::{MAX_SCOPES, ScopeId};
use crate::scope_eject::clean_line;
use crate::scope_recall::{journalled_fingerprints, requested};
use crate::scope_store::{AgentKey, ScopeStore, StoredScope, read_ref, scopes_dir};

const MAX_TITLE_CHARS: usize = 120;
/// The most characters of stored text one `scope.read` page holds.
const PAGE_CHARS: usize = 32_000;

/// The agent asked about and its part of the store. Only the root and agents the journal knows,
/// so a made-up name never reaches the file system.
fn owner(
    history: &[AgentEvent],
    journal: &Path,
    agent_id: Option<&str>,
) -> Result<(String, ScopeStore), String> {
    let agent = agent_id.unwrap_or(ROOT_AGENT);
    if agent != ROOT_AGENT && !history.iter().any(|event| event.agent_id == agent) {
        return Err("this session has no such agent".into());
    }
    let store = ScopeStore::at(scopes_dir(journal)).for_agent(AgentKey::of_agent(agent));
    Ok((agent.to_string(), store))
}

/// The number of the scope `name` names, when it is one of `own`'s.
fn number(name: &str, own: &AgentKey) -> Option<ScopeId> {
    read_ref(name)
        .filter(|found| found.agent == *own && found.to_string() == name)
        .map(|found| found.id)
}

fn tokens_of(stored: &StoredScope) -> u64 {
    stored
        .parts
        .iter()
        .map(|part| crate::breakdown::estimate_tokens(&part.content))
        .sum()
}

/// An agent's scopes, oldest first (the newest [`MAX_SCOPES`]), and what the user has pinned:
/// scopes by name, single results by call id.
pub fn list_scopes(
    history: &[AgentEvent],
    journal: &Path,
    agent_id: Option<&str>,
) -> Result<ScopeListResult, String> {
    let (agent, store) = owner(history, journal, agent_id)?;
    let own = store.agent().clone();
    let mut scopes: Vec<ScopeEntry> = Vec::new();
    for event in history.iter().filter(|event| event.agent_id == agent) {
        let (name, title, state, tokens) = match &event.event {
            SessionEvent::ScopeOpened { id, title, .. } => (id, Some(title), ScopeState::Open, 0),
            SessionEvent::ScopeClosed {
                id, ejected_tokens, ..
            } => (id, None, ScopeState::Closed, *ejected_tokens),
            SessionEvent::ScopeEjected { scope, .. } => (scope, None, ScopeState::Ejected, 0),
            _ => continue,
        };
        if number(name, &own).is_none() {
            continue;
        }
        let at = match scopes.iter().position(|entry| entry.id == *name) {
            Some(at) => at,
            None => {
                scopes.push(ScopeEntry {
                    id: name.clone(),
                    ..ScopeEntry::default()
                });
                scopes.len() - 1
            }
        };
        let entry = &mut scopes[at];
        if let Some(title) = title {
            entry.title = clean_line(title, MAX_TITLE_CHARS);
        }
        // Once ejected, a later close event only adds the size.
        if entry.state != ScopeState::Ejected || state == ScopeState::Ejected {
            entry.state = state;
        }
        entry.tokens = entry.tokens.max(tokens);
    }
    scopes.drain(..scopes.len().saturating_sub(MAX_SCOPES));
    // A journal from before the open and close events holds no title or size: the store does.
    for entry in &mut scopes {
        if entry.state != ScopeState::Ejected || (!entry.title.is_empty() && entry.tokens > 0) {
            continue;
        }
        if let Some(Ok(Some(stored))) = number(&entry.id, &own).map(|id| store.get(id)) {
            if entry.title.is_empty() {
                entry.title = clean_line(&stored.title, MAX_TITLE_CHARS);
            }
            if entry.tokens == 0 {
                entry.tokens = tokens_of(&stored);
            }
        }
    }
    let held = store.pins();
    let mut pins: Vec<String> = held
        .scopes
        .keys()
        .map(|id| crate::scope_store::ScopeRef::new(own.clone(), *id).to_string())
        .collect();
    pins.extend(held.results);
    Ok(ScopeListResult { scopes, pins })
}

/// One page of a scope's stored text, from `offset` characters into it: each part is the text of
/// one result (or a slice of it), so the next page starts at `offset` plus the characters
/// returned. A copy that is gone, or is not the one the journal names, is said in `missing`.
pub fn read_scope(
    history: &[AgentEvent],
    journal: &Path,
    agent_id: Option<&str>,
    scope: &str,
    offset: u64,
) -> Result<ScopeReadResult, String> {
    let (agent, store) = owner(history, journal, agent_id)?;
    let own = store.agent().clone();
    let named = requested(&serde_json::Value::String(scope.to_string()), &own)?;
    let missing = |why: &str| {
        Ok(ScopeReadResult {
            untrusted: true,
            local_only: true,
            missing: Some(format!("scope {named} is no longer available: {why}")),
            ..ScopeReadResult::default()
        })
    };
    let fingerprints: BTreeSet<String> = journalled_fingerprints(history, &agent, &own)
        .into_iter()
        .filter(|(id, _)| *id == named.id)
        .map(|(_, fingerprint)| fingerprint)
        .collect();
    if fingerprints.len() > 1 {
        return missing("the id was given to two scopes in this session");
    }
    let Some(fingerprint) = fingerprints.into_iter().next() else {
        return missing("it was not moved out of the conversation");
    };
    let stored = match store.get(named.id) {
        Ok(Some(stored)) => stored,
        Ok(None) => return missing("its stored copy is gone"),
        Err(_) => return missing("its stored copy could not be read"),
    };
    if stored.fingerprint != fingerprint {
        return missing("the stored copy is not the one this session wrote");
    }
    let mut skip = usize::try_from(offset).unwrap_or(usize::MAX);
    let mut room = PAGE_CHARS;
    let mut parts = Vec::new();
    let mut truncated = false;
    for part in &stored.parts {
        let len = part.content.chars().count();
        if skip >= len {
            skip -= len;
            continue;
        }
        let take = (len - skip).min(room);
        if take > 0 {
            parts.push(part.content.chars().skip(skip).take(take).collect());
        }
        if take < len - skip {
            truncated = true;
            break;
        }
        room -= take;
        skip = 0;
    }
    Ok(ScopeReadResult {
        parts,
        truncated,
        untrusted: stored.unverified || stored.parts.iter().any(|part| part.untrusted),
        local_only: stored.unverified || stored.parts.iter().any(|part| part.local_only),
        missing: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope_store::{Label, StoredPart};

    fn event(event: SessionEvent) -> AgentEvent {
        AgentEvent {
            agent_id: ROOT_AGENT.into(),
            event,
        }
    }

    fn stored(journal: &Path, content: &str) -> String {
        let mut record = StoredScope::new(
            &crate::scope::Scope {
                id: 1,
                kind: crate::scope::ScopeKind::Explicit,
                title: "read the logs".into(),
                state: crate::scope::ScopeState::Ejected,
                opened_at_message: 0,
                closed_at_message: Some(1),
                parent: None,
            },
            vec![StoredPart {
                role: "tool".into(),
                tool_name: Some("read_file".into()),
                arguments: None,
                content: content.into(),
                category: "tool_results".into(),
                label: Label::Trusted,
                untrusted: true,
                local_only: false,
            }],
        );
        record.fingerprint = StoredScope::fingerprint(&record);
        ScopeStore::at(scopes_dir(journal)).put(&record).unwrap();
        record.fingerprint
    }

    #[test]
    fn a_journal_with_only_ejected_events_lists_and_reads_and_a_lost_copy_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("s.jsonl");
        let long = "a".repeat(PAGE_CHARS + 7);
        let fingerprint = stored(&journal, &long);
        let history = vec![event(SessionEvent::ScopeEjected {
            scope: "1".into(),
            fingerprint,
        })];

        let list = list_scopes(&history, &journal, None).unwrap();
        assert_eq!(list.scopes.len(), 1);
        assert_eq!(list.scopes[0].title, "read the logs");
        assert_eq!(list.scopes[0].state, ScopeState::Ejected);

        let first = read_scope(&history, &journal, None, "1", 0).unwrap();
        assert!(first.truncated && first.untrusted);
        let next = read_scope(&history, &journal, None, "1", PAGE_CHARS as u64).unwrap();
        assert_eq!(next.parts, vec!["a".repeat(7)]);
        assert!(!next.truncated);

        std::fs::remove_dir_all(scopes_dir(&journal)).unwrap();
        let gone = read_scope(&history, &journal, None, "1", 0).unwrap();
        assert!(gone.parts.is_empty() && gone.missing.is_some());
        assert!(read_scope(&history, &journal, Some("../x"), "1", 0).is_err());
    }
}
