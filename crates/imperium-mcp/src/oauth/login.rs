//! Signing in: the loopback listener and the authorization code exchange.

use super::discovery::{Endpoints, Registered, discover, probe, register};
use super::store::{
    ClientRecord, CredentialStore, Meta, Stored, expiry, key, load, load_client, save,
};
use super::token::{code_challenge, random_token, same_secret, token_request};
use super::url::{canonical, clean, http_client, is_local, secure_url};
use super::{CALLBACK_PATH, LOGIN_TIMEOUT, OAuthError, fail};
use reqwest::Url;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

/// A client the user registered with the authorization server themselves
/// (`mcp.servers.<name>.oauth`). No registration request is made for it.
#[derive(Clone)]
pub struct OwnClient {
    pub client_id: String,
    pub client_secret: Option<String>,
    /// The loopback port the redirect address was registered with; any free port when `None`.
    pub callback_port: Option<u16>,
}

impl fmt::Debug for OwnClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnClient")
            .field("client_id", &self.client_id)
            .field("callback_port", &self.callback_port)
            .finish_non_exhaustive()
    }
}

/// What a sign-in takes besides the server.
#[derive(Debug, Clone, Default)]
pub struct LoginOptions {
    pub client: Option<OwnClient>,
    /// Scopes a server said are missing: they are asked for together with those already granted.
    pub add_scope: Option<String>,
}

/// A token endpoint's message without `secret`: an authorization server that repeats it (even
/// cut short) has its whole message left out.
pub(super) fn without_secret(message: String, secret: Option<&str>) -> String {
    let Some(secret) = secret.filter(|secret| !secret.is_empty()) else {
        return message;
    };
    let characters: Vec<char> = secret.chars().collect();
    let window = characters.len().min(8);
    let repeated = characters
        .windows(window)
        .any(|part| message.contains(&part.iter().collect::<String>()));
    if repeated {
        "the token endpoint refused the request (its message repeated the client secret and is \
         left out)"
            .into()
    } else {
        message
    }
}

/// The scopes of `granted` followed by those of `missing` it lacks.
fn union(granted: Option<&str>, missing: &str) -> Option<String> {
    let mut scopes: Vec<&str> = Vec::new();
    for scope in granted
        .unwrap_or_default()
        .split_whitespace()
        .chain(missing.split_whitespace())
    {
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    (!scopes.is_empty()).then(|| scopes.join(" "))
}

/// A sign-in that has been set up and waits for the user to finish it in their browser.
pub struct PendingLogin {
    pub(super) server: String,
    pub(super) store: Arc<dyn CredentialStore>,
    pub(super) http: reqwest::Client,
    pub(super) listener: TcpListener,
    pub(super) port: u16,
    pub(super) redirect: String,
    pub(super) authorization_url: String,
    pub(super) state: String,
    pub(super) verifier: String,
    pub(super) resource: String,
    pub(super) issuer: String,
    pub(super) token_endpoint: String,
    pub(super) revocation_endpoint: Option<String>,
    pub(super) client_id: String,
    pub(super) client_secret: Option<String>,
    pub(super) scope: Option<String>,
    pub(super) timeout: Duration,
    /// The client registration was kept from an earlier sign-in; dropped again if this one fails.
    pub(super) reused_client: bool,
}

impl fmt::Debug for PendingLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingLogin")
            .field("server", &self.server)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// The loopback listener the sign-in redirects to and the client registration it uses. The
/// user's own client is used as it is, on its `callback_port` or nowhere. Otherwise a
/// registration kept from an earlier sign-in is reused (the flag is `true`), or Imperium
/// registers again on a fresh random port.
async fn listener_and_client(
    http: &reqwest::Client,
    store: &dyn CredentialStore,
    server: &str,
    endpoints: &Endpoints,
    own: Option<&OwnClient>,
) -> Result<(TcpListener, u16, Registered, bool), OAuthError> {
    if let Some(own) = own {
        let wanted = own.callback_port.unwrap_or(0);
        let listener = TcpListener::bind(("127.0.0.1", wanted))
            .await
            .map_err(|error| {
                OAuthError(match own.callback_port {
                    Some(port) => format!(
                        "could not listen on 127.0.0.1 port {port}, the \
                         mcp.servers.{server}.oauth.callback_port: {error}"
                    ),
                    None => format!("could not listen on 127.0.0.1: {error}"),
                })
            })?;
        let port = listener
            .local_addr()
            .map_err(|error| OAuthError(format!("could not read the listening port: {error}")))?
            .port();
        let registered = Registered {
            client_id: own.client_id.clone(),
            client_secret: own.client_secret.clone(),
        };
        return Ok((listener, port, registered, false));
    }
    // The kept registration is reused on the port it was made for, when that port is free.
    let mut reused = None;
    if let Some(record) =
        load_client(store, server).filter(|record| record.issuer == endpoints.issuer)
        && let Ok(listener) = TcpListener::bind(("127.0.0.1", record.port)).await
    {
        reused = Some((listener, record));
    }
    let reused_client = reused.is_some();
    let (listener, port, registered) = match reused {
        Some((listener, record)) => (
            listener,
            record.port,
            Registered {
                client_id: record.client_id,
                client_secret: record.client_secret,
            },
        ),
        None => {
            let Some(registration) = endpoints.registration_endpoint.clone() else {
                return fail(format!(
                    "{} does not offer dynamic client registration: register Imperium there \
                     yourself, then set mcp.servers.{server}.oauth.client_id (Client ID in \
                     Connectors)",
                    endpoints.issuer
                ));
            };
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|error| OAuthError(format!("could not listen on 127.0.0.1: {error}")))?;
            let port = listener
                .local_addr()
                .map_err(|error| OAuthError(format!("could not read the listening port: {error}")))?
                .port();
            let redirect = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
            let registered = register(http, &registration, &redirect).await?;
            let record = ClientRecord {
                issuer: endpoints.issuer.clone(),
                client_id: registered.client_id.clone(),
                client_secret: registered.client_secret.clone(),
                port,
            };
            if let Ok(text) = serde_json::to_string(&record) {
                let _ = store.store(&key(server, "client"), &text);
            }
            (listener, port, registered)
        }
    };
    Ok((listener, port, registered, reused_client))
}

/// What the authorization URL carries besides the endpoint and scope.
struct AuthorizationQuery<'a> {
    client_id: &'a str,
    redirect: &'a str,
    state: &'a str,
    challenge: &'a str,
    resource: &'a str,
}

/// The authorization URL the user opens: the code flow with `state`, the `S256` challenge and
/// the `resource` indicator.
fn authorization_request(
    endpoints: &Endpoints,
    public: bool,
    query: &AuthorizationQuery<'_>,
) -> Result<Url, OAuthError> {
    let mut authorization = secure_url(
        &endpoints.authorization_endpoint,
        "authorization_endpoint",
        public,
    )?;
    {
        let mut pairs = authorization.query_pairs_mut();
        pairs
            .append_pair("response_type", "code")
            .append_pair("client_id", query.client_id)
            .append_pair("redirect_uri", query.redirect)
            .append_pair("state", query.state)
            .append_pair("code_challenge", query.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", query.resource);
        if let Some(scope) = &endpoints.scope {
            pairs.append_pair("scope", scope);
        }
    }
    Ok(authorization)
}

/// Sets up a sign-in to the server at `url`: discovers its authorization server, registers
/// Imperium there, starts listening on `127.0.0.1`, and builds the URL the user opens in their
/// browser. Nothing is stored until [`PendingLogin::finish`] succeeds.
pub async fn begin(
    server: &str,
    url: &str,
    store: Arc<dyn CredentialStore>,
) -> Result<PendingLogin, OAuthError> {
    begin_with(server, url, store, LoginOptions::default()).await
}

/// [`begin`] with the user's own client, or with scopes to add to the granted ones. The stored
/// sign-in stays as it is until [`PendingLogin::finish`] succeeds.
pub async fn begin_with(
    server: &str,
    url: &str,
    store: Arc<dyn CredentialStore>,
    options: LoginOptions,
) -> Result<PendingLogin, OAuthError> {
    let resource_url = secure_url(url, "the server URL", false)?;
    let public = !is_local(&resource_url);
    let http = http_client()?;
    let challenge = probe(&http, &resource_url).await?;
    let mut endpoints = discover(&http, &resource_url, &challenge, public).await?;
    let resource = canonical(&resource_url);
    if let Some(missing) = &options.add_scope {
        let granted = load(store.as_ref(), server)
            .ok()
            .flatten()
            .filter(|stored| stored.meta.resource == resource)
            .and_then(|stored| stored.meta.scope);
        endpoints.scope = union(granted.or(endpoints.scope).as_deref(), missing);
    }
    let (listener, port, registered, reused_client) = listener_and_client(
        &http,
        store.as_ref(),
        server,
        &endpoints,
        options.client.as_ref(),
    )
    .await?;
    let redirect = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let verifier = random_token()?;
    let state = random_token()?;
    let authorization = authorization_request(
        &endpoints,
        public,
        &AuthorizationQuery {
            client_id: &registered.client_id,
            redirect: &redirect,
            state: &state,
            challenge: &code_challenge(&verifier),
            resource: &resource,
        },
    )?;
    Ok(PendingLogin {
        server: server.to_string(),
        store,
        http,
        listener,
        port,
        redirect,
        authorization_url: authorization.to_string(),
        state,
        verifier,
        resource,
        issuer: endpoints.issuer,
        token_endpoint: endpoints.token_endpoint,
        revocation_endpoint: endpoints.revocation_endpoint,
        client_id: registered.client_id,
        client_secret: registered.client_secret,
        scope: endpoints.scope,
        timeout: LOGIN_TIMEOUT,
        reused_client,
    })
}

impl PendingLogin {
    /// The URL for the user to open in their browser.
    pub fn authorization_url(&self) -> &str {
        &self.authorization_url
    }

    /// How long [`PendingLogin::finish`] waits for the browser.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Waits for the browser to come back to the loopback listener, checks the response, trades
    /// the code for tokens, and stores them. A response with the wrong `state` is refused.
    pub async fn finish(self) -> Result<(), OAuthError> {
        let result = self.exchange().await;
        if result.is_err() && self.reused_client {
            // The authorization server may have forgotten the client; register afresh next time.
            let _ = self.store.delete(&key(&self.server, "client"));
        }
        result
    }

    pub(super) async fn exchange(&self) -> Result<(), OAuthError> {
        let deadline = Instant::now() + self.timeout;
        let code = wait_for_code(
            &self.listener,
            &self.state,
            self.port,
            deadline,
            self.timeout.as_secs(),
        )
        .await?;
        let mut params = vec![
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", self.redirect.as_str()),
            ("client_id", self.client_id.as_str()),
            ("code_verifier", self.verifier.as_str()),
            ("resource", self.resource.as_str()),
        ];
        if let Some(secret) = &self.client_secret {
            params.push(("client_secret", secret.as_str()));
        }
        let response = token_request(&self.http, &self.token_endpoint, &params)
            .await
            .map_err(|failure| {
                let message = without_secret(failure.message, self.client_secret.as_deref());
                OAuthError(format!("sign-in failed: {message}"))
            })?;
        let stored = Stored {
            meta: Meta {
                resource: self.resource.clone(),
                issuer: self.issuer.clone(),
                token_endpoint: self.token_endpoint.clone(),
                revocation_endpoint: self.revocation_endpoint.clone(),
                client_id: self.client_id.clone(),
                client_secret: self.client_secret.clone(),
                expires_at: expiry(response.expires_in),
                scope: response.scope.clone().or_else(|| self.scope.clone()),
            },
            access: Some(response.access_token),
            refresh: response.refresh_token,
        };
        save(self.store.as_ref(), &self.server, &stored)
    }
}

pub(super) enum Callback {
    /// Not a request for the redirect address.
    Ignore,
    /// A request for it with the wrong `state`: refused, and the listener goes on waiting.
    Stray,
    Code(String),
    /// The right `state`, but an error or no code: the sign-in ends.
    Refuse(String),
}

pub(super) async fn wait_for_code(
    listener: &TcpListener,
    state: &str,
    port: u16,
    deadline: Instant,
    seconds: u64,
) -> Result<String, OAuthError> {
    loop {
        let accepted = tokio::time::timeout_at(deadline, listener.accept())
            .await
            .map_err(|_| OAuthError(format!("no sign-in finished within {seconds} s")))?;
        let (mut stream, _) = accepted
            .map_err(|error| OAuthError(format!("the sign-in listener failed: {error}")))?;
        let Some(head) = read_head(&mut stream).await else {
            continue;
        };
        match check_callback(&head, port, state) {
            Callback::Ignore => respond(&mut stream, "404 Not Found", "Not found").await,
            Callback::Stray => {
                respond(
                    &mut stream,
                    "400 Bad Request",
                    "This sign-in response was not expected and was ignored.",
                )
                .await;
            }
            Callback::Code(code) => {
                respond(
                    &mut stream,
                    "200 OK",
                    "Signed in. You can close this tab and return to Imperium.",
                )
                .await;
                return Ok(code);
            }
            Callback::Refuse(reason) => {
                respond(
                    &mut stream,
                    "400 Bad Request",
                    "Imperium refused this sign-in response. Start the sign-in again.",
                )
                .await;
                return Err(OAuthError(reason));
            }
        }
    }
}

/// The request line and headers a browser sent, or `None` when it sent nothing usable.
pub(super) async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    let read = async {
        loop {
            let count = stream.read(&mut chunk).await.ok()?;
            if count == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..count]);
            if buffer.windows(4).any(|window| window == b"\r\n\r\n") || buffer.len() > 8192 {
                return Some(());
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .ok()
        .flatten()?;
    Some(String::from_utf8_lossy(&buffer).into_owned())
}

pub(super) async fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let text = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\n\
         cache-control: no-store\r\nreferrer-policy: no-referrer\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(text.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Decides what a request to the loopback listener is: not ours (ignored), the redirect we
/// wait for, or a redirect that must be refused (wrong `state`, an error, no code).
pub(super) fn check_callback(head: &str, port: u16, state: &str) -> Callback {
    let mut lines = head.lines();
    let Some(first) = lines.next() else {
        return Callback::Ignore;
    };
    let mut parts = first.split_whitespace();
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return Callback::Ignore;
    };
    // Only the address Imperium itself gave out, so a page elsewhere cannot reach this listener
    // through a name it controls (DNS rebinding).
    let expected_host = format!("127.0.0.1:{port}");
    let host_ok = lines.any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("host") && value.trim() == expected_host
        })
    });
    if !host_ok || !target.starts_with('/') {
        return Callback::Ignore;
    }
    let Ok(url) = Url::parse(&format!("http://127.0.0.1:{port}{target}")) else {
        return Callback::Ignore;
    };
    if url.host_str() != Some("127.0.0.1") || url.path() != CALLBACK_PATH {
        return Callback::Ignore;
    }
    let query: HashMap<String, String> = url
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    let given = query.get("state").map_or("", String::as_str);
    if !same_secret(given, state) {
        // Anything on the loopback address can send this; only the right state ends the flow.
        return Callback::Stray;
    }
    if let Some(error) = query.get("error") {
        return Callback::Refuse(format!(
            "the authorization server refused the sign-in: {}",
            clean(error)
        ));
    }
    match query.get("code").filter(|code| !code.is_empty()) {
        Some(code) => Callback::Code(code.clone()),
        None => Callback::Refuse("the sign-in response carried no code".into()),
    }
}

// ---- using and ending a sign-in ----
