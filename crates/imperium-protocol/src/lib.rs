//! Wire contract between `imperium-core` and its clients.
//!
//! Messages are JSON-RPC 2.0 over a WebSocket. Every type here derives [`ts_rs::TS`] and is
//! exported to `packages/protocol/src/generated/` when the crate's tests run, so TypeScript
//! clients share the same definitions.

#![warn(unreachable_pub)]

// First, so that every module below sees the macros.
#[macro_use]
mod macros;

pub mod agents;
pub mod budgets;
pub mod clarification;
pub mod discovery;
pub mod errors;
pub mod escalation;
pub mod initiative;
pub mod jsonrpc;
pub mod knowledge_eval;
pub mod limits;
pub mod methods;
pub mod patterns;
pub mod permissions;
pub mod session;
pub mod subagent_result;
pub mod tools;
pub mod workspaces;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The protocol version this build speaks.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion {
    major: 0,
    minor: 132,
};

wire_copy!(
    /// Protocol version exchanged in the handshake. Peers are compatible when majors match.
    pub struct ProtocolVersion {
        pub major: u32,
        pub minor: u32,
    }
);

impl ProtocolVersion {
    pub fn is_compatible_with(self, other: ProtocolVersion) -> bool {
        self.major == other.major
    }
}

impl std::fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_with_the_same_major_are_compatible() {
        let a = ProtocolVersion { major: 1, minor: 0 };
        let b = ProtocolVersion { major: 1, minor: 7 };
        let c = ProtocolVersion { major: 2, minor: 0 };
        assert!(a.is_compatible_with(b));
        assert!(!a.is_compatible_with(c));
    }

    /// 0.117 is the evaluation's workflow pack directory and 0.118 the `scope_ejected` session
    /// event: a merge that gives both one number would make the older daemon look up to date.
    #[test]
    fn scope_ejected_does_not_share_the_workflow_pack_version() {
        assert_eq!(
            crate::methods::EVAL_WORKFLOW_PACK_PROTOCOL,
            ProtocolVersion {
                major: 0,
                minor: 117
            }
        );
        assert_eq!(
            crate::session::SCOPE_EJECTED_PROTOCOL,
            ProtocolVersion {
                major: 0,
                minor: 118
            }
        );
        const { assert!(PROTOCOL_VERSION.minor >= crate::session::SCOPE_EJECTED_PROTOCOL.minor) };
    }

    /// Session modes own 0.120: a daemon of the version below it would drop `mode` unread.
    #[test]
    fn session_modes_need_a_daemon_since_0_120() {
        use crate::methods::{SESSION_MODE_PROTOCOL, has_session_modes};
        assert_eq!(
            SESSION_MODE_PROTOCOL,
            ProtocolVersion {
                major: 0,
                minor: 120
            }
        );
        assert!(has_session_modes(PROTOCOL_VERSION));
        assert!(!has_session_modes(ProtocolVersion {
            major: SESSION_MODE_PROTOCOL.major,
            minor: SESSION_MODE_PROTOCOL.minor - 1,
        }));
    }

    #[test]
    fn session_create_accepts_requests_without_an_envelope_reference() {
        let legacy_request = serde_json::json!({"project_dir": "/local/project"});
        let params: methods::SessionCreateParams =
            serde_json::from_value(legacy_request.clone()).unwrap();
        assert_eq!(params.permission_envelope_ref, None);
        assert_eq!(serde_json::to_value(params).unwrap(), legacy_request);
    }

    #[test]
    fn session_create_round_trips_the_envelope_reference() {
        let request = serde_json::json!({
            "project_dir": "/local/project",
            "permission_envelope_ref": "opaque-approval-id"
        });
        let params: methods::SessionCreateParams = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(
            params.permission_envelope_ref.as_deref(),
            Some("opaque-approval-id")
        );
        assert_eq!(serde_json::to_value(params).unwrap(), request);
    }

    /// The wire name on a `method!` line: `pub Name("area.method"): Params => Result`.
    fn method_line(line: &str) -> Option<&str> {
        let line = line.strip_prefix("method!(").unwrap_or(line);
        let (name, rest) = line.strip_prefix("pub ")?.split_once("(\"")?;
        let (wire, types) = rest.split_once("\"): ")?;
        (name.chars().all(|c| c.is_ascii_alphanumeric()) && types.contains(" => ")).then_some(wire)
    }

    /// Reads `source` for the method names (a `method!` line, or `const NAME: &'static str =
    /// "..."` in a `Method` impl written out) and the notification names (`pub const X: &str = "area.event"`) it defines.
    fn names_in(source: &str, names: &mut std::collections::BTreeSet<String>) {
        for line in source.lines().map(str::trim) {
            let quoted = |after: &str| {
                let rest = line.strip_prefix(after)?;
                Some(rest[..rest.find('"')?].to_string())
            };
            if let Some(name) = quoted("const NAME: &'static str = \"")
                .or_else(|| method_line(line).map(Into::into))
            {
                names.insert(format!("method {name}"));
            } else if line.starts_with("pub const ")
                && let Some((_, rest)) = line.split_once(": &str = \"")
                && let Some(end) = rest.find('"')
                && rest[..end].contains('.')
                && rest[..end]
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || matches!(c, '_' | '.'))
            {
                names.insert(format!("notification {}", &rest[..end]));
            }
        }
    }

    #[test]
    fn the_method_scan_reads_method_macro_lines() {
        let mut names = std::collections::BTreeSet::new();
        names_in(
            "method!(\n    pub Sample(\"sample.get\"): u32 => String\n);\n    pub fn f(\"x.y\")\n",
            &mut names,
        );
        assert_eq!(names.into_iter().collect::<Vec<_>>(), ["method sample.get"]);
    }

    fn scan(dir: &std::path::Path, names: &mut std::collections::BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).expect("read the source folder") {
            let path = entry.expect("directory entry").path();
            if path.is_dir() {
                scan(&path, names);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let source = std::fs::read_to_string(&path).expect("read a source file");
                names_in(&source, names);
            }
        }
    }

    /// Writes every method and notification name to `snapshots/methods.txt`.
    /// `scripts/check-rust.sh` fails when it differs from what is checked in, so a method that
    /// is added, renamed or removed (for example by moving code between files) shows in review.
    #[test]
    fn exports_the_method_names() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut names = std::collections::BTreeSet::new();
        scan(&root.join("src"), &mut names);
        let mut text = names.into_iter().collect::<Vec<_>>().join("\n");
        text.push('\n');
        std::fs::create_dir_all(root.join("snapshots")).expect("create snapshots");
        std::fs::write(root.join("snapshots/methods.txt"), text).expect("write the names");
    }
}

#[cfg(test)]
mod shapes_0_131 {
    use serde_json::json;

    use crate::initiative::{InitiativeNotice, NoticeKind};
    use crate::methods::{PhonePairParams, SessionControlParams};
    use crate::session::{QueuedMessage, SessionEvent, TurnPriority};

    #[test]
    fn older_data_still_loads_with_the_defaults() {
        let message: QueuedMessage =
            serde_json::from_value(json!({"id": "q1", "text": "go", "steer": false})).unwrap();
        assert_eq!(message.priority, TurnPriority::User);
        assert_eq!(message.count, 0);
        let written = serde_json::to_value(&message).unwrap();
        assert!(written.get("priority").is_none() && written.get("count").is_none());

        let notice: InitiativeNotice = serde_json::from_value(json!({
            "environment_id": "e", "environment_name": "E", "agent_id": "a",
            "agent_name": "A", "kind": "digest", "title": "t", "body": "b",
        }))
        .unwrap();
        assert_eq!(
            (notice.id.as_str(), notice.count, notice.read),
            ("", 0, false)
        );

        let pair: PhonePairParams = serde_json::from_value(json!({})).unwrap();
        assert!(pair.scopes.is_none());
    }

    #[test]
    fn harness_is_still_accepted_as_profile() {
        for name in ["harness", "profile"] {
            let mut value = json!({"session_id": "s", "action": "set_harness"});
            value[name] = json!("native");
            let params: SessionControlParams = serde_json::from_value(value).unwrap();
            assert_eq!(params.harness.as_deref(), Some("native"));
            assert_eq!(serde_json::to_value(&params).unwrap()["profile"], "native");
        }
    }

    #[test]
    fn waiting_items_and_new_notice_kinds_have_their_wire_names() {
        for (event, name) in [
            (
                SessionEvent::PermissionResolved { request_id: 1 },
                "permission_resolved",
            ),
            (
                SessionEvent::PlanReviewResolved { request_id: 1 },
                "plan_review_resolved",
            ),
        ] {
            assert_eq!(serde_json::to_value(&event).unwrap()["type"], name);
        }
        assert!(NoticeKind::Started.known_to(130));
        assert!(!NoticeKind::Blocked.known_to(130));
        assert!(NoticeKind::Blocked.known_to(131));
    }
}

#[cfg(test)]
mod shapes_workflows {
    use serde_json::json;

    use crate::methods::{WorkflowEvent, WorkflowEventParams, WorkflowStatus, WorkflowsRunParams};

    #[test]
    fn unknown_workflow_kinds_and_statuses_are_ignored() {
        let event: WorkflowEventParams =
            serde_json::from_value(json!({"session_id": "s", "seq": 3, "type": "later"})).unwrap();
        assert_eq!((event.version, event.event), (1, WorkflowEvent::Unknown));
        let status: WorkflowStatus = serde_json::from_value(json!("later")).unwrap();
        assert_eq!(status, WorkflowStatus::Unknown);
    }

    #[test]
    fn a_run_is_local_and_writable_only_as_asked() {
        let params: WorkflowsRunParams =
            serde_json::from_value(json!({"workflow": "review"})).unwrap();
        assert!(!params.hosted_strong && params.limits.is_none());
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({"workflow": "review"})
        );
    }
}

#[cfg(test)]
mod shapes_found3 {
    use serde_json::json;

    use crate::methods::{
        HandoverState, PoolPath, PoolRequest, PoolSecretGrant, PoolTaskRef, SessionBundleParams,
        SessionControlParams,
    };

    #[test]
    fn older_requests_load_and_write_back_without_the_new_fields() {
        let params: SessionControlParams =
            serde_json::from_value(json!({"session_id": "s", "action": "set_model"})).unwrap();
        assert!(!params.dry_run && !params.summarize_with_previous);
        let written = serde_json::to_value(&params).unwrap();
        assert!(written.get("dry_run").is_none() && written.get("preview_token").is_none());
        let bundle: SessionBundleParams =
            serde_json::from_value(json!({"session_id": "s"})).unwrap();
        assert!(!bundle.sign && !bundle.include_checkpoints);
    }

    #[test]
    fn pool_requests_carry_their_method_names_and_hide_secret_values() {
        let forget = PoolRequest::Forget(PoolTaskRef {
            task_id: "t1".into(),
            epoch: 2,
        });
        assert_eq!(
            serde_json::to_value(&forget).unwrap(),
            json!({"method": "pool.forget", "params": {"task_id": "t1", "epoch": 2}})
        );
        let grant = PoolSecretGrant {
            name: "FOO_API_KEY".into(),
            value: "sentinel".into(),
        };
        assert!(!format!("{grant:?}").contains("sentinel"));
    }

    #[test]
    fn unknown_paths_and_handover_states_are_read_as_unknown() {
        let path: PoolPath = serde_json::from_value(json!("later")).unwrap();
        assert_eq!(path, PoolPath::Unknown);
        let state: HandoverState = serde_json::from_value(json!("later")).unwrap();
        assert_eq!(state, HandoverState::Unknown);
    }
}

#[cfg(test)]
mod shapes_found4 {
    use serde_json::json;

    use crate::methods::{
        EnvironmentDeleteParams, McpServerInfo, PersonalitySummary, SessionRespondParams,
        VoiceTargetResult, VoiceTranscribeParams,
    };
    use crate::session::SessionEvent;

    #[test]
    fn older_payloads_load_without_the_new_fields() {
        let voice: VoiceTranscribeParams =
            serde_json::from_value(json!({"audio": "", "mime": "audio/wav"})).unwrap();
        assert!(voice.partial.is_none());
        let written = serde_json::to_value(&voice).unwrap();
        assert!(written.get("partial").is_none());
        let delete: EnvironmentDeleteParams = serde_json::from_value(json!({"id": "e"})).unwrap();
        assert!(delete.preview.is_none() && delete.force.is_empty());
        let answer: SessionRespondParams =
            serde_json::from_value(json!({"session_id": "s", "request_id": 1, "decision": "deny"}))
                .unwrap();
        assert!(answer.site_choice.is_none());
        let asked: SessionEvent = serde_json::from_value(
            json!({"type": "permission_requested", "request_id": 1, "tool": "t", "summary": ""}),
        )
        .unwrap();
        assert!(matches!(
            asked,
            SessionEvent::PermissionRequested { site: None, .. }
        ));
    }

    #[test]
    fn missing_answers_default_to_the_strict_one() {
        let target = VoiceTargetResult::default();
        assert!(!target.consented);
        assert_eq!(target.target, crate::methods::VoiceLocality::Hosted);
        assert_eq!(
            crate::session::BrowserSiteChoice::default(),
            crate::session::BrowserSiteChoice::DenyOnce
        );
    }

    #[test]
    fn older_listings_load() {
        let personality: PersonalitySummary = serde_json::from_value(
            json!({"id": "a", "name": "A", "source": "builtin", "overrides": false}),
        )
        .unwrap();
        assert!(!personality.has_voice);
        let server: McpServerInfo =
            serde_json::from_value(json!({"name": "a", "config": {}, "status": {"state": "disabled", "tools": [], "error": null, "checked_at": null, "missing_secrets": [], "needs_login": false}}))
                .unwrap_or_else(|_| panic!("an older server entry loads"));
        assert!(!server.builtin);
    }
}
