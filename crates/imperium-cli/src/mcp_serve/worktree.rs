//! `start_session` with `worktree: true` either starts the session on worktrees or fails with the
//! reason; it never leaves the agent in the main checkout without saying so.
//!
//! The request carries `worktree_strict`, so the daemon refuses before it creates anything when
//! no worktree can be made. A daemon that predates the flag ignores it and, with
//! `worktrees.mode` `off`, still starts the session on the shared folders, so this module also
//! turns that outcome into a refusal: the session is stopped and removed, and the error carries
//! the daemon's reason.

use serde_json::{Map, Value, json};

use super::Hub;

/// `create_worktree`, a tool of its own: `None` for any other name.
pub(super) async fn run(hub: &Hub, name: &str, args: &Value) -> Option<Result<Value, String>> {
    match name {
        "create_worktree" => Some(create(hub, args).await),
        _ => None,
    }
}

/// The daemon derives the folder, so a path is refused. A session picks its environment and
/// must be one this server started.
async fn create(hub: &Hub, args: &Value) -> Result<Value, String> {
    if args.get("path").is_some() {
        return Err("create_worktree takes no path: the daemon derives the folder".into());
    }
    let mut params = Map::new();
    for key in ["repository", "branch"] {
        params.insert(key.into(), json!(super::required(args, key)?));
    }
    if let Some(base) = super::text_arg(args, "base") {
        params.insert("base".into(), json!(base));
    }
    if let Some(session) = super::text_arg(args, "session_id") {
        super::own_session(hub, session)?;
        params.insert("session_id".into(), json!(session));
    }
    if let Some(environment) = super::text_arg(args, "environment") {
        let id = super::resolve_environment(hub, environment).await?;
        params.insert("id".into(), json!(id));
    }
    hub.call("environments.create_worktree", Value::Object(params))
        .await
}

pub(super) fn tools() -> Vec<Value> {
    let text = |description: &str| json!({"type": "string", "description": description});
    vec![super::tool(
        "create_worktree",
        "Make a git worktree of a repository an environment already holds, and add it to that environment as a folder it owns (removed with the environment; you cannot delete it). The daemon derives the folder from the user's worktree settings. An existing branch is checked out, a new one is created; a branch checked out elsewhere is refused. Refused when worktrees are off or no worktree folder was chosen. Sessions started afterwards see the folder.",
        json!({
            "repository": text("Absolute path of the repository; it must be in the environment."),
            "branch": text("The branch to check out, or to create."),
            "base": text("What a new branch starts from; left out: the worktrees.base setting."),
            "environment": text("The environment's name or id. Left out: the session's, else the only one holding the repository."),
            "session_id": text("A session this server started, to pick its environment."),
        }),
        &["repository", "branch"],
    )]
}

/// Asks `session.create` for a worktree, or nothing at all.
pub(super) fn request(params: &mut Map<String, Value>) {
    params.insert("worktree".into(), json!(true));
    params.insert("worktree_strict".into(), json!(true));
}

/// Why a session that was asked to start on worktrees did not: `None` when it has one.
pub(super) fn unmet(requested: bool, created: &Value) -> Option<String> {
    if !requested {
        return None;
    }
    let none = created["worktrees"].as_array().is_none_or(Vec::is_empty);
    none.then(|| {
        let why = created["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("; ");
        let why = if why.is_empty() {
            "the daemon made no worktree for it".to_string()
        } else {
            why
        };
        format!("worktree: true was asked for but the session has no worktree ({why}); nothing was started")
    })
}

/// Archives a session that was started without the worktree it was asked for (archiving also
/// stops it and, in a temporary environment, removes the environment with its last session).
/// An error says what could not be undone, so the caller can name the leftover session.
pub(super) async fn discard(hub: &Hub, session_id: &str) -> Result<(), String> {
    hub.call(
        "session.control",
        json!({"session_id": session_id, "action": "archive"}),
    )
    .await
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_request_is_strict() {
        let mut params = Map::new();
        request(&mut params);
        assert_eq!(params.get("worktree"), Some(&json!(true)));
        assert_eq!(params.get("worktree_strict"), Some(&json!(true)));
    }

    #[test]
    fn a_requested_worktree_that_is_missing_is_refused_with_the_reason() {
        let off = json!({"worktrees": [], "warnings": ["worktrees.mode is off: shared"]});
        let reason = unmet(true, &off).unwrap();
        assert!(reason.contains("worktrees.mode is off"), "{reason}");
        assert!(unmet(true, &json!({"worktrees": [], "warnings": []})).is_some());
        assert!(unmet(true, &json!({})).is_some());
    }

    #[test]
    fn a_session_with_a_worktree_or_no_request_passes() {
        assert!(unmet(true, &json!({"worktrees": [{"path": "p"}]})).is_none());
        assert!(unmet(false, &json!({"worktrees": []})).is_none());
    }
}
