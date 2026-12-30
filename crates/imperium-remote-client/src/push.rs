//! Push notifications on the phone. A bound relay session registers the platform's push token
//! and gets a handle; the computer sends its push key over the end-to-end channel and is
//! answered with that handle. Key, handle and the last counter of each computer are kept in the
//! phone's credential store, so a sealed title opens once, also after a restart.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use imperium_config::open_push;
use imperium_phone_link::{
    Credential, CredentialError, Duplex, LinkError, Token, Transport, hex_key,
};
use imperium_remote_proto::control::{Control, MAX_PUSH_TOKEN, PushPlatform};
use serde_json::Value;

use crate::ticket::{decode_hex, encode_hex};

/// Held over every read and change of a record, so two openings cannot both accept one blob.
static RECORDS: Mutex<()> = Mutex::new(());

fn records() -> MutexGuard<'static, ()> {
    RECORDS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn record_id(computer: &str) -> String {
    format!("relay-push-{computer}")
}

/// Removes what push keeps of `computer`.
pub fn forget_push(store: &dyn Credential, computer: &str) -> Result<(), CredentialError> {
    let _held = records();
    store.delete(&record_id(computer))
}

/// The platform's push token, from the app's native side.
pub trait PushToken: Send + Sync {
    /// The token now, `None` while there is none.
    fn current(&self) -> Option<(PushPlatform, Vec<u8>)>;

    /// Whether the computer may send sealed titles. Off unless the app says so.
    fn titles(&self) -> bool {
        false
    }
}

/// No token: nothing is registered.
pub struct NoPushToken;

impl PushToken for NoPushToken {
    fn current(&self) -> Option<(PushPlatform, Vec<u8>)> {
        None
    }
}

/// A title the phone accepted. Its `Debug` text does not show it.
pub struct OpenedTitle(String);

impl OpenedTitle {
    /// The title, as the computer wrote it. Untrusted text: show it, never act on it.
    pub fn text(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for OpenedTitle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OpenedTitle(<redacted>)")
    }
}

#[derive(Default)]
struct Record {
    key: Option<[u8; 32]>,
    /// Registered at the relay.
    handle: Option<[u8; 16]>,
    /// The computer holds a handle of this phone.
    told: bool,
    counter: u64,
}

impl Record {
    fn parse(text: &str) -> Record {
        let value: Value = serde_json::from_str(text).unwrap_or_default();
        Record {
            key: value["key"].as_str().and_then(hex_key),
            handle: value["handle"]
                .as_str()
                .and_then(decode_hex)
                .and_then(|bytes| bytes.try_into().ok()),
            told: value["told"].as_bool() == Some(true),
            counter: value["counter"].as_u64().unwrap_or(0),
        }
    }

    fn text(&self) -> String {
        serde_json::json!({
            "key": self.key.map(|key| encode_hex(&key)),
            "handle": self.handle.map(|handle| encode_hex(&handle)),
            "told": self.told,
            "counter": self.counter,
        })
        .to_string()
    }
}

/// What the computer is told: the handle, or that there is none any more.
#[derive(PartialEq, Eq)]
struct Answer {
    handle: Option<[u8; 16]>,
    titles: bool,
}

impl Answer {
    fn frame(&self) -> String {
        serde_json::json!({
            "jsonrpc": "2.0",
            "method": "relay.push_handle",
            "params": {
                "handle": self.handle.map(|handle| encode_hex(&handle)),
                "titles": self.titles,
            },
        })
        .to_string()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct State {
    handles: u64,
    token: bool,
    titles: bool,
}

/// Push for one computer.
pub struct Push {
    store: Arc<dyn Credential>,
    computer: String,
    token: Arc<dyn PushToken>,
    keep: Box<dyn Fn() -> bool + Send + Sync>,
    /// How often the relay gave or took away the handle.
    handles: AtomicU64,
}

impl fmt::Debug for Push {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Push")
            .field("computer", &self.computer)
            .finish_non_exhaustive()
    }
}

impl Push {
    /// `keep` says whether anything may still be written for this computer; a link that is
    /// still running after a sign-out must not bring its record back.
    pub fn new(
        store: Arc<dyn Credential>,
        computer: impl Into<String>,
        token: Arc<dyn PushToken>,
        keep: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Push {
            store,
            computer: computer.into(),
            token,
            keep: Box::new(keep),
            handles: AtomicU64::new(0),
        }
    }

    /// Opens a sealed title once. The counter is saved before the title is returned, so a crash
    /// cannot allow a replay; `None` when it cannot be saved.
    pub fn open_title(&self, sealed: &[u8]) -> Option<OpenedTitle> {
        let _held = records();
        let mut record = self.load()?;
        let opened = open_push(&record.key?, &record.handle?, record.counter, sealed)?;
        record.counter = opened.counter;
        self.save(&record).then_some(OpenedTitle(opened.title))
    }

    /// The record, a fresh one when there is none; `None` when the store cannot say, so that a
    /// failed read never resets the counter.
    fn load(&self) -> Option<Record> {
        let stored = self.store.load(&record_id(&self.computer)).ok()?;
        Some(stored.map_or_else(Record::default, |text| Record::parse(text.expose())))
    }

    fn save(&self, record: &Record) -> bool {
        (self.keep)()
            && self
                .store
                .store(&record_id(&self.computer), Token::new(record.text()))
                .is_ok()
    }

    fn update(&self, change: impl FnOnce(&mut Record)) {
        let _held = records();
        if let Some(mut record) = self.load() {
            change(&mut record);
            self.save(&record);
        }
    }

    fn token(&self) -> Option<(PushPlatform, Vec<u8>)> {
        self.token
            .current()
            .filter(|(_, token)| (1..=MAX_PUSH_TOKEN).contains(&token.len()))
    }

    /// What a new bound relay session asks of the relay.
    pub(crate) fn relay_request(&self) -> Option<Control> {
        if !(self.keep)() {
            return None;
        }
        if let Some((platform, token)) = self.token() {
            return Some(Control::PushRegister { platform, token });
        }
        let _held = records();
        let handle = self.load()?.handle?;
        Some(Control::PushUnregister { handle })
    }

    pub(crate) fn registered(&self, handle: [u8; 16]) {
        self.update(|record| record.handle = Some(handle));
        self.handles.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn unregistered(&self) {
        self.update(|record| record.handle = None);
        self.handles.fetch_add(1, Ordering::Release);
    }

    fn keep_key(&self, key: [u8; 32]) {
        self.update(|record| record.key = Some(key));
    }

    fn told(&self, holds_handle: bool) {
        self.update(|record| record.told = holds_handle);
    }

    /// What an answer depends on that can change without a key notice: the handle, the token
    /// and the titles. Reads no store, so it may be looked at on every frame.
    fn state(&self) -> State {
        State {
            handles: self.handles.load(Ordering::Acquire),
            token: self.token().is_some(),
            titles: self.token.titles(),
        }
    }

    fn answer(&self) -> Option<Answer> {
        let has_token = self.token().is_some();
        let _held = records();
        if !(self.keep)() {
            return None;
        }
        let record = self.load()?;
        if has_token {
            record.handle.map(|handle| Answer {
                handle: Some(handle),
                titles: self.token.titles(),
            })
        } else {
            record.told.then_some(Answer {
                handle: None,
                titles: false,
            })
        }
    }
}

/// A transport whose links keep `relay.push_key` below the page and answer it.
pub struct PushTransport {
    inner: Arc<dyn Transport>,
    push: Arc<Push>,
}

impl PushTransport {
    pub fn new(inner: Arc<dyn Transport>, push: Arc<Push>) -> Self {
        PushTransport { inner, push }
    }
}

impl Transport for PushTransport {
    fn connect<'a>(
        &'a self,
        token: &'a Token,
    ) -> BoxFuture<'a, Result<Box<dyn Duplex>, LinkError>> {
        Box::pin(async move {
            Ok(Box::new(PushDuplex {
                inner: self.inner.connect(token).await?,
                push: Arc::clone(&self.push),
                asked: false,
                looked: None,
                sent: None,
                held: None,
            }) as Box<dyn Duplex>)
        })
    }
}

struct PushDuplex {
    inner: Box<dyn Duplex>,
    push: Arc<Push>,
    /// The computer sent its key on this link.
    asked: bool,
    /// What the answer depended on when it was last looked up since that key.
    looked: Option<State>,
    /// The last answer on this link.
    sent: Option<Answer>,
    /// A frame that waits while the answer goes out, so a dropped `recv` loses none.
    held: Option<String>,
}

impl Duplex for PushDuplex {
    fn send(&mut self, frame: String) -> BoxFuture<'_, Result<(), LinkError>> {
        self.inner.send(frame)
    }

    fn recv(&mut self) -> BoxFuture<'_, Result<Option<String>, LinkError>> {
        Box::pin(async move {
            loop {
                // The relay's handle may come after the computer's key: looked at each turn.
                // The store is read only when something the answer depends on changed, never
                // for every frame.
                if self.asked {
                    let state = self.push.state();
                    if self.looked != Some(state) {
                        if let Some(answer) = self.push.answer()
                            && self.sent.as_ref() != Some(&answer)
                        {
                            self.inner.send(answer.frame()).await?;
                            self.push.told(answer.handle.is_some());
                            self.sent = Some(answer);
                        }
                        self.looked = Some(state);
                    }
                }
                if let Some(frame) = self.held.take() {
                    return Ok(Some(frame));
                }
                let Some(frame) = self.inner.recv().await? else {
                    return Ok(None);
                };
                match key_notice(&frame) {
                    Some(key) => {
                        if let Some(key) = key {
                            self.push.keep_key(key);
                            self.asked = true;
                            self.looked = None;
                            self.sent = None;
                        }
                    }
                    None => self.held = Some(frame),
                }
            }
        })
    }
}

/// `Some` when `frame` is the computer's key notice, with the key when it is a whole one.
fn key_notice(frame: &str) -> Option<Option<[u8; 32]>> {
    if !frame.contains("relay.push_key") {
        return None;
    }
    let value: Value = serde_json::from_str(frame).ok()?;
    if value["method"] != "relay.push_key" || !value["id"].is_null() {
        return None;
    }
    Some(value["params"]["key"].as_str().and_then(hex_key))
}
