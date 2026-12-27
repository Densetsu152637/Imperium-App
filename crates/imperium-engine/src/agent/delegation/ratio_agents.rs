//! What a Ratio program's `agents.*` operation reads from the agent that ran it: the engine's
//! own tools answer in prose for a model, and the host needs values.

use serde_json::{Value, json};

use super::report::{SCHEMA_MISMATCH, read_report};
use crate::agent::*;
use crate::agents::ReportTask;

/// Whether the engine can hold a subagent to `schema` itself (`report_schema`).
pub(crate) fn report_schema_supported(schema: &Value) -> bool {
    ReportTask::asked(Some(schema.clone()), None).is_ok()
}

/// A value `schema` rejects, so that Ratio's own type check fails on it too; `None` when the
/// schema accepts anything.
pub(crate) fn unmatched_report(schema: &Value) -> Option<Value> {
    [
        json!(0),
        json!("no report"),
        json!([]),
        json!(true),
        json!({}),
    ]
    .into_iter()
    .find(|value| {
        let arguments = json!({ "report": value }).to_string();
        read_report(schema, &arguments).is_err()
    })
}

impl Agent {
    /// The text a host operation is answered with, in place of the tool's prose: the task a
    /// spawn started, or the reports `await_tasks` collected.
    pub(in crate::agent) fn ratio_agent_result(
        &mut self,
        name: &str,
        arguments: &str,
        text: &str,
    ) -> String {
        let collected = self.ratio_collected.take().unwrap_or_default();
        match name {
            "spawn_agent" => {
                let id = text
                    .strip_prefix("started ")
                    .and_then(|rest| rest.split(';').next())
                    .unwrap_or_default();
                let model = self.shared.agents.summary(id).map(|s| s.model);
                json!({ "task_id": id, "model": model }).to_string()
            }
            "resume_agent" => {
                let asked: Value = serde_json::from_str(arguments).unwrap_or_default();
                json!({ "task_id": asked["agent_id"] }).to_string()
            }
            "await_tasks" => {
                let reports: Vec<Value> = collected
                    .iter()
                    .map(|task| {
                        let summary = self.shared.agents.summary(&task.task_id);
                        let accepted = self
                            .shared
                            .agents
                            .report(&task.task_id)
                            .and_then(|report| report.accepted);
                        json!({
                            "task_id": task.task_id,
                            "ok": task.ok,
                            "report": task.report,
                            "paused": task.paused,
                            "unfinished": task.unfinished,
                            "accepted": accepted,
                            "mismatch": !task.ok && task.report.starts_with(SCHEMA_MISMATCH),
                            "model": task.model,
                            "usage": summary.as_ref().map(|s| &s.usage),
                            "cost_usd": summary.as_ref().and_then(|s| s.cost_usd),
                        })
                    })
                    .collect();
                json!({ "reports": reports }).to_string()
            }
            _ => text.to_owned(),
        }
    }
}
