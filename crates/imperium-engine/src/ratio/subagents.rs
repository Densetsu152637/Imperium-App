//! A program's `agents.spawn`, `spawn_as`, `join`, `join_as` and `delegate`, run as the engine's
//! subagents. Each is a `spawn_agent`, `await_tasks` or `resume_agent` call that passes the same
//! frame, permission and hook checks as the program's own `tools.call_tool`.

use std::sync::Arc;

use ::ratio::{Labels, Value};
use ::ratio::frame::FrameCtx;
use ::ratio::host::{
    DeniedBy, EffectCtx, HostError, HostFuture, Labelled, Operation, ToolInvocation,
};
use serde_json::{Map, Value as Json, json};

use super::gate::{Begun, CallOutcome, outcome_of};
use super::typed::value_of;
use super::{RatioHost, ready};

/// The most engine-side repairs a `spawn_agent` call takes.
const MAX_ENGINE_REPAIRS: i64 = 8;

/// What the host keeps of a subagent a program started: what a workflow run reports and charges.
#[derive(Debug, Clone, Default)]
#[allow(dead_code)] // `tags`, `usage` and `cost_usd` are read by workflow runs.
pub(crate) struct SubagentTask {
    pub tags: Vec<String>,
    pub model: String,
    /// The subagent's token usage as of its latest collected report.
    pub usage: Json,
    pub cost_usd: Option<f64>,
    /// The JSON Schema of the type a `spawn_as` asked for.
    schema: Option<Json>,
    /// The subagent runs a harness of its own (`package:`), which decides its report.
    package: bool,
    /// The latest report collected, kept so that a second join reads it again.
    collected: Option<Json>,
}

fn arg<'a>(op: &'a Operation, name: &str) -> Option<&'a Value> {
    op.args
        .iter()
        .find(|(n, _)| &**n == name)
        .map(|(_, value)| value)
        .filter(|value| !value.is_none())
}

fn invalid(message: impl Into<String>) -> HostError {
    HostError::Invalid {
        message: message.into(),
    }
}

fn unsupported(message: impl Into<String>) -> HostError {
    HostError::Unsupported {
        message: message.into(),
    }
}

/// Ratio's tier names as the engine's.
fn engine_tier(tier: &str) -> Result<&'static str, HostError> {
    match tier {
        "basic" => Ok("basic"),
        "standard" => Ok("standard"),
        "strong" | "frontier" => Ok("frontier"),
        other => Err(invalid(format!("no tier `{other}`"))),
    }
}

/// Ratio's `Budget` as `spawn_agent`'s: a cap the engine cannot hold a subagent to is refused,
/// never dropped.
fn engine_budget(budget: &Json) -> Result<Json, HostError> {
    let mut out = Map::new();
    let Some(fields) = budget.as_object() else {
        return Err(invalid("`budget` is not a record"));
    };
    for (name, value) in fields.iter().filter(|(_, value)| !value.is_null()) {
        match name.as_str() {
            "tokens" | "model_calls" => {
                out.insert(name.clone(), value.clone());
            }
            "cost" => {
                let usd = value
                    .as_str()
                    .map(|text| text.trim_start_matches('$'))
                    .and_then(|text| text.parse::<f64>().ok())
                    .ok_or_else(|| invalid("`budget.cost` could not be read"))?;
                out.insert("cost_usd".into(), json!(usd));
            }
            other => {
                return Err(unsupported(format!(
                    "a subagent's budget cannot cap `{other}`"
                )));
            }
        }
    }
    Ok(Json::Object(out))
}

impl RatioHost {
    /// Where a journalled workflow run notes what its program started, beside its tape.
    fn started_file(&self) -> Option<std::path::PathBuf> {
        let journal = self.workflow.as_ref()?.journal()?;
        Some(journal.tape.with_extension("agents.json"))
    }

    fn started(file: &std::path::Path) -> Map<String, Json> {
        std::fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Notes what a join needs of subagent `id`: a resumed run's spawn is answered from the
    /// tape, so its new host never sees the start.
    fn keep_started(&self, id: &str, task: &SubagentTask) {
        let Some(file) = self.started_file() else {
            return;
        };
        // Parallel spawns write one after another.
        let _writing = super::lock(&self.subagents);
        let mut all = Self::started(&file);
        all.insert(
            id.to_owned(),
            json!({
                "tags": task.tags,
                "model": task.model,
                "schema": task.schema,
                "package": task.package,
            }),
        );
        if let Err(error) = std::fs::write(&file, Json::Object(all).to_string()) {
            tracing::warn!(%error, "a workflow run's subagent could not be noted");
        }
    }

    /// The subagent `id` an earlier attempt of this run started.
    fn recall_started(&self, id: &str) -> Option<SubagentTask> {
        let all = Self::started(&self.started_file()?);
        let noted = all.get(id)?;
        let task = SubagentTask {
            tags: serde_json::from_value(noted["tags"].clone()).unwrap_or_default(),
            model: noted["model"].as_str().unwrap_or_default().to_owned(),
            schema: Some(noted["schema"].clone()).filter(|schema| !schema.is_null()),
            package: noted["package"] == json!(true),
            ..SubagentTask::default()
        };
        super::lock(&self.subagents).insert(id.to_owned(), task.clone());
        Some(task)
    }

    /// What the program's subagents did, by task id.
    #[allow(dead_code)] // Read by workflow runs.
    pub(crate) fn subagent_tasks(&self) -> std::collections::BTreeMap<String, SubagentTask> {
        super::lock(&self.subagents).clone()
    }

    pub(super) fn agents_operation(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        op: Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        match &*op.builtin {
            "agents.spawn" | "agents.spawn_as" | "agents.delegate" => {
                let delegate = &*op.builtin == "agents.delegate";
                let started = self.start_subagent(&frame, &cx, &op);
                let host = Arc::clone(&self);
                self.spawn(async move {
                    let id = started?.await?;
                    if !delegate {
                        return Ok(Value::text(&id));
                    }
                    let report = host.collect_subagent(frame, cx, &id).await?;
                    host.task_report(&id, &report)
                })
            }
            "agents.join" | "agents.join_as" => {
                if arg(&op, "timeout").is_some() {
                    return ready(Err(unsupported("a join with a `timeout` is not answered")));
                }
                let typed = &*op.builtin == "agents.join_as";
                let id = match arg(&op, "task").and_then(Value::as_text) {
                    Some(id) => id.to_owned(),
                    None => return ready(Err(invalid("`task` is not a subagent task"))),
                };
                let known = super::lock(&self.subagents).get(&id).cloned();
                let Some(task) = known.or_else(|| self.recall_started(&id)) else {
                    return ready(Err(HostError::NotFound {
                        message: format!("`{id}` is not a subagent this program started"),
                    }));
                };
                let attempt = arg(&op, "attempt").and_then(Value::as_int).unwrap_or(0);
                let violations = arg(&op, "violations").map(|value| self.json_of(value));
                let host = Arc::clone(&self);
                self.spawn(async move {
                    let report = match task.collected.clone() {
                        // The subagent already spent its own repairs: it is not asked again.
                        Some(report) if attempt == 0 || report["mismatch"] == json!(true) => report,
                        Some(_) => {
                            let asked = format!(
                                "Your report does not match what was asked: {}. Give the whole \
                                 corrected report again{}.",
                                violations.unwrap_or_default(),
                                if task.package {
                                    " as JSON only"
                                } else {
                                    " with submit_report"
                                }
                            );
                            host.subagent_call(
                                &frame,
                                &cx,
                                "resume_agent",
                                &json!({ "agent_id": id, "text": asked }),
                            )?
                            .await?;
                            host.collect_subagent(frame, cx, &id).await?
                        }
                        None => host.collect_subagent(frame, cx, &id).await?,
                    };
                    if typed {
                        typed_report(&task, &report)
                    } else {
                        host.task_report(&id, &report)
                    }
                })
            }
            other => ready(Err(unsupported(format!(
                "`{other}` is not answered by RatioHost yet"
            )))),
        }
    }

    /// Runs one of the engine's delegation tools as the program's own call of it, and answers
    /// with the values the agent gives back.
    fn subagent_call(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        tool: &str,
        arguments: &Json,
    ) -> Result<HostFuture<Result<Json, HostError>>, HostError> {
        let call = ToolInvocation {
            tool: tool.into(),
            builtin: "tools.call_tool".into(),
            args: vec![("arguments".into(), value_of(arguments)?)],
            secret: false,
            in_defer: false,
        };
        let Begun::Dispatch(mut dispatch) = self.begin_call(frame, &call)? else {
            return Err(HostError::Denied {
                by: DeniedBy::Attenuation,
                message: format!("`{tool}` is not run through the agent here"),
            });
        };
        dispatch.agents = true;
        let (id, name) = (dispatch.id.clone(), dispatch.name.clone());
        let done = self.run_dispatch(dispatch, cx.clone(), false);
        Ok(self.spawn(async move {
            let done = done.await?;
            if done.outcome != CallOutcome::Ok {
                let text = done.text.clone();
                return Err(match outcome_of(done, &id, &name) {
                    Err(error) => error,
                    Ok(_) => invalid(text),
                });
            }
            serde_json::from_str(&done.text)
                .map_err(|_| invalid(format!("`{name}`: its result could not be read")))
        }))
    }

    /// Starts the subagent a `spawn`, `spawn_as` or `delegate` asks for; answers its task id.
    fn start_subagent(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> Result<HostFuture<Result<String, HostError>>, HostError> {
        // `spawn` takes its options flat, the others as one `SpawnOpts` record.
        let opts: Json = if &*op.builtin == "agents.spawn" {
            Json::Object(
                op.args
                    .iter()
                    .filter(|(name, value)| !value.is_none() && &**name != "brief")
                    .map(|(name, value)| (name.to_string(), self.json_of(value)))
                    .collect(),
            )
        } else {
            arg(op, "opts").map_or_else(|| json!({}), |value| self.json_of(value))
        };
        let brief = arg(op, "brief")
            .and_then(Value::as_text)
            .ok_or_else(|| invalid("`brief` is missing"))?;
        let mut arguments = Map::new();
        arguments.insert("brief".into(), json!(brief));
        for name in [
            "agent",
            "tags",
            "effort",
            "access",
            "knowledge",
            "title",
            "location",
            "single_call",
        ] {
            if let Some(value) = opts.get(name).filter(|value| !value.is_null()) {
                arguments.insert(name.into(), value.clone());
            }
        }
        if let Some(tier) = opts.get("tier").and_then(Json::as_str) {
            arguments.insert("tier".into(), json!(engine_tier(tier)?));
        }
        if let Some(model) = opts.get("model").filter(|value| !value.is_null()) {
            let name = super::ops::model_name_of(model)
                .ok_or_else(|| invalid("`model` names no model"))?;
            arguments.insert("model".into(), json!(name));
        }
        if let Some(budget) = opts.get("budget").filter(|value| !value.is_null()) {
            arguments.insert("budget".into(), engine_budget(budget)?);
        }
        let package = arg(op, "package").and_then(Value::as_text);
        if let Some(package) = package {
            arguments.insert("harness".into(), json!(package));
        }
        let schema = arg(op, "report_schema").map(|value| self.json_of(value));
        // A type the engine cannot check, or a harness of the subagent's own, is checked by
        // Ratio alone, from the report's text.
        if let Some(schema) = schema
            .as_ref()
            .filter(|schema| package.is_none() && crate::agent::report_schema_supported(schema))
        {
            let repairs = arg(op, "repairs").and_then(Value::as_int).unwrap_or(2);
            arguments.insert("report_schema".into(), schema.clone());
            arguments.insert(
                "repairs".into(),
                json!(repairs.clamp(0, MAX_ENGINE_REPAIRS)),
            );
        }
        let tags = opts["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tag| tag.as_str().map(str::to_owned))
            .collect();
        let task = SubagentTask {
            tags,
            schema,
            package: package.is_some(),
            ..SubagentTask::default()
        };
        let run = self.subagent_call(frame, cx, "spawn_agent", &Json::Object(arguments))?;
        let host = Arc::clone(self);
        Ok(self.spawn(async move {
            let started = run.await?;
            let id = started["task_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| invalid("no subagent task id came back"))?
                .to_owned();
            let model = started["model"].as_str().unwrap_or_default().to_owned();
            let task = SubagentTask { model, ..task };
            host.keep_started(&id, &task);
            super::lock(&host.subagents).insert(id.clone(), task);
            Ok(id)
        }))
    }

    /// Waits for subagent `id` and records what it reported.
    async fn collect_subagent(
        self: &Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        id: &str,
    ) -> Result<Json, HostError> {
        let run = self.subagent_call(&frame, &cx, "await_tasks", &json!({ "task_ids": [id] }))?;
        let report = run.await?["reports"]
            .as_array()
            .and_then(|all| all.iter().find(|report| report["task_id"] == json!(id)))
            .cloned()
            .ok_or_else(|| HostError::ToolFailed {
                message: Labelled::plain(format!("the report of `{id}` was not collected")),
                data: Value::none(),
            })?;
        if let Some(task) = super::lock(&self.subagents).get_mut(id) {
            if let Some(model) = report["model"].as_str() {
                task.model = model.to_owned();
            }
            task.usage = report["usage"].clone();
            task.cost_usd = report["cost_usd"].as_f64();
            task.collected = Some(report.clone());
        }
        Ok(report)
    }

    /// The `TaskReport` record of a collected report.
    fn task_report(&self, id: &str, report: &Json) -> Result<Value, HostError> {
        let is = |name: &str| report[name] == json!(true);
        let status = if is("paused") {
            "paused"
        } else if is("ok") {
            "done"
        } else if is("unfinished") {
            "interrupted"
        } else {
            "failed"
        };
        let text = report["report"].as_str().unwrap_or_default();
        Value::record(vec![
            ("task", Value::text(id)),
            ("ok", Value::bool(is("ok"))),
            ("report", Value::text(text)),
            ("question", Value::none()),
            ("usage", Value::none()),
            ("status", self.enum_value("AgentStatus", status, None)?),
            ("unfinished", Value::bool(is("unfinished"))),
        ])
        .map_err(|fault| invalid(format!("{fault:?}")))
    }
}

/// The value `join_as` returns, which Ratio checks against its type: the accepted report, never
/// its text. A task whose repairs ran out gives a value its type rejects, so that the join
/// raises `SchemaMismatch`.
fn typed_report(task: &SubagentTask, report: &Json) -> Result<Value, HostError> {
    let failed = |message: String| HostError::ToolFailed {
        message: Labelled::plain(message),
        data: Value::none(),
    };
    // Ratio decodes the report against the program's type from a `Json` value, nothing else.
    let decodable = |value: &Json| {
        Value::json_from_str(&value.to_string(), Labels::default())
            .map_err(|fault| failed(format!("the report is too large to return ({fault:?})")))
    };
    let text = report["report"].as_str().unwrap_or_default();
    if report["mismatch"] == json!(true) {
        return match task
            .schema
            .as_ref()
            .and_then(crate::agent::unmatched_report)
        {
            Some(value) => decodable(&value),
            None => Err(failed(text.to_owned())),
        };
    }
    if report["ok"] != json!(true) {
        return Err(failed(format!("the subagent did not finish: {text}")));
    }
    if !report["accepted"].is_null() {
        return decodable(&report["accepted"]);
    }
    let string = task
        .schema
        .as_ref()
        .is_some_and(|schema| schema["type"] == json!("string"));
    match serde_json::from_str::<Json>(text.trim()) {
        Ok(value) if !string => decodable(&value),
        _ => decodable(&Json::from(text)),
    }
}

#[cfg(test)]
mod tier_tests {
    use super::engine_tier;

    #[test]
    fn every_program_tier_is_one_a_spawn_reads() {
        for tier in ["basic", "standard", "strong", "frontier"] {
            let named = engine_tier(tier).expect("a known tier");
            assert!(named.parse::<imperium_config::Tier>().is_ok(), "{tier}");
        }
    }
}
