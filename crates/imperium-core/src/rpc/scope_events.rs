//! Which session events a client is sent: none newer than its protocol. A typed client cannot
//! parse a history holding an event it does not know. Task-scope events carry no ejected text.

use imperium_protocol::ProtocolVersion;
use imperium_protocol::session::{
    AgentEvent, QUESTION_DELTA_PROTOCOL, SCOPE_EJECTED_PROTOCOL, SCOPE_RECORD_PROTOCOL,
    SessionEvent,
};

/// The protocol that declares the events added after 0.129, other than the task-scope ones.
const LATER_EVENTS_PROTOCOL: ProtocolVersion = ProtocolVersion {
    major: 0,
    minor: 131,
};

/// Whether a client speaking `protocol` knows the event of type `kind`.
pub(super) fn known(protocol: Option<ProtocolVersion>, kind: &str) -> bool {
    let since = match kind {
        "scope_ejected" => SCOPE_EJECTED_PROTOCOL,
        "question_delta" => QUESTION_DELTA_PROTOCOL,
        "scope_opened"
        | "scope_closed"
        | "scope_recalled"
        | "items_culled"
        | "compaction_fallback" => SCOPE_RECORD_PROTOCOL,
        "plan_review_requested"
        | "plan_review_resolved"
        | "critic_started"
        | "critic_verdict"
        | "escalation_takeover"
        | "escalation_handback"
        | "escalation_question"
        | "escalation_skipped"
        | "harness_authored"
        | "harness_approved"
        | "browser_handoff"
        | "conversation_declassified"
        | "permission_resolved" => LATER_EVENTS_PROTOCOL,
        _ => return true,
    };
    protocol.is_some_and(|spoken| (spoken.major, spoken.minor) >= (since.major, since.minor))
}

fn kind(event: &SessionEvent) -> Option<&'static str> {
    Some(match event {
        SessionEvent::ScopeEjected { .. } => "scope_ejected",
        SessionEvent::ScopeOpened { .. } => "scope_opened",
        SessionEvent::ScopeClosed { .. } => "scope_closed",
        SessionEvent::ScopeRecalled { .. } => "scope_recalled",
        SessionEvent::ItemsCulled { .. } => "items_culled",
        SessionEvent::CompactionFallback { .. } => "compaction_fallback",
        SessionEvent::PlanReviewRequested { .. } => "plan_review_requested",
        SessionEvent::PlanReviewResolved { .. } => "plan_review_resolved",
        SessionEvent::CriticStarted { .. } => "critic_started",
        SessionEvent::CriticVerdict { .. } => "critic_verdict",
        SessionEvent::EscalationTakeover { .. } => "escalation_takeover",
        SessionEvent::EscalationHandback { .. } => "escalation_handback",
        SessionEvent::EscalationQuestion { .. } => "escalation_question",
        SessionEvent::EscalationSkipped { .. } => "escalation_skipped",
        SessionEvent::HarnessAuthored { .. } => "harness_authored",
        SessionEvent::HarnessApproved { .. } => "harness_approved",
        SessionEvent::BrowserHandoff { .. } => "browser_handoff",
        SessionEvent::ConversationDeclassified { .. } => "conversation_declassified",
        SessionEvent::PermissionResolved { .. } => "permission_resolved",
        SessionEvent::QuestionDelta { .. } => "question_delta",
        _ => return None,
    })
}

/// `history` as a client speaking `protocol` is sent it. Cut at a cursor only after this, so the
/// cursor counts the events that client has.
pub(super) fn for_client(
    mut history: Vec<AgentEvent>,
    protocol: Option<ProtocolVersion>,
) -> Vec<AgentEvent> {
    history.retain(|event| kind(&event.event).is_none_or(|kind| known(protocol, kind)));
    history
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_older_than_the_events_is_sent_none_of_them() {
        let old = Some(ProtocolVersion {
            major: SCOPE_RECORD_PROTOCOL.major,
            minor: SCOPE_RECORD_PROTOCOL.minor - 1,
        });
        let history = vec![
            AgentEvent {
                agent_id: "root".into(),
                event: SessionEvent::CompactionFallback { reason: "r".into() },
            },
            AgentEvent {
                agent_id: "root".into(),
                event: SessionEvent::Notice {
                    message: "n".into(),
                },
            },
        ];
        assert_eq!(for_client(history.clone(), old).len(), 1);
        assert_eq!(for_client(history, Some(SCOPE_RECORD_PROTOCOL)).len(), 2);
        for event in [
            "scope_opened",
            "scope_closed",
            "scope_recalled",
            "items_culled",
        ] {
            assert!(!known(old, event));
            assert!(!known(None, event));
        }
    }

    #[test]
    fn a_0_129_client_is_sent_no_event_added_after_it() {
        let old = Some(ProtocolVersion {
            major: 0,
            minor: 129,
        });
        for event in [
            "plan_review_requested",
            "plan_review_resolved",
            "critic_started",
            "critic_verdict",
            "escalation_takeover",
            "escalation_handback",
            "escalation_question",
            "escalation_skipped",
            "harness_authored",
            "harness_approved",
            "browser_handoff",
            "conversation_declassified",
            "permission_resolved",
        ] {
            assert!(!known(old, event), "{event}");
            assert!(known(Some(LATER_EVENTS_PROTOCOL), event), "{event}");
        }
        let history = vec![AgentEvent {
            agent_id: "root".into(),
            event: SessionEvent::ConversationDeclassified {},
        }];
        assert!(for_client(history, old).is_empty());
    }

    #[test]
    fn a_client_older_than_0_132_is_sent_no_question_delta() {
        let old = Some(ProtocolVersion {
            major: 0,
            minor: 131,
        });
        assert!(!known(old, "question_delta"));
        assert!(!known(None, "question_delta"));
        assert!(known(Some(QUESTION_DELTA_PROTOCOL), "question_delta"));
        let history = vec![AgentEvent {
            agent_id: "root".into(),
            event: SessionEvent::QuestionDelta {
                question_id: "q".into(),
                text: "t".into(),
            },
        }];
        assert!(for_client(history.clone(), old).is_empty());
        assert_eq!(for_client(history, Some(QUESTION_DELTA_PROTOCOL)).len(), 1);
    }

    #[test]
    fn phones_and_other_machines_are_offered_neither_read() {
        for method in ["scope.list", "scope.read"] {
            assert!(!super::super::access::REMOTE_USER_METHODS.contains(&method));
            assert!(!crate::phone::READ_METHODS.contains(&method));
            assert!(!crate::phone::APPROVE_METHODS.contains(&method));
        }
    }
}
