//! The relay path of the app. The account key, each computer's relay key and its ticket are kept
//! in the platform's credential store and never reach the page. Off until the user signs in.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use imperium_phone_link::{
    Credential, LinkError, NoiseTransport, Paired, Token, Transport, hex_key,
};
use imperium_remote_client::signin::SignIn;
use imperium_remote_client::{
    DEFAULT_RELAY_HOST, LanFirst, NoPushToken, Push, PushToken, PushTransport, RelayRoute,
    RelayTransport, decode_hex, encode_hex, forget_push, pair_through_relay, relay_url,
};
use imperium_remote_proto::keys::{Addr, RelaySigningKey};

use crate::bridge::{BridgeError, Dialer, ErrorKind};
use crate::computers::Computer;
use crate::pairing::{PairRequest, PinnedDialer};

const ACCOUNT: &str = "account-key";

fn relay_key_id(computer: &str) -> String {
    format!("relay-key-{computer}")
}

fn ticket_id(computer: &str) -> String {
    format!("relay-ticket-{computer}")
}

/// The signed-in Imperium account, in the credential store.
#[derive(Clone)]
pub struct Account(Arc<dyn Credential>);

impl Account {
    pub fn new(store: Arc<dyn Credential>) -> Self {
        Account(store)
    }

    fn load(&self, id: &str) -> Option<Token> {
        self.0.load(id).ok().flatten()
    }

    pub fn signed_in(&self) -> bool {
        self.load(ACCOUNT).is_some()
    }

    pub async fn sign_in(
        &self,
        open: impl FnOnce(&str) -> Result<(), BridgeError>,
    ) -> Result<(), BridgeError> {
        // The platform's certificate verifier is not set up on Android yet, and would panic.
        if cfg!(target_os = "android") {
            return Err(BridgeError::new(
                ErrorKind::Failed,
                "signing in is not available on Android yet",
            ));
        }
        let failed = |message: String| BridgeError::new(ErrorKind::Failed, message);
        let signin = SignIn::start().await.map_err(failed)?;
        open(&signin.url())?;
        let key = signin.finish().await.map_err(failed)?;
        self.0.store(ACCOUNT, key).map_err(|_| storage())
    }

    pub fn sign_out(&self, computers: &[String]) -> Result<(), BridgeError> {
        self.0.delete(ACCOUNT).map_err(|_| storage())?;
        for computer in computers {
            self.0
                .delete(&relay_key_id(computer))
                .map_err(|_| storage())?;
            self.0.delete(&ticket_id(computer)).map_err(|_| storage())?;
            forget_push(&*self.0, computer).map_err(|_| storage())?;
        }
        Ok(())
    }
}

fn storage() -> BridgeError {
    BridgeError::new(ErrorKind::Storage, "the credential store failed")
}

/// What a pairing learned about the relay path, until the computer has its id.
struct Pending {
    addr: String,
    seed: Token,
    ticket: String,
}

/// [`PinnedDialer`], with the relay as the second path of a computer paired by keys.
pub struct RelayDialer {
    account: Account,
    pending: Mutex<Option<Pending>>,
    /// Yields none until the app has platform push code.
    push_token: Arc<dyn PushToken>,
}

impl RelayDialer {
    pub fn new(account: Account) -> Self {
        RelayDialer {
            account,
            pending: Mutex::new(None),
            push_token: Arc::new(NoPushToken),
        }
    }

    fn pending(&self) -> MutexGuard<'_, Option<Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn route(addr: [u8; 16]) -> Result<RelayRoute, LinkError> {
        Ok(RelayRoute {
            url: relay_url(DEFAULT_RELAY_HOST)?,
            host: DEFAULT_RELAY_HOST.into(),
            addr,
        })
    }

    /// Push of `computer`, kept only while it has a relay path under a signed-in account.
    fn push(&self, computer: &str) -> Arc<Push> {
        let account = self.account.clone();
        let relay_key = relay_key_id(computer);
        Arc::new(Push::new(
            Arc::clone(&self.account.0),
            computer,
            Arc::clone(&self.push_token),
            move || account.signed_in() && account.load(&relay_key).is_some(),
        ))
    }

    /// The relay path of `computer`, when everything it needs is there.
    #[allow(clippy::type_complexity)]
    fn relay(
        &self,
        computer: &Computer,
        push: &Arc<Push>,
    ) -> Option<(Arc<dyn Transport>, Arc<Mutex<Vec<u8>>>)> {
        let daemon = hex_key(computer.daemon_key.as_deref()?)?;
        let addr = decode_hex(computer.relay_addr.as_deref()?)?;
        let account = self.account.load(ACCOUNT)?;
        let seed = self.account.load(&relay_key_id(&computer.id))?;
        let phone = RelaySigningKey::from_seed(&hex_key(seed.expose())?);
        let ticket = self.account.load(&ticket_id(&computer.id))?;
        let ticket = Arc::new(Mutex::new(decode_hex(ticket.expose())?));
        let route = Self::route(addr.try_into().ok()?).ok()?;
        let transport = RelayTransport::new(route, daemon, account, phone, Arc::clone(&ticket))
            .with_push(Arc::clone(push));
        Some((Arc::new(transport), ticket))
    }
}

impl Dialer for RelayDialer {
    fn transport(&self, computer: &Computer) -> Result<Arc<dyn Transport>, LinkError> {
        let lan = PinnedDialer.transport(computer)?;
        let push = self.push(&computer.id);
        let Some((relay, current)) = self.relay(computer, &push) else {
            return Ok(Arc::new(PushTransport::new(lan, push)));
        };
        let account = self.account.clone();
        let id = ticket_id(&computer.id);
        // This link dials with the renewed ticket from now on, and the next one reads it from the
        // store; a failed save keeps the old one there.
        let on_ticket = Arc::new(move |ticket: Vec<u8>| {
            // One that arrives after signing out must not come back into the store.
            if !account.signed_in() {
                return;
            }
            current
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone_from(&ticket);
            let _ = account.0.store(&id, Token::new(encode_hex(&ticket)));
        });
        let link = Arc::new(LanFirst::new(lan, relay, on_ticket));
        Ok(Arc::new(PushTransport::new(link, push)))
    }

    fn pair<'a>(
        &'a self,
        request: &'a PairRequest,
        device: &'a str,
    ) -> BoxFuture<'a, Result<Paired, LinkError>> {
        Box::pin(async move {
            *self.pending() = None;
            let noise = &request.noise;
            let (Some(offer), Some(account)) = (&request.relay, self.account.load(ACCOUNT)) else {
                return PinnedDialer.pair(request, device).await;
            };
            if offer.host != DEFAULT_RELAY_HOST {
                return PinnedDialer.pair(request, device).await;
            }
            let phone = RelaySigningKey::generate();
            let public = encode_hex(&phone.public().to_bytes());
            let lan = NoiseTransport::new(&request.address.url(), request.pin, noise.daemon_key)?;
            let (paired, ticket) = match lan
                .pair_with_relay_key(&noise.secret, device, &public)
                .await
            {
                Ok(done) => done,
                Err(error) if error.is_retryable() => {
                    let done = pair_through_relay(
                        &Self::route(offer.addr)?,
                        &noise.daemon_key,
                        &noise.secret,
                        &offer.ticket,
                        &account,
                        &phone,
                        device,
                    )
                    .await?;
                    let paired = Paired {
                        device_id: done.device_id,
                        token: done.token,
                    };
                    (paired, Some(encode_hex(&done.ticket)))
                }
                Err(error) => return Err(error),
            };
            if let Some(ticket) = ticket {
                *self.pending() = Some(Pending {
                    addr: encode_hex(&Addr(offer.addr).0),
                    seed: Token::new(encode_hex(&*phone.to_seed())),
                    ticket,
                });
            }
            Ok(paired)
        })
    }

    fn adopted(&self, computer: &mut Computer) {
        let Some(pending) = self.pending().take() else {
            return;
        };
        let stored = self
            .account
            .0
            .store(&relay_key_id(&computer.id), pending.seed)
            .and_then(|()| {
                let ticket = Token::new(pending.ticket);
                self.account.0.store(&ticket_id(&computer.id), ticket)
            });
        if stored.is_ok() {
            computer.relay_addr = Some(pending.addr);
        }
    }

    fn forget(&self, id: &str) {
        let _ = self.account.0.delete(&relay_key_id(id));
        let _ = self.account.0.delete(&ticket_id(id));
        let _ = forget_push(&*self.account.0, id);
    }
}

#[cfg(test)]
mod tests {
    use imperium_phone_link::MemoryCredential;

    use super::*;

    #[test]
    fn signing_out_removes_the_account_key_and_every_relay_key_and_ticket() {
        let store = Arc::new(MemoryCredential::new());
        let account = Account::new(Arc::clone(&store) as Arc<dyn Credential>);
        for id in [ACCOUNT, "relay-key-c", "relay-ticket-c", "c"] {
            store.store(id, Token::new("x")).unwrap();
        }
        assert!(account.signed_in());
        account.sign_out(&["c".into()]).unwrap();
        for id in [ACCOUNT, "relay-key-c", "relay-ticket-c"] {
            assert!(store.load(id).unwrap().is_none());
        }
        assert!(store.load("c").unwrap().is_some(), "the LAN key stays");
    }

    #[test]
    fn signing_out_and_forgetting_a_computer_remove_its_push_record() {
        let store = Arc::new(MemoryCredential::new());
        let account = Account::new(Arc::clone(&store) as Arc<dyn Credential>);
        for id in ["relay-push-c", "relay-push-d"] {
            store.store(id, Token::new("x")).unwrap();
        }
        account.sign_out(&["c".into()]).unwrap();
        assert!(store.load("relay-push-c").unwrap().is_none(), "sign-out");
        assert!(store.load("relay-push-d").unwrap().is_some());
        RelayDialer::new(account).forget("d");
        assert!(store.load("relay-push-d").unwrap().is_none(), "forget");
    }
}
