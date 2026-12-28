//! Escalation's wire types: the rejections a subagent task collects, the takeover's life cycle
//! as session events, and the [`EscalationReport`] a run's JSON carries, folded from them.
//!
//! A task is named twice. `task_id` is the task itself; `lineage` is what it was asked to do (its
//! place in the delegation and its brief), which a task spawned again with the same brief shares.
//! Counts and the once-only takeover belong to the lineage. The engine writes every event here;
//! none is read from text a model, a tool or a file produced.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::methods::SessionMode;
use crate::session::{AgentEvent, SessionEvent};

/// The JSON Schema of [`EscalationReport`], as checked in under `schemas/results/`.
pub const REPORT_SCHEMA_JSON: &str =
    include_str!("../schemas/results/escalation-report-1.schema.json");

/// Why a subagent task's work was rejected (`agent_rejected`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RejectionKind {
    /// The user declined an approval the task asked for.
    ApprovalDeclined,
    /// A tool did not run, or returned an error status (an exit code the task expects is no
    /// error).
    ToolFailed,
    /// A critic the engine started for the task refused its result.
    CriticRejected,
}

impl RejectionKind {
    /// The kind's name as `escalation.kinds` and `agent_rejected` spell it.
    pub fn as_str(self) -> &'static str {
        match self {
            RejectionKind::ApprovalDeclined => "approval_declined",
            RejectionKind::ToolFailed => "tool_failed",
            RejectionKind::CriticRejected => "critic_rejected",
        }
    }

    /// The kind named `name`, `None` for any other text.
    pub fn parse(name: &str) -> Option<RejectionKind> {
        match name {
            "approval_declined" => Some(RejectionKind::ApprovalDeclined),
            "tool_failed" => Some(RejectionKind::ToolFailed),
            "critic_rejected" => Some(RejectionKind::CriticRejected),
            _ => None,
        }
    }
}

/// What a critic's structured result says of the task it reviewed (`critic_verdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CriticOutcome {
    /// Every goal passed.
    Accepted,
    /// At least one goal failed.
    Rejected,
    /// The critic gave no structured result, or left a goal open.
    Unclear,
}

/// The harness profile that takes a task over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EscalationProfile {
    pub name: String,
    /// Where the profile comes from: `user` or the built-in source, never a project or a plugin.
    pub source: String,
    /// The SHA-256 (hex) of what the profile says: its harness, its tools and its instructions.
    pub hash: String,
}

/// A task's lineage is taken over, which happens at most once (`escalation_takeover`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EscalationTakeover {
    pub task_id: String,
    pub lineage: String,
    /// The session's root turn it happened in, counted from 1.
    pub turn: u32,
    /// The counted rejections that led to it, oldest first.
    pub rejections: Vec<RejectionKind>,
    pub profile: EscalationProfile,
}

/// How a takeover ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum HandbackStatus {
    /// Done, and an independent critic accepted it.
    Finished,
    /// The independent critic rejected the result, or the takeover gave up.
    Failed,
    /// Done, with no independent critic to judge it.
    Unverified,
    /// The user stopped it.
    Cancelled,
    /// It could not go on: a question nobody answered, a budget or a cap.
    Error,
}

/// A takeover gives its task back to the dispatcher (`escalation_handback`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EscalationHandback {
    pub task_id: String,
    pub lineage: String,
    pub status: HandbackStatus,
    /// What the takeover cost; absent when its model has no configured prices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cost_usd: Option<f64>,
}

/// A takeover asks its dispatcher (`escalation_question`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EscalationQuestion {
    pub task_id: String,
    pub lineage: String,
    /// A model's words: shown as plain text, never as markup or an instruction.
    pub question: String,
}

/// Why a task at the threshold was not taken over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum EscalationSkipReason {
    /// The profile cannot be used: not the user's own or a built-in one, or it has no model.
    Unavailable,
    /// A limit on takeovers is reached; `cap` says which.
    Cap,
    /// Escalation is bound but does not act in this session.
    Disabled,
    /// No route is left for an independent critic.
    NoCriticRoute,
}

/// What a limit on takeovers covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum EscalationCapScope {
    Turn,
    Session,
}

/// The limit that kept a task from being taken over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EscalationCap {
    pub scope: EscalationCapScope,
    /// The most takeovers `scope` allows.
    pub limit: u32,
    /// The takeovers it already had.
    pub used: u32,
}

/// A task reached the threshold and was not taken over (`escalation_skipped`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EscalationSkipped {
    pub task_id: String,
    pub lineage: String,
    pub reason: EscalationSkipReason,
    /// The limit reached, only with the reason `cap`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cap: Option<EscalationCap>,
}

/// How often each kind of rejection was counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RejectionCounts {
    pub approval_declined: u32,
    pub tool_failed: u32,
    pub critic_rejected: u32,
}

impl RejectionCounts {
    fn add(&mut self, kind: RejectionKind) {
        let count = match kind {
            RejectionKind::ApprovalDeclined => &mut self.approval_declined,
            RejectionKind::ToolFailed => &mut self.tool_failed,
            RejectionKind::CriticRejected => &mut self.critic_rejected,
        };
        *count = count.saturating_add(1);
    }
}

/// One lineage's rejections in an [`EscalationReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EscalationTask {
    pub lineage: String,
    /// The tasks of the lineage that were rejected, in the order they first were.
    pub task_ids: Vec<String>,
    /// Counted rejections over the whole run, every turn together.
    pub counts: RejectionCounts,
}

/// The `escalation` object of a run's JSON: what escalation counted and did. With nothing bound
/// it is there with `enabled: false` and empty lists.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EscalationReport {
    /// Whether the user bound escalation for the run.
    pub enabled: bool,
    /// The session's mode; absent when it is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mode: Option<SessionMode>,
    /// The lineages with a counted rejection, in the order of their first one.
    pub tasks: Vec<EscalationTask>,
    pub takeovers: Vec<EscalationTakeover>,
    pub handbacks: Vec<EscalationHandback>,
    pub skipped: Vec<EscalationSkipped>,
    /// What the takeovers that were handed back cost together; absent when none has a price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cost_usd: Option<f64>,
}

impl EscalationReport {
    /// The report of a run whose session recorded `events`, oldest first.
    pub fn from_events<'a>(
        enabled: bool,
        mode: Option<SessionMode>,
        events: impl IntoIterator<Item = &'a AgentEvent>,
    ) -> EscalationReport {
        let mut report = EscalationReport {
            enabled,
            mode,
            ..EscalationReport::default()
        };
        for event in events {
            report.observe(&event.event);
        }
        report
    }

    fn observe(&mut self, event: &SessionEvent) {
        match event {
            SessionEvent::AgentRejected {
                task_id,
                kind,
                lineage,
                ..
            } => self.count(task_id, lineage, *kind),
            SessionEvent::EscalationTakeover(takeover) => self.takeovers.push(takeover.clone()),
            SessionEvent::EscalationHandback(handback) => {
                if let Some(cost) = handback.cost_usd {
                    self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + cost);
                }
                self.handbacks.push(handback.clone());
            }
            SessionEvent::EscalationSkipped(skipped) => self.skipped.push(skipped.clone()),
            _ => {}
        }
    }

    fn count(&mut self, task_id: &str, lineage: &str, kind: RejectionKind) {
        // A journal written before lineages counted by task.
        let lineage = if lineage.is_empty() { task_id } else { lineage };
        let at = match self.tasks.iter().position(|task| task.lineage == lineage) {
            Some(at) => at,
            None => {
                self.tasks.push(EscalationTask {
                    lineage: lineage.to_string(),
                    task_ids: Vec::new(),
                    counts: RejectionCounts::default(),
                });
                self.tasks.len() - 1
            }
        };
        let task = &mut self.tasks[at];
        if !task.task_ids.iter().any(|id| id == task_id) {
            task.task_ids.push(task_id.to_string());
        }
        task.counts.add(kind);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn takeover() -> EscalationTakeover {
        EscalationTakeover {
            task_id: "t1".into(),
            lineage: "ab12".into(),
            turn: 3,
            rejections: vec![RejectionKind::ToolFailed, RejectionKind::CriticRejected],
            profile: EscalationProfile {
                name: "consul".into(),
                source: "user".into(),
                hash: "00ff".into(),
            },
        }
    }

    fn handback(status: HandbackStatus, cost_usd: Option<f64>) -> EscalationHandback {
        EscalationHandback {
            task_id: "t1".into(),
            lineage: "ab12".into(),
            status,
            cost_usd,
        }
    }

    fn rejected(task: &str, lineage: &str, kind: RejectionKind) -> AgentEvent {
        AgentEvent {
            agent_id: task.into(),
            event: SessionEvent::AgentRejected {
                task_id: task.into(),
                kind,
                count: 1,
                threshold: 2,
                lineage: lineage.into(),
                turn: 1,
            },
        }
    }

    /// Every event reads back as it was written, and its wire form is the documented one.
    #[test]
    fn every_escalation_event_round_trips() {
        let events = [
            (
                SessionEvent::AgentRejected {
                    task_id: "t1".into(),
                    kind: RejectionKind::ToolFailed,
                    count: 1,
                    threshold: 2,
                    lineage: "ab12".into(),
                    turn: 3,
                },
                json!({"type": "agent_rejected", "task_id": "t1", "kind": "tool_failed",
                       "count": 1, "threshold": 2, "lineage": "ab12", "turn": 3}),
            ),
            (
                SessionEvent::CriticStarted {
                    task_id: "t2".into(),
                    critiques: "t1".into(),
                },
                json!({"type": "critic_started", "task_id": "t2", "critiques": "t1"}),
            ),
            (
                SessionEvent::CriticVerdict {
                    task_id: "t2".into(),
                    critiques: "t1".into(),
                    lineage: "ab12".into(),
                    outcome: CriticOutcome::Rejected,
                },
                json!({"type": "critic_verdict", "task_id": "t2", "critiques": "t1",
                       "lineage": "ab12", "outcome": "rejected"}),
            ),
            (
                SessionEvent::EscalationTakeover(takeover()),
                json!({"type": "escalation_takeover", "task_id": "t1", "lineage": "ab12",
                       "turn": 3, "rejections": ["tool_failed", "critic_rejected"],
                       "profile": {"name": "consul", "source": "user", "hash": "00ff"}}),
            ),
            (
                SessionEvent::EscalationHandback(handback(HandbackStatus::Unverified, Some(0.5))),
                json!({"type": "escalation_handback", "task_id": "t1", "lineage": "ab12",
                       "status": "unverified", "cost_usd": 0.5}),
            ),
            (
                SessionEvent::EscalationQuestion(EscalationQuestion {
                    task_id: "t1".into(),
                    lineage: "ab12".into(),
                    question: "Which one?".into(),
                }),
                json!({"type": "escalation_question", "task_id": "t1", "lineage": "ab12",
                       "question": "Which one?"}),
            ),
            (
                SessionEvent::EscalationSkipped(EscalationSkipped {
                    task_id: "t1".into(),
                    lineage: "ab12".into(),
                    reason: EscalationSkipReason::NoCriticRoute,
                    cap: None,
                }),
                json!({"type": "escalation_skipped", "task_id": "t1", "lineage": "ab12",
                       "reason": "no_critic_route"}),
            ),
        ];
        for (event, wire) in events {
            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
            let read: SessionEvent = serde_json::from_value(wire).unwrap();
            assert_eq!(read, event);
        }
    }

    #[test]
    fn the_cap_event_says_which_limit_and_how_much_of_it_is_used() {
        for (scope, name, limit) in [
            (EscalationCapScope::Turn, "turn", 2),
            (EscalationCapScope::Session, "session", 5),
        ] {
            let event = SessionEvent::EscalationSkipped(EscalationSkipped {
                task_id: "t6".into(),
                lineage: "cd34".into(),
                reason: EscalationSkipReason::Cap,
                cap: Some(EscalationCap {
                    scope,
                    limit,
                    used: limit,
                }),
            });
            let wire = json!({"type": "escalation_skipped", "task_id": "t6", "lineage": "cd34",
                "reason": "cap", "cap": {"scope": name, "limit": limit, "used": limit}});
            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
            assert_eq!(serde_json::from_value::<SessionEvent>(wire).unwrap(), event);
        }
    }

    /// A journal of protocol 0.108 has neither field.
    #[test]
    fn a_rejection_without_a_lineage_still_reads() {
        let event: SessionEvent = serde_json::from_value(json!({"type": "agent_rejected",
            "task_id": "t1", "kind": "critic_rejected", "count": 2, "threshold": 2}))
        .unwrap();
        assert!(matches!(&event,
            SessionEvent::AgentRejected { lineage, turn: 0, .. } if lineage.is_empty()));
        let agent = AgentEvent {
            agent_id: "t1".into(),
            event,
        };
        let report = EscalationReport::from_events(true, None, [&agent]);
        assert_eq!(report.tasks[0].lineage, "t1");
    }

    #[test]
    fn an_unbound_run_reports_that_it_is_off() {
        let report = EscalationReport::from_events(false, Some(SessionMode::Chat), []);
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            json!({"enabled": false, "mode": "chat", "tasks": [], "takeovers": [],
                   "handbacks": [], "skipped": []})
        );
    }

    #[test]
    fn a_report_counts_by_lineage_and_adds_up_the_cost() {
        let root = |event| AgentEvent {
            agent_id: "t1".into(),
            event,
        };
        let events = [
            rejected("t1", "ab12", RejectionKind::ToolFailed),
            rejected("t2", "cd34", RejectionKind::ApprovalDeclined),
            // The same brief spawned again.
            rejected("t3", "ab12", RejectionKind::CriticRejected),
            rejected("t3", "ab12", RejectionKind::ToolFailed),
            root(SessionEvent::EscalationTakeover(takeover())),
            root(SessionEvent::EscalationHandback(handback(
                HandbackStatus::Finished,
                Some(0.25),
            ))),
            root(SessionEvent::EscalationHandback(handback(
                HandbackStatus::Failed,
                None,
            ))),
            root(SessionEvent::EscalationHandback(handback(
                HandbackStatus::Error,
                Some(0.5),
            ))),
        ];
        let report = EscalationReport::from_events(true, None, &events);
        assert_eq!(report.tasks.len(), 2);
        assert_eq!(report.tasks[0].task_ids, ["t1", "t3"]);
        assert_eq!(
            report.tasks[0].counts,
            RejectionCounts {
                approval_declined: 0,
                tool_failed: 2,
                critic_rejected: 1
            }
        );
        assert_eq!(report.tasks[1].counts.approval_declined, 1);
        assert_eq!(report.takeovers, [takeover()]);
        assert_eq!(report.handbacks.len(), 3);
        assert_eq!(report.cost_usd, Some(0.75));
    }
}
