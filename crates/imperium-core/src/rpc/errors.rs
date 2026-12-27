use super::*;

pub(super) fn stopped(error: imperium_engine::SessionClosed) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, error.to_string())
}

pub(super) fn queue_error(error: QueueError) -> ErrorObject {
    let code = match error {
        QueueError::Closed => codes::INTERNAL_ERROR,
        QueueError::UnknownAgent(_)
        | QueueError::UnknownMessage(_)
        | QueueError::Empty
        | QueueError::Steering(_)
        | QueueError::Starting(_) => codes::INVALID_PARAMS,
    };
    ErrorObject::new(code, error.to_string())
}

pub(super) fn archive_error(error: crate::state::ArchiveError) -> ErrorObject {
    use crate::state::ArchiveError;
    let code = match &error {
        ArchiveError::NotFound(_) => codes::SESSION_NOT_FOUND,
        ArchiveError::Persistent(_)
        | ArchiveError::Cleaning(_)
        | ArchiveError::Moving(_)
        | ArchiveError::Imported(_) => codes::INVALID_PARAMS,
        ArchiveError::Record(_) | ArchiveError::Resume(_) => codes::INTERNAL_ERROR,
    };
    ErrorObject::new(code, error.to_string())
}

pub(super) fn switch_error(error: SwitchError) -> ErrorObject {
    let code = match &error {
        SwitchError::Busy | SwitchError::HostedSubagent(_) => codes::SESSION_BUSY,
        SwitchError::TooLarge { .. } | SwitchError::NoFit { .. } => codes::CONTEXT_TOO_LARGE,
        SwitchError::UnknownWindow(_) | SwitchError::NoModel => codes::INVALID_PARAMS,
        SwitchError::Unavailable(_) | SwitchError::Summary(_) => codes::MODEL_UNAVAILABLE,
        SwitchError::Closed => codes::INTERNAL_ERROR,
    };
    ErrorObject::new(code, error.to_string())
}

/// `-32010`: the daemon runs as a server (`daemon.server`) and `feature` (one of
/// `imperium_protocol::jsonrpc::server_features`) is unavailable there.
pub(crate) fn unavailable_on_server(feature: &'static str) -> ErrorObject {
    use imperium_protocol::jsonrpc::server_features as f;
    let message = match feature {
        f::PLUGIN_APPROVAL => {
            "plugin approvals are unavailable on a server (daemon.server): approve the plugin in \
             the desktop app on its own machine; approvals carried over in the data folder still \
             count"
        }
        f::AUTO_MERGE_ENABLE => {
            "turning auto-merge on is unavailable on a server (daemon.server): only the desktop \
             app on its own machine may; turning it off works from any client"
        }
        f::TERMINAL_GRANT => {
            "this daemon runs as a server (daemon.server), which counts no trust or prompt grant \
             made at a terminal"
        }
        f::SESSION_ERASE => {
            "erasing a session is unavailable on a server (daemon.server): only the desktop app \
             on its own machine may; archive the session instead"
        }
        f::SESSION_DELETE => {
            "deleting a session is unavailable on a server (daemon.server): archive it instead"
        }
        f::BROWSER_CONTROL => {
            "taking over a session's browser is unavailable on a server (daemon.server): only \
             the desktop app on its own machine may drive it"
        }
        f::MCP_LOGIN => {
            "signing in to an MCP server (mcp.login) is unavailable on a server (daemon.server): its tokens need a writable store and its redirect cannot reach a browser elsewhere; a remote MCP server that takes a static token gets it as a Docker secret, named in `bearer_secret` or `secret_env`"
        }
        f::CONTAINER_TIER => imperium_config::CONTAINER_TIER_ON_SERVER,
        f::CLOUD_SIGN_IN => {
            "signing in to Imperium Cloud, and raising its local caps, are unavailable on a \
             server (daemon.server) in this release: use the desktop app or the CLI on your own \
             computer"
        }
        _ => "unavailable on a server (daemon.server)",
    };
    unavailable_on_server_with(feature, message)
}

/// `-32010` for a write the read-only secret store refused: `data` is `{feature: "secret_write",
/// secret}` and the text says to add the file `secret` to the stack's secrets. It carries the
/// secret's name and never a value.
pub(crate) fn secret_write_refused(secret: &str) -> ErrorObject {
    ErrorObject {
        data: Some(json!({
            "feature": imperium_protocol::jsonrpc::server_features::SECRET_WRITE,
            "secret": secret,
        })),
        ..ErrorObject::new(
            codes::UNAVAILABLE_ON_SERVER,
            imperium_config::SecretError::ReadOnly(secret.to_string()).to_string(),
        )
    }
}

/// The reply for a failed `plugins.set_secret` or `plugins.delete_secret`: `-32010` when the store
/// is read-only, else the request was refused.
pub(super) fn secret_refusal(failure: crate::plugin_install::SecretFailure) -> ErrorObject {
    use crate::plugin_install::SecretFailure;
    match failure {
        SecretFailure::Refused(message) => ErrorObject::new(codes::INVALID_PARAMS, message),
        SecretFailure::Store(error @ imperium_config::SecretError::ReadOnly(_)) => {
            secret_failure(&error, "")
        }
        SecretFailure::Store(error) => ErrorObject::new(
            codes::INVALID_PARAMS,
            format!("could not change the secret: {error}"),
        ),
    }
}

/// The reply for a bundle that was not made: `-32010` when the signing key would have had to be
/// written to a read-only store.
pub(super) fn bundle_failure(error: &crate::bundle::BundleError) -> ErrorObject {
    use crate::signing::{SIGNING_KEY_SECRET, SigningError};
    match error {
        crate::bundle::BundleError::Signing(SigningError::ReadOnly) => {
            secret_write_refused(SIGNING_KEY_SECRET)
        }
        error => ErrorObject::new(codes::INVALID_PARAMS, error.to_string()),
    }
}

/// The reply for a failed secret store call: `-32010` for a refused write
/// ([`secret_write_refused`]), else an internal error saying `what` failed.
pub(crate) fn secret_failure(error: &imperium_config::SecretError, what: &str) -> ErrorObject {
    match error {
        imperium_config::SecretError::ReadOnly(secret) => secret_write_refused(secret),
        other => ErrorObject::new(codes::INTERNAL_ERROR, format!("{what}: {other}")),
    }
}

/// [`unavailable_on_server`] with its own `message`.
pub(crate) fn unavailable_on_server_with(
    feature: &'static str,
    message: impl Into<String>,
) -> ErrorObject {
    ErrorObject {
        data: Some(json!({ "feature": feature })),
        ..ErrorObject::new(codes::UNAVAILABLE_ON_SERVER, message)
    }
}

pub(super) fn incompatible(client: ProtocolVersion) -> ErrorObject {
    ErrorObject {
        data: Some(json!({ "daemon": PROTOCOL_VERSION })),
        ..ErrorObject::new(
            codes::INCOMPATIBLE_PROTOCOL,
            format!(
                "client protocol {client} is incompatible with daemon protocol {PROTOCOL_VERSION}"
            ),
        )
    }
}
