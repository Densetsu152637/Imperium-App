//! Which task-scope events a client is sent: none of them when its protocol is older than the
//! one that declares them. They carry no ejected text.

use imperium_protocol::ProtocolVersion;
use imperium_protocol::session::{
    AgentEvent, SCOPE_EJECTED_PROTOCOL, SCOPE_RECORD_PROTOCOL, SessionEvent,
};

/// Whether a client speaking `protocol` knows the event of type `kind`.
pub(super) fn known(protocol: Option<ProtocolVersion>, kind: &str) -> bool {
    let since = match kind {
        "scope_ejected" => SCOPE_EJECTED_PROTOCOL,
        "scope_opened"
        | "scope_closed"
        | "scope_recalled"
        | "items_culled"
        | "compaction_fallback" => SCOPE_RECORD_PROTOCOL,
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
    fn phones_and_other_machines_are_offered_neither_read() {
        for method in ["scope.list", "scope.read"] {
            assert!(!super::super::access::REMOTE_USER_METHODS.contains(&method));
            assert!(!crate::phone::READ_METHODS.contains(&method));
            assert!(!crate::phone::APPROVE_METHODS.contains(&method));
        }
    }
}
