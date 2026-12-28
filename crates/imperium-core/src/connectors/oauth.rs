//! Starts, completes and cancels a connector's OAuth sign-in.

use imperium_config::{SecretUser, foreign_reference};
use imperium_mcp::oauth::{LoginOptions, OwnClient};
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

/// The client the user registered for `name`. Read from the user's own config alone, so no
/// project's, environment's or process variable's value names the client or the port of a
/// sign-in.
fn own_client(state: &DaemonState, name: &str) -> Result<Option<OwnClient>, ErrorObject> {
    let settings = imperium_config::load(state.paths(), None, Vec::<(String, String)>::new())
        .and_then(|config| config.settings())
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?;
    let Some(oauth) = settings
        .mcp
        .servers
        .get(name)
        .and_then(|server| server.oauth.as_ref())
    else {
        return Ok(None);
    };
    let client_secret = match &oauth.client_secret {
        Some(reference) => {
            // Never another owner's secret: it would be sent to this server's sign-in.
            if let Some(why) = foreign_reference(SecretUser::Connector(name), &reference.secret) {
                return Err(invalid(why));
            }
            match state.secrets().load(&reference.secret) {
                Ok(Some(secret)) => Some(secret),
                Ok(None) => {
                    return Err(invalid(format!(
                        "secret {} is not in the keychain; run: imperium secret set {}",
                        reference.secret, reference.secret
                    )));
                }
                Err(error) => {
                    return Err(crate::rpc::errors::secret_failure(
                        &error,
                        "could not read the client secret",
                    ));
                }
            }
        }
        None => None,
    };
    Ok(Some(OwnClient {
        client_id: oauth.client_id.clone(),
        client_secret,
        callback_port: oauth.callback_port,
    }))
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
    let options = LoginOptions {
        client: own_client(&state, &params.name)?,
        // Asked for on top of what is granted, when the server refused a call for lacking it.
        add_scope: state
            .connector_status()
            .oauth_source(&params.name, state.secrets())
            .needed_scope(),
    };
    let pending = imperium_mcp::oauth::begin_with(&params.name, &url, store, options)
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
