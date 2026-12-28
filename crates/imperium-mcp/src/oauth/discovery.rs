//! The 401 challenge, discovery of the authorization server, and client registration.

use super::url::{fetch_json, origin_of, read_limited, secure_url, well_known};
use super::{CLIENT_NAME, OAuthError, fail};
use crate::client::PROTOCOL_VERSION;
use reqwest::Url;
use serde_json::{Value, json};

/// What a `WWW-Authenticate: Bearer ...` challenge says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Challenge {
    /// Where the protected resource metadata is.
    pub resource_metadata: Option<String>,
    pub scope: Option<String>,
    pub error: Option<String>,
}

/// Reads the parameters of a `WWW-Authenticate` header value (several headers joined by commas).
pub fn parse_challenge(header: &str) -> Challenge {
    let mut challenge = Challenge::default();
    let mut rest = header;
    while let Some(equals) = rest.find('=') {
        let name = rest[..equals]
            .rsplit(|c: char| c == ',' || c.is_whitespace())
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let after = rest[equals + 1..].trim_start();
        let (value, remaining) = if let Some(quoted) = after.strip_prefix('"') {
            let mut value = String::new();
            let mut end = quoted.len();
            let mut chars = quoted.char_indices();
            while let Some((index, c)) = chars.next() {
                match c {
                    '\\' => {
                        if let Some((_, escaped)) = chars.next() {
                            value.push(escaped);
                        }
                    }
                    '"' => {
                        end = index + 1;
                        break;
                    }
                    _ => value.push(c),
                }
            }
            (value, &quoted[end..])
        } else {
            let end = after.find(',').unwrap_or(after.len());
            (after[..end].trim().to_string(), &after[end..])
        };
        match name.as_str() {
            "resource_metadata" => challenge.resource_metadata = Some(value),
            "scope" => challenge.scope = Some(value),
            "error" => challenge.error = Some(value),
            _ => {}
        }
        rest = remaining;
    }
    challenge
}

/// The most of a server's scope text that is shown or asked for.
const MAX_SCOPE: usize = 500;

/// A server's scope text as plain text: no control characters, at most [`MAX_SCOPE`] characters,
/// ending at a whole scope where it can.
pub(crate) fn shown_scope(text: &str) -> String {
    let mut plain = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control());
    let mut shown: String = plain.by_ref().take(MAX_SCOPE).collect();
    if plain.next().is_some_and(|next| next != ' ')
        && let Some((whole, _)) = shown.rsplit_once(' ')
    {
        shown = whole.to_string();
    }
    shown.trim().to_string()
}

// ---- discovery ----

pub(super) struct Endpoints {
    pub(super) issuer: String,
    pub(super) authorization_endpoint: String,
    pub(super) token_endpoint: String,
    pub(super) registration_endpoint: Option<String>,
    pub(super) revocation_endpoint: Option<String>,
    pub(super) scope: Option<String>,
}

/// Asks the server something with no token, to learn what it wants.
pub(super) async fn probe(http: &reqwest::Client, url: &Url) -> Result<Challenge, OAuthError> {
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "imperium", "version": env!("CARGO_PKG_VERSION")},
        },
    });
    let response = http
        .post(url.clone())
        .header("accept", "application/json, text/event-stream")
        .json(&body)
        .send()
        .await
        .map_err(|error| OAuthError(format!("could not reach {url}: {error}")))?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        let header = response
            .headers()
            .get_all("www-authenticate")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(parse_challenge(&header));
    }
    if status.is_success() {
        return fail("the server answered without asking for a sign-in");
    }
    // Some servers answer something else; the well-known locations may still say.
    Ok(Challenge::default())
}

/// Whether `path` is `prefix` or lies below it, segment by segment (`/mcp` covers `/mcp/x`, not
/// `/mcpx`).
pub(super) fn path_covers(prefix: &str, path: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/"))
}

/// The metadata must name a `resource` and it must describe this server: same origin, and a
/// path that covers it.
pub(super) fn check_resource(document: &Value, resource: &Url) -> Result<(), OAuthError> {
    let Some(claimed) = document.get("resource").and_then(Value::as_str) else {
        return fail("the protected resource metadata names no resource; refusing it");
    };
    let claimed = Url::parse(claimed).map_err(|_| {
        OAuthError("the protected resource metadata names a resource that is not a URL".into())
    })?;
    let covers =
        origin_of(&claimed) == origin_of(resource) && path_covers(claimed.path(), resource.path());
    if covers {
        Ok(())
    } else {
        fail(format!(
            "the protected resource metadata is for {claimed}, not this server; refusing it"
        ))
    }
}

pub(super) async fn discover(
    http: &reqwest::Client,
    resource: &Url,
    challenge: &Challenge,
    public: bool,
) -> Result<Endpoints, OAuthError> {
    let candidates = match &challenge.resource_metadata {
        Some(location) => {
            secure_url(location, "the resource metadata URL", public)?;
            vec![location.clone()]
        }
        None => well_known(resource, "oauth-protected-resource"),
    };
    let mut issuer = None;
    let mut scope = challenge.scope.clone().filter(|scope| !scope.is_empty());
    for candidate in &candidates {
        let Ok(document) = fetch_json(http, candidate).await else {
            continue;
        };
        check_resource(&document, resource)?;
        issuer = document
            .get("authorization_servers")
            .and_then(Value::as_array)
            .and_then(|servers| servers.first())
            .and_then(Value::as_str)
            .map(str::to_string);
        if scope.is_none() {
            scope = document
                .get("scopes_supported")
                .and_then(Value::as_array)
                .map(|scopes| {
                    scopes
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .filter(|scope| !scope.is_empty());
        }
        break;
    }
    // Without resource metadata the server's own origin is taken to be the authorization server
    // (the earlier revision of the specification).
    let issuer_text = issuer.unwrap_or_else(|| origin_of(resource));
    let issuer = secure_url(&issuer_text, "the authorization server", public)?;
    let mut endpoints = authorization_server(http, &issuer, &issuer_text, public).await?;
    endpoints.scope = scope;
    Ok(endpoints)
}

pub(super) async fn authorization_server(
    http: &reqwest::Client,
    issuer: &Url,
    issuer_text: &str,
    public: bool,
) -> Result<Endpoints, OAuthError> {
    if issuer.query().is_some() || issuer.fragment().is_some() {
        return fail(format!(
            "the authorization server {issuer_text} carries a query or fragment; refusing it"
        ));
    }
    let origin = origin_of(issuer);
    let path = issuer.path().trim_end_matches('/');
    let candidates = if path.is_empty() {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server"),
            format!("{origin}/.well-known/openid-configuration"),
        ]
    } else {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server{path}"),
            format!("{origin}/.well-known/openid-configuration{path}"),
            format!("{origin}{path}/.well-known/openid-configuration"),
        ]
    };
    let mut last = OAuthError(format!(
        "no authorization server metadata found for {issuer_text}"
    ));
    for candidate in &candidates {
        match fetch_json(http, candidate).await {
            Ok(document) => return endpoints_from(&document, issuer_text, public),
            Err(error) => last = error,
        }
    }
    Err(last)
}

pub(super) fn endpoints_from(
    document: &Value,
    issuer: &str,
    public: bool,
) -> Result<Endpoints, OAuthError> {
    // The issuer the metadata names must be exactly the one it was fetched for (RFC 8414).
    if document.get("issuer").and_then(Value::as_str) != Some(issuer) {
        return fail(format!(
            "the authorization server metadata does not name {issuer} as its issuer; refusing it"
        ));
    }
    let pkce = document
        .get("code_challenge_methods_supported")
        .and_then(Value::as_array)
        .is_some_and(|methods| methods.iter().any(|method| method == "S256"));
    if !pkce {
        return fail(format!(
            "{issuer} does not advertise PKCE with S256, so Imperium will not sign in to it"
        ));
    }
    let endpoint = |name: &str| -> Result<Option<String>, OAuthError> {
        match document.get(name).and_then(Value::as_str) {
            Some(text) => Ok(Some(secure_url(text, name, public)?.to_string())),
            None => Ok(None),
        }
    };
    let Some(authorization_endpoint) = endpoint("authorization_endpoint")? else {
        return fail(format!("{issuer} names no authorization_endpoint"));
    };
    let Some(token_endpoint) = endpoint("token_endpoint")? else {
        return fail(format!("{issuer} names no token_endpoint"));
    };
    Ok(Endpoints {
        issuer: issuer.to_string(),
        authorization_endpoint,
        token_endpoint,
        registration_endpoint: endpoint("registration_endpoint").ok().flatten(),
        revocation_endpoint: endpoint("revocation_endpoint").ok().flatten(),
        scope: None,
    })
}

pub(super) struct Registered {
    pub(super) client_id: String,
    pub(super) client_secret: Option<String>,
}

pub(super) async fn register(
    http: &reqwest::Client,
    endpoint: &str,
    redirect: &str,
) -> Result<Registered, OAuthError> {
    let body = json!({
        "client_name": CLIENT_NAME,
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
        "application_type": "native",
    });
    let response = http
        .post(endpoint)
        .json(&body)
        .send()
        .await
        .map_err(|error| OAuthError(format!("could not reach {endpoint}: {error}")))?;
    let status = response.status();
    if !status.is_success() {
        return fail(format!(
            "the authorization server refused to register Imperium (HTTP {status})"
        ));
    }
    let bytes = read_limited(response)
        .await
        .map_err(|error| OAuthError(format!("could not read the registration: {error}")))?;
    let document: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let Some(client_id) = document
        .get("client_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return fail("the registration answered without a client_id");
    };
    Ok(Registered {
        client_id: client_id.to_string(),
        client_secret: document
            .get("client_secret")
            .and_then(Value::as_str)
            .filter(|secret| !secret.is_empty())
            .map(str::to_string),
    })
}

// ---- PKCE and randomness ----
