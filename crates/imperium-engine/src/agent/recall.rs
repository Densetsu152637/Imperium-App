//! The agent's side of recall and of explicit tasks (see [`crate::scope_recall`]): the tools
//! `recall_scope`, `begin_task` and `end_task`. They are offered only with `harness.task_scope`
//! on; with it off this agent's list and conversation are what they were.

use super::*;
use crate::scope::{ScopeChange, ScopeEvent, ScopeId, ScopeKind};
use crate::scope_eject::clean_line;
use crate::scope_recall::{self, Reader, Recall, Selection};
use crate::scope_store::ScopeRef;

/// The longest task title kept.
const MAX_TASK_TITLE_CHARS: usize = 120;

impl Agent {
    /// The tools of task scopes, when they are this agent's: `recall_scope` always, and the
    /// `begin_task` / `end_task` pair for work without a plan.
    pub(super) fn scope_tool_specs(&self) -> Vec<ToolSpec> {
        if !self.scopes.enabled() {
            return Vec::new();
        }
        vec![recall_scope_spec(), begin_task_spec(), end_task_spec()]
    }

    /// `recall_scope`: one page of one of this agent's own ejected scopes, read back from its
    /// own part of the store when the stored copy is the one the conversation names, framed as
    /// data, with each part's label; a part this model may not read is withheld, and the result
    /// says so.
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
            id: serde_json::Value,
            #[serde(default)]
            part: Option<String>,
            #[serde(default)]
            range: Option<Range>,
        }
        let args: Args = parse(arguments)?;
        if let Some(id) = args
            .id
            .as_str()
            .and_then(|id| id.strip_prefix('m'))
            .and_then(|id| id.parse::<u64>().ok())
        {
            let offset = args.range.map_or(0, |range| range.offset);
            return self.recall_culled(id, offset);
        }
        let scope = scope_recall::requested(&args.id, &self.scope_agent())?;
        let selection = Selection::parse(args.part.as_deref())?;
        let found = scope_recall::find(&self.scope_store(), &self.scopes, &self.messages, scope)?;
        let range = args.range.unwrap_or_default();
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
                offset: range.offset,
                limit: range.limit,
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
        self.scopes.handle(&ScopeEvent::EndTask, at);
        let name = self.scope_name(id);
        Ok(format!(
            "task {name} ended: \"{title}\". Its tool results are summarised and moved out of the \
             conversation before your next step (unless they are small); recall_scope(id={name}) \
             reads them back."
        ))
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
