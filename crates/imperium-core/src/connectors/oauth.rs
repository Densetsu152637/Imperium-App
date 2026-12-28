//! Starts, completes and cancels a connector's OAuth sign-in.

use imperium_protocol::methods::{
    McpLoginParams, McpLoginResult, McpLogoutParams, McpLogoutResult,
};

use super::{
    Arc, CredentialStore, DaemonState, ErrorObject, McpStatus, codes, current, invalid, unix_ms,
};

/// The URL of a server that can be signed in to: a remote server of the user's config without a
/// token of its own.
fn sign_in_url(state: &DaemonState, name: &str) -> Result<String, ErrorObject> {
    let settings = current(state)?;
    let server = settings
        .mcp
        .servers
        .get(name)
        .ok_or_else(|| invalid(format!("no connector named {name}")))?;
    let Some(url) = server.url.clone() else {
        return Err(invalid(format!(
            "{name} is a local command; only remote servers take a sign-in"
        )));
    };
    if server.bearer_token.is_some()
        || server
            .headers
            .keys()
            .any(|header| header.eq_ignore_ascii_case("authorization"))
    {
        return Err(invalid(format!(
            "{name} sends a fixed token or Authorization header; remove it to sign in with OAuth"
        )));
    }
    if !imperium_config::valid_server_name(name) {
        return Err(invalid(format!("{name} cannot be signed in to")));
    }
    Ok(url)
}

/// `mcp.login`: discovers the server's authorization server, registers Imperium, listens on
/// `127.0.0.1` for the redirect, and returns the URL for the user to open in their own browser.
/// The sign-in then finishes in the background; it shows as `signing_in` until it ends.
pub(crate) async fn login(
    state: Arc<DaemonState>,
    params: McpLoginParams,
) -> Result<McpLoginResult, ErrorObject> {
    // Sign-in needs a store the daemon can write its tokens to, and a redirect a browser on this
    // machine can reach; a server has neither.
    if state.settings().daemon.server || state.secrets().read_only() {
        return Err(crate::rpc::errors::unavailable_on_server(
            imperium_protocol::jsonrpc::server_features::MCP_LOGIN,
        ));
    }
    let url = sign_in_url(&state, &params.name)?;
    let store: Arc<dyn CredentialStore> =
        Arc::new(crate::mcp::KeychainCredentials(Arc::clone(state.secrets())));
    let pending = imperium_mcp::oauth::begin(&params.name, &url, store)
        .await
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?;
    let authorization_url = pending.authorization_url().to_string();
    let name = params.name;
    let task_name = name.clone();
    let background = Arc::clone(&state);
    state
        .connector_status()
        .start_sign_in(&name, move |id| async move {
            let status = background.connector_status();
            match pending.finish().await {
                Ok(()) => {
                    tracing::info!(server = %task_name, "signed in to an MCP server");
                    // Whatever the shared source kept in memory is older than this sign-in.
                    status
                        .oauth_source(&task_name, background.secrets())
                        .reset()
                        .await;
                    status.forget(&task_name);
                    status.forget_signed_in(&task_name);
                }
                Err(error) => {
                    tracing::info!(server = %task_name, %error, "an MCP sign-in did not finish");
                    status.set(
                        &task_name,
                        McpStatus {
                            state: "error".into(),
                            tools: Vec::new(),
                            error: Some(format!("sign-in failed: {error}")),
                            checked_at: Some(unix_ms()),
                            missing_secrets: Vec::new(),
                            sign_in: None,
                            needs_scope: None,
                        },
                    );
                }
            }
            status.forget_signed_in(&task_name);
            status.end_sign_in(&task_name, id);
        });
    Ok(McpLoginResult { authorization_url })
}

/// `mcp.logout`: revokes the server's token where it offers revocation, forgets the sign-in,
/// and cancels one that is still waiting for the browser.
pub(crate) async fn logout(
    state: Arc<DaemonState>,
    params: McpLogoutParams,
) -> Result<McpLogoutResult, ErrorObject> {
    if !imperium_config::valid_server_name(&params.name) {
        return Err(invalid(format!("{:?} is not a server name", params.name)));
    }
    let cancelled = state.connector_status().cancel_sign_in(&params.name);
    // A read-only store never held a sign-in (`mcp.login` is refused there), so there is nothing
    // to revoke and no delete to attempt.
    if state.secrets().read_only() {
        state.connector_status().forget(&params.name);
        state.connector_status().forget_signed_in(&params.name);
        return Ok(McpLogoutResult {
            signed_out: cancelled,
        });
    }
    // The same source the sessions use, so a refresh in progress finishes before the tokens go.
    let source = state
        .connector_status()
        .oauth_source(&params.name, state.secrets());
    let signed_out = source
        .logout()
        .await
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?;
    state.connector_status().forget(&params.name);
    state.connector_status().forget_signed_in(&params.name);
    tracing::info!(server = %params.name, "signed out of an MCP server");
    Ok(McpLogoutResult {
        signed_out: signed_out || cancelled,
    })
}
