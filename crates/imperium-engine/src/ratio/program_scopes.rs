//! Task scopes of a Ratio program: `context.scope_open`, `context.scope_close` and
//! `context.recall`, offered only with `harness.task_scope` on (TSC/8).
//!
//! A program's conversations are the host's own and no [`ScopeBook`](crate::scope::ScopeBook)
//! tags them, so a scope is what a frame's conversation gained between open and close. It is
//! copied (the conversation keeps it) into the session's one [`ScopeStore`], under a key made
//! from the agent and the frame's conversation owner: no program can name the scopes of another
//! agent or frame, and the agent's `recall_scope` does not reach them either. The fingerprint of
//! each stored copy is journalled as a `scope_ejected` event, and a copy without it is not read.
//!
//! The text comes back through [`scope_recall::render`], so it is framed as data with its labels
//! and untrusted flags, and the built-in's type is `Untrusted<Str>`. The program may hand what it
//! recalls to any model, so it reads as a model that does not run on this machine does: a part of
//! a conversation that holds labelled data is withheld, and a labelled message is not written.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ::ratio::Value;
use ::ratio::frame::FrameCtx;
use ::ratio::host::{DeniedBy, HostError, Operation};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use serde_json::json;

use super::{ConvMessage, RatioHost};
use crate::scope::{Scope, ScopeId, ScopeKind, ScopeState};
use crate::scope_eject::{clean_line, label_of};
use crate::scope_recall::{self, RECALL_TOOL, Reader, Recall, Selection};
use crate::scope_search::{self, Item, Place};
use crate::scope_store::{
    AgentKey, Label, ScopeRef, ScopeStore, StoredPart, StoredScope, read_ref,
};

/// The longest scope title kept.
const MAX_TITLE_CHARS: usize = 120;

/// The most scopes one frame holds open at once.
const MAX_OPEN: usize = 16;

/// How the keys of program scopes start: [`AgentKey::subagent`] of a `ratio:` name.
const KEY_PREFIX: &str = "_ratio_";

/// What stands for a message that holds labelled data: it is never written to the store.
const NOT_STORED: &str = "[not stored: labelled data]";

/// A scope a program has open.
#[derive(Debug)]
struct Open {
    id: ScopeId,
    conv: i64,
    mark: usize,
    title: String,
}

/// What an agent keeps of its programs' scopes across turns.
#[derive(Debug, Default)]
pub(crate) struct ProgramScopeState {
    /// The journalled fingerprint of each stored scope, by its full name.
    stored: BTreeMap<String, String>,
    /// The open scopes, by the name of their key. A restart closes them unstored.
    open: BTreeMap<String, Vec<Open>>,
}

impl ProgramScopeState {
    /// Reads back from the journal the fingerprints of the program scopes of `agent_id`.
    pub(crate) fn restore(&mut self, history: &[AgentEvent], agent_id: &str) {
        for event in history.iter().filter(|event| event.agent_id == agent_id) {
            if let SessionEvent::ScopeEjected { scope, fingerprint } = &event.event
                && let Some(named) = read_ref(scope).filter(|found| found.to_string() == *scope)
                && matches!(&named.agent, AgentKey::Sub(key) if key.starts_with(KEY_PREFIX))
            {
                self.stored.insert(scope.clone(), fingerprint.clone());
            }
        }
    }
}

/// The scope store as a Ratio host of one agent reaches it.
#[derive(Clone)]
pub struct ProgramScopes {
    store: ScopeStore,
    agent_id: String,
    /// The workspace root, for recall by path.
    root: String,
    /// The most characters one recall returns.
    bound: usize,
    /// The run's model, as a withheld part's note names it.
    spec: String,
    state: Arc<Mutex<ProgramScopeState>>,
    emit: Arc<dyn Fn(SessionEvent) + Send + Sync>,
}

impl std::fmt::Debug for ProgramScopes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProgramScopes")
    }
}

/// What `context.recall` asks for.
struct Wanted<'a> {
    id: Option<&'a str>,
    path: Option<&'a str>,
    query: Option<&'a str>,
    part: Option<&'a str>,
    range: Option<&'a str>,
}

/// `range` as an offset and a most: `offset`, `offset:limit` or `{"offset": n, "limit": m}`.
fn read_range(range: Option<&str>) -> Result<(usize, Option<usize>), String> {
    let Some(range) = range.map(str::trim).filter(|range| !range.is_empty()) else {
        return Ok((0, None));
    };
    let bad = || "range is an offset, offset:limit or {\"offset\": n, \"limit\": m}".to_owned();
    if range.starts_with('{') {
        let value: serde_json::Value = serde_json::from_str(range).map_err(|_| bad())?;
        let number = |name: &str| {
            value
                .get(name)
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
        };
        return Ok((number("offset").unwrap_or(0), number("limit")));
    }
    let (offset, limit) = match range.split_once(':') {
        Some((offset, limit)) => (offset, Some(limit.trim().parse().map_err(|_| bad())?)),
        None => (range, None),
    };
    Ok((offset.trim().parse().map_err(|_| bad())?, limit))
}

/// The parts of `messages`. Everything is untrusted: a program writes its conversation, also
/// with text it got from elsewhere. With `labelled` (the conversation holds labelled data) only a
/// model on this machine may read any of it.
fn parts_of(messages: &[ConvMessage], mark: usize, labelled: bool) -> Vec<StoredPart> {
    let calls: BTreeMap<&str, (&str, &str)> = messages
        .iter()
        .flat_map(|message| &message.calls)
        .map(|call| {
            (
                call.id.as_str(),
                (call.name.as_str(), call.arguments.as_str()),
            )
        })
        .collect();
    messages
        .iter()
        .skip(mark)
        .filter(|message| !message.text.is_empty())
        .map(|message| {
            let call = message.answers.as_deref().and_then(|id| calls.get(id));
            let label = match (message.role, call) {
                (_, Some((name, _))) => label_of(name, false, false),
                ("user", None) => Label::User,
                _ => Label::Web,
            };
            let secret = !message.labels.is_empty();
            StoredPart {
                role: message.role.to_owned(),
                tool_name: call.map(|(name, _)| (*name).to_owned()),
                arguments: call
                    .filter(|_| !secret)
                    .map(|(_, arguments)| (*arguments).to_owned()),
                content: if secret {
                    NOT_STORED.to_owned()
                } else {
                    message.text.clone()
                },
                category: "conversation".to_owned(),
                label,
                untrusted: true,
                local_only: labelled || secret,
            }
            .settled()
        })
        .collect()
}

impl ProgramScopes {
    pub(crate) fn new(
        store: ScopeStore,
        agent_id: String,
        root: String,
        bound: usize,
        spec: String,
        state: Arc<Mutex<ProgramScopeState>>,
        emit: Arc<dyn Fn(SessionEvent) + Send + Sync>,
    ) -> ProgramScopes {
        ProgramScopes {
            store,
            agent_id,
            root,
            bound,
            spec,
            state,
            emit,
        }
    }

    fn state(&self) -> MutexGuard<'_, ProgramScopeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn key(&self, owner: &str) -> AgentKey {
        AgentKey::subagent(&format!("ratio:{}:{owner}", self.agent_id))
    }

    /// Opens a scope at `mark` of the conversation `conv`; answers its id.
    fn open(&self, owner: &str, conv: i64, mark: usize, title: &str) -> Result<String, String> {
        let title = clean_line(title, MAX_TITLE_CHARS);
        if title.is_empty() {
            return Err("a scope needs a title".to_owned());
        }
        let key = self.key(owner);
        let name = ScopeRef::new(key.clone(), 0).to_string();
        let prefix = name.strip_suffix('0').unwrap_or(&name);
        // Above every id given out: stored by the journal or the folder, or still open.
        let mut last = self
            .store
            .for_agent(key)
            .ids()
            .into_iter()
            .max()
            .unwrap_or(0);
        let mut state = self.state();
        for stored in state.stored.keys() {
            if let Some(id) = stored.strip_prefix(prefix).and_then(|id| id.parse().ok()) {
                last = last.max(id);
            }
        }
        let open = state.open.entry(name.clone()).or_default();
        if open.len() >= MAX_OPEN {
            return Err(format!("a frame holds at most {MAX_OPEN} scopes open"));
        }
        let id = open.iter().map(|open| open.id).fold(last, ScopeId::max) + 1;
        open.push(Open {
            id,
            conv,
            mark,
            title,
        });
        Ok(id.to_string())
    }

    /// Takes the frame's own open scope `id`.
    fn take(&self, owner: &str, id: &str) -> Result<Open, String> {
        let key = self.key(owner);
        let wanted = scope_recall::requested(&json!(id), &key)?;
        let name = ScopeRef::new(key, 0).to_string();
        let mut state = self.state();
        let open = state.open.entry(name).or_default();
        let at = open
            .iter()
            .position(|open| open.id == wanted.id)
            .ok_or_else(|| format!("this frame has no open scope {}", wanted.id))?;
        Ok(open.remove(at))
    }

    /// Stores what `open` covers and journals the copy's fingerprint.
    fn close(
        &self,
        owner: &str,
        open: Open,
        messages: &[ConvMessage],
        labelled: bool,
    ) -> Result<(), String> {
        let scope = ScopeRef::new(self.key(owner), open.id);
        let stored = StoredScope::new(
            &Scope {
                id: open.id,
                kind: ScopeKind::Explicit,
                title: open.title,
                opened_at_message: open.mark,
                closed_at_message: Some(messages.len()),
                state: ScopeState::Closed,
                parent: None,
            },
            parts_of(messages, open.mark, labelled),
        );
        self.store
            .for_agent(scope.agent.clone())
            .put(&stored)
            .map_err(|error| format!("the scope could not be stored: {error}"))?;
        let name = scope.to_string();
        self.state()
            .stored
            .insert(name.clone(), stored.fingerprint.clone());
        (self.emit)(SessionEvent::ScopeEjected {
            scope: name,
            fingerprint: stored.fingerprint,
        });
        Ok(())
    }

    /// The stored copy of `scope`, when it is the one journalled.
    fn load(&self, scope: &ScopeRef) -> Result<StoredScope, String> {
        let gone = || format!("scope {} is no longer available", scope.id);
        let fingerprint = self
            .state()
            .stored
            .get(&scope.to_string())
            .cloned()
            .ok_or_else(|| format!("this frame has no stored scope {}", scope.id))?;
        self.store
            .for_agent(scope.agent.clone())
            .get(scope.id)
            .ok()
            .flatten()
            .filter(|stored| !fingerprint.is_empty() && stored.fingerprint == fingerprint)
            .ok_or_else(gone)
    }

    fn render(&self, scope: &ScopeRef, wanted: &Wanted<'_>) -> Result<String, String> {
        let stored = self.load(scope)?.settled();
        let (offset, limit) = read_range(wanted.range)?;
        // The frame names the scope by the bare id the program holds.
        let shown = ScopeRef::root(scope.id);
        scope_recall::render(
            &stored,
            &Recall {
                scope: &shown,
                selection: Selection::parse(wanted.part)?,
                offset,
                limit,
                bound: self.bound,
                reader: Reader {
                    local: false,
                    spec: &self.spec,
                },
                summary: None,
                outcome: "closed",
            },
        )
    }

    /// The frame's stored parts a program may read, newest scope first.
    fn items(&self, key: &AgentKey) -> Vec<Item> {
        let mut ids = self.store.for_agent(key.clone()).ids();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        let mut items = Vec::new();
        for id in ids {
            let Ok(stored) = self.load(&ScopeRef::new(key.clone(), id)) else {
                continue;
            };
            let stored = stored.settled();
            for (index, part) in stored.parts.iter().enumerate() {
                if part.local_only || stored.unverified {
                    continue;
                }
                let arguments = part
                    .arguments
                    .as_deref()
                    .and_then(|text| serde_json::from_str(text).ok())
                    .unwrap_or(serde_json::Value::Null);
                items.push(Item {
                    place: Place::Part(id, index + 1),
                    id: id.to_string(),
                    tool: part.tool_name.clone().unwrap_or_else(|| part.role.clone()),
                    key: crate::cull::key_of(&arguments),
                    label: part.label,
                    untrusted: part.untrusted,
                    local_only: part.local_only,
                    about: stored.title.clone(),
                    content: part.content.clone(),
                });
            }
        }
        items
    }

    fn recall(&self, owner: &str, wanted: &Wanted<'_>) -> Result<String, String> {
        let key = self.key(owner);
        match (wanted.id, wanted.path, wanted.query) {
            (Some(id), None, None) => {
                let scope = scope_recall::requested(&json!(id), &key)?;
                let text = self.render(&scope, wanted)?;
                (self.emit)(SessionEvent::ScopeRecalled {
                    id: scope.to_string(),
                    tokens: crate::breakdown::estimate_tokens(&text),
                });
                Ok(text)
            }
            (None, Some(path), None) => {
                let items = self.items(&key);
                let matches = scope_search::path_key(path, &self.root)
                    .map(|wanted| scope_search::by_path(&items, &wanted, &self.root))
                    .unwrap_or_default();
                let shown: Vec<&Item> = matches
                    .iter()
                    .take(scope_search::TOP)
                    .map(|at| &items[*at])
                    .collect();
                let Some(Place::Part(id, n)) = shown.first().map(|item| item.place) else {
                    return Ok("no stored item has that path".to_owned());
                };
                let part = format!("call:{n}");
                let newest = self.render(
                    &ScopeRef::new(key, id),
                    &Wanted {
                        part: Some(&part),
                        ..*wanted
                    },
                )?;
                let body = format!("The newest:\n{newest}");
                Ok(scope_search::framed("path", &shown, &body))
            }
            (None, None, Some(query)) => {
                let items = self.items(&key);
                let shown: Vec<&Item> = scope_search::search(&items, query)
                    .into_iter()
                    .map(|at| &items[at])
                    .collect();
                if shown.is_empty() {
                    return Ok("no stored item matches".to_owned());
                }
                let list: Vec<String> = shown
                    .iter()
                    .map(|item| scope_search::describe(item, Some(query)))
                    .collect();
                let body = format!("Best matches:\n{}", list.join("\n"));
                Ok(scope_search::framed("search", &shown, &body))
            }
            _ => Err("context.recall takes exactly one of id, path and query".to_owned()),
        }
    }
}

fn text<'a>(op: &'a Operation, name: &str) -> Option<&'a str> {
    op.args
        .iter()
        .find(|(n, _)| &**n == name)
        .and_then(|(_, v)| v.as_text())
}

fn invalid(message: String) -> HostError {
    HostError::Invalid { message }
}

impl RatioHost {
    /// `context.scope_open`, `context.scope_close` and `context.recall`.
    pub(super) fn scope_operation(
        &self,
        frame: &FrameCtx,
        op: &Operation,
    ) -> Result<Value, HostError> {
        let Some(scopes) = &self.scopes else {
            return Err(HostError::unsupported(format!(
                "`{}` needs `harness.task_scope`",
                op.builtin
            )));
        };
        let owner = self.convs.owner(&frame.path);
        match &*op.builtin {
            "context.scope_open" => {
                let conv = self.current_conversation(frame)?.0 as i64;
                let mark = usize::try_from(self.convs.mark(conv)?).unwrap_or(usize::MAX);
                let title = text(op, "title").unwrap_or_default();
                let id = scopes.open(&owner, conv, mark, title).map_err(invalid)?;
                Ok(Value::text(&id))
            }
            "context.scope_close" => {
                let id = text(op, "scope").unwrap_or_default();
                let open = scopes.take(&owner, id).map_err(invalid)?;
                let view = self
                    .convs
                    .view(&self.owner_of(frame, open.conv), open.conv)?;
                let labelled = !view.labels.is_empty();
                scopes
                    .close(&owner, open, &view.messages, labelled)
                    .map_err(invalid)?;
                Ok(Value::unit())
            }
            _ => {
                // As the agent's `recall_scope` is, which a frame's tool set narrows.
                let allowed = self
                    .frames
                    .scope_of(&frame.path)
                    .is_some_and(|scope| scope.tools.allows(RECALL_TOOL));
                if !allowed {
                    return Err(HostError::Denied {
                        by: DeniedBy::Attenuation,
                        message: format!("this frame's tools do not include `{RECALL_TOOL}`"),
                    });
                }
                let wanted = Wanted {
                    id: text(op, "id"),
                    path: text(op, "path"),
                    query: text(op, "query"),
                    part: text(op, "part"),
                    range: text(op, "range"),
                };
                let recalled = scopes.recall(&owner, &wanted).map_err(invalid)?;
                Ok(Value::text(&recalled))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ::ratio::Labels;

    use super::*;

    fn scopes(dir: &std::path::Path, agent: &str) -> ProgramScopes {
        ProgramScopes::new(
            ScopeStore::at(dir.join("s.scopes")),
            agent.to_owned(),
            "/work".to_owned(),
            20_000,
            "remote/model".to_owned(),
            Arc::default(),
            Arc::new(|_| {}),
        )
    }

    fn by_id(id: &str) -> Wanted<'_> {
        Wanted {
            id: Some(id),
            path: None,
            query: None,
            part: None,
            range: None,
        }
    }

    fn stored(
        scopes: &ProgramScopes,
        owner: &str,
        messages: &[ConvMessage],
        labelled: bool,
    ) -> String {
        let id = scopes.open(owner, 0, 0, "read").unwrap();
        let open = scopes.take(owner, &id).unwrap();
        scopes.close(owner, open, messages, labelled).unwrap();
        id
    }

    #[test]
    fn a_labelled_conversation_is_withheld_and_its_labelled_text_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let scopes = scopes(dir.path(), "root");
        let messages = [
            ConvMessage::new("user", "plain words", Labels::NONE),
            ConvMessage::new("assistant", "hunter2", Labels::source(1)),
        ];
        let id = stored(&scopes, "turn", &messages, true);
        let text = scopes.recall("turn", &by_id(&id)).unwrap();
        assert!(text.contains("withheld"), "{text}");
        assert!(
            !text.contains("plain words") && !text.contains("hunter2"),
            "{text}"
        );
        let saved = scopes.load(&ScopeRef::new(scopes.key("turn"), 1)).unwrap();
        assert!(
            saved
                .parts
                .iter()
                .all(|part| !part.content.contains("hunter2"))
        );
        let found = Wanted {
            id: None,
            query: Some("plain"),
            ..by_id("")
        };
        assert_eq!(
            scopes.recall("turn", &found).unwrap(),
            "no stored item matches"
        );
    }

    #[test]
    fn another_frames_or_agents_scope_cannot_be_named() {
        let dir = tempfile::tempdir().unwrap();
        let root = scopes(dir.path(), "root");
        let messages = [ConvMessage::new("user", "mine", Labels::NONE)];
        let id = stored(&root, "turn", &messages, false);
        assert!(root.recall("turn/other", &by_id(&id)).is_err());
        let full = ScopeRef::new(root.key("turn"), 1).to_string();
        assert!(root.recall("turn/other", &by_id(&full)).is_err());
        assert!(
            scopes(dir.path(), "t1")
                .recall("turn", &by_id(&id))
                .is_err()
        );
        assert!(root.take("turn/other", &id).is_err());
    }

    #[test]
    fn a_restored_journal_reads_the_scope_and_a_new_one_gets_a_new_id() {
        let dir = tempfile::tempdir().unwrap();
        let first = scopes(dir.path(), "root");
        let messages = [ConvMessage::new("user", "kept", Labels::NONE)];
        let id = stored(&first, "turn", &messages, false);
        let name = ScopeRef::new(first.key("turn"), 1).to_string();
        let fingerprint = first.state().stored[&name].clone();
        let again = scopes(dir.path(), "root");
        assert!(again.recall("turn", &by_id(&id)).is_err());
        let event = AgentEvent {
            agent_id: "root".to_owned(),
            event: SessionEvent::ScopeEjected {
                scope: name,
                fingerprint,
            },
        };
        again.state().restore(&[event], "root");
        assert!(again.recall("turn", &by_id(&id)).unwrap().contains("kept"));
        assert_eq!(again.open("turn", 0, 0, "next").unwrap(), "2");
    }
}
