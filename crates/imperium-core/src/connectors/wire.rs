//! Conversion between connector file settings and the public RPC input.

use imperium_config::NamedLimits;
use imperium_protocol::methods::{McpOAuthConfig, McpServerLimits};

use super::{ErrorObject, McpServerConfig, McpServerSettings, SecretName, SecretRef, invalid};

pub(super) fn to_wire(server: &McpServerSettings) -> McpServerConfig {
    McpServerConfig {
        command: server.command.clone(),
        args: server.args.clone(),
        env: server.env.clone(),
        secret_env: server
            .secret_env
            .iter()
            .map(|(key, reference)| (key.clone(), reference.secret.to_string()))
            .collect(),
        url: server.url.clone(),
        headers: server.headers.clone(),
        bearer_secret: server
            .bearer_token
            .as_ref()
            .map(|reference| reference.secret.to_string()),
        allow: server.allow.clone(),
        enabled: server.enabled,
        timeout_s: server.timeout_s,
        limits: server.limits.as_ref().map(|limits| {
            Some(McpServerLimits {
                memory_mb: limits.memory_mb,
                processes: limits.processes,
            })
        }),
        catalog: server.catalog.clone(),
        oauth: server.oauth.as_ref().map(|oauth| McpOAuthConfig {
            client_id: oauth.client_id.clone(),
            client_secret_set: oauth.client_secret.is_some(),
            callback_port: oauth.callback_port,
            client_secret: None,
        }),
    }
}

pub(super) fn secret_ref(name: &str) -> Result<SecretRef, ErrorObject> {
    let secret = name
        .parse::<SecretName>()
        .map_err(|error| invalid(error.to_string()))?;
    Ok(SecretRef { secret })
}

pub(super) fn from_wire(config: &McpServerConfig) -> Result<McpServerSettings, ErrorObject> {
    let blank = |text: &Option<String>| {
        text.as_ref()
            .filter(|text| !text.trim().is_empty())
            .cloned()
    };
    let mut server = McpServerSettings {
        command: blank(&config.command),
        args: config.args.clone(),
        env: config.env.clone(),
        secret_env: config
            .secret_env
            .iter()
            .map(|(key, name)| Ok((key.clone(), secret_ref(name)?)))
            .collect::<Result<_, ErrorObject>>()?,
        url: blank(&config.url),
        headers: config.headers.clone(),
        bearer_token: blank(&config.bearer_secret)
            .map(|name| secret_ref(&name))
            .transpose()?,
        allow: config.allow.clone(),
        enabled: config.enabled,
        timeout_s: config.timeout_s,
        limits: config
            .limits
            .as_ref()
            .and_then(|limits| limits.as_ref())
            .map(|limits| NamedLimits {
                memory_mb: limits.memory_mb,
                processes: limits.processes,
            }),
        // Not a connector form field: `save` keeps what the config file says.
        sampling: false,
        read_only_tools: Vec::new(),
        catalog: blank(&config.catalog),
        oauth: None,
    };
    // The client secret's reference is `save`'s: the form only ever sends a new value.
    if let Some(oauth) = &config.oauth {
        let client_id = oauth.client_id.trim();
        if !client_id.is_empty() {
            server.set_oauth(client_id, None, oauth.callback_port);
        } else if oauth.callback_port.is_some()
            || oauth
                .client_secret
                .as_ref()
                .is_some_and(|secret| !secret.is_empty())
        {
            return Err(invalid("a sign-in client needs its client id"));
        }
    }
    Ok(server)
}
