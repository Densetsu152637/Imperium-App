//! A TLS listener for a network bind: a self-signed certificate kept on disk, and an accept loop
//! that serves an axum [`Router`] over it with WebSocket upgrades.
//!
//! The module knows nothing about phones or any other service. A caller opens a [`TlsServer`]
//! (the certificate and key under a folder it names), shows the user [`TlsServer::fingerprint`] so
//! they can compare it with what the browser reports before accepting the certificate warning,
//! gives a client that pins the key [`TlsServer::spki_sha256`], and hands a bound `TcpListener`
//! to [`serve`]. Only HTTP/1.1 over TLS 1.3 is offered (ALPN `http/1.1`), which is what
//! WebSocket upgrades need; a TLS 1.2 client and a plain-HTTP client fail the handshake and are
//! never answered. A client that goes silent after the handshake, or between requests, is
//! dropped after [`Limits::header_read_timeout`], and one connection may not stay at HTTP for
//! longer than [`Limits::connection_lifetime`] (a WebSocket upgrade leaves the HTTP connection,
//! so a long-lived socket is not cut by it).
//!
//! The certificate is ECDSA P-256, valid for a year. It is made again when it is older than
//! [`MAX_AGE`], when the names it should cover change ([`TlsServer::names_changed`]), or when
//! its file does not load; each time with the key it already has, so the SHA-256 of its
//! SubjectPublicKeyInfo, which a client pins, stays the same. Only [`TlsServer::regenerate`]
//! makes a new key (and a key file that does not load). The key is readable by its owner only:
//! mode 0600 on Unix, and on Windows a protected DACL with one entry for the current user.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::ServerConfig;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_rustls::TlsAcceptor;
use tower_service::Service;

/// How long a certificate is kept before a new one is made: a year, less a margin, so the one in
/// use never lapses (it is valid for 365 days).
pub const MAX_AGE: Duration = Duration::from_secs(300 * 24 * 60 * 60);

/// What bounds a connection. [`serve`] uses the defaults.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// How long a client has to finish the TLS handshake.
    pub handshake_timeout: Duration,
    /// How long a client has to send a request's headers, counted from the connection's start and
    /// again after each response: a client that goes silent, or idles on a kept-alive
    /// connection, is dropped.
    pub header_read_timeout: Duration,
    /// How long a connection may stay at HTTP (not upgraded) in all, however busy.
    pub connection_lifetime: Duration,
    /// Connections served at once; a further one waits to be accepted.
    pub max_connections: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            handshake_timeout: Duration::from_secs(10),
            header_read_timeout: Duration::from_secs(10),
            connection_lifetime: Duration::from_secs(300),
            max_connections: 256,
        }
    }
}

const CERT_FILE: &str = "cert.pem";
const KEY_FILE: &str = "key.pem";
const NAMES_FILE: &str = "names.txt";

/// Why the certificate could not be made, stored or loaded.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("the TLS certificate folder {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("making the TLS certificate: {0}")]
    Generate(#[from] rcgen::Error),
    #[error("the TLS configuration: {0}")]
    Config(#[from] rustls::Error),
}

impl From<TlsError> for std::io::Error {
    fn from(error: TlsError) -> Self {
        std::io::Error::other(error)
    }
}

/// What [`TlsServer::open`] did with the certificate and key on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    /// The certificate on disk is served as it was.
    Kept,
    /// A certificate was made again with the key on disk, so what clients pin still holds:
    /// for new names (`names_changed`), or because the old one was too old or did not load.
    Renewed { names_changed: bool },
    /// A new key was made, so every client that pinned the old one must pin this one. `replaced`
    /// is `false` when there was no key file (a first start) and `true` when the key file there
    /// was no longer a key.
    NewKey { replaced: bool },
}

/// A certificate and key kept under one folder, and the acceptor built from them.
pub struct TlsServer {
    dir: PathBuf,
    names: Vec<String>,
    opened: Opened,
    current: RwLock<Current>,
}

#[derive(Clone)]
struct Current {
    acceptor: TlsAcceptor,
    fingerprint: String,
    spki_sha256: String,
    spki_pin: String,
}

impl std::fmt::Debug for TlsServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsServer")
            .field("dir", &self.dir)
            .field("names", &self.names)
            .finish_non_exhaustive()
    }
}

impl TlsServer {
    /// Opens the certificate under `dir`, making one when there is none, when it is old, when
    /// `names` (host names and IP addresses, `localhost` and the like) differ from what it
    /// covers, or when it does not load. A certificate made here keeps the key already on disk
    /// when that key loads, so its [`TlsServer::spki_sha256`] does not change; a new key is made
    /// only when there is no key file or it holds no key, and [`TlsServer::opened`] says which.
    ///
    /// A key file that is there but cannot be read (permission denied, a sharing violation) is
    /// an error, and nothing is written: a passing fault must not replace the pinned key.
    pub fn open(dir: impl Into<PathBuf>, names: Vec<String>) -> Result<Self, TlsError> {
        let dir = dir.into();
        let mut names = names;
        names.sort();
        names.dedup();
        let (current, opened) = match load(&dir) {
            Some((current, covered)) if covered == names => (current, Opened::Kept),
            loaded => {
                let names_changed = loaded.is_some();
                match kept_key(&dir)? {
                    Some(key) => (
                        generate(&dir, &names, Some(key))?,
                        Opened::Renewed { names_changed },
                    ),
                    None => {
                        // `kept_key` read the file when it is there, so this is "not a key".
                        let replaced = std::fs::symlink_metadata(dir.join(KEY_FILE)).is_ok();
                        (generate(&dir, &names, None)?, Opened::NewKey { replaced })
                    }
                }
            }
        };
        Ok(TlsServer {
            dir,
            names,
            opened,
            current: RwLock::new(current),
        })
    }

    /// What [`TlsServer::open`] did: kept the certificate, made it again with the same key, or
    /// made a new key.
    pub fn opened(&self) -> Opened {
        self.opened
    }

    /// Whether the certificate kept from an earlier run covered other names than the ones this
    /// server was opened with, so a new one was made for them with the same key.
    pub fn names_changed(&self) -> bool {
        self.opened
            == Opened::Renewed {
                names_changed: true,
            }
    }

    /// The certificate's SHA-256 fingerprint as a browser shows it: uppercase hex pairs joined by
    /// colons. A user compares it with the certificate details before accepting the warning. It
    /// changes whenever the certificate is made again.
    pub fn fingerprint(&self) -> String {
        self.current().fingerprint
    }

    /// The SHA-256 of the certificate's SubjectPublicKeyInfo, as uppercase hex pairs joined by
    /// colons: what a client pins. It stays the same while the key does, across a certificate
    /// made again for age, names or a damaged file; only [`TlsServer::regenerate`] changes it,
    /// or a key file that no longer holds a key ([`Opened::NewKey`]).
    pub fn spki_sha256(&self) -> String {
        self.current().spki_sha256
    }

    /// The same SubjectPublicKeyInfo hash written as a pin, `sha256/<base64>`
    /// ([`spki_pin_of_certificate`]): what the remote listener's clients are given.
    pub fn spki_pin(&self) -> String {
        self.current().spki_pin
    }

    /// Replaces the key and the certificate with new ones; connections accepted from now on use
    /// them, and the old fingerprint and SPKI hash stop being valid, so every client that pinned
    /// the old key must pin the new one. Returns the new fingerprint.
    pub fn regenerate(&self) -> Result<String, TlsError> {
        let fresh = generate(&self.dir, &self.names, None)?;
        let fingerprint = fresh.fingerprint.clone();
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = fresh;
        Ok(fingerprint)
    }

    fn current(&self) -> Current {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The acceptor for the certificate in use now.
    pub fn acceptor(&self) -> TlsAcceptor {
        self.current().acceptor
    }
}

/// `AA:BB:...` for the SHA-256 of a DER certificate.
fn fingerprint_of(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// `AA:BB:...` for the SHA-256 of the SubjectPublicKeyInfo of a DER certificate, or `None` when
/// the bytes are not a certificate.
pub fn spki_sha256_of_certificate(der: &[u8]) -> Option<String> {
    spki_of(der).map(fingerprint_of)
}

/// The pin of a DER certificate's key, `sha256/<base64 of the SHA-256 of its
/// SubjectPublicKeyInfo>`, or `None` when the bytes are not a certificate. It survives a
/// certificate made again with the same key.
pub fn spki_pin_of_certificate(der: &[u8]) -> Option<String> {
    use base64::Engine as _;
    let digest = Sha256::digest(spki_of(der)?);
    Some(format!(
        "sha256/{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    ))
}

/// An acceptor for an operator's PEM certificate chain (leaf first) and PEM private key, with
/// the same TLS 1.3-only, HTTP/1.1 configuration as a [`TlsServer`], and the leaf's
/// [`spki_pin_of_certificate`]. A key that does not belong to the leaf is refused. Errors name
/// what was wrong, never the key's bytes.
pub fn acceptor_from_pem(
    certificate_pem: &[u8],
    key_pem: &[u8],
) -> Result<(TlsAcceptor, String), TlsError> {
    let chain = CertificateDer::pem_slice_iter(certificate_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| rustls::Error::General("the certificate is not PEM".into()))?;
    if chain.is_empty() {
        return Err(rustls::Error::General("the certificate holds no certificate".into()).into());
    }
    let key = PrivateKeyDer::from_pem_slice(key_pem)
        .map_err(|_| rustls::Error::General("the private key is not a PEM key".into()))?;
    let current = acceptor_for_chain(chain, key)?;
    Ok((current.acceptor, current.spki_pin))
}

/// The whole DER element (tag, length and content) of the SubjectPublicKeyInfo of an X.509
/// certificate: `Certificate ::= SEQUENCE { tbsCertificate SEQUENCE { [0] version OPTIONAL,
/// serialNumber, signature, issuer, validity, subject, subjectPublicKeyInfo, ... }, ... }`.
fn spki_of(certificate: &[u8]) -> Option<&[u8]> {
    const SEQUENCE: u8 = 0x30;
    const VERSION: u8 = 0xA0;
    let (SEQUENCE, _, certificate, _) = der_element(certificate)? else {
        return None;
    };
    let (SEQUENCE, _, tbs, _) = der_element(certificate)? else {
        return None;
    };
    let (tag, _, _, after) = der_element(tbs)?;
    let mut rest = if tag == VERSION { after } else { tbs };
    // serialNumber, signature, issuer, validity and subject.
    for _ in 0..5 {
        rest = der_element(rest)?.3;
    }
    match der_element(rest)? {
        (SEQUENCE, whole, _, _) => Some(whole),
        _ => None,
    }
}

/// A DER element's tag, the whole element, its content and what follows it.
type DerElement<'a> = (u8, &'a [u8], &'a [u8], &'a [u8]);

/// The first DER element of `input`: its tag, the whole element, its content and what follows
/// it. Only single-byte tags and definite lengths, which is all DER has in a certificate.
fn der_element(input: &[u8]) -> Option<DerElement<'_>> {
    let (&tag, after_tag) = input.split_first()?;
    let (&first, after_length) = after_tag.split_first()?;
    let (length, header) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let count = usize::from(first & 0x7F);
        if count == 0 || count > std::mem::size_of::<usize>() || after_length.len() < count {
            return None;
        }
        let length = after_length[..count]
            .iter()
            .fold(0usize, |length, byte| (length << 8) | usize::from(*byte));
        (length, 2 + count)
    };
    let end = header.checked_add(length)?;
    if input.len() < end || tag & 0x1F == 0x1F {
        return None;
    }
    Some((tag, &input[..end], &input[header..end], &input[end..]))
}

/// The fingerprint with colons and case dropped, for comparing what a person typed or a tool
/// printed with [`TlsServer::fingerprint`].
pub fn normalise_fingerprint(fingerprint: &str) -> String {
    fingerprint
        .chars()
        .filter(|c| *c != ':' && !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn acceptor_for(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Result<Current, TlsError> {
    acceptor_for_chain(vec![cert], key)
}

/// [`acceptor_for`] with a chain, leaf first.
fn acceptor_for_chain(
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<Current, TlsError> {
    let leaf = chain
        .first()
        .ok_or_else(|| rustls::Error::General("no certificate".into()))?;
    let fingerprint = fingerprint_of(leaf.as_ref());
    let unreadable = || rustls::Error::General("the certificate has no readable public key".into());
    let spki_sha256 = spki_sha256_of_certificate(leaf.as_ref()).ok_or_else(unreadable)?;
    let spki_pin = spki_pin_of_certificate(leaf.as_ref()).ok_or_else(unreadable)?;
    // TLS 1.3 only: every phone browser this serves speaks it, and it leaves out the older
    // handshakes and cipher suites.
    let mut config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    // WebSocket upgrades are an HTTP/1.1 feature.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Current {
        acceptor: TlsAcceptor::from(Arc::new(config)),
        fingerprint,
        spki_sha256,
        spki_pin,
    })
}

/// The key on disk, which a certificate made again keeps so what clients pin stays valid:
/// `None` when there is no key file or it holds no key (a new one is then made), and an error
/// when the file could not be read for any other reason, so a passing fault never rotates it.
fn kept_key(dir: &Path) -> Result<Option<rcgen::KeyPair>, TlsError> {
    let path = dir.join(KEY_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(TlsError::Io { path, source }),
    };
    Ok(std::str::from_utf8(&bytes)
        .ok()
        .and_then(|pem| rcgen::KeyPair::from_pem(pem).ok()))
}

/// The certificate on disk and the names it was made for, when it is young enough and loads.
fn load(dir: &Path) -> Option<(Current, Vec<String>)> {
    let covered = std::fs::read_to_string(dir.join(NAMES_FILE)).ok()?;
    let cert_path = dir.join(CERT_FILE);
    let age = SystemTime::now()
        .duration_since(std::fs::metadata(&cert_path).ok()?.modified().ok()?)
        .unwrap_or_default();
    if age > MAX_AGE {
        return None;
    }
    let cert = CertificateDer::from_pem_slice(&std::fs::read(&cert_path).ok()?).ok()?;
    let key = PrivateKeyDer::from_pem_slice(&std::fs::read(dir.join(KEY_FILE)).ok()?).ok()?;
    // A key that does not belong to the certificate is refused here.
    let current = acceptor_for(cert, key).ok()?;
    Some((current, covered.lines().map(str::to_string).collect()))
}

/// Makes a certificate for `names` with `key`, or with a new key when it is `None`, and stores
/// both under `dir`.
fn generate(
    dir: &Path,
    names: &[String],
    key: Option<rcgen::KeyPair>,
) -> Result<Current, TlsError> {
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| TlsError::Io { path, source }
    };
    let new_key = key.is_none();
    let key_pair = match key {
        Some(key) => key,
        None => rcgen::KeyPair::generate()?,
    };
    let mut params = rcgen::CertificateParams::new(names.to_vec())?;
    let today = chrono::Utc::now().date_naive();
    let day = |date: chrono::NaiveDate| {
        use chrono::Datelike;
        rcgen::date_time_ymd(date.year(), date.month() as u8, date.day() as u8)
    };
    // From yesterday, so a phone with a slow clock still accepts it; for a year.
    params.not_before = day(today - chrono::Days::new(1));
    params.not_after = day(today + chrono::Days::new(365));
    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Imperium listener");
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let cert = params.self_signed(&key_pair)?;

    std::fs::create_dir_all(dir).map_err(io(dir))?;
    restrict_folder(dir).map_err(io(dir))?;
    // A kept key is not written again. A new one is written under a temporary name first and
    // renamed into place only after the certificate, and the names go last: a write cut short
    // before the rename leaves the old key in place (the certificate then does not match it and
    // is made again around it on the next open, so the pin holds), and one cut short later is
    // made again with the new key.
    let key_path = dir.join(KEY_FILE);
    let staged = if new_key {
        let pem = key_pair.serialize_pem();
        Some(stage_private(&key_path, pem.as_bytes()).map_err(io(&key_path))?)
    } else {
        None
    };
    let written = std::fs::write(dir.join(CERT_FILE), cert.pem())
        .map_err(io(&dir.join(CERT_FILE)))
        .and_then(|()| match &staged {
            Some(staged) => std::fs::rename(staged, &key_path).map_err(io(&key_path)),
            None => Ok(()),
        });
    if let Err(error) = written {
        if let Some(staged) = &staged {
            let _ = std::fs::remove_file(staged);
        }
        return Err(error);
    }
    std::fs::write(dir.join(NAMES_FILE), names.join("\n")).map_err(io(&dir.join(NAMES_FILE)))?;

    let key = PrivateKeyDer::try_from(key_pair.serialize_der())
        .map_err(|error| rustls::Error::General(error.to_string()))?;
    acceptor_for(cert.der().clone(), key)
}

#[cfg(unix)]
fn restrict_folder(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// An owner-only folder whose new files inherit that: a protected DACL with one inheritable
/// entry for the current user, set before any file is made in it.
#[cfg(windows)]
fn restrict_folder(dir: &Path) -> std::io::Result<()> {
    imperium_ipc::restrict_folder_to_current_user(dir)
}

#[cfg(not(any(unix, windows)))]
fn restrict_folder(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Writes `bytes` to a sibling of `path` with a random name, readable by the owner only (mode
/// 0600 on Unix; a protected DACL for the current user on Windows, applied while the file is
/// still empty), and returns that file's path for the caller to rename onto `path`: the key is
/// never visible with wider access and a crash never leaves half a key.
fn stage_private(path: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(std::io::Error::other)?;
    let temporary = path.with_extension(format!("{}.tmp", imperium_api::encoding::hex(&suffix)));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let written = (|| {
        #[cfg(windows)]
        imperium_ipc::restrict_to_current_user(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    match written {
        Ok(()) => Ok(temporary),
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            Err(error)
        }
    }
}

/// Serves `app` over TLS on `listener` with the default [`Limits`]; see [`serve_with`].
pub async fn serve(listener: TcpListener, tls: Arc<TlsServer>, app: Router) -> std::io::Result<()> {
    serve_with(listener, tls, app, Limits::default()).await
}

/// Serves `app` over TLS on `listener` until the task is dropped or the listener fails for good.
///
/// Each connection completes its handshake and sends its request headers within the [`Limits`]
/// or is dropped, and at most `max_connections` are served at once (a permit is held from accept
/// until the connection ends or upgrades). Handlers get [`ConnectInfo<SocketAddr>`] (the peer)
/// and may upgrade to WebSocket. A client that does not speak TLS never reaches the router.
pub async fn serve_with(
    listener: TcpListener,
    tls: Arc<TlsServer>,
    app: Router,
    limits: Limits,
) -> std::io::Result<()> {
    let permits = Arc::new(Semaphore::new(limits.max_connections));
    loop {
        let permit = Arc::clone(&permits)
            .acquire_owned()
            .await
            .map_err(std::io::Error::other)?;
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) if is_per_connection(&error) => continue,
            Err(error) => {
                // Out of descriptors and the like: back off rather than spin.
                tracing::warn!(%error, "accepting a TLS connection failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let acceptor = tls.acceptor();
        let app = app.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let Ok(Ok(stream)) =
                tokio::time::timeout(limits.handshake_timeout, acceptor.accept(stream)).await
            else {
                return;
            };
            let service = service_fn(move |mut request: hyper::Request<Incoming>| {
                request.extensions_mut().insert(ConnectInfo(peer));
                let mut app = app.clone();
                async move { app.call(request.map(Body::new)).await }
            });
            let connection = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(limits.header_read_timeout)
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades();
            // A connection that ends badly or runs out of time is the peer's business.
            let _ = tokio::time::timeout(limits.connection_lifetime, connection).await;
        });
    }
}

/// An accept error that is about the one connection (reset before accepted), not the listener.
fn is_per_connection(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset};
    matches!(
        error.kind(),
        ConnectionAborted | ConnectionRefused | ConnectionReset
    )
}

/// A client configuration that trusts exactly one certificate, by its fingerprint: what a phone
/// does after the user accepts the certificate. For tests of a listener.
#[cfg(any(test, feature = "testing", feature = "pool"))]
pub fn pinned_client_config(fingerprint: &str) -> Arc<rustls::ClientConfig> {
    pinned_client_config_for(fingerprint, rustls::DEFAULT_VERSIONS)
}

/// [`pinned_client_config`] offering only `versions` (TLS 1.2 alone, say). For tests of a
/// listener.
#[cfg(any(test, feature = "testing", feature = "pool"))]
pub fn pinned_client_config_for(
    fingerprint: &str,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> Arc<rustls::ClientConfig> {
    client_config_pinning(
        Pin::Fingerprint(normalise_fingerprint(fingerprint)),
        versions,
    )
}

/// A client configuration that trusts exactly the certificates whose key has the pin
/// `sha256/<base64>` ([`spki_pin_of_certificate`]), offering only `versions`: what a remote
/// client given the pin does. For the machine pool (`pool/client.rs`) and tests of a listener.
#[cfg(any(test, feature = "testing", feature = "pool"))]
pub fn spki_pinned_client_config(
    pin: &str,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> Arc<rustls::ClientConfig> {
    client_config_pinning(Pin::Spki(pin.to_string()), versions)
}

/// What such a client compares a server's certificate with.
#[cfg(any(test, feature = "testing", feature = "pool"))]
#[derive(Debug)]
enum Pin {
    /// The certificate's fingerprint, normalised.
    Fingerprint(String),
    /// The pin of its key, `sha256/<base64>`.
    Spki(String),
}

#[cfg(any(test, feature = "testing", feature = "pool"))]
fn client_config_pinning(
    pin: Pin,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> Arc<rustls::ClientConfig> {
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerifier};
    use rustls::pki_types::{ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, SignatureScheme};

    #[derive(Debug)]
    struct Pinned {
        pin: Pin,
        provider: Arc<rustls::crypto::CryptoProvider>,
    }

    impl ServerCertVerifier for Pinned {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp: &[u8],
            _now: UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            let matches = match &self.pin {
                Pin::Fingerprint(fingerprint) => {
                    normalise_fingerprint(&fingerprint_of(end_entity.as_ref())) == *fingerprint
                }
                Pin::Spki(pin) => {
                    spki_pin_of_certificate(end_entity.as_ref()).as_deref() == Some(pin.as_str())
                }
            };
            if matches {
                Ok(rustls::client::danger::ServerCertVerified::assertion())
            } else {
                Err(rustls::Error::General(
                    "the certificate is not the pinned one".into(),
                ))
            }
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.provider
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    let provider = Arc::new(aws_lc_rs::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(versions)
        .expect("protocol versions the provider supports")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned { pin, provider }))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn names() -> Vec<String> {
        vec!["localhost".into(), "127.0.0.1".into(), "::1".into()]
    }

    #[test]
    fn the_certificate_is_kept_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let first = TlsServer::open(dir.path().join("tls"), names()).unwrap();
        let again = TlsServer::open(dir.path().join("tls"), names()).unwrap();
        assert_eq!(first.fingerprint(), again.fingerprint());
        // Hex pairs joined by colons, as a browser shows a SHA-256 fingerprint.
        let fingerprint = first.fingerprint();
        assert_eq!(fingerprint.len(), 32 * 3 - 1);
        assert!(
            fingerprint
                .split(':')
                .all(|pair| pair.len() == 2 && pair.chars().all(|c| c.is_ascii_hexdigit()))
        );
    }

    #[test]
    fn only_regenerating_makes_a_new_key() {
        let dir = tempfile::tempdir().unwrap();
        let tls = TlsServer::open(dir.path().join("tls"), names()).unwrap();
        let (before, pinned) = (tls.fingerprint(), tls.spki_sha256());
        let after = tls.regenerate().unwrap();
        assert_ne!(before, after);
        assert_eq!(tls.fingerprint(), after);
        assert_ne!(tls.spki_sha256(), pinned, "a new key");
        // What is on disk is the new one.
        let reopened = TlsServer::open(dir.path().join("tls"), names()).unwrap();
        assert_eq!(reopened.fingerprint(), after);
        assert_eq!(reopened.spki_sha256(), tls.spki_sha256());
    }

    #[test]
    fn a_certificate_made_again_for_new_names_keeps_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls");
        let first = TlsServer::open(&path, names()).unwrap();
        let mut more = names();
        more.push("192.168.1.20".into());
        let wider = TlsServer::open(&path, more.clone()).unwrap();
        assert!(wider.names_changed());
        assert_ne!(
            wider.fingerprint(),
            first.fingerprint(),
            "a new certificate"
        );
        assert_eq!(wider.spki_sha256(), first.spki_sha256(), "the same key");
        // The new names are now the ones on disk.
        let same = TlsServer::open(&path, more).unwrap();
        assert!(!same.names_changed());
        assert_eq!(same.fingerprint(), wider.fingerprint());
    }

    /// Sets the certificate file's own age past [`MAX_AGE`].
    fn age_past_the_limit(path: &Path) {
        let file = std::fs::File::options()
            .write(true)
            .open(path.join(CERT_FILE))
            .unwrap();
        file.set_modified(SystemTime::now() - MAX_AGE - Duration::from_secs(60))
            .unwrap();
    }

    #[test]
    fn a_damaged_or_old_certificate_is_made_again_with_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls");
        let first = TlsServer::open(&path, names()).unwrap();
        let pinned = first.spki_sha256();
        std::fs::write(path.join(CERT_FILE), "not a certificate").unwrap();
        let repaired = TlsServer::open(&path, names()).unwrap();
        assert_ne!(first.fingerprint(), repaired.fingerprint());
        assert_eq!(repaired.spki_sha256(), pinned);
        // Older than MAX_AGE.
        age_past_the_limit(&path);
        let renewed = TlsServer::open(&path, names()).unwrap();
        assert_ne!(repaired.fingerprint(), renewed.fingerprint());
        assert_eq!(renewed.spki_sha256(), pinned);
        // The missing names file is a damaged certificate too.
        std::fs::remove_file(path.join(NAMES_FILE)).unwrap();
        assert_eq!(
            TlsServer::open(&path, names()).unwrap().spki_sha256(),
            pinned
        );
    }

    #[test]
    fn a_key_that_does_not_load_is_replaced_and_a_foreign_one_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls");
        let first = TlsServer::open(&path, names()).unwrap();
        // A key from another certificate does not pair with this one, so the certificate is
        // made again around that key.
        let other_dir = tempfile::tempdir().unwrap();
        let other = TlsServer::open(other_dir.path().join("tls"), names()).unwrap();
        std::fs::copy(
            other_dir.path().join("tls").join(KEY_FILE),
            path.join(KEY_FILE),
        )
        .unwrap();
        let swapped = TlsServer::open(&path, names()).unwrap();
        assert_eq!(swapped.spki_sha256(), other.spki_sha256());
        assert_ne!(swapped.spki_sha256(), first.spki_sha256());
        assert_eq!(
            swapped.opened(),
            Opened::Renewed {
                names_changed: false
            }
        );
        // A key file that does not load cannot be kept, and the replacement is reported.
        std::fs::write(path.join(KEY_FILE), "not a key").unwrap();
        let fresh = TlsServer::open(&path, names()).unwrap();
        assert_ne!(fresh.spki_sha256(), swapped.spki_sha256());
        assert_eq!(fresh.opened(), Opened::NewKey { replaced: true });
        // No staged key file is left beside it.
        let leftovers = std::fs::read_dir(&path)
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_string_lossy().ends_with(".tmp")
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn open_reports_what_it_did() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls");
        let first = TlsServer::open(&path, names()).unwrap();
        assert_eq!(first.opened(), Opened::NewKey { replaced: false });
        assert!(!first.names_changed());
        let again = TlsServer::open(&path, names()).unwrap();
        assert_eq!(again.opened(), Opened::Kept);
        let mut more = names();
        more.push("192.168.1.20".into());
        let wider = TlsServer::open(&path, more).unwrap();
        assert_eq!(
            wider.opened(),
            Opened::Renewed {
                names_changed: true
            }
        );
        assert!(wider.names_changed());
    }

    /// A key file that is there but cannot be read is an error, not a reason for a new key: the
    /// open fails, nothing is written, and the key is the same once the file can be read again.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_key_fails_the_open_and_is_not_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls");
        let first = TlsServer::open(&path, names()).unwrap();
        let key_path = path.join(KEY_FILE);
        let key_before = std::fs::read(&key_path).unwrap();
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&key_path).is_ok() {
            // Running as root, which reads any file: there is nothing to test.
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
            return;
        }
        // The certificate is made again for new names, which needs the key.
        let mut more = names();
        more.push("192.168.1.20".into());
        let cert_before = std::fs::read(path.join(CERT_FILE)).unwrap();
        let refused = TlsServer::open(&path, more.clone());
        assert!(matches!(refused, Err(TlsError::Io { .. })), "{refused:?}");
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(&key_path).unwrap(), key_before);
        assert_eq!(std::fs::read(path.join(CERT_FILE)).unwrap(), cert_before);
        let reopened = TlsServer::open(&path, more).unwrap();
        assert_eq!(reopened.spki_sha256(), first.spki_sha256());
    }

    #[test]
    fn the_spki_hash_is_that_of_the_keys_public_half() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls");
        let tls = TlsServer::open(&path, names()).unwrap();
        // rcgen encodes the SubjectPublicKeyInfo from the key alone; the hash read out of the
        // certificate must be the hash of that.
        use rcgen::PublicKeyData;
        let key = std::fs::read_to_string(path.join(KEY_FILE)).unwrap();
        let spki = rcgen::KeyPair::from_pem(&key)
            .unwrap()
            .subject_public_key_info();
        assert_eq!(tls.spki_sha256(), fingerprint_of(&spki));
        let cert = std::fs::read(path.join(CERT_FILE)).unwrap();
        let cert = CertificateDer::from_pem_slice(&cert).unwrap();
        assert_eq!(
            spki_sha256_of_certificate(cert.as_ref()).unwrap(),
            fingerprint_of(&spki)
        );
        assert_eq!(spki_sha256_of_certificate(b"\x30\x03\x02\x01\x01"), None);
        assert_eq!(spki_sha256_of_certificate(b""), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_key_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls");
        TlsServer::open(&path, names()).unwrap();
        let mode = |file: &Path| std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path.join(KEY_FILE)), 0o600);
        assert_eq!(mode(&path), 0o700);
    }

    async fn listening() -> (SocketAddr, Arc<TlsServer>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let tls = Arc::new(TlsServer::open(dir.path().join("tls"), names()).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/who",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.to_string() }),
        );
        tokio::spawn(serve(listener, Arc::clone(&tls), app));
        (address, tls, dir)
    }

    async fn get_who(address: SocketAddr, config: Arc<rustls::ClientConfig>) -> String {
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let mut stream = tokio_rustls::TlsConnector::from(config)
            .connect(name, tcp)
            .await
            .unwrap();
        stream
            .write_all(b"GET /who HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
    }

    #[tokio::test]
    async fn a_client_that_goes_silent_after_the_handshake_is_dropped_and_its_permit_freed() {
        let dir = tempfile::tempdir().unwrap();
        let tls = Arc::new(TlsServer::open(dir.path().join("tls"), names()).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let limits = Limits {
            header_read_timeout: Duration::from_millis(300),
            max_connections: 1,
            ..Limits::default()
        };
        let app = Router::new().route("/ok", get(|| async { "ok" }));
        tokio::spawn(serve_with(listener, Arc::clone(&tls), app, limits));
        let config = pinned_client_config(&tls.fingerprint());
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();

        // Finishes the handshake, then says nothing: it holds the only permit.
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let mut silent = tokio_rustls::TlsConnector::from(Arc::clone(&config))
            .connect(name.clone(), tcp)
            .await
            .unwrap();

        // A second client queues behind it and is served once the silent one is dropped, well
        // inside the time the default limits would have taken.
        let started = std::time::Instant::now();
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let mut second = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_rustls::TlsConnector::from(config).connect(name, tcp),
        )
        .await
        .expect("the permit is freed within the timeout")
        .unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        second
            .write_all(b"GET /ok HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        second.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");

        // The silent client was closed by the daemon.
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), silent.read_to_end(&mut rest))
            .await
            .expect("the silent connection is closed");
    }

    #[cfg(windows)]
    #[test]
    fn the_key_has_one_protected_entry_for_the_current_user() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls");
        TlsServer::open(&path, names()).unwrap();
        let sid = imperium_ipc::current_user_sid().unwrap();
        // The folder: protected, one entry for this user that files and folders inherit.
        let folder = imperium_ipc::file_acl(&path).unwrap();
        assert!(folder.starts_with("D:P"), "{folder}");
        assert_eq!(folder.matches("(A;").count(), 1, "{folder}");
        assert!(folder.contains("OICI"), "inheritable: {folder}");
        assert!(folder.contains(&sid) || folder.contains(";LA)"), "{folder}");
        let acl = imperium_ipc::file_acl(&path.join(KEY_FILE)).unwrap();
        assert!(acl.starts_with("D:P"), "protected: {acl}");
        assert_eq!(acl.matches("(A;").count(), 1, "{acl}");
        let trustee = acl.trim_end_matches(')').rsplit(';').next().unwrap();
        assert!(trustee == sid || matches!(trustee, "LA" | "LG"), "{acl}");
    }

    #[tokio::test]
    async fn a_client_that_pins_the_fingerprint_is_served_with_its_address() {
        let (address, tls, _dir) = listening().await;
        let reply = get_who(address, pinned_client_config(&tls.fingerprint())).await;
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(reply.contains("127.0.0.1:"), "{reply}");
    }

    #[tokio::test]
    async fn only_tls_1_3_is_spoken() {
        let (address, tls, _dir) = listening().await;
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();

        // The pinned client offers 1.2 and 1.3 and gets 1.3.
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let stream = tokio_rustls::TlsConnector::from(pinned_client_config(&tls.fingerprint()))
            .connect(name.clone(), tcp)
            .await
            .unwrap();
        assert_eq!(
            stream.get_ref().1.protocol_version(),
            Some(rustls::ProtocolVersion::TLSv1_3)
        );

        // A client that speaks only 1.2, and would otherwise accept the certificate, is refused.
        let only_12 = pinned_client_config_for(&tls.fingerprint(), &[&rustls::version::TLS12]);
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let refused = tokio_rustls::TlsConnector::from(only_12)
            .connect(name, tcp)
            .await;
        assert!(refused.is_err(), "a TLS 1.2 client was served");
    }

    #[tokio::test]
    async fn a_client_that_pins_another_fingerprint_is_refused() {
        let (address, _tls, _dir) = listening().await;
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let other = pinned_client_config(&"00:".repeat(32));
        let refused = tokio_rustls::TlsConnector::from(other)
            .connect(name, tcp)
            .await;
        assert!(refused.is_err());
    }

    #[tokio::test]
    async fn plain_http_is_never_answered() {
        let (address, _tls, _dir) = listening().await;
        let mut tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        tcp.write_all(b"GET /who HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut reply = Vec::new();
        let _ = tcp.read_to_end(&mut reply).await;
        assert!(
            !String::from_utf8_lossy(&reply).contains("HTTP/1.1 200"),
            "{reply:?}"
        );
        assert!(!reply.windows(8).any(|window| window == b"127.0.0."));
    }

    #[tokio::test]
    async fn a_regenerated_certificate_is_used_by_new_connections() {
        let (address, tls, _dir) = listening().await;
        let old = tls.fingerprint();
        let new = tls.regenerate().unwrap();
        assert!(
            get_who(address, pinned_client_config(&new))
                .await
                .starts_with("HTTP/1.1 200")
        );
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        assert!(
            tokio_rustls::TlsConnector::from(pinned_client_config(&old))
                .connect(name, tcp)
                .await
                .is_err()
        );
    }
}
