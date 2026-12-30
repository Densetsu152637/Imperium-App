//! What a paired phone may send in the methods of the `interact` scope. The method list
//! ([`crate::phone`]) says which methods a phone reaches; this says which of their fields.

use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{Method, SessionControl, SessionCreate, SessionSend};
use serde_json::{Map, Value};

use crate::DaemonState;

/// The scopes a connection limited to `allowed` methods was granted, for the handshake.
pub(super) fn scopes(allowed: &[&str]) -> Vec<&'static str> {
    [
        ("read", "session.list"),
        ("approve", "approvals.respond"),
        ("interact", SessionSend::NAME),
        ("resume", "environments.agent_resume"),
    ]
    .into_iter()
    .filter(|(_, method)| allowed.contains(method))
    .map(|(scope, _)| scope)
    .collect()
}

/// Refuses (`-32005`) a phone's call that asks for more than `interact` grants.
pub(super) fn refuse(
    state: &DaemonState,
    method: &str,
    params: Option<&Value>,
) -> Result<(), ErrorObject> {
    let empty = Map::new();
    let params = params.and_then(Value::as_object).unwrap_or(&empty);
    let set = |name: &str| params.get(name).is_some_and(|value| !value.is_null());
    let refused = |what: &str| {
        Err(ErrorObject::new(
            codes::FORBIDDEN,
            format!("a paired device cannot {what}"),
        ))
    };
    if method == SessionCreate::NAME {
        // `profile` is let through as a string only; which one is the session's own gate's to
        // say (`rpc/sessions/create.rs`).
        if params.iter().any(|(name, value)| {
            let chosen = name == "environment_id" || name == "profile" && value.is_string();
            !chosen && !value.is_null()
        }) {
            return refused("choose anything but the environment and profile of a new session");
        }
        let Some(id) = params.get("environment_id").and_then(Value::as_str) else {
            return refused("start a session without naming an environment");
        };
        if state
            .environments()
            .get(id)
            .is_some_and(|env| super::widening_permissions(&env.permissions))
        {
            return refused("start a session in an environment that allows more on its own");
        }
    } else if method == SessionSend::NAME {
        let attached = params
            .get("attachments")
            .and_then(Value::as_array)
            .is_some_and(|list| !list.is_empty());
        if set("confirm_budget") || attached {
            return refused("confirm a budget or attach files");
        }
        if params.get("typed").and_then(Value::as_bool) == Some(true) {
            return refused("expand references in a message");
        }
    } else if method == SessionControl::NAME
        && !matches!(
            params.get("action").and_then(Value::as_str),
            Some("stop" | "resume")
        )
    {
        return refused("do anything with a session but stop or resume it");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use imperium_config::{Config, Layer, MemorySecrets, Paths};
    use imperium_protocol::jsonrpc::Outcome;
    use serde_json::json;

    use super::*;
    use crate::rpc::Connection;

    fn phone(methods: Vec<&'static str>) -> (tempfile::TempDir, Connection) {
        let home = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            Arc::new(MemorySecrets::new()),
        );
        (home, Connection::restricted(state, methods))
    }

    fn call(phone: &mut Connection, method: &str, params: Value) -> (Option<i32>, Value) {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        match phone
            .handle_text(&request.to_string())
            .response
            .expect("an immediate reply")
            .outcome
        {
            Outcome::Result(result) => (None, result),
            Outcome::Error(error) => (Some(error.code), Value::Null),
        }
    }

    #[test]
    fn a_phone_is_refused_what_interact_does_not_grant() {
        let (_home, mut phone) = phone(vec![
            "system.handshake",
            "session.list",
            SessionSend::NAME,
            SessionCreate::NAME,
            SessionControl::NAME,
        ]);
        let (_, shaken) = call(
            &mut phone,
            "system.handshake",
            json!({"client": {"name": "phone", "version": "0"},
                   "protocol": imperium_protocol::PROTOCOL_VERSION}),
        );
        assert_eq!(shaken["scopes"], json!(["read", "interact"]));
        let refused = [
            (SessionCreate::NAME, json!({"project_dir": "."})),
            (SessionCreate::NAME, json!({})),
            (
                SessionCreate::NAME,
                json!({"environment_id": "e", "model": "m"}),
            ),
            (
                SessionSend::NAME,
                json!({"session_id": "s", "text": "t", "confirm_budget": true}),
            ),
            (
                SessionSend::NAME,
                json!({"session_id": "s", "text": "t", "attachments": [{}]}),
            ),
            (
                SessionControl::NAME,
                json!({"session_id": "s", "action": "archive"}),
            ),
            (
                SessionControl::NAME,
                json!({"session_id": "s", "action": "set_permission_mode"}),
            ),
            (
                "approvals.respond",
                json!({"request_id": 1, "decision": "allow"}),
            ),
        ];
        for (method, params) in refused {
            let (code, _) = call(&mut phone, method, params.clone());
            assert_eq!(code, Some(codes::FORBIDDEN), "{method} {params}");
        }
    }

    #[test]
    fn a_phone_names_a_new_sessions_profile_only_as_a_string() {
        let home = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            Arc::new(MemorySecrets::new()),
        );
        let gate = |params: Value| refuse(&state, SessionCreate::NAME, Some(&params));
        assert!(gate(json!({"environment_id": "home", "profile": "consul"})).is_ok());
        for params in [
            json!({"environment_id": "home", "profile": ["consul"]}),
            json!({"environment_id": "home", "profile": {"name": "consul"}}),
            json!({"environment_id": "home", "harness": "consul"}),
            json!({"environment_id": "home", "profile": "consul", "model": "m"}),
            json!({"profile": "consul"}),
        ] {
            let refusal = gate(params.clone()).expect_err("refused");
            assert_eq!(refusal.code, codes::FORBIDDEN, "{params}");
        }
    }

    #[test]
    fn every_scope_a_phone_can_hold_is_told_to_it() {
        let admitted = [
            "session.list",
            "approvals.respond",
            SessionSend::NAME,
            "environments.agent_resume",
        ];
        assert_eq!(scopes(&admitted), imperium_protocol::methods::PHONE_SCOPES);
    }

    #[test]
    fn a_phone_cannot_consent_to_the_media_download() {
        let home = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            Arc::new(MemorySecrets::new()),
        );
        let (id, _answer) = state.approvals().request_with_id(
            &state,
            crate::media_sidecar::APPROVAL_KIND,
            "download".into(),
        );
        let mut phone = Connection::restricted(
            Arc::clone(&state),
            vec!["system.handshake", "approvals.respond", "approvals.list"],
        );
        call(
            &mut phone,
            "system.handshake",
            json!({"client": {"name": "phone", "version": "0"},
                   "protocol": imperium_protocol::PROTOCOL_VERSION}),
        );
        // The card says so, so the phone draws no buttons that could only fail.
        let (code, listed) = call(&mut phone, "approvals.list", json!({}));
        assert_eq!(code, None);
        assert_eq!(listed["approvals"][0]["computer_only"], true, "{listed}");
        let (code, _) = call(
            &mut phone,
            "approvals.respond",
            json!({"id": id, "approve": true}),
        );
        assert_eq!(code, Some(codes::FORBIDDEN));
        assert!(state.approvals().list().iter().any(|card| card.id == id));
        // Declining starts nothing, so the phone's Deny button works.
        let (code, _) = call(
            &mut phone,
            "approvals.respond",
            json!({"id": id, "approve": false}),
        );
        assert_eq!(code, None);
        assert!(!state.approvals().list().iter().any(|card| card.id == id));
    }
}
