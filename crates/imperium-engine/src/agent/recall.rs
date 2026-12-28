//! The agent's side of recall and of explicit tasks (see [`crate::scope_recall`]): the tools
//! `recall_scope`, `begin_task` and `end_task`. They are offered only with `harness.task_scope`
//! on; with it off this agent's list and conversation are what they were.

use super::*;
use crate::scope::{ScopeChange, ScopeEvent, ScopeId, ScopeKind};
use crate::scope_eject::clean_line;
use crate::scope_recall::{self, Found, Reader, Recall, Selection};
use crate::scope_search::{self, Item, Place};
use crate::scope_store::{AgentKey, ScopeRef, ScopeStore};

/// The longest task title kept.
const MAX_TASK_TITLE_CHARS: usize = 120;

impl Agent {
    /// The tools of task scopes, when they are this agent's: `recall_scope` always, and the
    /// `begin_task` / `end_task` pair for work without a plan.
    pub(super) fn scope_tool_specs(&self) -> Vec<ToolSpec> {
        if !self.scopes.enabled() {
            return Vec::new();
        }
        vec![
            recall_scope_spec(),
            begin_task_spec(),
            end_task_spec(),
            done_with_spec(),
        ]
    }

    /// The task scopes of this agent's Ratio program (`context.scope_open` and the like), in
    /// the agent's own store under keys of their own.
    pub(super) fn program_scopes(&self, spec: &str) -> crate::ratio::ProgramScopes {
        let shared = Arc::clone(&self.shared);
        let id = self.id.clone();
        crate::ratio::ProgramScopes::new(
            self.scope_store(),
            self.id.clone(),
            self.workspace.root().display().to_string(),
            spill::threshold_chars(
                self.expected_window(),
                self.shared.harness.result_spill_min_chars as usize,
            ),
            spec.to_owned(),
            Arc::clone(&self.program_scope_state),
            Arc::new(move |event| shared.emit_counted(&id, event)),
        )
    }

    /// `recall_scope`: what was stored of this agent's own finished work, by id, by path or by
    /// words. A fork reads its source's, and only reads.
    pub(super) fn recall_scope(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize, Default)]
        struct Range {
            #[serde(default)]
            offset: usize,
            #[serde(default)]
            limit: Option<usize>,
        }
        #[derive(Deserialize)]
        struct Args {
            #[serde(default)]
            id: Option<serde_json::Value>,
            #[serde(default)]
            path: Option<String>,
            #[serde(default)]
            query: Option<String>,
            #[serde(default)]
            part: Option<String>,
            #[serde(default)]
            range: Option<Range>,
        }
        let args: Args = parse(arguments)?;
        let range = args.range.unwrap_or_default();
        match (args.id, args.path, args.query) {
            (Some(id), None, None) => {
                if let Some(culled) = self.culled_id(&id) {
                    return self.recall_culled(culled, range.offset);
                }
                let own = self.recall_agent();
                let scope = scope_recall::requested(&id, &own)?;
                let selection = Selection::parse(args.part.as_deref())?;
                let found = self.found_scope(&self.recall_store(), scope)?;
                let name = found.scope.to_string();
                let text = self.render_found(&found, selection, range.offset, range.limit)?;
                self.emit(SessionEvent::ScopeRecalled {
                    id: name,
                    tokens: crate::breakdown::estimate_tokens(&text),
                });
                Ok(text)
            }
            (None, Some(path), None) => self.recall_path(&path, range.offset, range.limit),
            (None, None, Some(query)) => Ok(self.recall_query(&query)),
            _ => Err("recall_scope takes exactly one of id, path and query".into()),
        }
    }

    /// Whose stored items this agent reads: its own, or for a fork its source's.
    pub(super) fn recall_agent(&self) -> AgentKey {
        match &self.fork {
            Some(fork) => AgentKey::of_agent(&fork.source),
            None => self.scope_agent(),
        }
    }

    /// The part of the store recall reads. Writes go through [`Self::scope_store`].
    pub(super) fn recall_store(&self) -> ScopeStore {
        match &self.fork {
            Some(_) => {
                ScopeStore::at(self.shared.scopes_dir.clone()).for_agent(self.recall_agent())
            }
            None => self.scope_store(),
        }
    }

    /// The number of the culled item `id` names (`m3`, or `<agent>/m3` for this agent's own).
    fn culled_id(&self, id: &serde_json::Value) -> Option<u64> {
        let own = ScopeRef::new(self.recall_agent(), 0).to_string();
        let prefix = own.strip_suffix('0').unwrap_or_default();
        let text = id.as_str()?.trim();
        let text = text.strip_prefix(prefix).unwrap_or(text);
        text.strip_prefix('m')?.parse().ok()
    }

    fn found_scope(&self, store: &ScopeStore, scope: ScopeRef) -> Result<Found, String> {
        let mut found = match &self.fork {
            // A fork has no book of its source: the inherited conversation must name the copy.
            Some(_) => scope_recall::find_named(store, &[], &self.messages, scope),
            None => scope_recall::find(store, &self.scopes, &self.messages, scope),
        }?;
        found.stored = found.stored.settled();
        Ok(found)
    }

    fn render_found(
        &self,
        found: &Found,
        selection: Selection,
        offset: usize,
        limit: Option<usize>,
    ) -> Result<String, String> {
        let bound = spill::threshold_chars(
            self.expected_window(),
            self.shared.harness.result_spill_min_chars as usize,
        );
        let summary = Some(found.named.summary.as_str()).filter(|summary| !summary.is_empty());
        scope_recall::render(
            &found.stored,
            &Recall {
                scope: &found.scope,
                selection,
                offset,
                limit,
                bound,
                reader: Reader {
                    local: self.model.local,
                    spec: &self.model.spec,
                },
                summary,
                outcome: &found.named.line.outcome,
            },
        )
    }

    /// The stored items the conversation still names, newest first, and whether some were left
    /// out because only a model on this machine may read them.
    fn stored_items(&self) -> (Vec<Item>, bool) {
        let store = self.recall_store();
        let own = self.recall_agent();
        let mut items: Vec<(usize, Item)> = Vec::new();
        for id in store.micro_ids(false) {
            let Some(micro) = store.get_micro(id).filter(|micro| self.culled_named(micro)) else {
                continue;
            };
            let part = micro.part.settled();
            let at = self
                .messages
                .iter()
                .position(|message| {
                    matches!(message, ChatMessage::Tool { tool_call_id, .. }
                        if *tool_call_id == micro.call_id)
                })
                .unwrap_or(0);
            items.push((
                at,
                Item {
                    place: Place::Culled(id),
                    id: format!("m{id}"),
                    tool: micro.tool,
                    key: micro.key,
                    label: part.label,
                    untrusted: part.untrusted,
                    local_only: part.local_only,
                    about: String::new(),
                    content: part.content,
                },
            ));
        }
        for id in store.ids() {
            let scope = ScopeRef::new(own.clone(), id);
            let Ok(found) = self.found_scope(&store, scope.clone()) else {
                continue;
            };
            // A summary was written from every part, so one local-only part keeps it local.
            let summary = if self.model.local || found.stored.parts.iter().all(|p| !p.local_only) {
                found.named.summary.as_str()
            } else {
                ""
            };
            let about = format!("{} {summary}", found.named.line.title);
            for (index, part) in found.stored.parts.iter().enumerate() {
                let Some(tool) = part.tool_name.clone() else {
                    continue;
                };
                let arguments = part
                    .arguments
                    .as_deref()
                    .and_then(|text| serde_json::from_str(text).ok())
                    .unwrap_or(serde_json::Value::Null);
                items.push((
                    found.stored.opened_at_message + index,
                    Item {
                        place: Place::Part(id, index + 1),
                        id: scope.to_string(),
                        tool,
                        key: crate::cull::key_of(&arguments),
                        label: part.label,
                        untrusted: part.untrusted,
                        local_only: part.local_only,
                        about: about.clone(),
                        content: part.content.clone(),
                    },
                ));
            }
        }
        items.sort_by_key(|item| std::cmp::Reverse(item.0));
        let all = items.len();
        let items: Vec<Item> = items
            .into_iter()
            .map(|(_, item)| item)
            .filter(|item| self.model.local || !item.local_only)
            .collect();
        let hidden = items.len() < all;
        (items, hidden)
    }

    fn recall_path(
        &self,
        path: &str,
        offset: usize,
        limit: Option<usize>,
    ) -> Result<String, String> {
        let root = self.workspace.root().display().to_string();
        let (items, hidden) = self.stored_items();
        let matches = scope_search::path_key(path, &root)
            .map(|wanted| scope_search::by_path(&items, &wanted, &root))
            .unwrap_or_default();
        let shown: Vec<&Item> = matches
            .iter()
            .take(scope_search::TOP)
            .map(|at| &items[*at])
            .collect();
        let Some(newest) = shown.first() else {
            return Ok(format!("no stored item has that path{}", left_out(hidden)));
        };
        let material = match newest.place {
            Place::Culled(id) => self.recall_culled(id, offset)?,
            Place::Part(id, n) => {
                let scope = ScopeRef::new(self.recall_agent(), id);
                let found = self.found_scope(&self.recall_store(), scope)?;
                self.render_found(&found, Selection::Call(n), offset, limit)?
            }
        };
        let list: Vec<String> = shown
            .iter()
            .map(|item| scope_search::describe(item, None))
            .collect();
        let body = format!(
            "Matching items, newest first{}:\n{}\nThe newest:\n{material}",
            left_out(hidden),
            list.join("\n")
        );
        Ok(scope_search::framed("path", &shown, &body))
    }

    fn recall_query(&self, query: &str) -> String {
        let (items, hidden) = self.stored_items();
        let shown: Vec<&Item> = scope_search::search(&items, query)
            .into_iter()
            .map(|at| &items[at])
            .collect();
        if shown.is_empty() {
            return format!("no stored item matches{}", left_out(hidden));
        }
        let list: Vec<String> = shown
            .iter()
            .map(|item| scope_search::describe(item, Some(query)))
            .collect();
        let body = format!("Best matches{}:\n{}", left_out(hidden), list.join("\n"));
        scope_search::framed("search", &shown, &body)
    }

    /// This agent's name for its scope `id`: a bare id for the root agent, `<agent>/<id>` for a
    /// subagent, as its summary blocks and stubs write it.
    fn scope_name(&self, id: ScopeId) -> ScopeRef {
        ScopeRef::new(self.scope_agent(), id)
    }

    /// `begin_task`: opens an explicit scope at this point of the conversation; what the agent
    /// reads from here belongs to it.
    pub(super) fn begin_task(&mut self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            title: String,
        }
        let args: Args = parse(arguments)?;
        let title = clean_line(&args.title, MAX_TASK_TITLE_CHARS);
        if title.is_empty() {
            return Err("a task needs a title".into());
        }
        let at = self.messages.len();
        let changes = self.scopes.handle(
            &ScopeEvent::BeginTask {
                title: title.clone(),
            },
            at,
        );
        self.announce_scopes(&changes);
        let opened = changes.iter().find_map(|change| match change {
            ScopeChange::Opened(id) => Some(*id),
            ScopeChange::Closed(_) => None,
        });
        match opened {
            Some(id) => {
                let name = self.scope_name(id);
                Ok(format!(
                    "task {name} begun: \"{title}\". What you read from now on belongs to it. \
                     When you call end_task, its tool results are summarised and moved out of \
                     the conversation (unless they are small), and recall_scope(id={name}) reads \
                     them back."
                ))
            }
            None => Err(
                "no task was begun: a task may sit inside a plan step but no deeper, and a \
                 session begins a bounded number of them; end the open task first"
                    .into(),
            ),
        }
    }

    /// `end_task`: closes the innermost scope `begin_task` opened. Its results leave before the
    /// next model call, as a finished plan step's do.
    pub(super) fn end_task(&mut self, _arguments: &str) -> Result<String, String> {
        let open: Option<(ScopeId, String)> = self
            .scopes
            .open_scopes()
            .into_iter()
            .rev()
            .find(|scope| scope.kind == ScopeKind::Explicit)
            .map(|scope| (scope.id, scope.title));
        let Some((id, title)) = open else {
            return Err("no task is open: end_task closes the task begin_task began".into());
        };
        let at = self.messages.len();
        let changes = self.scopes.handle(&ScopeEvent::EndTask, at);
        self.announce_scopes(&changes);
        let name = self.scope_name(id);
        Ok(format!(
            "task {name} ended: \"{title}\". Its tool results are summarised and moved out of the \
             conversation before your next step (unless they are small); recall_scope(id={name}) \
             reads them back."
        ))
    }
}

/// What a result says when entries were kept from this model.
fn left_out(hidden: bool) -> &'static str {
    if hidden {
        " (some entries were not searched: only a model on this machine may read them)"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope_store::AgentKey;

    #[test]
    fn the_id_schema_takes_the_forms_a_summary_block_writes() {
        let spec = recall_scope_spec();
        let id = &spec.parameters["properties"]["id"];
        assert_eq!(id["type"], serde_json::json!(["integer", "string"]));
        // What a subagent's block says (`recall_scope(id=t1/7)`), and the number forms, all
        // name the same scope of that subagent.
        let t1 = AgentKey::subagent("t1");
        let own = ScopeRef::new(t1.clone(), 7);
        for value in [
            serde_json::json!("t1/7"),
            serde_json::json!(" t1/7 "),
            serde_json::json!("7"),
            serde_json::json!(7),
        ] {
            assert_eq!(
                scope_recall::requested(&value, &t1),
                Ok(own.clone()),
                "{value}"
            );
        }
        // The root's string form is its bare number.
        assert_eq!(
            scope_recall::requested(&serde_json::json!("7"), &AgentKey::Root),
            Ok(ScopeRef::root(7))
        );
        assert!(scope_recall::requested(&serde_json::json!("t1/7"), &AgentKey::Root).is_err());
    }
}
