//! Paired phones: a separate listener, off until `phone.bind` is set, that serves the phone
//! web app, completes pairing with one-time codes, and accepts WebSocket connections only from
//! paired devices, restricted to the methods their scopes allow.
//!
//! Pairing gives each phone a random token; only its SHA-256 is stored, in
//! `<data>/devices.json`, and either side can revoke it. A pairing code survives only a few
//! wrong guesses: after [`MAX_PAIR_FAILURES`] every outstanding code is withdrawn.
//!
//! Without `phone.allow_lan` the listener speaks plain HTTP and WebSocket and binds only a
//! loopback address; a phone reaches it through an encrypting proxy such as `tailscale serve`,
//! which terminates HTTPS on the tailnet and forwards to the loopback port. With `allow_lan` it
//! serves HTTPS and WSS only, through [`crate::tls_listener`], with a self-signed certificate
//! whose fingerprint `phone.pair` returns; a plain-HTTP request to it is never answered.

pub(crate) mod noise;

use imperium_api::encoding::hex;
use imperium_config::{SecretName, SecretStore};
use imperium_remote_proto::keys::{
    KEY_LEN, NoiseKeypair, PairingSecret, RelayPublicKey, RelaySigningKey,
};
use imperium_remote_proto::limits::BOUND_TICKET_LIFETIME_SECS;
use imperium_remote_proto::ticket::Ticket;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use chrono::Local;
use imperium_protocol::methods::{DeviceInfo, PairingCode};
use imperium_protocol::methods::{PHONE_DEFAULT_SCOPES, PHONE_SCOPES};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};

use crate::tls_listener::{self, TlsError, TlsServer};
use crate::{Connection, DaemonState};

const CODE_LIFETIME: Duration = Duration::from_secs(120);
/// Wrong pairing codes tolerated before every outstanding code is withdrawn. An eight-digit code
/// then falls to a guesser with odds of at most 5 in 10^8 per code issued.
pub const MAX_PAIR_FAILURES: u32 = 5;
/// The notice that a phone was paired over the channel; only the user's own clients get it.
pub(crate) const PAIRED_NOTICE: &str = "phone.paired";
/// A bound ticket with less than this left is replaced.
const TICKET_REFRESH_SECS: u64 = 7 * 24 * 60 * 60;
const PHONE_APP: &str = include_str!("phone.html");
/// The secret that holds the daemon's Noise private key, as hex.
const NOISE_KEY_SECRET: &str = "imperium.remote.noise";
const TOKEN_SUBPROTOCOL_PREFIX: &str = "imperium.token.";

/// Methods a phone may call, by scope.
pub(crate) const READ_METHODS: &[&str] = &[
    "agents.status_list",
    "system.handshake",
    "system.ping",
    "session.list",
    "session.subscribe",
    "session.agents",
    "schedules.list",
    "approvals.list",
    "pet.list",
    "pet.strip",
    "projects.list",
    "pull_requests.status",
    // Read-only Imperium Cloud state: whether this computer is signed in, its usage and the catalogue.
    "cloud.status",
    "cloud.usage",
    "cloud.catalogue",
];
pub(crate) const APPROVE_METHODS: &[&str] = &[
    "approvals.respond",
    "pet.interact",
    "initiative.dismiss",
    "environments.agent_pause",
];
/// Starting an agent again, or the work it suggests: granted on the computer, never by default.
const RESUME_METHODS: &[&str] = &["environments.agent_resume", "initiative.start"];
/// What `interact` adds: driving agents, with the fields [`crate::rpc`] limits for a phone.
const INTERACT_METHODS: &[&str] = &[
    "session.send",
    "session.answer",
    "session.control",
    "session.create",
    "session.agent_ask",
];

/// The scopes `phone.pair` grants for what was asked: known ones, each once, `read` among them.
pub(crate) fn pairing_scopes(asked: Option<&[String]>) -> Result<Vec<String>, String> {
    let Some(asked) = asked else {
        return Ok(default_scopes());
    };
    let mut scopes: Vec<String> = Vec::new();
    for scope in asked {
        if !PHONE_SCOPES.contains(&scope.as_str()) {
            return Err(format!(
                "unknown scope {scope:?}: the scopes are {}",
                PHONE_SCOPES.join(", ")
            ));
        }
        if !scopes.contains(scope) {
            scopes.push(scope.clone());
        }
    }
    if !scopes.iter().any(|scope| scope == "read") {
        return Err("a paired phone needs the read scope".into());
    }
    Ok(scopes)
}

fn default_scopes() -> Vec<String> {
    PHONE_DEFAULT_SCOPES.map(String::from).to_vec()
}

/// Whether these scopes may be granted to a numeric code, which can be guessed or read off a
/// screen: only the default ones. Anything more is paired by the QR link's secret alone.
pub(crate) fn code_may_grant(scopes: &[String]) -> bool {
    scopes
        .iter()
        .all(|scope| PHONE_DEFAULT_SCOPES.contains(&scope.as_str()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Device {
    id: String,
    name: String,
    /// Empty for a device that is known by its Noise key.
    token_sha256: String,
    /// The phone's Noise public key, as hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    noise_key: Option<String>,
    scopes: Vec<String>,
    paired_at: String,
    /// The phone's relay key, as hex, for the tickets it connects through the relay with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay_key: Option<String>,
    /// The Unix time its newest ticket ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ticket_until: Option<u64>,
}

/// Outstanding pairing codes and the wrong guesses made against them.
#[derive(Debug, Default)]
struct Codes {
    live: Vec<(String, Instant)>,
    /// The secret of the pairing link on show, if one is.
    secret: Option<(PairingSecret, Instant)>,
    /// Wrong codes since the last success or withdrawal.
    failures: u32,
    /// What the live code and secret grant; empty means the default scopes.
    scopes: Vec<String>,
}

impl Codes {
    fn granted(&self) -> Vec<String> {
        if self.scopes.is_empty() {
            default_scopes()
        } else {
            self.scopes.clone()
        }
    }
}

/// Why a pairing attempt failed.
#[derive(Debug)]
enum PairRefusal {
    Wrong,
    /// This wrong code reached [`MAX_PAIR_FAILURES`]: the code was withdrawn.
    Withdrawn,
    Save(String),
}

impl std::fmt::Display for PairRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PairRefusal::Wrong => f.write_str("the code is wrong or has expired"),
            PairRefusal::Withdrawn => f.write_str(
                "too many wrong codes: every pairing code was withdrawn. Make a new one with \
                 `imperium phone pair`",
            ),
            PairRefusal::Save(error) => f.write_str(error),
        }
    }
}

/// Whether a request's `Host` names this listener the way a phone does: an IP literal,
/// `localhost`, this computer's own host name, or a Tailscale name (`*.ts.net`, as `tailscale serve` forwards it). Any other
/// name is a page in a browser that rebound its own domain to this address (DNS rebinding).
fn host_allowed(headers: &HeaderMap) -> bool {
    host_allowed_for(headers, own_host_name())
}

/// This computer's host name, lowercase, as the certificate names it. A phone on the same
/// network may reach the listener by it.
fn own_host_name() -> Option<&'static str> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(|| certificate_host_name().map(|name| name.to_ascii_lowercase()))
        .as_deref()
}

/// [`host_allowed`] with this computer's host name given.
fn host_allowed_for(headers: &HeaderMap, own_name: Option<&str>) -> bool {
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let host = host.trim().to_ascii_lowercase();
    // `[v6]` or `[v6]:port`.
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split_once(']').is_some_and(|(ip, port)| {
            ip.parse::<std::net::Ipv6Addr>().is_ok()
                && (port.is_empty()
                    || port
                        .strip_prefix(':')
                        .is_some_and(|p| p.parse::<u16>().is_ok()))
        });
    }
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.parse::<u16>().is_ok() => name,
        Some(_) => return false,
        None => host.as_str(),
    };
    let name = name.strip_suffix('.').unwrap_or(name);
    name.parse::<std::net::Ipv4Addr>().is_ok()
        || name == "localhost"
        || own_name.is_some_and(|own| name == own)
        || name
            .strip_suffix(".ts.net")
            .is_some_and(|label| !label.is_empty())
}

/// Paired devices and pending pairing codes.
#[derive(Debug)]
pub struct Devices {
    path: PathBuf,
    devices: Mutex<Vec<Device>>,
    codes: Mutex<Codes>,
    /// Told whenever a device was forgotten, so its open connections end ([`Devices::revoked`]).
    revocations: watch::Sender<()>,
    /// The daemon's Noise key, once it was needed.
    noise: Mutex<Option<Arc<NoiseKeypair>>>,
    /// Bounds the unfinished Noise handshakes.
    handshakes: Arc<Semaphore>,
}

/// What a device's token admits it to.
#[derive(Debug)]
struct Admission {
    device: String,
    /// The methods its scopes allow.
    methods: Vec<&'static str>,
}

/// The address the phone listener may bind: a loopback address, or any address when
/// `allow_lan` is set (which also makes the listener serve TLS). Without it the listener is
/// plain HTTP, so anything else is refused.
pub(crate) fn listen_address(bind: &str, allow_lan: bool) -> Result<SocketAddr, String> {
    let bind = bind.trim();
    let address = match bind.strip_prefix("localhost:") {
        Some(port) => port
            .parse::<u16>()
            .map(|port| SocketAddr::new(IpAddr::from([127, 0, 0, 1]), port))
            .map_err(|error| format!("phone.bind {bind:?}: {error}"))?,
        None => bind.parse::<SocketAddr>().map_err(|error| {
            format!(
                "phone.bind {bind:?} is not an address and port such as 127.0.0.1:7681: {error}"
            )
        })?,
    };
    if !address.ip().is_loopback() && !allow_lan {
        return Err(format!(
            "refusing to serve phones on {address}: without phone.allow_lan the phone listener \
             is plain HTTP, so pairing codes, device tokens and session contents would cross \
             the network in the clear. Bind a loopback address and reach it through an \
             encrypting proxy such as `tailscale serve`, or set phone.allow_lan = true to serve \
             HTTPS with a self-signed certificate"
        ));
    }
    Ok(address)
}

fn key_bytes(text: &str) -> Option<[u8; KEY_LEN]> {
    if text.len() != KEY_LEN * 2 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; KEY_LEN];
    for (at, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(at * 2..at * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn relay_public(text: &str) -> Option<RelayPublicKey> {
    RelayPublicKey::from_bytes(&key_bytes(text)?).ok()
}

fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).expect("the OS random source is available");
    hex(&buffer)
}

impl Devices {
    pub fn load(path: PathBuf) -> Self {
        let devices = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Devices {
            path,
            devices: Mutex::new(devices),
            codes: Mutex::new(Codes::default()),
            revocations: watch::Sender::new(()),
            noise: Mutex::new(None),
            handshakes: Arc::new(Semaphore::new(noise::MAX_UNFINISHED)),
        }
    }

    fn save(&self, devices: &[Device]) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(devices).map_err(std::io::Error::other)?;
        std::fs::write(&self.path, text)
    }

    /// A new one-time pairing code, valid for two minutes. It replaces any earlier code, so at
    /// most one is ever live and a guesser never has more than one target.
    pub fn new_code(&self) -> PairingCode {
        self.new_code_for(default_scopes())
    }

    /// [`Self::new_code`] for a pairing that grants `scopes` (from [`pairing_scopes`]). When a
    /// numeric code may not grant them ([`code_may_grant`]) none is made: `code` is empty, and
    /// only the secret of [`Self::new_secret`] pairs.
    pub(crate) fn new_code_for(&self, scopes: Vec<String>) -> PairingCode {
        let mut number = [0u8; 4];
        getrandom::fill(&mut number).expect("the OS random source is available");
        let code = format!("{:08}", u32::from_le_bytes(number) % 100_000_000);
        let mut codes = self.codes.lock().unwrap_or_else(PoisonError::into_inner);
        let code = if code_may_grant(&scopes) {
            codes.live = vec![(code.clone(), Instant::now() + CODE_LIFETIME)];
            code
        } else {
            codes.live.clear();
            String::new()
        };
        codes.scopes = scopes;
        codes.secret = None;
        // Guesses at the replaced code say nothing about this one.
        codes.failures = 0;
        PairingCode {
            code,
            expires_in_s: CODE_LIFETIME.as_secs(),
        }
    }

    /// Exchanges a valid code for a device token (returned once, never stored). After
    /// [`MAX_PAIR_FAILURES`] wrong codes every outstanding code is withdrawn, so guessing one is
    /// hopeless; a new one comes from `imperium phone pair`.
    pub fn pair(&self, code: &str, name: &str) -> Result<(String, String), String> {
        self.try_pair(code, name)
            .map_err(|refusal| refusal.to_string())
    }

    fn try_pair(&self, code: &str, name: &str) -> Result<(String, String), PairRefusal> {
        let scopes = {
            let mut codes = self.codes.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            codes.live.retain(|(_, expires)| *expires > now);
            if codes.live.is_empty() {
                return Err(PairRefusal::Wrong);
            }
            // Every live code is compared, each in constant time, so timing says nothing about
            // how close a guess was.
            let mut matched = None;
            for (at, (candidate, _)) in codes.live.iter().enumerate() {
                if constant_time_eq::constant_time_eq(candidate.as_bytes(), code.as_bytes()) {
                    matched = Some(at);
                }
            }
            let Some(at) = matched else {
                codes.failures += 1;
                if codes.failures >= MAX_PAIR_FAILURES {
                    codes.live.clear();
                    codes.secret = None;
                    codes.failures = 0;
                    return Err(PairRefusal::Withdrawn);
                }
                return Err(PairRefusal::Wrong);
            };
            codes.live.remove(at);
            codes.secret = None;
            codes.failures = 0;
            codes.granted()
        };
        let token = random_hex(32);
        let device = Device {
            id: random_hex(6),
            name: name.chars().take(64).collect(),
            token_sha256: hex(&Sha256::digest(token.as_bytes())),
            noise_key: None,
            relay_key: None,
            ticket_until: None,
            scopes,
            paired_at: Local::now().to_rfc3339(),
        };
        let id = device.id.clone();
        let mut devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        devices.push(device);
        self.save(&devices)
            .map_err(|error| PairRefusal::Save(error.to_string()))?;
        Ok((id, token))
    }

    /// Whose token this is and what it may call, when it belongs to a paired device.
    fn admit(&self, token: &str) -> Option<Admission> {
        let digest = hex(&Sha256::digest(token.as_bytes()));
        let devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        let device = devices.iter().find(|device| {
            constant_time_eq::constant_time_eq(device.token_sha256.as_bytes(), digest.as_bytes())
        })?;
        Some(Self::admission(device))
    }

    /// The paired device with this Noise public key (hex).
    fn admit_key(&self, key: &str) -> Option<Admission> {
        let devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        let device = devices
            .iter()
            .find(|device| device.noise_key.as_deref() == Some(key))?;
        Some(Self::admission(device))
    }

    fn admission(device: &Device) -> Admission {
        let mut methods = Vec::new();
        if device.scopes.iter().any(|scope| scope == "read") {
            methods.extend_from_slice(READ_METHODS);
        }
        if device.scopes.iter().any(|scope| scope == "approve") {
            methods.extend_from_slice(APPROVE_METHODS);
        }
        if device.scopes.iter().any(|scope| scope == "interact") {
            methods.extend_from_slice(INTERACT_METHODS);
        }
        if device.scopes.iter().any(|scope| scope == "resume") {
            methods.extend_from_slice(RESUME_METHODS);
        }
        Admission {
            device: device.id.clone(),
            methods,
        }
    }

    /// The daemon's Noise key, made and stored on first use. One that is stored but is not a key
    /// is an error, never replaced: every paired phone knows this computer by it.
    pub(crate) fn noise_key(&self, secrets: &dyn SecretStore) -> Result<Arc<NoiseKeypair>, String> {
        let mut held = self.noise.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = &*held {
            return Ok(Arc::clone(key));
        }
        let name = SecretName::internal(NOISE_KEY_SECRET);
        let key = match secrets.load(&name).map_err(|error| error.to_string())? {
            Some(stored) => {
                let private = key_bytes(&stored)
                    .ok_or_else(|| format!("{NOISE_KEY_SECRET} does not hold a key"))?;
                NoiseKeypair::from_private(&private)
            }
            None => {
                let key = NoiseKeypair::generate();
                secrets
                    .store(&name, &hex(key.private_bytes().as_slice()))
                    .map_err(|error| error.to_string())?;
                key
            }
        };
        let key = Arc::new(key);
        *held = Some(Arc::clone(&key));
        Ok(key)
    }

    /// A new pairing secret beside the live code, as hex, for one pairing link. It lives as long
    /// as the code does, and either one pairing withdraws both.
    pub(crate) fn new_secret(&self) -> String {
        let secret = PairingSecret::generate();
        let text = hex(secret.to_bytes().as_slice());
        let mut codes = self.codes.lock().unwrap_or_else(PoisonError::into_inner);
        codes.secret = Some((secret, Instant::now() + CODE_LIFETIME));
        text
    }

    /// Pairs a phone with the Noise key `key`, as a QR link would, and returns its device id.
    #[cfg(test)]
    pub(crate) fn pair_for_tests(&self, key: &str) -> String {
        self.new_secret();
        let secret = self.live_secret().expect("a live secret");
        self.pair_key(&secret, key, None, "phone").expect("paired")
    }

    fn live_secret(&self) -> Option<PairingSecret> {
        let codes = self.codes.lock().unwrap_or_else(PoisonError::into_inner);
        let (secret, expires) = codes.secret.as_ref()?;
        (*expires > Instant::now()).then(|| PairingSecret::from_bytes(&secret.to_bytes()))
    }

    /// A handshake that did not hold the secret counts as a wrong code does.
    fn handshake_failed(&self) {
        let mut codes = self.codes.lock().unwrap_or_else(PoisonError::into_inner);
        codes.failures += 1;
        if codes.failures >= MAX_PAIR_FAILURES {
            codes.live.clear();
            codes.secret = None;
            codes.failures = 0;
            tracing::warn!("too many failed phone pairings; the pairing link was withdrawn");
        }
    }

    /// Records the phone with `key` if `secret` is still the live one, which it then stops
    /// being. A phone paired again under its key replaces its own record.
    fn pair_key(
        &self,
        secret: &PairingSecret,
        key: &str,
        relay_key: Option<&str>,
        name: &str,
    ) -> Option<String> {
        let mut codes = self.codes.lock().unwrap_or_else(PoisonError::into_inner);
        let (live, expires) = codes.secret.as_ref()?;
        let same = constant_time_eq::constant_time_eq(
            live.to_bytes().as_slice(),
            secret.to_bytes().as_slice(),
        );
        if !same || *expires <= Instant::now() {
            return None;
        }
        codes.secret = None;
        codes.live.clear();
        codes.failures = 0;
        let scopes = codes.granted();
        let device = Device {
            id: random_hex(6),
            name: name.chars().take(64).collect(),
            token_sha256: String::new(),
            noise_key: Some(key.to_string()),
            relay_key: relay_key.map(str::to_string),
            ticket_until: None,
            scopes,
            paired_at: Local::now().to_rfc3339(),
        };
        let id = device.id.clone();
        let mut devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        // A phone that changes its relay key loses the tickets of the old one.
        for old in devices.iter() {
            if old.noise_key.as_deref() == Some(key) && old.relay_key.as_deref() != relay_key {
                self.queue_revoke(old.relay_key.as_deref());
            }
        }
        devices.retain(|old| old.noise_key.as_deref() != Some(key));
        devices.push(device);
        if let Err(error) = self.save(&devices) {
            tracing::error!(%error, "a paired phone could not be saved");
            devices.retain(|old| old.id != id);
            return None;
        }
        Some(id)
    }

    fn queue_revoke(&self, relay_key: Option<&str>) {
        if let (Some(relay_key), Some(data_dir)) = (relay_key, self.path.parent()) {
            crate::remote::queue_revoke(data_dir, relay_key);
        }
    }

    /// Changes whenever a phone is revoked.
    pub(crate) fn watch_revocations(&self) -> watch::Receiver<()> {
        self.revocations.subscribe()
    }

    /// A new bound ticket for the device `id`, as hex, signed by `daemon`: when `force`, or when
    /// its last one ends within [`TICKET_REFRESH_SECS`]. `None` for a device with no relay key.
    pub(crate) fn ticket_for(
        &self,
        id: &str,
        daemon: &RelaySigningKey,
        force: bool,
    ) -> Option<String> {
        let now = u64::try_from(Local::now().timestamp()).ok()?;
        let mut devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        let device = devices.iter_mut().find(|device| device.id == id)?;
        let phone = relay_public(device.relay_key.as_deref()?)?;
        let due = device
            .ticket_until
            .is_none_or(|until| until < now.saturating_add(TICKET_REFRESH_SECS));
        if !force && !due {
            return None;
        }
        let until = now.saturating_add(BOUND_TICKET_LIFETIME_SECS);
        let ticket = hex(&Ticket::bound(daemon, phone, until).encode());
        device.ticket_until = Some(until);
        if let Err(error) = self.save(&devices) {
            tracing::warn!(%error, "a phone's ticket date could not be saved");
        }
        Some(ticket)
    }

    pub(crate) fn handshakes(&self) -> Arc<Semaphore> {
        Arc::clone(&self.handshakes)
    }

    pub fn list(&self) -> Vec<DeviceInfo> {
        self.devices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|device| DeviceInfo {
                id: device.id.clone(),
                name: device.name.clone(),
                scopes: device.scopes.clone(),
                paired_at: device.paired_at.clone(),
            })
            .collect()
    }

    /// Completes once the device `id` is not paired: at once when it is not now.
    async fn revoked(&self, id: &str) {
        // Subscribed before the first look, so a revocation between the two is not missed.
        let mut revocations = self.revocations.subscribe();
        while self.is_paired(id) {
            if revocations.changed().await.is_err() {
                return;
            }
        }
    }

    fn is_paired(&self, id: &str) -> bool {
        let devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        devices.iter().any(|device| device.id == id)
    }

    /// Forgets a device: its open connections end and it can no longer connect. False when there
    /// was none.
    pub fn revoke(&self, id: &str) -> Result<bool, String> {
        let mut devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(at) = devices.iter().position(|device| device.id == id) else {
            return Ok(false);
        };
        let removed = devices.remove(at);
        // Queued first, so the link that wakes below finds it.
        self.queue_revoke(removed.relay_key.as_deref());
        // Before the save: a list that cannot be written does not keep the connections open.
        self.revocations.send_replace(());
        self.save(&devices).map_err(|error| error.to_string())?;
        Ok(true)
    }
}

/// Serves the phone app, pairing, and device connections on `listener` until the daemon stops:
/// over TLS when `tls` is given, else as plain HTTP.
pub(crate) async fn serve(
    listener: TcpListener,
    daemon: Arc<DaemonState>,
    tls: Option<Arc<TlsServer>>,
) -> std::io::Result<()> {
    let app = Router::new()
        .route("/", get(|| async { Html(PHONE_APP) }))
        .route("/pair", post(pair))
        .route("/rpc", get(upgrade))
        .route("/noise", get(noise::upgrade))
        .with_state(daemon);
    match tls {
        Some(tls) => tls_listener::serve(listener, tls, app).await,
        None => {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        }
    }
}

/// Binds `address` and serves phones there in the background, over TLS when `tls` is given.
pub(crate) async fn start(
    daemon: &Arc<DaemonState>,
    address: SocketAddr,
    tls: Option<Arc<TlsServer>>,
) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind(address).await?;
    let bound = listener.local_addr()?;
    let scheme = if tls.is_some() { "https" } else { "http" };
    tokio::spawn(serve(listener, Arc::clone(daemon), tls));
    tracing::info!(address = %bound, scheme, "phone listener ready");
    Ok(bound)
}

/// The certificate the listener on `address` presents, kept under `dir`. It covers `localhost`,
/// the loopback addresses, the address itself when it names one interface, and this computer's
/// host name. A phone reaches the listener by an address the certificate may not name, so the
/// user still compares the fingerprint before accepting it.
pub(crate) fn open_tls(dir: PathBuf, address: SocketAddr) -> Result<TlsServer, TlsError> {
    let mut names = vec!["localhost".to_string(), "127.0.0.1".into(), "::1".into()];
    if !address.ip().is_unspecified() {
        names.push(address.ip().to_string());
    }
    names.extend(certificate_host_name());
    TlsServer::open(dir, names)
}

/// This computer's host name, when it is one a certificate can name.
fn certificate_host_name() -> Option<String> {
    let host = sysinfo::System::host_name().ok()?;
    (!host.is_empty()
        && host.len() <= 63
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.'))
    .then_some(host)
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
    name: String,
}

#[derive(Serialize)]
struct PairResponse {
    device_id: String,
    token: String,
}

/// The refusal for a request whose `Host` is not one a phone uses ([`host_allowed`]).
fn misdirected() -> Response {
    (
        StatusCode::MISDIRECTED_REQUEST,
        "this listener answers only to an IP address, localhost or a *.ts.net name",
    )
        .into_response()
}

const NO_ORIGIN: &str = "pairing by code is for the browser page: a phone app pairs with the \
                         link of `imperium phone pair --qr`";

/// Whether `Origin` names the `Host` the request was sent to, as a request from the page this
/// listener serves does. It keeps native clients off the token path, so that they pair by Noise
/// keys. It is not a security boundary: a custom client can send any `Origin`. What stops
/// guessing is the one live code and the five-failure limit. The daemon cannot tell whether a
/// caller could have used Noise.
fn same_origin(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let (Some(origin), Some(host)) = (text(header::ORIGIN), text(header::HOST)) else {
        return false;
    };
    origin.split_once("://").is_some_and(|(scheme, authority)| {
        (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && authority.eq_ignore_ascii_case(host.trim())
    })
}

async fn pair(
    State(daemon): State<Arc<DaemonState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::Json(request): axum::Json<PairRequest>,
) -> Response {
    if !host_allowed(&headers) {
        return misdirected();
    }
    // Refused before the code is looked at, so it does not count as a wrong code.
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, NO_ORIGIN).into_response();
    }
    match daemon
        .devices()
        .try_pair(request.code.trim(), &request.name)
    {
        Ok((device_id, token)) => axum::Json(PairResponse { device_id, token }).into_response(),
        Err(refusal) => {
            if matches!(refusal, PairRefusal::Withdrawn) {
                let header = |name: &str| {
                    headers
                        .get(name)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or("")
                        .chars()
                        .take(200)
                        .collect::<String>()
                };
                tracing::warn!(
                    %peer,
                    host = %header("host"),
                    forwarded_for = %header("x-forwarded-for"),
                    "too many wrong phone pairing codes; the outstanding code was withdrawn"
                );
            }
            (StatusCode::FORBIDDEN, refusal.to_string()).into_response()
        }
    }
}

async fn upgrade(
    State(daemon): State<Arc<DaemonState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !host_allowed(&headers) {
        return misdirected();
    }
    let from_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::to_string);
    let from_protocol = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|value| value.to_str().ok())
        .and_then(|offered| {
            offered
                .split(',')
                .find_map(|protocol| protocol.trim().strip_prefix(TOKEN_SUBPROTOCOL_PREFIX))
                .map(str::to_string)
        });
    let Some(admission) = from_header
        .or(from_protocol)
        .and_then(|token| daemon.devices().admit(&token))
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    ws.protocols(["imperium.v0"])
        .on_upgrade(move |socket| async move {
            let announcements = daemon.announcements();
            let mut connection = Connection::restricted(Arc::clone(&daemon), admission.methods);
            connection.device = Some(admission.device.clone());
            // The token was checked above, once; a revocation since then ends the connection, even
            // one that is stuck sending. It goes first, so no request is read after it.
            tokio::select! {
                biased;
                () = daemon.devices().revoked(&admission.device) => {}
                () = crate::server::run_connection(socket, connection, announcements) => {}
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scopes(list: &[&str]) -> Vec<String> {
        list.iter().map(|scope| scope.to_string()).collect()
    }

    #[test]
    fn resume_and_starting_a_suggestion_need_the_resume_scope() {
        let admitted = |list: &[&str]| {
            Devices::admission(&Device {
                id: "d".into(),
                name: "phone".into(),
                token_sha256: String::new(),
                noise_key: None,
                scopes: scopes(list),
                paired_at: String::new(),
                relay_key: None,
                ticket_until: None,
            })
            .methods
        };
        // A phone paired before the scope existed holds the default two.
        let old = admitted(&["read", "approve"]);
        let new = admitted(&["read", "approve", "resume"]);
        for method in RESUME_METHODS {
            assert!(!old.contains(method) && new.contains(method), "{method}");
        }
        for method in ["initiative.dismiss", "environments.agent_pause"] {
            assert!(old.contains(&method), "{method}");
        }
        for method in [
            "environments.agent_restore",
            "environments.agent_fresh_conversation",
            "environments.agent_create",
            "environments.agent_update",
            "environments.agent_delete",
            "phone.pair",
        ] {
            assert!(!new.contains(&method), "{method}");
        }
        assert!(!code_may_grant(&scopes(&["read", "resume"])));
    }

    #[test]
    fn interact_is_paired_by_the_link_secret_alone() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Devices::load(dir.path().join("devices.json"));
        let asked = pairing_scopes(Some(&scopes(&["read", "interact"]))).unwrap();
        let code = devices.new_code_for(asked);
        assert!(code.code.is_empty());
        // POST /pair issues nothing, whatever it sends.
        assert!(devices.pair("", "phone").is_err());
        assert!(devices.pair("00000000", "phone").is_err());
        assert!(devices.list().is_empty());
        let secret = devices.new_secret();
        let secret = devices
            .live_secret()
            .filter(|_| !secret.is_empty())
            .unwrap();
        devices.pair_key(&secret, "aa", None, "phone").unwrap();
        let methods = devices.admit_key("aa").unwrap().methods;
        assert!(methods.contains(&"session.send"));
        // `interact` alone approves nothing.
        assert!(!methods.contains(&"approvals.respond"));
        assert!(!methods.contains(&"session.respond"));
    }

    #[test]
    fn no_phone_scope_can_move_a_session() {
        for list in [READ_METHODS, APPROVE_METHODS, INTERACT_METHODS] {
            assert!(list.iter().all(|method| !method.starts_with("handover.")));
        }
    }

    #[test]
    fn only_known_scopes_with_read_are_granted() {
        assert_eq!(pairing_scopes(None).unwrap(), ["read", "approve"]);
        assert!(pairing_scopes(Some(&scopes(&["read", "admin"]))).is_err());
        assert!(pairing_scopes(Some(&scopes(&["interact"]))).is_err());
        // The list takes further values beside read, approve and interact.
        assert!(pairing_scopes(Some(&scopes(&["read", "resume"]))).is_ok());
    }

    #[test]
    fn codes_pair_once_and_tokens_are_scoped_and_revocable() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Devices::load(dir.path().join("devices.json"));
        let code = devices.new_code();
        assert_eq!(code.code.len(), 8);
        assert!(devices.pair("00000000x", "phone").is_err());
        let (id, token) = devices.pair(&code.code, "Pixel 9").unwrap();
        assert!(
            devices.pair(&code.code, "again").is_err(),
            "codes work once"
        );
        let allowed = devices.admit(&token).unwrap().methods;
        assert!(allowed.contains(&"approvals.respond"));
        assert!(!allowed.contains(&"session.create"));
        // A phone never manages environments or their agents; it may only pause one.
        assert!(
            allowed
                .iter()
                .filter(|method| method.starts_with("environments."))
                .all(|method| *method == "environments.agent_pause")
        );
        // A phone never inspects, installs or approves a plugin folder.
        assert!(allowed.iter().all(|method| !method.starts_with("plugins.")));
        // Nor reaches a terminal.
        assert!(
            allowed
                .iter()
                .all(|method| !method.starts_with("terminal."))
        );
        // Nor reads a session's files, nor saves one.
        assert!(allowed.iter().all(|method| !method.starts_with("files.")));
        // Of the schedules it only sees the list: it neither runs, makes nor changes one.
        assert!(
            allowed
                .iter()
                .filter(|method| method.starts_with("schedules."))
                .eq(&["schedules.list"])
        );
        assert!(devices.admit("not-a-token").is_none());
        // The token itself is never stored.
        let stored = std::fs::read_to_string(dir.path().join("devices.json")).unwrap();
        assert!(!stored.contains(&token));
        // Pairings survive a restart, and revoking ends them.
        let reloaded = Devices::load(dir.path().join("devices.json"));
        assert_eq!(reloaded.list()[0].name, "Pixel 9");
        assert!(reloaded.revoke(&id).unwrap());
        assert!(reloaded.admit(&token).is_none());
    }

    #[test]
    fn a_pairing_secret_works_once_and_five_failures_void_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let devices = Devices::load(path.clone());
        devices.new_code();
        let text = devices.new_secret();
        let secret = devices.live_secret().unwrap();
        for _ in 0..MAX_PAIR_FAILURES {
            devices.handshake_failed();
        }
        assert!(devices.live_secret().is_none());
        assert!(devices.pair_key(&secret, "aa", None, "phone").is_none());
        assert!(
            !path.exists(),
            "a refused pairing leaves devices.json alone"
        );

        devices.new_code();
        let fresh = devices.new_secret();
        assert_ne!(fresh, text);
        assert!(
            devices.pair_key(&secret, "aa", None, "phone").is_none(),
            "an old secret"
        );
        let secret = devices.live_secret().unwrap();
        let id = devices.pair_key(&secret, "aa", None, "phone").unwrap();
        assert!(devices.pair_key(&secret, "bb", None, "again").is_none());
        let stored = std::fs::read_to_string(&path).unwrap();
        assert!(!stored.contains(&fresh));
        assert!(
            devices
                .admit_key("aa")
                .unwrap()
                .methods
                .contains(&"approvals.respond")
        );
        assert!(devices.admit("").is_none(), "a key device has no token");
        assert!(devices.revoke(&id).unwrap());
        assert!(devices.admit_key("aa").is_none());
    }

    #[test]
    fn an_old_device_list_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let old =
            r#"[{"id":"a","name":"p","token_sha256":"00","scopes":["read"],"paired_at":"x"}]"#;
        std::fs::write(&path, old).unwrap();
        assert_eq!(Devices::load(path).list().len(), 1);
    }

    #[test]
    fn a_pairing_request_needs_an_origin_that_names_its_host() {
        let with = |origin: Option<&str>| {
            let mut headers = host("192.168.1.5:9443");
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
            same_origin(&headers)
        };
        assert!(with(Some("https://192.168.1.5:9443")));
        assert!(with(Some("http://192.168.1.5:9443")));
        for refused in [
            None,
            Some("null"),
            Some("192.168.1.5:9443"),
            Some("https://192.168.1.5"),
            Some("https://attacker.example"),
            Some("file://192.168.1.5:9443"),
        ] {
            assert!(!with(refused), "{refused:?}");
        }
    }

    fn host(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, value.parse().unwrap());
        headers
    }

    #[test]
    fn only_addresses_localhost_and_tailscale_names_are_answered() {
        for value in [
            "127.0.0.1:7681",
            "100.101.102.103:7681",
            "192.168.1.20",
            "[::1]:7681",
            "[fd7a:115c:a1e0::1]",
            "localhost:7681",
            "LOCALHOST",
            "laptop.tail1234.ts.net",
            "laptop.tail1234.ts.net.:443",
        ] {
            assert!(host_allowed(&host(value)), "{value}");
        }
        for value in [
            "attacker.example:7681",
            "localhost.attacker.example",
            "ts.net",
            ".ts.net",
            "laptop.ts.net.attacker.example",
            "127.0.0.1:notaport",
            "[::1",
            "laptop",
        ] {
            assert!(!host_allowed(&host(value)), "{value}");
        }
        assert!(!host_allowed(&HeaderMap::new()), "no Host at all");
        // This computer's own host name, with or without a port, in any case.
        for value in ["Laptop", "laptop:7681", "LAPTOP."] {
            assert!(host_allowed_for(&host(value), Some("laptop")), "{value}");
            assert!(!host_allowed_for(&host(value), None), "{value}");
        }
        assert!(!host_allowed_for(&host("laptop2"), Some("laptop")));
        assert!(!host_allowed_for(
            &host("laptop.attacker.example"),
            Some("laptop")
        ));
    }

    /// A guess that is none of `live`.
    fn wrong(live: &[&str]) -> String {
        (0u32..)
            .map(|guess| format!("{guess:08}"))
            .find(|candidate| !live.contains(&candidate.as_str()))
            .unwrap()
    }

    #[test]
    fn guessing_a_pairing_code_withdraws_every_code_after_a_few_tries() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Devices::load(dir.path().join("devices.json"));
        let first = devices.new_code().code;
        let guess = wrong(&[first.as_str()]);
        for _ in 1..MAX_PAIR_FAILURES {
            assert!(devices.pair(&guess, "guess").is_err());
        }
        // One wrong guess short of the limit the right code still pairs, and that resets the
        // count.
        assert!(devices.pair(&first, "Pixel 9").is_ok());
        let second = devices.new_code().code;
        let guess = wrong(&[second.as_str()]);
        for _ in 1..MAX_PAIR_FAILURES {
            assert!(devices.pair(&guess, "guess").is_err());
        }
        // The guess that reaches the limit withdraws the code, so the right one no longer pairs.
        let refused = devices.pair(&guess, "guess").unwrap_err();
        assert!(refused.contains("too many wrong codes"), "{refused}");
        assert!(devices.pair(&second, "Pixel 9").is_err());
        // A new code works.
        let fresh = devices.new_code().code;
        assert!(devices.pair(&fresh, "Pixel 9").is_ok());
        assert_eq!(devices.list().len(), 2);
    }

    #[test]
    fn a_new_code_replaces_the_one_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let devices = Devices::load(dir.path().join("devices.json"));
        let mut first = devices.new_code().code;
        let mut second = devices.new_code().code;
        // Two draws can match (one in 10^8); draw again so the test says something.
        while second == first {
            first = second;
            second = devices.new_code().code;
        }
        assert!(
            devices.pair(&first, "old").is_err(),
            "the earlier code is gone"
        );
        assert!(devices.pair(&second, "Pixel 9").is_ok());
        assert_eq!(devices.list().len(), 1);
    }

    #[test]
    fn the_listener_binds_loopback_only_unless_the_network_is_allowed() {
        for bind in [
            "127.0.0.1:7681",
            "[::1]:7681",
            "localhost:7681",
            " 127.0.0.1:0 ",
        ] {
            let address = listen_address(bind, false).unwrap();
            assert!(address.ip().is_loopback(), "{bind}");
        }
        for bind in [
            "0.0.0.0:7681",
            "[::]:7681",
            "192.168.1.20:7681",
            "100.101.102.103:7681",
        ] {
            let refused = listen_address(bind, false).unwrap_err();
            assert!(refused.contains("phone.allow_lan"), "{bind}: {refused}");
            assert!(listen_address(bind, true).is_ok(), "{bind}");
        }
        assert!(listen_address("phone.example:7681", true).is_err());
        assert!(
            listen_address("127.0.0.1", false).is_err(),
            "a port is needed"
        );
    }
}
