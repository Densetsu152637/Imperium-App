//! A session's Ratio state that outlives the daemon. The secret store (the keychain, or the
//! encrypted file on a server) holds two entries for it, however many sessions there are: the
//! user's Ratio key, and one anchor per data folder (`heads.rs`). Everything else is in the data
//! folder: each session's secret key, sealed under a key derived from the user's
//! (`<id>.agents/ratio-key.sealed`); the store heads of every session in one sealed file; and each
//! agent's store batches in a file beside the session's journal
//! (`<id>.agents/ratio-store.<agent>.jsonl`). No key is ever in the journal or sent to a client.
//!
//! A daemon may start with another secret store than the one the files were sealed with (the
//! encrypted file while the keychain is locked, a restored folder). It then changes nothing: the
//! files stay, no second key is made, and state is kept in memory ([`KeyError::is_key_missing`]).
//!
//! Windows Credential Manager holds a limited total for each user, for all programs together.
//! Versions up to 0.2.557 gave every session entries of its own and could fill it; `legacy.rs`
//! moves them.
//!
//! An evaluation run, which never resumes, keeps all of it in memory instead.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use imperium_config::{SecretName, SecretStore};
use imperium_engine::ratio::{Batch, Head, Keys, StoreJournal};

mod heads;
mod legacy;
mod sealing;

use heads::Heads;
use sealing::Sealed;

fn secret(name: String) -> Result<SecretName, String> {
    SecretName::internal_owned(name.clone()).ok_or_else(|| format!("`{name}` is not a secret name"))
}

/// An id as a secret name's part or a file name's, injectively: the id itself when it is only
/// lower-case letters and digits, else `_` and its bytes in hexadecimal (an id never holds `_`
/// in the first form, so the two never meet, and neither holds the `.` that separates parts).
fn part(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return text.to_owned();
    }
    format!(
        "_{}",
        ::imperium_engine::ratio::lang::tape::hex(text.as_bytes())
    )
}

fn key_name(session: &str) -> Result<SecretName, String> {
    secret(format!("imperium.ratio.key.{}", part(session)))
}

/// The secret store's names of the keys a session's Ratio state uses: its own as an older version
/// kept it ([`RatioState::session_key_text`] is where it is now), and the user's keys. They are named
/// only, so nothing is read or made. A session whose id makes no secret name has no key.
pub(crate) fn key_names(session: &str) -> impl Iterator<Item = SecretName> {
    key_name(session)
        .into_iter()
        .chain(imperium_config::ratio_key_names())
}

/// Why the secret store gave no Ratio key.
#[derive(Debug)]
pub struct KeyError {
    message: String,
    unavailable: bool,
    full: bool,
    key_missing: bool,
}

impl KeyError {
    fn other(message: impl Into<String>) -> KeyError {
        KeyError {
            message: message.into(),
            unavailable: false,
            full: false,
            key_missing: false,
        }
    }

    fn key_missing() -> KeyError {
        KeyError {
            message: "the secret store in use does not hold what the saved Ratio state was \
                      sealed with"
                .to_owned(),
            unavailable: true,
            full: false,
            key_missing: true,
        }
    }

    /// Whether the store itself is unusable here (no Secret Service on headless Linux, a
    /// locked or full keychain), as opposed to holding a malformed key.
    pub fn is_store_unavailable(&self) -> bool {
        self.unavailable
    }

    /// Whether the store works but is not the one the folder's files were sealed with. The files
    /// must stay as they are: the right store may be back at the next start.
    pub fn is_key_missing(&self) -> bool {
        self.key_missing
    }

    /// Whether the store is unusable because it takes no new entry.
    pub fn is_store_full(&self) -> bool {
        self.full
    }
}

impl From<imperium_config::SecretError> for KeyError {
    fn from(error: imperium_config::SecretError) -> KeyError {
        KeyError {
            unavailable: error.is_keychain_unavailable(),
            full: matches!(error, imperium_config::SecretError::Full),
            key_missing: false,
            message: error.to_string(),
        }
    }
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<KeyError> for String {
    fn from(error: KeyError) -> String {
        error.message
    }
}

/// The secret name of the user's tape key.
const TAPE_KEY: &str = "imperium.ratio.tape-key";

/// The user's tape key: one secret key per user (in the daemon's secret store, made from the
/// operating system's generator on first use, never sent to a client), under which every run's
/// and session's tape names a labelled value, so the same value has the same digest in every
/// tape and a tape replays in another run. A session's other purpose keys stay its own. The keys
/// that seal the sessions' keys and heads are derived from it too, each for its own purpose, so the
/// secret store needs no further key.
///
/// Only for [`RatioState::tape_key`], which knows whether a key may be made.
///
/// # Errors
///
/// When the secret store cannot be read or written, or holds a malformed key.
fn user_tape_key(secrets: &dyn SecretStore) -> Result<[u8; 32], KeyError> {
    // The first use creates the key: one creator at a time in this process, and the key read
    // back after it is stored, so a creator in another process that stored first wins and every
    // tape digests under the one key that stayed.
    static CREATING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let name = secret(TAPE_KEY.to_owned()).map_err(KeyError::other)?;
    if let Some(key) = stored_tape_key(secrets)? {
        return Ok(key);
    }
    let _creating = CREATING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(key) = stored_tape_key(secrets)? {
        return Ok(key);
    }
    let (key, _) = Keys::fresh().map_err(KeyError::other)?;
    secrets.store(&name, &::imperium_engine::ratio::lang::tape::hex(&key))?;
    Ok(stored_tape_key(secrets)?.unwrap_or(key))
}

/// The user's tape key when there is one; none is made.
fn stored_tape_key(secrets: &dyn SecretStore) -> Result<Option<[u8; 32]>, KeyError> {
    let name = secret(TAPE_KEY.to_owned()).map_err(KeyError::other)?;
    secrets
        .load(&name)?
        .map(|stored| {
            decode_hex(&stored).ok_or_else(|| KeyError::other("the Ratio tape key is malformed"))
        })
        .transpose()
}

fn decode_hex(text: &str) -> Option<[u8; 32]> {
    let text = text.trim();
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// The purpose of the key that seals the sessions' keys.
const SESSION_SEAL: &str = "session-seal";

/// The file of a session's agents folder that holds its sealed key.
const KEY_FILE: &str = "ratio-key.sealed";

/// The file of a session's agents folder that says the user was told its state is not saved.
const UNSAVED_FILE: &str = "ratio-unsaved";

/// The Ratio state of one data folder's sessions.
#[derive(Debug, Clone)]
pub struct RatioState {
    data_dir: PathBuf,
    secrets: Arc<dyn SecretStore>,
}

impl RatioState {
    pub fn new(data_dir: &Path, secrets: Arc<dyn SecretStore>) -> RatioState {
        RatioState {
            data_dir: data_dir.to_owned(),
            secrets,
        }
    }

    fn sessions_dir(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }

    fn agents_dir(&self, session: &str) -> PathBuf {
        imperium_engine::agents_dir(&self.sessions_dir().join(format!("{session}.jsonl")))
    }

    fn heads(&self) -> Heads<'_> {
        Heads::new(&self.data_dir, self.secrets.as_ref())
    }

    fn key_file(&self, session: &str) -> PathBuf {
        self.agents_dir(session).join(KEY_FILE)
    }

    /// The user's tape key, under which every tape names a labelled value; made on first use.
    ///
    /// # Errors
    ///
    /// When the secret store cannot be read or written, or holds a malformed key; and when it
    /// holds none though the folder has sealed files, whose key a new one would supplant.
    pub fn tape_key(&self) -> Result<[u8; 32], KeyError> {
        let secrets = self.secrets.as_ref();
        if let Some(key) = stored_tape_key(secrets)? {
            return Ok(key);
        }
        if !self.holds_sealed_files()? {
            return user_tape_key(secrets);
        }
        // Another session may have made the key and sealed a file since the first look.
        stored_tape_key(secrets)?.ok_or_else(KeyError::key_missing)
    }

    fn holds_sealed_files(&self) -> Result<bool, KeyError> {
        let dir = self.sessions_dir();
        let failed = |error: std::io::Error| KeyError::other(format!("{}: {error}", dir.display()));
        if self
            .data_dir
            .join(heads::FILE)
            .try_exists()
            .map_err(failed)?
        {
            return Ok(true);
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(failed(error)),
        };
        for entry in entries {
            let path = entry.map_err(failed)?.path();
            if path.extension().is_some_and(|ext| ext == "agents")
                && path.join(KEY_FILE).try_exists().map_err(failed)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The session's keys, from its sealed key, which is made (from the operating system's
    /// generator) on first use. A key an older version kept in the secret store is moved.
    ///
    /// # Errors
    ///
    /// When the secret store or the file cannot be read or written, or the secret store holds a
    /// malformed key.
    pub fn session_keys(&self, session: &str) -> Result<Keys, KeyError> {
        // Two starts of one session agree on its key.
        static OPENING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _opening = OPENING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = self.tape_key()?;
        let keys = |key: &[u8; 32]| Keys::derive(key).with_user_tape(&root);
        // First, as an older version that ran since made a newer key.
        if let Some(key) = self.adopt_legacy_key(session)? {
            return Ok(keys(&key));
        }
        if let Sealed::Open { value, .. } = self.sealed_key(session)? {
            return Ok(keys(&value));
        }
        if let Ok(name) = key_name(session)
            && self.secrets.load(&name)?.is_some()
        {
            return Err(KeyError::other("the session's Ratio key is malformed"));
        }
        let (key, fresh) = Keys::fresh().map_err(KeyError::other)?;
        self.seal_key(&root, session, &key)?;
        Ok(fresh.with_user_tape(&root))
    }

    /// The session's secret key as an older version wrote it to the secret store, in hexadecimal,
    /// to look for it in a text; none is made.
    pub(crate) fn session_key_text(&self, session: &str) -> Result<Option<String>, KeyError> {
        Ok(match self.sealed_key(session)? {
            Sealed::Open { value, .. } => Some(::imperium_engine::ratio::lang::tape::hex(&value)),
            Sealed::Missing | Sealed::Damaged => None,
        })
    }

    /// Where the session's agents journal their stores.
    pub fn journal(&self, session: &str) -> SessionJournal {
        SessionJournal {
            session: session.to_owned(),
            agents_dir: self.agents_dir(session),
            state: self.clone(),
        }
    }

    /// Removes a deleted session's key and its agents' heads, with what an older version kept of
    /// them in the secret store. Its agents folder still has to be there: it names the agents.
    pub fn forget_session(&self, session: &str) {
        let _ = std::fs::remove_file(self.key_file(session));
        let heads = stored_tape_key(self.secrets.as_ref())
            .and_then(|root| root.map_or(Ok(()), |root| self.heads().forget(&root, session)));
        if let Err(error) = heads {
            tracing::warn!(%error, session, "could not remove the deleted session's Ratio store heads");
        }
        if self.secrets.read_only() {
            return;
        }
        for name in self.legacy_names(session) {
            if let Err(error) = self.secrets.delete(&name) {
                tracing::warn!(%error, %name, "could not remove a deleted session's Ratio entry from the secret store");
            }
        }
    }

    /// The session's key from its file.
    fn sealed_key(&self, session: &str) -> Result<Sealed<[u8; 32]>, KeyError> {
        let sealed = sealing::read(
            self.secrets.as_ref(),
            &self.key_file(session),
            SESSION_SEAL,
            &key_context(session),
            |plain| plain.try_into().ok(),
        )?;
        if matches!(sealed, Sealed::Damaged) {
            tracing::warn!(session, "the session's sealed Ratio key is damaged");
        }
        Ok(sealed)
    }

    /// Seals `key` as the session's. A file that was there is set aside.
    fn seal_key(&self, root: &[u8; 32], session: &str, key: &[u8; 32]) -> Result<(), KeyError> {
        let text = sealing::seal(root, SESSION_SEAL, &key_context(session), key)?;
        let file = self.key_file(session);
        sealing::set_aside(&file)?;
        imperium_config::write_sealed_file(&file, &text)?;
        Ok(())
    }
}

/// What a session's key is sealed as, so one session's file does not open as another's.
fn key_context(session: &str) -> String {
    format!("ratio session key of {session}")
}

/// The store batches of a session's agents in files beside its journal, the heads in the data
/// folder's sealed table.
#[derive(Debug)]
pub struct SessionJournal {
    session: String,
    agents_dir: PathBuf,
    state: RatioState,
}

impl SessionJournal {
    fn file(&self, agent: &str) -> PathBuf {
        self.agents_dir
            .join(format!("ratio-store.{}.jsonl", part(agent)))
    }

    fn unsaved(&self) -> PathBuf {
        self.agents_dir.join(UNSAVED_FILE)
    }

    fn save_head(&self, agent: &str, head: &Head) -> Result<(), KeyError> {
        let root = self.state.tape_key()?;
        if self.state.heads().set(&root, &self.session, agent, head)? {
            self.state.drop_legacy_head(&self.session, agent);
        }
        Ok(())
    }
}

impl StoreJournal for SessionJournal {
    fn append(&self, batch: &Batch) -> Result<(), String> {
        let path = self.file(&batch.agent_id);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let line = serde_json::to_string(batch).map_err(|e| e.to_string())?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        writeln!(file, "{line}").map_err(|e| format!("{}: {e}", path.display()))?;
        // The head moves only once the batch is on disk.
        file.sync_all()
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn batches(&self, agent: &str) -> Vec<Batch> {
        // Batches whose head was never saved restore nothing, and the user was told so then:
        // left out, the store starts empty without a second notice.
        if self.unsaved().exists() && self.head(agent).is_none() {
            return Vec::new();
        }
        std::fs::read_to_string(self.file(agent))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn head(&self, agent: &str) -> Option<Head> {
        let agent = part(agent);
        // An older version that ran since left a newer one.
        match self.state.adopt_legacy_head(&self.session, &agent) {
            Ok(Some(head)) => return Some(head),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, session = self.session, "could not move an older Ratio head");
                // It still counts where it is.
                if let Ok(Some((_, head))) = self.state.legacy_head(&self.session, &agent) {
                    return Some(head);
                }
            }
        }
        self.state.heads().get(&self.session, &agent).ok()?
    }

    /// While the secret store takes nothing, only the first failure is an error, which the user
    /// sees as a notice; the later ones are logged. A marker file keeps that across restarts, until
    /// a head is saved again.
    fn set_head(&self, agent: &str, head: &Head) -> Result<(), String> {
        match self.save_head(&part(agent), head) {
            Ok(()) => {
                let _ = std::fs::remove_file(self.unsaved());
                Ok(())
            }
            Err(error) if error.is_store_unavailable() => {
                tracing::warn!(%error, session = self.session, "the session's Ratio state was not saved");
                let told = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(self.unsaved())
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists);
                if told { Ok(()) } else { Err(error.into()) }
            }
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests;
