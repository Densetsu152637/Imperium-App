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

use imperium_api::encoding::hex;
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
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::tls_listener::{self, TlsError, TlsServer};
use crate::{Connection, DaemonState};

const CODE_LIFETIME: Duration = Duration::from_secs(120);
/// Wrong pairing codes tolerated before every outstanding code is withdrawn. An eight-digit code
/// then falls to a guesser with odds of at most 5 in 10^8 per code issued.
pub const MAX_PAIR_FAILURES: u32 = 5;
const PHONE_APP: &str = include_str!("phone.html");
const TOKEN_SUBPROTOCOL_PREFIX: &str = "imperium.token.";

/// Methods a phone may call, by scope.
pub(crate) const READ_METHODS: &[&str] = &[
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
pub(crate) const APPROVE_METHODS: &[&str] = &["approvals.respond", "pet.interact"];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Device {
    id: String,
    name: String,
    token_sha256: String,
    scopes: Vec<String>,
    paired_at: String,
}

/// Outstanding pairing codes and the wrong guesses made against them.
#[derive(Debug, Default)]
struct Codes {
    live: Vec<(String, Instant)>,
    /// Wrong codes since the last success or withdrawal.
    failures: u32,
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
        let mut number = [0u8; 4];
        getrandom::fill(&mut number).expect("the OS random source is available");
        let code = format!("{:08}", u32::from_le_bytes(number) % 100_000_000);
        let mut codes = self.codes.lock().unwrap_or_else(PoisonError::into_inner);
        codes.live = vec![(code.clone(), Instant::now() + CODE_LIFETIME)];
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
        {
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
                    codes.failures = 0;
                    return Err(PairRefusal::Withdrawn);
                }
                return Err(PairRefusal::Wrong);
            };
            codes.live.remove(at);
            codes.failures = 0;
        }
        let token = random_hex(32);
        let device = Device {
            id: random_hex(6),
            name: name.chars().take(64).collect(),
            token_sha256: hex(&Sha256::digest(token.as_bytes())),
            scopes: vec!["read".into(), "approve".into()],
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
        let mut methods = Vec::new();
        if device.scopes.iter().any(|scope| scope == "read") {
            methods.extend_from_slice(READ_METHODS);
        }
        if device.scopes.iter().any(|scope| scope == "approve") {
            methods.extend_from_slice(APPROVE_METHODS);
        }
        Some(Admission {
            device: device.id.clone(),
            methods,
        })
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
        let before = devices.len();
        devices.retain(|device| device.id != id);
        if devices.len() == before {
            return Ok(false);
        }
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

async fn pair(
    State(daemon): State<Arc<DaemonState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::Json(request): axum::Json<PairRequest>,
) -> Response {
    if !host_allowed(&headers) {
        return misdirected();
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
            let connection = Connection::restricted(Arc::clone(&daemon), admission.methods);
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
        // A phone never manages environments or their agents.
        assert!(
            allowed
                .iter()
                .all(|method| !method.starts_with("environments."))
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
