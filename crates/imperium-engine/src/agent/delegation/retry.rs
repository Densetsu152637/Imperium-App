use crate::agent::*;

use super::report;
use super::task::run_subagent;
use crate::ratio::{PinnedHooks, ProfileHook, ReviewDecision};

/// How many times an unfinished subagent is continued before its parent is told.
const MAX_CONTINUATIONS: u32 = 3;
/// The follow-up an unfinished subagent is continued with.
const CONTINUE_TEXT: &str = "You stopped before the task was done. Your conversation is kept: carry on from where you left off and finish it. If you were repeating the same step, take a different approach.";
/// The most characters of a transcript digest.
const TRANSCRIPT_CHARS: usize = 3_000;

/// What an agent did, for a fresh agent that takes its task over after a hard failure: each
/// tool call (name and the start of its arguments) and its latest words, newest last, clipped
/// to the end that matters.
pub(super) fn transcript_digest(messages: &[ChatMessage]) -> String {
    let mut lines = Vec::new();
    for message in messages {
        if let ChatMessage::Assistant {
            content,
            tool_calls,
        } = message
        {
            for call in tool_calls {
                let ran = effective_call(call);
                lines.push(format!(
                    "- called {} {}",
                    ran.function.name,
                    truncate(&ran.function.arguments, 120)
                ));
            }
            if let Some(text) = content.as_deref().filter(|text| !text.trim().is_empty()) {
                lines.push(format!("- said: {}", truncate(text.trim(), 300)));
            }
        }
    }
    let text = lines.join("\n");
    let skip = text.chars().count().saturating_sub(TRANSCRIPT_CHARS);
    text.chars().skip(skip).collect()
}

/// What a subagent needs to be retried on a stronger route when it fails.
pub(super) struct Retry {
    pub(super) tier: Tier,
    pub(super) location: Option<Location>,
    pub(super) tags: Vec<String>,
    pub(super) role: String,
    pub(super) workspace: Workspace,
    pub(super) effort: Option<Effort>,
    pub(super) single_call: bool,
    /// The task's deadline, which a retry's route must also meet.
    pub(super) deadline_s: Option<u32>,
    /// The agent file the task runs as, which the retry runs as too.
    pub(super) named: Option<crate::agents::NamedAgent>,
    /// The model the agent file named, which is the user's choice for this task.
    pub(super) file_model: Option<String>,
    /// The labels the task's conversation holds (its delegator's): a retry never goes to a
    /// hosted model while it holds any.
    pub(super) labelled: u32,
}

/// The tier a file's `tier` field names: `economy`, `specialist` or `frontier` (any case).
pub(super) fn parse_file_tier(text: &str) -> Option<Tier> {
    match text.trim().to_ascii_lowercase().as_str() {
        "economy" => Some(Tier::Basic),
        "specialist" => Some(Tier::Standard),
        "frontier" => Some(Tier::Frontier),
        _ => None,
    }
}

/// The tier of Imperium's own that a Claude model alias stands for: `haiku`, `sonnet` and `opus`
/// or a `claude-` id with one of them in its name, current or legacy (any case). `None` for any
/// other name.
pub(super) fn claude_alias_tier(name: &str) -> Option<Tier> {
    let lower = name.trim().to_ascii_lowercase();
    let family = |word: &str| match word {
        "haiku" => Some(Tier::Basic),
        "sonnet" => Some(Tier::Standard),
        "opus" => Some(Tier::Frontier),
        _ => None,
    };
    match lower.strip_prefix("claude-") {
        None => family(&lower),
        // `claude-sonnet-4-5`, and the older `claude-3-5-sonnet-20241022`: the first segment
        // that names a family decides.
        Some(rest) => rest.split(['-', '@', '[']).find_map(family),
    }
}

/// What a delegating call asks routing for.
pub(super) fn task_request<'a>(
    named: Option<&'a str>,
    tier: Tier,
    location: Option<Location>,
    tags: &'a [String],
    session: &'a str,
    single_call: bool,
    deadline_s: Option<u32>,
) -> TaskRequest<'a> {
    TaskRequest {
        named,
        tier,
        location,
        tags,
        session: Some(session),
        needs_tools: !single_call,
        deadline_s,
    }
}

/// What a named agent runs with: its instructions, and its tools: those its file lists that
/// `parent` (the delegator's tools) also has. Claude Code's tool names are mapped to Imperium's.
/// Names that match nothing are left out, with a note for the user.
pub(in crate::agent) fn named_agent(
    def: &imperium_extensions::AgentDef,
    parent: &[String],
) -> (crate::agents::NamedAgent, Vec<String>) {
    let mut notes = Vec::new();
    let tools = def.tools.as_ref().map(|listed| {
        let mut allowed: Vec<String> = Vec::new();
        for item in listed {
            let found = imperium_extensions::agents::resolve_tool(item, parent);
            if found.is_empty() {
                notes.push(format!(
                    "the agent {}: the tool {item} is not one of the tools available here, so it \
                     was left out",
                    def.name
                ));
            }
            for name in found {
                if !allowed.iter().any(|tool| tool == name) {
                    allowed.push(name.to_string());
                }
            }
        }
        allowed
    });
    if tools.as_ref().is_some_and(Vec::is_empty) {
        notes.push(format!(
            "the agent {} has none of the tools its file lists, so it runs with no tools",
            def.name
        ));
    }
    let named = crate::agents::NamedAgent {
        name: def.name.clone(),
        prompt: def.prompt.clone(),
        tools,
    };
    (named, notes)
}

/// Where a failed or unsure subagent is retried, and the labels its fresh agent carries; the
/// refusal (empty when there is nothing to say) when it must not be retried: the daemon chooses
/// the models, a budget waits for approval or is used up, no stronger route exists, or the task
/// holds secrets a hosted route must not see.
#[allow(clippy::too_many_arguments)]
fn route_retry(
    shared: &Arc<Shared>,
    id: &str,
    retry: &Retry,
    session_model: &ResolvedModel,
    failed_spec: &str,
    failed_local: bool,
    unsure: bool,
    attempt: u32,
) -> Result<(crate::model::Routed, u32), String> {
    // On an initiative turn the daemon chooses the models, not the agent: no escalation.
    if shared
        .launcher
        .as_ref()
        .is_some_and(|launcher| launcher.model_choice_ignored())
    {
        return Err(String::new());
    }
    // A budget the user has not approved, or declined, at the model that just ran: stop
    // rather than spend on a stronger one.
    if let Some(gate) = &shared.budget_gate
        && let crate::BudgetVerdict::Ask { .. } = gate.check(failed_spec)
    {
        return Err(format!(
            "{id} on {failed_spec} needs a stronger route but its budget is waiting for approval, so it is not retried"
        ));
    }
    let request = TaskRequest {
        named: None,
        tier: retry.tier,
        location: retry.location,
        tags: &retry.tags,
        session: Some(&shared.session_id),
        needs_tools: !retry.single_call,
        deadline_s: retry.deadline_s,
    };
    let Some(routed) = escalate(
        &shared.catalog,
        &shared.routing,
        session_model,
        request,
        failed_spec,
        attempt,
        shared.local.as_deref(),
    ) else {
        return Err(format!(
            "{id} on {failed_spec} needs a stronger route and none is available, so it is not retried"
        ));
    };
    let spec = routed.model.spec.clone();
    // Labelled at spawn, or since (a steered message from a labelled conversation).
    let labelled = retry.labelled | shared.labels_of(id);
    if labelled != 0 && !routed.model.local {
        return Err(format!(
            "{id} on {failed_spec} needs a stronger route, but {spec} is hosted and the task \
             holds labelled (secret) data, so it is not retried"
        ));
    }
    // Work that ran on a local model, failed or unsure, never leaves the machine unless the
    // user's own `escalate` list names that hosted model for this attempt.
    let listed =
        crate::model::listed_escalation(&shared.routing, request, attempt).is_some_and(|wanted| {
            shared
                .catalog
                .iter()
                .any(|row| row.id == wanted && row.model.spec == spec)
        });
    if failed_local && !routed.model.local && !listed {
        let how = if unsure { "was unsure" } else { "failed" };
        return Err(format!(
            "{id} on {failed_spec} {how}, but the stronger route {spec} is hosted, so it is not retried (a rule's `escalate` list can name it)"
        ));
    }
    if let Some(gate) = &shared.budget_gate
        && let crate::BudgetVerdict::Blocked(message) = gate.check(&spec)
    {
        return Err(format!(
            "{id} on {failed_spec} needs a stronger route but was not retried on {spec}: {message}"
        ));
    }
    // The record follows the attempt: whether the user chose its model for this task.
    let listed_spec = crate::model::listed_escalation(&shared.routing, request, attempt);
    if crate::model::chosen_by_user(
        &shared.catalog,
        &shared.routing,
        session_model,
        request,
        listed_spec.or(retry.file_model.as_deref()),
        &routed.model.spec,
    ) {
        shared.agents.set_chosen(id, &routed.model.spec);
    }
    Ok((routed, labelled))
}

/// Continues a native subagent that stopped before it was done (a step cap the user set, the
/// loop guard), in its own conversation, never as a fresh agent that starts over. The loop
/// guard still ends a turn that goes round in circles, and the rounds are bounded
/// ([`MAX_CONTINUATIONS`]) so a stop that keeps coming back reaches its parent, who can steer
/// the subagent with `resume_agent`. Returns the last report.
async fn continue_unfinished(shared: &Arc<Shared>, id: &str, mut report: TaskReport) -> TaskReport {
    let mut round = 0;
    while report.unfinished && round < MAX_CONTINUATIONS {
        round += 1;
        shared.emitter.emit(
            id,
            SessionEvent::Notice {
                message: format!(
                    "{id} stopped before it finished; continuing it in the same conversation ({round} of {MAX_CONTINUATIONS})"
                ),
            },
        );
        let Ok((handle, _)) = resume_subagent(shared, id, CONTINUE_TEXT.to_string(), None, None)
        else {
            break;
        };
        match handle.await {
            Ok(next) => report = next,
            Err(error) => {
                // The claim made for the follow-up is let go, or the subagent would stay
                // "running" and could not be resumed.
                shared.agents.release(id, AgentStatus::Failed);
                report.report = format!(
                    "{}

its continuation crashed: {error}",
                    report.report
                );
                break;
            }
        }
    }
    report
}

/// What a fresh agent that takes a hard-failed task over is told: the brief, the first agent's
/// report, and what it had done before it stopped.
fn takeover_brief(brief: &str, failed_spec: &str, report: &TaskReport) -> String {
    let done = if report.transcript.is_empty() {
        String::new()
    } else {
        format!(
            "

What it had done before it stopped (do not repeat what it found):
{}",
            report.transcript
        )
    };
    format!(
        "{brief}

An earlier attempt at this task, by {failed_spec}, did not succeed or was not confident. Its report:
{}{done}",
        truncate(&report.report, REPORT_CHARS)
    )
}

/// The fresh agent for a retry on `model` and the text it starts from.
#[allow(clippy::too_many_arguments)]
fn fresh_attempt(
    shared: &Arc<Shared>,
    id: &str,
    retry: &Retry,
    model: ResolvedModel,
    labelled: u32,
    brief: &str,
    failed_spec: &str,
    report: &TaskReport,
) -> (Agent, String) {
    let mut next = Agent::new_in(
        id.to_string(),
        Arc::clone(shared),
        model,
        false,
        retry.role.clone(),
        retry.workspace.clone(),
        None,
    )
    .with_effort(retry.effort);
    next.labelled = labelled;
    if let Some(named) = &retry.named {
        next = next.with_named(named.clone());
    }
    if retry.single_call {
        next = next.single_call();
    }
    (next, takeover_brief(brief, failed_spec, report))
}

/// The most retries of one task that a profile's review hook may ask for, whatever
/// `routing.escalation_attempts` and `agents.loop_detection` say.
const MAX_HOOKED_RETRIES: u32 = 3;
/// The most characters of the hook's own words a report carries.
const REVIEW_CHARS: usize = 500;

/// What happens to a report.
#[derive(Debug, Default, PartialEq, Eq)]
struct Reviewed {
    retry: bool,
    /// The task is not accepted and not tried again.
    stop: bool,
    /// The profile asks for a critic pass, with these words.
    critic: Option<String>,
    notice: Option<String>,
}

/// What to do with `report` after `attempt` retries: the engine's own rule (`needs`, at most
/// `max` retries), which the pinned profile's review hook may change within those limits.
fn review_report(
    hooks: Option<&PinnedHooks>,
    report: &str,
    needs: bool,
    attempt: u32,
    max: u32,
) -> Reviewed {
    let mut reviewed = Reviewed {
        retry: needs && attempt < max,
        ..Reviewed::default()
    };
    let Some(hooks) = hooks else {
        return reviewed;
    };
    let hooked = hooks.review(report, needs);
    reviewed.notice = hooked.notice;
    if reviewed.notice.is_some() {
        return reviewed;
    }
    match hooked.value.decision {
        Some(ReviewDecision::Accept) => reviewed.retry = false,
        Some(ReviewDecision::Stop) => {
            reviewed.retry = false;
            reviewed.stop = true;
        }
        Some(ReviewDecision::Retry) => {
            reviewed.retry = attempt < max.min(MAX_HOOKED_RETRIES);
        }
        None => {}
    }
    // `require` comes back set whenever the engine passed it set.
    if hooked.value.require && !needs && !reviewed.stop {
        let words = hooked.value.instructions.unwrap_or_default();
        reviewed.critic = Some(truncate(&words, REVIEW_CHARS).to_string());
    }
    reviewed
}

/// The spec the routing table knows `model` by: one placed on a pool worker has its own, which
/// no row has, so the row's tier and its exclusion as the failed one would be lost.
fn table_spec(shared: &Shared, model: &ResolvedModel) -> String {
    let row = model.kind.starts_with("pool").then(|| {
        shared
            .catalog
            .iter()
            .find(|row| row.model.local && row.model.model == model.model)
    });
    row.flatten()
        .map_or_else(|| model.spec.clone(), |row| row.model.spec.clone())
}

/// Runs a subagent and, when it fails, runs the task again on a stronger route: up to
/// `routing.escalation_attempts` times, each on the model [`escalate`] picks (a rule's
/// `escalate` list, else the tier above the failed model's), never the model that just failed.
/// The retry's brief carries the failed attempt's report. A model whose budget blocks it is not
/// tried; one whose budget asks is approved at its first call, like any subagent's. A paused
/// task is not a failure and is not retried.
pub(super) async fn run_escalating(
    agent: Agent,
    brief: String,
    spawned: serde_json::Value,
    retry: Option<Retry>,
) -> TaskReport {
    let shared = Arc::clone(&agent.shared);
    let id = agent.id.clone();
    // What routing falls back to when nothing fits. It is an escalation target only when it is
    // also a real table row; the fallback itself is never accepted as a route.
    let mut failed_spec = table_spec(&shared, &agent.model);
    let mut failed_local = agent.model.on_own_computers();
    let own_model = agent.model.clone();
    // Only a native subagent is continued here: a harness one needs its frame.
    let native = agent.ratio.is_none();
    let mut report = Box::pin(run_subagent(agent, brief.clone(), Some(spawned), false)).await;
    // A subagent that stopped before it was done (a step cap the user set, the loop guard) is
    // continued in its own conversation, never replaced by a fresh agent that starts over. The
    // loop guard still ends a turn that goes round in circles, and the rounds are bounded so a
    // stop that keeps coming back reaches its parent, who can steer it with `resume_agent`.
    if native {
        report = continue_unfinished(&shared, &id, report).await;
    }
    // An unfinished subagent is the parent's to continue, never replaced by a fresh one.
    if report.unfinished {
        return report;
    }
    let max = shared.routing.escalation_attempts;
    let mut attempt = 0;
    // The session's pinned profile. A harness runs only where `ratio.enabled` let it.
    let mut hooks = lock(&shared.ratio_harness)
        .clone()
        .map(|harness| PinnedHooks::new(&harness.program, true));
    let mut critic = None;
    // A report that never matched its schema is final: repairs, not routes, are its retries.
    while !report::mismatched(&shared, &id) {
        // A paused or unpaid task is never judged; nor is anything once the user stopped.
        let asked = hooks
            .as_ref()
            .filter(|_| !report.paused && !report.budget_stopped && !shared.controls.is_stopped());
        let needs = needs_escalation(&report);
        let reviewed = review_report(asked, &report.report, needs, attempt, max);
        if let Some(message) = reviewed.notice {
            shared.emitter.emit(&id, SessionEvent::Notice { message });
            hooks = None;
        }
        report.ok &= !reviewed.stop;
        critic = reviewed.critic;
        let Some(retry) = retry.as_ref().filter(|_| reviewed.retry) else {
            break;
        };
        attempt += 1;
        let notice = |message: String| {
            shared.emitter.emit(&id, SessionEvent::Notice { message });
        };
        // Read at each retry: the session may have been switched while the subagent ran.
        let session_model = shared
            .agents
            .model(ROOT_AGENT)
            .unwrap_or_else(|| own_model.clone());
        let (routed, labelled) = match route_retry(
            &shared,
            &id,
            retry,
            &session_model,
            &failed_spec,
            failed_local,
            report.ok,
            attempt,
        ) {
            Ok(found) => found,
            Err(refusal) => {
                if !refusal.is_empty() {
                    notice(refusal);
                }
                break;
            }
        };
        let spec = routed.model.spec.clone();
        notice(format!(
            "{id} did not succeed on {failed_spec}; retrying on {spec} (escalation {attempt} of {max})"
        ));
        for note in routed.notes {
            notice(format!("{id}: {note}"));
        }
        let (next, text) = fresh_attempt(
            &shared,
            &id,
            retry,
            routed.model,
            labelled,
            &brief,
            &failed_spec,
            &report,
        );
        failed_spec = spec;
        failed_local = next.model.on_own_computers();
        report = Box::pin(run_subagent(next.pausable(), text, None, false)).await;
    }
    if let Some(words) = critic {
        report.report.push_str(&format!(
            "\n\nThe profile asks for a critic pass before this report is relied on: spawn_agent \
             with role \"critic\" and critiques \"{id}\". {words}"
        ));
    }
    report
}

#[cfg(test)]
mod alias_tests {
    use super::*;

    #[test]
    fn claude_aliases_map_to_tiers_in_any_case() {
        assert_eq!(claude_alias_tier("haiku"), Some(Tier::Basic));
        assert_eq!(claude_alias_tier("Sonnet"), Some(Tier::Standard));
        assert_eq!(claude_alias_tier("OPUS"), Some(Tier::Frontier));
        assert_eq!(claude_alias_tier("claude-haiku-4-5"), Some(Tier::Basic));
        assert_eq!(claude_alias_tier("Claude-Sonnet-4-5"), Some(Tier::Standard));
        assert_eq!(claude_alias_tier("claude-opus"), Some(Tier::Frontier));
        assert_eq!(
            claude_alias_tier("claude-3-haiku-20240307"),
            Some(Tier::Basic)
        );
        assert_eq!(
            claude_alias_tier("Claude-3-5-Sonnet-20241022"),
            Some(Tier::Standard)
        );
        assert_eq!(
            claude_alias_tier("claude-3-opus-latest"),
            Some(Tier::Frontier)
        );
        assert_eq!(claude_alias_tier("claude-3-sonnetish"), None);
        assert_eq!(claude_alias_tier("claude-instant-1"), None);
        assert_eq!(claude_alias_tier("sonnet-4-5"), None);
        assert_eq!(claude_alias_tier("sonnetish"), None);
        assert_eq!(claude_alias_tier("inherit"), None);
        assert_eq!(claude_alias_tier("qwen:7b"), None);
    }
}

#[cfg(test)]
mod review_tests;
