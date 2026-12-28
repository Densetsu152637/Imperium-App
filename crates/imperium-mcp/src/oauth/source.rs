//! Using a sign-in (the token source) and ending it (logout, revocation).

use super::login::without_secret;
use super::store::{CredentialStore, Stored, expiry, forget, forget_all, load, save};
use super::token::token_request;
use super::url::{canonical, form_body, http_client, is_local, secure_url};
use super::{OAuthError, REFRESH_SKEW_SECS, shown_scope};
use crate::client::{TokenFuture, TokenSource};
use imperium_api::time::unix_secs;
use reqwest::Url;
use std::fmt;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

/// The [`TokenSource`] for one server: reads its stored sign-in, refreshes it when it is about
/// to expire, and never offers it to a URL other than the one it was issued for.
///
/// Keep one per server for the life of the daemon and share it between sessions: the refresh
/// lock it holds is what stops two sessions from using a rotating refresh token twice.
pub struct OAuthSource {
    pub(super) server: String,
    pub(super) store: Arc<dyn CredentialStore>,
    pub(super) http: reqwest::Client,
    /// Held while refreshing or signing out.
    pub(super) refreshing: tokio::sync::Mutex<()>,
    /// A refreshed sign-in the keychain refused to keep, used for as long as this source lives
    /// (so a rotated refresh token is not lost); it is dropped as soon as the store takes a newer
    /// one or is found empty.
    pub(super) fallback: std::sync::Mutex<Option<Stored>>,
    /// The scopes the server said this sign-in lacks, until a new sign-in or a sign-out.
    needed: std::sync::Mutex<Option<String>>,
}

impl fmt::Debug for OAuthSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthSource")
            .field("server", &self.server)
            .finish_non_exhaustive()
    }
}

impl OAuthSource {
    pub fn new(server: &str, store: Arc<dyn CredentialStore>) -> Self {
        OAuthSource {
            server: server.to_string(),
            store,
            http: http_client().expect("an HTTP client without redirects builds"),
            refreshing: tokio::sync::Mutex::new(()),
            fallback: std::sync::Mutex::new(None),
            needed: std::sync::Mutex::new(None),
        }
    }

    fn needed(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.needed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The scopes the server refused a request for lacking, as plain text (empty when it named
    /// none), or `None` when it has not.
    pub fn needed_scope(&self) -> Option<String> {
        self.needed().clone()
    }

    pub(super) fn fallback(&self) -> std::sync::MutexGuard<'_, Option<Stored>> {
        self.fallback.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The sign-in for `resource`: the stored one, or the in-memory one when it is newer (or the
    /// keychain cannot be read).
    pub(super) fn read(&self, resource: &str) -> Option<Stored> {
        match load(self.store.as_ref(), &self.server) {
            Ok(Some(stored)) if stored.meta.resource == resource => {
                let mut fallback = self.fallback();
                match fallback.take() {
                    Some(kept)
                        if kept.meta.resource == resource
                            && kept.meta.expires_at > stored.meta.expires_at =>
                    {
                        *fallback = Some(kept.clone());
                        Some(kept)
                    }
                    _ => Some(stored),
                }
            }
            Ok(_) => {
                *self.fallback() = None;
                None
            }
            Err(error) => {
                tracing::warn!(server = %self.server, %error, "could not read an MCP sign-in");
                self.fallback()
                    .clone()
                    .filter(|kept| kept.meta.resource == resource)
            }
        }
    }

    /// Writes a refreshed sign-in; if the keychain refuses, keeps it in memory and says so.
    pub(super) fn persist(&self, updated: &Stored) {
        match save(self.store.as_ref(), &self.server, updated) {
            Ok(()) => *self.fallback() = None,
            Err(error) => {
                tracing::warn!(server = %self.server, %error,
                    "could not store a refreshed MCP token; keeping it in memory until the daemon restarts");
                *self.fallback() = Some(updated.clone());
            }
        }
    }

    pub(super) async fn current(&self, url: &str, force: bool) -> Option<String> {
        let resource = canonical(&Url::parse(url).ok()?);
        let usable = |stored: &Stored| {
            stored.access.is_some()
                && stored.meta.expires_at > unix_secs().saturating_add(REFRESH_SKEW_SECS)
        };
        let stored = self.read(&resource)?;
        if !force && usable(&stored) {
            return stored.access;
        }
        // One refresh at a time: a rotated refresh token can be used once.
        let _turn = self.refreshing.lock().await;
        let stored = self.read(&resource)?;
        if !force && usable(&stored) {
            return stored.access;
        }
        let refresh_token = stored.refresh.clone()?;
        let mut params = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
            ("client_id", stored.meta.client_id.as_str()),
            ("resource", stored.meta.resource.as_str()),
        ];
        if let Some(secret) = &stored.meta.client_secret {
            params.push(("client_secret", secret.as_str()));
        }
        match token_request(&self.http, &stored.meta.token_endpoint, &params).await {
            Ok(response) => {
                let mut meta = stored.meta.clone();
                meta.expires_at = expiry(response.expires_in);
                if response.scope.is_some() {
                    meta.scope = response.scope.clone();
                }
                let updated = Stored {
                    meta,
                    access: Some(response.access_token.clone()),
                    // A rotated refresh token replaces the old one; otherwise the old one stays.
                    refresh: response
                        .refresh_token
                        .clone()
                        .or_else(|| Some(refresh_token.clone())),
                };
                self.persist(&updated);
                Some(response.access_token)
            }
            Err(failure) if failure.permanent => {
                // Another session (another process, even) may have used the refresh token a
                // moment ago and stored the one that replaced it; look again before giving up,
                // and remove the sign-in only if the refresh token stored is still the one sent.
                tokio::time::sleep(Duration::from_millis(250)).await;
                match self.read(&resource) {
                    Some(again) if again.refresh.as_deref() != Some(refresh_token.as_str()) => {
                        if usable(&again) {
                            again.access
                        } else {
                            None
                        }
                    }
                    Some(_) => {
                        let reason =
                            without_secret(failure.message, stored.meta.client_secret.as_deref());
                        tracing::warn!(server = %self.server, %reason,
                            "an MCP server's refresh token was rejected; the sign-in was removed");
                        let _ = forget(self.store.as_ref(), &self.server);
                        *self.fallback() = None;
                        None
                    }
                    None => None,
                }
            }
            Err(failure) => {
                let reason = without_secret(failure.message, stored.meta.client_secret.as_deref());
                tracing::warn!(server = %self.server, %reason, "could not refresh an MCP token");
                // The server may still accept the old token for a little while.
                if !force && stored.meta.expires_at > unix_secs() {
                    stored.access
                } else {
                    None
                }
            }
        }
    }

    /// Forgets the in-memory sign-in after a new sign-in was stored, so nothing older shadows it.
    pub async fn reset(&self) {
        let _turn = self.refreshing.lock().await;
        *self.fallback() = None;
        *self.needed() = None;
    }

    /// For a server being removed: waits for a refresh in progress (so it cannot store tokens
    /// afterwards), then forgets everything stored, the registration too, and returns what is
    /// needed to revoke the token.
    pub async fn forget_for_removal(&self) -> Result<Option<Revocation>, OAuthError> {
        let _turn = self.refreshing.lock().await;
        *self.fallback() = None;
        *self.needed() = None;
        forget_for_removal(self.store.as_ref(), &self.server)
    }

    /// Signs out: waits for a refresh in progress, revokes the token where the authorization
    /// server offers revocation (best effort), and forgets everything stored (keeping the client
    /// registration for the next sign-in). Returns whether a sign-in existed.
    pub async fn logout(&self) -> Result<bool, OAuthError> {
        let _turn = self.refreshing.lock().await;
        let kept = self.fallback().take().is_some();
        *self.needed() = None;
        let existed = logout(self.store.as_ref(), &self.server).await?;
        Ok(existed || kept)
    }
}

impl TokenSource for OAuthSource {
    fn token<'a>(&'a self, url: &'a str, refresh: bool) -> TokenFuture<'a> {
        Box::pin(self.current(url, refresh))
    }

    fn insufficient_scope(&self, url: &str, scope: &str) {
        // Only for the URL the sign-in was issued for.
        let Ok(url) = Url::parse(url) else {
            return;
        };
        if self.read(&canonical(&url)).is_none() {
            return;
        }
        let mut needed = self.needed();
        let mut all: Vec<&str> = needed.as_deref().unwrap_or_default().split(' ').collect();
        for one in scope.split(' ') {
            if !all.contains(&one) {
                all.push(one);
            }
        }
        *needed = Some(shown_scope(&all.join(" ")));
    }
}

/// Signs out of `server`: asks the authorization server to revoke the token where it offers
/// revocation (best effort), then forgets everything stored. Returns whether a sign-in existed.
/// Prefer [`OAuthSource::logout`], which also waits for a refresh in progress.
pub async fn logout(store: &dyn CredentialStore, server: &str) -> Result<bool, OAuthError> {
    let stored = load(store, server).ok().flatten();
    if let Some(stored) = &stored {
        revoke(stored).await;
    }
    let forgotten = forget(store, server)?;
    Ok(stored.is_some() || forgotten)
}

/// A sign-in taken out of the store because its server was removed, still to be revoked.
pub struct Revocation(Stored);

impl Revocation {
    /// Asks the authorization server to revoke the token (best effort).
    pub async fn send(self) {
        revoke(&self.0).await;
    }
}

/// Forgets everything stored for a server that is being removed (the client registration too)
/// and returns what is needed to revoke its token, if there was a sign-in.
pub fn forget_for_removal(
    store: &dyn CredentialStore,
    server: &str,
) -> Result<Option<Revocation>, OAuthError> {
    let stored = load(store, server).ok().flatten();
    forget_all(store, server)?;
    Ok(stored.map(Revocation))
}

pub(super) async fn revoke(stored: &Stored) {
    let Some(endpoint) = &stored.meta.revocation_endpoint else {
        return;
    };
    let public = Url::parse(&stored.meta.resource)
        .map(|resource| !is_local(&resource))
        .unwrap_or(true);
    if secure_url(endpoint, "the revocation endpoint", public).is_err() {
        return;
    }
    let (token, hint) = match (&stored.refresh, &stored.access) {
        (Some(refresh), _) => (refresh.as_str(), "refresh_token"),
        (None, Some(access)) => (access.as_str(), "access_token"),
        (None, None) => return,
    };
    let Ok(http) = http_client() else {
        return;
    };
    let mut params = vec![
        ("token", token),
        ("token_type_hint", hint),
        ("client_id", stored.meta.client_id.as_str()),
    ];
    if let Some(secret) = &stored.meta.client_secret {
        params.push(("client_secret", secret.as_str()));
    }
    let _ = http
        .post(endpoint.as_str())
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form_body(&params))
        .send()
        .await;
}
