use super::*;

mod chunks;
mod controls;
mod harness;
mod hooked;
mod ratio_agents;
mod remote;
mod report;
mod resume;
mod retry;
mod spawn;
mod takeover;
mod task;

pub(super) use hooked::TurnSpawns;

pub(crate) use resume::{
    cancel_subagent, resume_subagent, resume_subagent_as, resume_subagent_held,
};
pub(super) use retry::named_agent;

use retry::{Retry, run_escalating};
use task::Abandonment;

impl Agent {
    /// The authority a subagent this agent starts may not exceed: the scope of the harness
    /// frame whose call is starting it (Imperium's own record of that frame, never what the
    /// program supplied), else this agent's own: its tools, whether anyone
    /// attends, and the caps of the session's harness when this is its root agent.
    pub(in crate::agent) fn delegation_scope(&self) -> ::ratio::frame::Scope {
        if let Some(scope) = &self.dispatch_scope {
            return (**scope).clone();
        }
        let caps = (self.id == ROOT_AGENT)
            .then(|| lock(&self.shared.ratio_harness).clone())
            .flatten()
            .map_or((None, None), |harness| {
                (harness.cost_cap, harness.token_cap)
            });
        let tools = self.tool_universe().0;
        crate::ratio::authority(
            Some(tools.iter().map(|tool| tool.name.as_str())),
            true,
            self.shared.attended,
            caps.0,
            caps.1,
        )
    }

    /// Whether routing would take the model-table row `which` (a table id or a spec) for
    /// `request`, as a ranking of that row alone decides: its tier, location and capabilities
    /// (tools, vision, long context) must suit, and its queue must not be backed up. `None` when
    /// no such row exists, so nothing is known about the model.
    fn row_fits(&self, which: &str, request: TaskRequest<'_>, floor: Tier) -> Option<bool> {
        let row = self
            .shared
            .catalog
            .iter()
            .find(|row| row.model.spec == which || row.id == which)?;
        // Asked for by name, so the row's being reached only by a rule or a name does not count
        // against it.
        let mut alone = row.clone();
        alone.named_only = false;
        alone.cpu_lane = false;
        // The rules match at the task's own tier (the default one included), and the row must
        // meet the floor: the call's tier, or the lowest, and a matching rule's.
        // Only whether it fits: who may choose it is judged elsewhere.
        let picked = crate::model::route_fits(
            alone,
            &self.shared.routing,
            &self.model,
            request,
            floor,
            self.shared.local.as_deref(),
        );
        Some(!picked.fell_back && picked.model.spec == row.model.spec)
    }

    /// Starts `agent` on `brief` as its own task. (A plain function, so the async tool functions
    /// that call it do not contain the subagent's own future.)
    fn launch_subagent(
        &mut self,
        agent: Agent,
        brief: String,
        task_id: &str,
        retry: Option<Retry>,
        slot: Option<crate::workflow_run::WorkflowSlot>,
    ) {
        let spawned = json!({"task_id": task_id, "brief": brief, "model": agent.model.spec});
        // Each subagent is its own task, so subagents run in parallel across the runtime's threads.
        let end = Abandonment::of(&agent);
        let run = end.or(run_escalating(agent, brief, spawned, retry));
        let handle = tokio::spawn(async move {
            // A workflow run's agent counts against its cap for as long as it runs.
            let _slot = slot;
            run.await
        });
        self.tasks.insert(task_id.to_string(), handle);
        // Spawned while its run was being stopped: it is cancelled like the others.
        if self
            .shared
            .controls
            .workflow
            .get()
            .is_some_and(|run| run.halted())
        {
            self.shared.controls.abandon(task_id);
        }
        self.pausable_tasks.insert(task_id.to_string());
    }

    /// Refuses a hosted model for a task delegated from a conversation that holds labelled
    /// (secret) data: its brief is written from that conversation.
    fn refuse_hosted_if_labelled(&self, model: &ResolvedModel) -> Result<(), String> {
        if self.labelled != 0 && !model.local {
            return Err(format!(
                "this conversation holds labelled (secret) data, so no task delegated from it \
                 runs on the hosted model {}; route it to a local model",
                model.spec
            ));
        }
        Ok(())
    }
}

/// What a writer subagent is told about its worktrees.
pub(super) fn writer_prompt(start: &imperium_tools::WriterStart) -> String {
    let mut text = format!(
        "You are a writer with worktrees of your own on branch {}: your folders are copies of \
         the project made from its last commit, other agents' edits do not reach them, and \
         yours do not reach the project's checkout. Edit freely there; do not switch branches \
         or touch other worktrees. When you stop, your changes are committed on the branch \
         for the delegator to merge, so you need not commit them.",
        start.branch
    );
    if !start.notice.is_empty() {
        text.push(' ');
        text.push_str(&start.notice);
        text.push('.');
    }
    text
}

/// `text` cut to `max` characters, with a marker when anything was dropped.
pub(super) fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}\n[report truncated to fit the merge window]")
}

/// Whether a report calls for a stronger route: the task failed, or the subagent said it is not
/// confident (its report's first line is exactly `CONFIDENCE: LOW`). A paused task is neither.
pub(super) fn needs_escalation(report: &TaskReport) -> bool {
    // A used-up wallet ends paid work: it is never a reason to try a stronger paid route.
    if report.paused || report.budget_stopped {
        return false;
    }
    !report.ok
        || report
            .report
            .lines()
            .next()
            .is_some_and(|line| line.trim() == LOW_CONFIDENCE)
}

/// The first line of a report whose subagent is not confident in it.
const LOW_CONFIDENCE: &str = "CONFIDENCE: LOW";

/// Why a message to subagent `id` (on `model`, `None` when unknown) is refused: one written
/// from a labelled conversation (`labelled`) never reaches a hosted model.
fn steer_refusal(labelled: u32, model: Option<&ResolvedModel>, id: &str) -> Option<String> {
    (labelled != 0 && model.is_none_or(|model| !model.local)).then(|| {
        format!(
            "this conversation holds labelled (secret) data and {id} runs on a hosted model, so the message was not sent"
        )
    })
}

impl Shared {
    /// Whether the session's own model is local: its work then stays on this machine until the
    /// user switches it, or chooses a hosted model themselves.
    pub(crate) fn local_session(&self) -> bool {
        self.agents
            .model(ROOT_AGENT)
            .is_some_and(|model| crate::model::is_in(&self.catalog, &model, Location::Local))
    }

    /// Whether a local session keeps work off `model` (a table id or spec): it is hosted. A
    /// choice of the user counts only for the task it was written for, so nothing that starts
    /// no task of theirs asks for an exception; a subagent's own is in its record
    /// ([`Shared::keeps_agent_off`]).
    pub(crate) fn keeps_off(&self, model: &str) -> bool {
        self.local_session() && self.is_hosted(model)
    }

    /// Whether `model` (a table id or spec) runs on someone else's machine.
    fn is_hosted(&self, model: &str) -> bool {
        match self
            .catalog
            .iter()
            .find(|row| row.id == model || row.model.spec == model)
        {
            Some(row) => row.location == Location::Cloud,
            // Not a row of the table: local only when its endpoint is this machine's.
            None => !model
                .split_once(':')
                .is_some_and(|(endpoint, _)| imperium_config::is_local_endpoint(endpoint)),
        }
    }

    /// Why the session may not switch to `target` now: it is local and a subagent the user did
    /// not pick a model for still runs on a hosted one.
    pub(crate) fn hosted_subagent_in_the_way(&self, target: &ResolvedModel) -> Option<String> {
        if !target.local {
            return None;
        }
        self.agents
            .list()
            .into_iter()
            .find(|running| {
                running.agent_id != ROOT_AGENT
                    && running.status == AgentStatus::Running
                    && self.is_hosted(&running.model)
                    && !self.agents.chose(&running.agent_id, &running.model)
            })
            .map(|running| format!("{} ({})", running.agent_id, running.model))
    }

    /// Whether nothing new may go to subagent `id`, which runs on `model`, as of now.
    pub(crate) fn keeps_agent_off(&self, id: &str, model: &str) -> bool {
        self.keeps_off(model) && !self.agents.chose(id, model)
    }
}

pub(crate) use ratio_agents::{report_schema_supported, unmatched_report};

#[cfg(test)]
mod label_tests {
    use super::retry::transcript_digest;
    use super::task::stopped_on_cancel;
    use super::*;

    fn model(local: bool) -> ResolvedModel {
        ResolvedModel {
            spec: "x:m".into(),
            endpoint: imperium_models::Endpoint {
                base_url: String::new(),
                api_key: None,
            },
            model: "m".into(),
            local,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
            pricing: None,
        }
    }

    /// A fresh agent that takes a hard-failed task over is told what the first one did.
    #[test]
    fn the_transcript_digest_lists_calls_and_latest_words() {
        let messages = vec![
            ChatMessage::Assistant {
                content: Some("looking at the parser".into()),
                tool_calls: vec![imperium_api::ToolCall {
                    id: "c1".into(),
                    kind: "function".into(),
                    function: imperium_api::FunctionCall {
                        name: "read_file".into(),
                        arguments: r#"{"path":"a.rs"}"#.into(),
                    },
                }],
            },
            ChatMessage::Tool {
                tool_call_id: "c1".into(),
                content: "fn main() {}".into(),
            },
        ];
        let digest = transcript_digest(&messages);
        assert!(digest.contains("called read_file"), "{digest}");
        assert!(digest.contains("a.rs"), "{digest}");
        assert!(digest.contains("said: looking at the parser"), "{digest}");
        assert!(transcript_digest(&[]).is_empty());
    }

    /// A message from a labelled conversation reaches a local subagent only: never a hosted
    /// one, nor one whose model is unknown; an unlabelled one goes anywhere.
    #[test]
    fn a_labelled_message_reaches_only_a_local_subagent() {
        let refused = steer_refusal(1, Some(&model(false)), "t1").expect("refused");
        assert!(
            refused.contains("labelled") && refused.contains("t1"),
            "{refused}"
        );
        assert!(steer_refusal(1, None, "t1").is_some());
        assert!(steer_refusal(1, Some(&model(true)), "t1").is_none());
        assert!(steer_refusal(0, Some(&model(false)), "t1").is_none());
        assert!(steer_refusal(0, None, "t1").is_none());
    }

    /// A harness subagent cancelled between queued turns reports the cancellation, not the
    /// last turn's reply; one cancelled after its last turn, or a native one, keeps it.
    #[test]
    fn a_cancel_between_queued_turns_is_the_report() {
        let done = || TurnOutcome {
            text: "done".into(),
            ok: true,
            paused: false,
            unfinished: false,
            usage: Usage::default(),
            cost_usd: Some(0.5),
        };
        let stopped = stopped_on_cancel(done(), Some("user:worker"), true, true);
        assert!(!stopped.ok);
        assert_eq!(
            stopped.text,
            "Cancelled before the harness user:worker ran."
        );
        assert_eq!(stopped.cost_usd, Some(0.5));
        assert!(stopped_on_cancel(done(), Some("user:worker"), true, false).ok);
        assert!(stopped_on_cancel(done(), None, true, true).ok);
        assert!(stopped_on_cancel(done(), Some("user:worker"), false, false).ok);
    }

    #[test]
    fn a_local_window_is_never_larger_than_what_the_server_holds() {
        use crate::runtime::local_first_window;
        // A table value larger than the planned context is not believed for a local model.
        assert_eq!(
            local_first_window(Some(262_144), Some(188_370)),
            Some(188_370)
        );
        // A smaller table value is the user's own limit and stays.
        assert_eq!(
            local_first_window(Some(32_768), Some(188_370)),
            Some(32_768)
        );
        assert_eq!(local_first_window(None, Some(65_536)), Some(65_536));
        // A hosted model (nothing planned) keeps its table value.
        assert_eq!(local_first_window(Some(200_000), None), Some(200_000));
        assert_eq!(local_first_window(None, None), None);
    }
}
