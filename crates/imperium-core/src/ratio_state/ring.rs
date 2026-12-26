//! The user's Ratio keys as the secret store holds them, each asked for once.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use imperium_config::SecretStore;

use super::sealing::key_id;
use super::{KeyError, decode_hex, stored_tape_key, user_tape_key};

pub(super) struct Ring {
    secrets: Arc<dyn SecretStore>,
    held: Mutex<Held>,
}

#[derive(Default)]
struct Held {
    /// The key in use, when it was read.
    first: Option<[u8; 32]>,
    /// Further keys, which only open what they sealed.
    others: Vec<[u8; 32]>,
}

impl fmt::Debug for Ring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Ring(..)")
    }
}

impl Ring {
    pub(super) fn new(secrets: Arc<dyn SecretStore>) -> Ring {
        Ring {
            secrets,
            held: Mutex::default(),
        }
    }

    /// Never kept over a call to the store.
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn store(&self) -> &dyn SecretStore {
        self.secrets.as_ref()
    }

    /// The key in use; `None` when the store has none.
    pub(super) fn first(&self) -> Result<Option<[u8; 32]>, KeyError> {
        let held = self.held().first;
        if held.is_some() {
            return Ok(held);
        }
        let key = stored_tape_key(self.store())?;
        self.held().first = key;
        Ok(key)
    }

    /// The key in use, made when the store has none.
    pub(super) fn first_or_new(&self) -> Result<[u8; 32], KeyError> {
        let key = user_tape_key(self.store())?;
        self.held().first = Some(key);
        Ok(key)
    }

    /// The key that `id` names ([`key_id`]).
    pub(super) fn named(&self, id: &str) -> Result<Option<[u8; 32]>, KeyError> {
        let known = {
            let held = self.held();
            held.first
                .iter()
                .chain(&held.others)
                .find(|key| key_id(key) == id)
                .copied()
        };
        if known.is_some() {
            return Ok(known);
        }
        for name in imperium_config::ratio_key_names() {
            let key = self
                .store()
                .load(&name)?
                .and_then(|stored| decode_hex(&stored));
            if let Some(key) = key.filter(|key| key_id(key) == id) {
                self.held().others.push(key);
                return Ok(Some(key));
            }
        }
        Ok(None)
    }
}
