//! The Ratio profile a session started through the MCP server runs (`start_session`'s
//! `profile`, with `harness` as its deprecated alias). A Ratio profile is a Ratio execution
//! script for the session's root agent (aedile, emperor, consul, ...); `native` is the native
//! loop with no Ratio script. The daemon still calls the field `harness` (`session.create`).
//!
//! An MCP client is most often an agent handing work to subagents, so a session started without
//! a profile runs [`DEFAULT`], emperor, which orchestrates and spawns Aedile subagents itself.
//! Aedile, apparitor and quaestor have no `@turn` entry, so none can be a session's root agent
//! ([`NO_TURN`]). Any other profile (consul, ...) or offered package is checked by
//! [`known_profile`] first.
//!
//! The daemon keeps the choice of a Ratio profile to the user's own process on its local
//! socket, and runs one only with `ratio.enabled`. A profile the caller named is refused loudly
//! when either says no. The default is not the caller's request, so when it cannot run (Ratio
//! off, `emperor` missing, the connection not on the local socket) the session starts in the
//! native loop and the result's `note` says why. A `harness.select` of the user's own other than
//! `native` is the user's default for new sessions and is left to the daemon; a `harness.select`
//! of `native` reads the same as none, so the caller opts out with `profile: "native"`.

use imperium_protocol::jsonrpc::codes;
use serde_json::{Map, Value, json};

use super::{Hub, text_arg};

/// The Ratio profile a session started without one runs.
pub(super) const DEFAULT: &str = "emperor";

/// Ratio profiles with no `@turn` entry: they run only as subagents, never as a session's root.
// Aedile stays subagent-only (decided for PV2-AEDILE): it gets no turn entry.
const NO_TURN: [&str; 3] = ["aedile", "apparitor", "quaestor"];

/// A session made by [`create`]: the daemon's reply, the profile it runs (`native` for the
/// native loop) and, when the default profile could not run, why.
pub(super) struct Created {
    pub(super) reply: Value,
    pub(super) profile: String,
    pub(super) note: Option<String>,
}

/// The profile `args` name: `profile`, or the deprecated `harness`; both naming different
/// ones is an error.
pub(super) fn requested(args: &Value) -> Result<Option<&str>, String> {
    match (text_arg(args, "profile"), text_arg(args, "harness")) {
        (Some(profile), Some(harness)) if profile != harness => Err(format!(
            "give profile (or its deprecated alias harness), not both: {profile} and {harness}"
        )),
        (Some(name), _) | (None, Some(name)) => Ok(Some(name)),
        (None, None) => Ok(None),
    }
}

/// Makes the session (`session.create` with `params`) in the profile `requested`, or in the
/// default one (see the module documentation) when it is `None`.
pub(super) async fn create(
    hub: &Hub,
    params: Map<String, Value>,
    requested: Option<&str>,
) -> Result<Created, String> {
    match requested {
        Some(name) => {
            let profile = known_profile(hub, name).await?;
            let reply = hub
                .call("session.create", with_profile(params, &profile))
                .await?;
            Ok(Created {
                reply,
                profile,
                note: None,
            })
        }
        None => create_default(hub, params).await,
    }
}

/// [`create`] with no profile named.
async fn create_default(hub: &Hub, params: Map<String, Value>) -> Result<Created, String> {
    match default_choice(hub).await {
        DefaultRun::Daemon(profile) => {
            let reply = hub.call("session.create", Value::Object(params)).await?;
            Ok(Created {
                reply,
                profile,
                note: None,
            })
        }
        DefaultRun::Native(why) => native(hub, params, why).await,
        DefaultRun::Emperor => {
            match hub
                .call("session.create", with_profile(params.clone(), DEFAULT))
                .await
            {
                Ok(reply) => Ok(Created {
                    reply,
                    profile: DEFAULT.into(),
                    note: None,
                }),
                // Only a refusal of the profile itself falls back; any other error would be the
                // same in the native loop.
                Err(error) if refuses_default(&error) => native(hub, params, error).await,
                Err(error) => Err(error),
            }
        }
    }
}

/// Whether a `session.create` error (as the hub words it) is the daemon refusing the default
/// profile itself. The daemon has no structured kind for this: a harness that does not resolve
/// shares invalid params (-32602) with a bad folder or environment, and the gate shares
/// forbidden (-32005) with every user-only call. So the code and the daemon's exact words are
/// matched together: the gate's "select a session's harness" (`rpc/sessions.rs`
/// `create_session`) and `select_harness`'s "the harness emperor was refused" (`state/harness.rs`,
/// `ratio.enabled` off). Anything else, including a profile that fails to compile, is returned.
fn refuses_default(error: &str) -> bool {
    let code = |code: i32| format!("imperium-core returned error {code}: ");
    let forbidden =
        error.starts_with(&code(codes::FORBIDDEN)) && error.contains("select a session's harness");
    let refused = error.starts_with(&code(codes::INVALID_PARAMS))
        && error.contains(&format!("the harness {DEFAULT} was refused"));
    forbidden || refused
}

/// What a session started without a profile runs, as far as `harnesses.list` tells.
enum DefaultRun {
    /// [`DEFAULT`].
    Emperor,
    /// The native loop, for the reason given.
    Native(String),
    /// What the user's `harness.select` (named) says: the daemon applies it.
    Daemon(String),
}

async fn default_choice(hub: &Hub) -> DefaultRun {
    let listed = match hub.call("harnesses.list", json!({})).await {
        Ok(listed) => listed,
        Err(error) => {
            return DefaultRun::Native(format!(
                "could not list the daemon's Ratio profiles: {error}"
            ));
        }
    };
    let select = listed["select"].as_str().unwrap_or("native");
    if select != "native" {
        return DefaultRun::Daemon(select.to_owned());
    }
    if !listed["enabled"].as_bool().unwrap_or(false) {
        return DefaultRun::Native(
            "`ratio.enabled` is off in the user's config.toml, so no Ratio profile runs".into(),
        );
    }
    let has_default = listed["profiles"]
        .as_array()
        .is_some_and(|all| all.iter().any(|p| p["name"].as_str() == Some(DEFAULT)));
    if has_default {
        DefaultRun::Emperor
    } else {
        DefaultRun::Native(format!("the daemon has no `{DEFAULT}` Ratio profile"))
    }
}

/// Makes the session in the native loop, saying why the default profile did not run.
async fn native(hub: &Hub, params: Map<String, Value>, why: String) -> Result<Created, String> {
    let reply = hub
        .call("session.create", with_profile(params, "native"))
        .await?;
    Ok(Created {
        reply,
        profile: "native".into(),
        note: Some(format!(
            "started in the native loop: the default Ratio profile `{DEFAULT}` could not run \
             ({why}). Name a profile to have such a refusal fail instead."
        )),
    })
}

/// `params` with the daemon's field for the profile (still `harness` in `session.create`).
fn with_profile(mut params: Map<String, Value>, profile: &str) -> Value {
    params.insert("harness".into(), json!(profile));
    Value::Object(params)
}

/// `start_session`'s `profile`, checked against what a model may start (`harnesses.list`)
/// before a session is made: `native`, a Ratio profile, or a package `harness.offered`
/// lists, by its qualified name or its bare one. The caller is an external model, so a
/// `.ratio` file, a path and a package outside `harness.offered` are refused (the daemon's own
/// `session.create` takes them from the user). An unknown name is an error that lists the
/// profiles. Every refusal is the RPC's invalid-params (-32602).
async fn known_profile(hub: &Hub, name: &str) -> Result<String, String> {
    const REFUSED: &str = "profile refused (-32602)";
    if name == "native" {
        return Ok(name.to_owned());
    }
    if NO_TURN.contains(&name) {
        return Err(format!(
            "{REFUSED}: `{name}` has no turn entry, so it cannot be a session's root; it runs \
             as a subagent of a root such as `{DEFAULT}`"
        ));
    }
    if name.ends_with(".ratio") || name.contains(['/', '\\']) {
        return Err(format!(
            "{REFUSED}: `{name}` is a file; start_session takes only native, a Ratio profile \
             or a package harness.offered lists"
        ));
    }
    let listed = hub
        .call("harnesses.list", json!({}))
        .await
        .map_err(|error| format!("could not list the daemon's Ratio profiles: {error}"))?;
    let profiles: Vec<&str> = listed["profiles"]
        .as_array()
        .map(|all| all.iter().filter_map(|p| p["name"].as_str()).collect())
        .unwrap_or_default();
    if profiles.contains(&name) {
        return Ok(name.to_owned());
    }
    let packages = || {
        listed["packages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["active"].as_bool().unwrap_or(true))
    };
    let matches = |p: &Value| {
        p["name"].as_str().is_some_and(|qualified| {
            qualified == name
                || qualified
                    .split_once(':')
                    .is_some_and(|(_, bare)| bare == name)
        })
    };
    if packages().any(|p| matches(p) && p["offered"].as_bool().unwrap_or(false)) {
        return Ok(name.to_owned());
    }
    if packages().any(matches) {
        return Err(format!(
            "{REFUSED}: the package {name} is not in harness.offered, so a model cannot \
             start a session with it; the profiles are {}",
            profiles.join(", ")
        ));
    }
    Err(format!(
        "{REFUSED}: no Ratio profile or offered package is named {name}; the profiles are \
         {}, and `native` runs the native loop",
        if profiles.is_empty() {
            "none".to_owned()
        } else {
            profiles.join(", ")
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_daemons_own_refusals_of_the_default_fall_back() {
        let gate = "imperium-core returned error -32005: only a process of your own on the local \
             socket may select a session's harness, and this connection is not on it";
        let ratio_off = "imperium-core returned error -32602: the harness emperor was refused: \
             `ratio.enabled` is off";
        assert!(refuses_default(gate));
        assert!(refuses_default(ratio_off));
        for other in [
            "imperium-core returned error -32602: no such folder: /x/harness",
            "imperium-core returned error -32005: a paired device cannot select a session's harness",
            "imperium-core returned error -32004: the harness emperor was refused",
            "could not connect to imperium-core: harness",
        ] {
            let expected = other.contains("-32005") && other.contains("select a session's harness");
            assert_eq!(refuses_default(other), expected, "{other}");
        }
    }
}
