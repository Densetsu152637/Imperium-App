//! `cloud.*` and who may call each.
//!
//! - Sign-in (`cloud.sign_in_start`, `cloud.sign_in_poll`), sign-out, a `cloud.set_limits` that
//!   raises a cap, and `cloud.open_top_up` are the user's own: answered only to the desktop app
//!   installed beside the daemon ([`Connection::require_desktop_app_for`]) or to a process of
//!   the user's own on the local socket ([`Connection::user_only`], the gate behind
//!   `session.delete`, so `imperium cloud login` works from the user's terminal). A paired phone,
//!   a mod's page (loopback TCP), a plain token holder and an agent's command get `-32005`.
//! - A `cloud.set_limits` that only lowers caps is answered to any local caller but a paired
//!   phone: an agent may tighten its own leash, never loosen it.
//! - `cloud.add_model` writes a row to the model table, the one way a catalogue model becomes
//!   routable, so it has the same gate: a paid model is reached only through a row the user made.
//! - `cloud.status`, `cloud.usage` and `cloud.catalogue` are read-only, open to every
//!   authenticated client.
//! - On a server, sign-in and raising a cap are `-32010` (`cloud_sign_in`) before any caller is
//!   looked at.
//!
//! These gates stop the plain case; they are not a boundary against an agent set on evading
//! them (it can read the keychain). The caps on the key, in the cloud, are the boundary (G4).

use imperium_protocol::methods::{
    CloudAddModel, CloudAddModelParams, CloudCatalogue, CloudCatalogueParams, CloudLimits,
    CloudOpenTopUp, CloudOpenTopUpParams, CloudSetLimits, CloudSetLimitsResult, CloudSignInPoll,
    CloudSignInPollParams, CloudSignInStart, CloudSignInStartParams, CloudSignOut,
    CloudSignOutParams, CloudStatus, CloudStatusParams, CloudUsage, CloudUsageParams,
};

use imperium_protocol::jsonrpc::server_features;

use super::pull_requests::forbidden;
use super::*;

impl Connection {
    /// The `cloud.*` methods: `None` for a method of another group.
    pub(super) fn dispatch_cloud(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            CloudStatus::NAME => call::<CloudStatus>(c.params.take(), |_: CloudStatusParams| {
                let mut status = crate::cloud::status(&self.state);
                // A paired phone learns whether this computer is signed in, not to which
                // account, and not the account's security notices: those are the user's.
                if self.allowed.is_some() {
                    status.account = None;
                    status.key_hint = None;
                    status.notices.clear();
                }
                Ok(status)
            }),
            // The account view holds the balance: a paired phone sees none.
            CloudUsage::NAME
                if self.allowed.is_some()
                    && c.params.as_ref().is_some_and(|params| {
                        params.get("group_by").and_then(Value::as_str) == Some("account")
                    }) =>
            {
                Err(forbidden(c.method))
            }
            CloudUsage::NAME => {
                call_later::<CloudUsage, _>(c.params.take(), c.later, |params: CloudUsageParams| {
                    crate::cloud::usage(Arc::clone(&self.state), params)
                })
            }
            CloudCatalogue::NAME => call_later::<CloudCatalogue, _>(
                c.params.take(),
                c.later,
                |params: CloudCatalogueParams| {
                    crate::cloud::catalogue(Arc::clone(&self.state), params)
                },
            ),
            CloudAddModel::NAME => {
                call::<CloudAddModel>(c.params.take(), |params: CloudAddModelParams| {
                    self.account_gate("add an Imperium Cloud model to the model table")?;
                    crate::cloud::add_model(&self.state, &params)
                })
            }
            CloudSignInStart::NAME => match decode::<CloudSignInStart>(c.params.take()) {
                Ok(params) => self.sign_in_start(params, c.later),
                Err(error) => Err(error),
            },
            CloudSignInPoll::NAME => call_later::<CloudSignInPoll, _>(
                c.params.take(),
                c.later,
                |params: CloudSignInPollParams| {
                    let gate = self
                        .refuse_on_server(server_features::CLOUD_SIGN_IN)
                        .and_then(|()| self.account_gate("sign in to Imperium Cloud"))
                        .and_then(|()| {
                            // A sign-in is answered only on the connection that started it.
                            if lock_owned(&self.cloud_owned)
                                .ids
                                .contains(&params.sign_in_id)
                            {
                                Ok(())
                            } else {
                                Err(ErrorObject::new(
                                    codes::INVALID_PARAMS,
                                    "no such sign-in on this connection",
                                ))
                            }
                        });
                    let state = Arc::clone(&self.state);
                    async move {
                        gate?;
                        crate::cloud::sign_in_poll(state, params).await
                    }
                },
            ),
            CloudSignOut::NAME => {
                call_later::<CloudSignOut, _>(c.params.take(), c.later, |_: CloudSignOutParams| {
                    let gate = self.account_gate("sign out of Imperium Cloud");
                    let state = Arc::clone(&self.state);
                    async move {
                        gate?;
                        crate::cloud::sign_out(state).await
                    }
                })
            }
            CloudSetLimits::NAME => call::<CloudSetLimits>(c.params.take(), |next: CloudLimits| {
                let current = crate::cloud::limits(&self.state);
                let raised =
                    crate::cloud::raises(&current, &next) || crate::cloud::needs_reset(&self.state);
                if raised {
                    self.refuse_on_server(server_features::CLOUD_SIGN_IN)?;
                    self.account_gate("raise an Imperium Cloud cap")?;
                } else if self.allowed.is_some() {
                    return Err(forbidden(
                        "a paired device cannot change the Imperium Cloud caps",
                    ));
                }
                crate::cloud::set_limits(&self.state, &next)?;
                Ok(CloudSetLimitsResult {
                    limits: next,
                    raised,
                })
            }),
            CloudOpenTopUp::NAME => {
                call::<CloudOpenTopUp>(c.params.take(), |params: CloudOpenTopUpParams| {
                    self.account_gate("open the Imperium Cloud top-up page")?;
                    Ok(crate::cloud::open_top_up(&self.state, &params))
                })
            }
            _ => return None,
        })
    }

    /// `cloud.sign_in_start`: refused on a server, then gated, then started; the sign-in is this
    /// connection's.
    fn sign_in_start(
        &mut self,
        params: CloudSignInStartParams,
        later: &mut Option<Later>,
    ) -> Result<Value, ErrorObject> {
        self.refuse_on_server(server_features::CLOUD_SIGN_IN)?;
        self.account_gate("sign in to Imperium Cloud")?;
        let state = Arc::clone(&self.state);
        let owned = Arc::clone(&self.cloud_owned);
        *later = Some(Box::pin(async move {
            let started = crate::cloud::sign_in_start(Arc::clone(&state), params).await?;
            let mut owned = lock_owned(&owned);
            if owned.closed {
                // The connection closed while the sign-in was starting: nobody can confirm it,
                // so it is declined now rather than left waiting.
                drop(owned);
                crate::cloud::abandon(&state, std::slice::from_ref(&started.sign_in_id));
                return Err(ErrorObject::new(
                    codes::INTERNAL_ERROR,
                    "the connection closed while the sign-in started; it was cancelled",
                ));
            }
            owned.ids.push(started.sign_in_id.clone());
            Ok(to_value(&started))
        }));
        Ok(Value::Null)
    }

    /// The gate of a call on the user's Imperium Cloud account (see the module documentation):
    /// the desktop app, or a process of the user's own on the local socket.
    fn account_gate(&self, what: &str) -> Result<(), ErrorObject> {
        if self.allowed.is_some() {
            return Err(forbidden(format!("a paired device cannot {what}")));
        }
        if self.require_desktop_app_for(what, what).is_ok() {
            return Ok(());
        }
        self.user_only(what)
    }
}

/// The sign-ins a connection started, and whether it has closed. Both change under one lock, so
/// a sign-in that finishes starting as the connection closes is either taken by the close or
/// sees it.
#[derive(Debug, Default)]
pub(super) struct OwnedSignIns {
    pub(super) ids: Vec<String>,
    pub(super) closed: bool,
}

/// Marks the connection closed and hands over its sign-ins, for declining.
pub(super) fn close_owned(owned: &std::sync::Mutex<OwnedSignIns>) -> Vec<String> {
    let mut owned = lock_owned(owned);
    owned.closed = true;
    std::mem::take(&mut owned.ids)
}

fn lock_owned(owned: &std::sync::Mutex<OwnedSignIns>) -> std::sync::MutexGuard<'_, OwnedSignIns> {
    owned
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
