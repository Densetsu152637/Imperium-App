//! The two TLS transports. Both speak TLS 1.3 only, over `wss://`, and write the device token
//! (as the upgrade request's `Authorization` header) only after the TLS handshake has completed,
//! which is after the server's certificate has been accepted and its handshake signature
//! checked. [`PinnedTls::pair`] exchanges a pairing code for that token over the same pinned
//! connection, with the same rule for the code.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, OtherError,
    SignatureScheme,
};
use rustls_platform_verifier::BuilderVerifierExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Message};

use crate::credential::Token;
use crate::error::LinkError;
use crate::spki::spki_of_certificate;
use crate::transport::{Duplex, Transport};

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// The most of a `/pair` response that is read; the computer's answer is a few hundred bytes.
const MAX_PAIR_RESPONSE_BYTES: usize = 64 * 1024;
/// The most of a refusal's text kept in [`LinkError::PairingRefused`].
const MAX_REFUSAL_CHARS: usize = 200;

/// The SHA-256 of a server's `SubjectPublicKeyInfo`: what a pairing pins. Renewing the
/// certificate (new validity, new names) keeps the pin as long as the key is kept.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SpkiPin([u8; 32]);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a pin is 64 hexadecimal characters (a SHA-256), optionally separated by colons or spaces")]
pub struct PinError;

impl SpkiPin {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        SpkiPin(bytes)
    }

    /// The pin of a DER `SubjectPublicKeyInfo`.
    pub fn of_spki(spki: &[u8]) -> Self {
        let digest = Sha256::digest(spki);
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&digest);
        SpkiPin(bytes)
    }

    /// Reads a pin as written for a person: hexadecimal in either case, with colons, dashes or
    /// whitespace between bytes allowed. Any other length or alphabet is refused.
    pub fn parse(text: &str) -> Result<Self, PinError> {
        let digits: Vec<u8> = text
            .bytes()
            .filter(|byte| !matches!(byte, b':' | b'-' | b' ' | b'\t' | b'\r' | b'\n'))
            .collect();
        if digits.len() != 64 {
            return Err(PinError);
        }
        let mut bytes = [0u8; 32];
        for (slot, &[high, low]) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
            let high = hex_value(high).ok_or(PinError)?;
            let low = hex_value(low).ok_or(PinError)?;
            *slot = (high << 4) | low;
        }
        Ok(SpkiPin(bytes))
    }

    /// Lowercase hexadecimal, the form a pairing carries.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Whether `certificate` (DER) carries the pinned key.
    pub fn matches_certificate(&self, certificate: &[u8]) -> bool {
        spki_of_certificate(certificate).is_some_and(|spki| SpkiPin::of_spki(spki) == *self)
    }
}

impl fmt::Debug for SpkiPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SpkiPin({})", self.to_hex())
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Whether `host` is a name under `ts.net` (the names `tailscale serve` gets publicly trusted
/// certificates for): at least one valid label before `.ts.net`.
pub fn is_tailnet_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let Some(prefix) = host.strip_suffix(".ts.net") else {
        return false;
    };
    !prefix.is_empty()
        && prefix.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

#[derive(Debug)]
struct PinMismatch;

impl fmt::Display for PinMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the server's key is not the pinned key")
    }
}

impl std::error::Error for PinMismatch {}

/// The server's handshake signature did not verify under the key in the pinned certificate:
/// whatever the reason (a wrong key, or a key of another type than the certificate's).
#[derive(Debug)]
struct BadHandshakeSignature;

impl fmt::Display for BadHandshakeSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the handshake signature is not valid for the pinned key")
    }
}

impl std::error::Error for BadHandshakeSignature {}

/// Accepts the end-entity certificate only when the SHA-256 of its SPKI is the pin, ignoring the
/// chain, the host name and the validity dates (a self-signed listener cannot satisfy them), and
/// verifies the TLS 1.3 handshake signature, so holding the certificate without its private key
/// gets nowhere.
#[derive(Debug)]
struct PinVerifier {
    pin: SpkiPin,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if self.pin.matches_certificate(end_entity.as_ref()) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::InvalidCertificate(CertificateError::Other(
                OtherError(Arc::new(PinMismatch)),
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("TLS 1.2 is not accepted".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        // Every failure is the same to the caller: the server cannot sign with the pinned key.
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms).map_err(|_| {
            TlsError::InvalidCertificate(CertificateError::Other(OtherError(Arc::new(
                BadHandshakeSignature,
            ))))
        })
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

// This crate selects ring on purpose; rustls deprecates it only for lacking post-quantum suites.
#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub(crate) fn pinned_config(pin: SpkiPin) -> Result<ClientConfig, LinkError> {
    let provider = provider();
    let verifier = Arc::new(PinVerifier {
        pin,
        algorithms: provider.signature_verification_algorithms,
    });
    Ok(ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| LinkError::Tls(error.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}

fn system_config() -> Result<ClientConfig, LinkError> {
    Ok(ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| LinkError::Tls(error.to_string()))?
        .with_platform_verifier()
        .map_err(|error| LinkError::Tls(error.to_string()))?
        .with_no_client_auth())
}

/// Where to connect: a `wss://` address, split once.
#[derive(Debug, Clone)]
pub(crate) struct Endpoint {
    pub(crate) url: String,
    host: String,
    port: u16,
}

impl Endpoint {
    pub(crate) fn parse(url: &str) -> Result<Self, LinkError> {
        let request = url
            .into_client_request()
            .map_err(|error| LinkError::InvalidUrl(error.to_string()))?;
        let uri = request.uri();
        if uri.scheme_str() != Some("wss") {
            return Err(LinkError::InvalidUrl(
                "only wss:// addresses are used".into(),
            ));
        }
        let host = uri
            .host()
            .ok_or_else(|| LinkError::InvalidUrl("the address has no host".into()))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        Ok(Endpoint {
            url: url.to_string(),
            host,
            port: uri.port_u16().unwrap_or(443),
        })
    }

    /// `host:port` as an HTTP `Host` header names it, with an IPv6 address in brackets.
    fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// Maps a failed TLS connect to the reason, using the error rustls wrapped.
fn tls_error(error: &std::io::Error) -> LinkError {
    match error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<TlsError>())
    {
        Some(TlsError::InvalidCertificate(CertificateError::Other(other)))
            if other.0.downcast_ref::<PinMismatch>().is_some() =>
        {
            LinkError::PinMismatch
        }
        Some(TlsError::InvalidCertificate(CertificateError::Other(other)))
            if other.0.downcast_ref::<BadHandshakeSignature>().is_some() =>
        {
            LinkError::HandshakeSignature
        }
        Some(TlsError::InvalidCertificate(CertificateError::BadSignature)) => {
            LinkError::HandshakeSignature
        }
        Some(other) => LinkError::Tls(other.to_string()),
        None => LinkError::Io(error.to_string()),
    }
}

pub(crate) fn ws_error(error: tungstenite::Error) -> LinkError {
    match error {
        tungstenite::Error::Http(response) => match response.status().as_u16() {
            401 | 403 => LinkError::Unauthorized,
            // Worth another try: the server timed out waiting, or asked to slow down.
            408 | 429 => LinkError::WebSocket(format!("HTTP {}", response.status())),
            // The request itself was refused (421 misdirected, 404, 400 ...): repeating it
            // cannot change the answer.
            status @ 400..=499 => LinkError::Refused(status),
            _ => LinkError::WebSocket(format!("HTTP {}", response.status())),
        },
        tungstenite::Error::Io(error) => LinkError::Io(error.to_string()),
        other => LinkError::WebSocket(other.to_string()),
    }
}

/// A TCP connection to `endpoint` with a completed TLS handshake under `config`. Nothing but
/// the TLS ClientHello has been written when this returns an error.
pub(crate) async fn tls_connect(
    config: &Arc<ClientConfig>,
    endpoint: &Endpoint,
) -> Result<TlsStream<TcpStream>, LinkError> {
    let name = ServerName::try_from(endpoint.host.clone())
        .map_err(|_| LinkError::InvalidUrl("the address's host is not a valid name".into()))?;
    let tcp = TcpStream::connect((endpoint.host.as_str(), endpoint.port))
        .await
        .map_err(|error| LinkError::Io(error.to_string()))?;
    TlsConnector::from(Arc::clone(config))
        .connect(name, tcp)
        .await
        .map_err(|error| tls_error(&error))
}

async fn open(
    config: &Arc<ClientConfig>,
    endpoint: &Endpoint,
    token: &Token,
) -> Result<Box<dyn Duplex>, LinkError> {
    let tls = tls_connect(config, endpoint).await?;

    let mut request = endpoint
        .url
        .as_str()
        .into_client_request()
        .map_err(|error| LinkError::InvalidUrl(error.to_string()))?;
    let mut authorization = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
        .map_err(|_| LinkError::Protocol("the device token is not a valid header value".into()))?;
    authorization.set_sensitive(true);
    request.headers_mut().insert("Authorization", authorization);
    let websocket = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (socket, _) = tokio_tungstenite::client_async_with_config(request, tls, Some(websocket))
        .await
        .map_err(ws_error)?;
    Ok(Box::new(WsDuplex { socket }))
}

async fn connect_within_limit(
    config: &Arc<ClientConfig>,
    endpoint: &Endpoint,
    token: &Token,
) -> Result<Box<dyn Duplex>, LinkError> {
    tokio::time::timeout(CONNECT_TIMEOUT, open(config, endpoint, token))
        .await
        .map_err(|_| LinkError::Timeout)?
}

struct WsDuplex<S> {
    socket: WebSocketStream<S>,
}

impl<S> Duplex for WsDuplex<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    fn send(&mut self, frame: String) -> BoxFuture<'_, Result<(), LinkError>> {
        Box::pin(async move {
            self.socket
                .send(Message::Text(frame.into()))
                .await
                .map_err(ws_error)
        })
    }

    fn recv(&mut self) -> BoxFuture<'_, Result<Option<String>, LinkError>> {
        Box::pin(async move {
            loop {
                match self.socket.next().await {
                    None | Some(Ok(Message::Close(_))) => return Ok(None),
                    Some(Err(error)) => return Err(ws_error(error)),
                    Some(Ok(Message::Text(text))) => return Ok(Some(text.as_str().to_string())),
                    Some(Ok(Message::Binary(_))) => {
                        return Err(LinkError::Protocol("unexpected binary frame".into()));
                    }
                    Some(Ok(_)) => {}
                }
            }
        })
    }
}

/// What a successful pairing gives the phone: its device id on the computer and its token. The
/// token's `Debug` is redacted, so this can be logged.
#[derive(Debug, Clone)]
pub struct Paired {
    pub device_id: String,
    pub token: Token,
}

/// `POST /pair` with `code` and `name` over a verified TLS connection, and the answer.
async fn post_pair(
    config: &Arc<ClientConfig>,
    endpoint: &Endpoint,
    code: &str,
    name: &str,
) -> Result<Paired, LinkError> {
    let mut tls = tls_connect(config, endpoint).await?;
    let body = serde_json::json!({"code": code, "name": name}).to_string();
    let request = format!(
        "POST /pair HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        endpoint.authority(),
        body.len()
    );
    tls.write_all(request.as_bytes())
        .await
        .map_err(|error| LinkError::Io(error.to_string()))?;
    tls.flush()
        .await
        .map_err(|error| LinkError::Io(error.to_string()))?;
    let (status, body) = read_response(&mut tls).await?;
    pair_outcome(status, &body)
}

/// What a `/pair` answer means: the token on 200, [`LinkError::PairingRefused`] on 403 (the
/// code), [`LinkError::Refused`] on another 4xx that asking again will not change, a retryable
/// [`LinkError::Io`] on 408 or 429, and a protocol error otherwise.
fn pair_outcome(status: u16, body: &[u8]) -> Result<Paired, LinkError> {
    match status {
        200 => {
            let value: Value = serde_json::from_slice(body)
                .map_err(|_| LinkError::Protocol("the pairing answer is not JSON".into()))?;
            let field = |name: &str| {
                value
                    .get(name)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| LinkError::Protocol(format!("the pairing answer has no {name}")))
            };
            Ok(Paired {
                device_id: field("device_id")?,
                token: Token::new(field("token")?),
            })
        }
        403 => Err(LinkError::PairingRefused(
            String::from_utf8_lossy(body)
                .trim()
                .chars()
                .take(MAX_REFUSAL_CHARS)
                .collect(),
        )),
        // Worth another try: the server timed out waiting, or asked to slow down.
        408 | 429 => Err(LinkError::Io(format!(
            "the computer answered the pairing with HTTP {status}; try again"
        ))),
        // 421 misdirected, 404, 400 ...: repeating the request cannot change the answer.
        400..=499 => Err(LinkError::Refused(status)),
        other => Err(LinkError::Protocol(format!(
            "the computer answered the pairing with HTTP {other}"
        ))),
    }
}

/// The status and body of one HTTP/1.1 response: a `Content-Length` body, a chunked one, or one
/// that ends when the server closes the connection. At most [`MAX_PAIR_RESPONSE_BYTES`].
async fn read_response<S>(stream: &mut S) -> Result<(u16, Vec<u8>), LinkError>
where
    S: AsyncRead + Unpin,
{
    let too_large = || LinkError::Protocol("the pairing answer is too large".into());
    let malformed = || LinkError::Protocol("the pairing answer is not HTTP/1.1".into());
    let mut buffer = Vec::new();
    let mut closed = false;
    let header_end = loop {
        if let Some(at) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
        if closed {
            return Err(LinkError::Closed);
        }
        if buffer.len() > MAX_PAIR_RESPONSE_BYTES {
            return Err(too_large());
        }
        closed = read_more(stream, &mut buffer).await?;
    };
    let head = std::str::from_utf8(&buffer[..header_end]).map_err(|_| malformed())?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    if !status_line.starts_with("HTTP/1.") {
        return Err(malformed());
    }
    let status: u16 = status_line
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(malformed)?;
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse::<usize>().map_err(|_| malformed())?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.to_ascii_lowercase().contains("chunked");
        }
    }
    let mut body = buffer.split_off(header_end);
    if let Some(length) = length.filter(|_| !chunked) {
        if length > MAX_PAIR_RESPONSE_BYTES {
            return Err(too_large());
        }
        while body.len() < length {
            if closed {
                return Err(LinkError::Closed);
            }
            closed = read_more(stream, &mut body).await?;
        }
        body.truncate(length);
        return Ok((status, body));
    }
    while !closed && !(chunked && chunked_complete(&body)) {
        if body.len() > MAX_PAIR_RESPONSE_BYTES {
            return Err(too_large());
        }
        closed = read_more(stream, &mut body).await?;
    }
    if chunked {
        body = decode_chunked(&body).ok_or_else(malformed)?;
    }
    Ok((status, body))
}

/// Reads what is available onto `buffer`; `true` once the server has closed the connection. A
/// TLS connection closed without `close_notify` counts as closed: the length checks above, not
/// the close, decide whether the answer is whole.
async fn read_more<S>(stream: &mut S, buffer: &mut Vec<u8>) -> Result<bool, LinkError>
where
    S: AsyncRead + Unpin,
{
    let mut chunk = [0u8; 4096];
    match stream.read(&mut chunk).await {
        Ok(0) => Ok(true),
        Ok(read) => {
            buffer.extend_from_slice(&chunk[..read]);
            Ok(false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(true),
        Err(error) => Err(LinkError::Io(error.to_string())),
    }
}

/// Whether a chunked body has reached its last (empty) chunk. A complete body ends in CRLF, so
/// the body is decoded only then, not after every read.
fn chunked_complete(body: &[u8]) -> bool {
    body.ends_with(b"\r\n") && decode_chunked(body).is_some()
}

/// A chunked body's content, or `None` while it is incomplete or malformed. Chunk extensions
/// and trailers are skipped.
fn decode_chunked(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = body.windows(2).position(|window| window == b"\r\n")?;
        let size_text = std::str::from_utf8(&body[..line_end]).ok()?;
        let size_text = size_text.split(';').next()?.trim();
        let size = usize::from_str_radix(size_text, 16).ok()?;
        body = &body[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        let end = size.checked_add(2)?;
        if body.get(size..end)? != b"\r\n" {
            return None;
        }
        out.extend_from_slice(&body[..size]);
        body = &body[end..];
    }
}

/// TLS 1.3 to a computer whose key was pinned when the device paired.
pub struct PinnedTls {
    endpoint: Endpoint,
    config: Arc<ClientConfig>,
}

impl PinnedTls {
    /// `url` is the computer's `wss://` address.
    pub fn new(url: &str, pin: SpkiPin) -> Result<Self, LinkError> {
        Ok(PinnedTls {
            endpoint: Endpoint::parse(url)?,
            config: Arc::new(pinned_config(pin)?),
        })
    }

    /// Pairs with the computer: `POST /pair` to `https://<host>:<port>/pair` (the host and port
    /// of the `wss://` address) with the one-time `code` and this device's `name`, and returns
    /// the device token the computer issued. The code is written only after the TLS handshake
    /// has verified the pinned key, the same rule as the token on [`Transport::connect`].
    ///
    /// A refused code is [`LinkError::PairingRefused`]; another 4xx that asking again will not
    /// change is [`LinkError::Refused`]; a server without the pinned key is
    /// [`LinkError::PinMismatch`].
    pub async fn pair(&self, code: &str, name: &str) -> Result<Paired, LinkError> {
        tokio::time::timeout(
            CONNECT_TIMEOUT,
            post_pair(&self.config, &self.endpoint, code, name),
        )
        .await
        .map_err(|_| LinkError::Timeout)?
    }
}

impl Transport for PinnedTls {
    fn connect<'a>(
        &'a self,
        token: &'a Token,
    ) -> BoxFuture<'a, Result<Box<dyn Duplex>, LinkError>> {
        Box::pin(connect_within_limit(&self.config, &self.endpoint, token))
    }
}

/// TLS 1.3 verified by the platform's certificate verifier, for a publicly trusted certificate
/// (the one `tailscale serve` obtains). Only `*.ts.net` names are accepted.
///
/// On Android, `rustls-platform-verifier` must be initialised through JNI (with the application
/// context) before the first connect; until it is, the verifier panics during the handshake. See
/// the crate's Android section.
pub struct SystemTls {
    endpoint: Endpoint,
}

impl SystemTls {
    pub fn new(url: &str) -> Result<Self, LinkError> {
        let endpoint = Endpoint::parse(url)?;
        if !is_tailnet_host(&endpoint.host) {
            return Err(LinkError::InvalidUrl(
                "system trust is only used for *.ts.net names".into(),
            ));
        }
        Ok(SystemTls { endpoint })
    }
}

impl Transport for SystemTls {
    fn connect<'a>(
        &'a self,
        token: &'a Token,
    ) -> BoxFuture<'a, Result<Box<dyn Duplex>, LinkError>> {
        Box::pin(async move {
            let config = Arc::new(system_config()?);
            connect_within_limit(&config, &self.endpoint, token).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_normalise_and_refuse_other_shapes() {
        let hex = "ab".repeat(32);
        let pin = SpkiPin::parse(&hex).unwrap();
        assert_eq!(pin.to_hex(), hex);
        let spaced = hex
            .as_bytes()
            .chunks(2)
            .map(|pair| std::str::from_utf8(pair).unwrap().to_ascii_uppercase())
            .collect::<Vec<_>>()
            .join(":");
        assert_eq!(SpkiPin::parse(&spaced).unwrap(), pin);
        let too_long = format!("{hex}00");
        let not_hex = format!("{}zz", &hex[..62]);
        for bad in [
            "",
            &hex[..62],
            too_long.as_str(),
            not_hex.as_str(),
            "not a pin",
        ] {
            assert_eq!(SpkiPin::parse(bad), Err(PinError), "{bad:?}");
        }
    }

    #[test]
    fn only_wss_addresses_are_used() {
        assert!(Endpoint::parse("wss://192.168.1.5:9443/rpc").is_ok());
        assert!(Endpoint::parse("wss://[::1]:9443/rpc").is_ok());
        for url in [
            "ws://192.168.1.5:9443/rpc",
            "https://example.com",
            "nonsense",
        ] {
            assert!(
                matches!(Endpoint::parse(url), Err(LinkError::InvalidUrl(_))),
                "{url}"
            );
        }
    }

    async fn response(bytes: &[u8]) -> Result<(u16, Vec<u8>), LinkError> {
        let mut reader = bytes;
        read_response(&mut reader).await
    }

    #[tokio::test]
    async fn pairing_answers_are_read_by_length_chunks_or_close() {
        let (status, body) =
            response(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello and more")
                .await
                .unwrap();
        assert_eq!((status, body.as_slice()), (200, b"hello".as_slice()));
        let (status, body) = response(
            b"HTTP/1.1 403 Forbidden\r\nTransfer-Encoding: chunked\r\n\r\n3;x=y\r\nabc\r\n2\r\nde\r\n0\r\n\r\n",
        )
        .await
        .unwrap();
        assert_eq!((status, body.as_slice()), (403, b"abcde".as_slice()));
        let (status, body) = response(b"HTTP/1.0 403 Forbidden\r\n\r\nno length")
            .await
            .unwrap();
        assert_eq!((status, body.as_slice()), (403, b"no length".as_slice()));
    }

    #[tokio::test]
    async fn short_or_strange_pairing_answers_are_refused() {
        assert!(matches!(
            response(b"HTTP/1.1 200 OK\r\ncontent-length: 9\r\n\r\nshort").await,
            Err(LinkError::Closed)
        ));
        assert!(matches!(
            response(b"HTTP/1.1 200 OK\r\n").await,
            Err(LinkError::Closed)
        ));
        assert!(matches!(
            response(b"SSH-2.0-OpenSSH\r\n\r\n").await,
            Err(LinkError::Protocol(_))
        ));
        assert!(matches!(
            response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n").await,
            Err(LinkError::Protocol(_))
        ));
        let huge = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n",
            MAX_PAIR_RESPONSE_BYTES + 1
        );
        assert!(matches!(
            response(huge.as_bytes()).await,
            Err(LinkError::Protocol(_))
        ));
    }

    #[test]
    fn pairing_statuses_map_to_their_reasons() {
        let paired = pair_outcome(200, br#"{"device_id": "d1", "token": "t1"}"#).unwrap();
        assert_eq!(paired.device_id, "d1");
        assert_eq!(paired.token.expose(), "t1");
        assert!(matches!(
            pair_outcome(200, br#"{"device_id": "d1"}"#),
            Err(LinkError::Protocol(_))
        ));
        assert!(matches!(
            pair_outcome(403, b"the code is wrong or has expired"),
            Err(LinkError::PairingRefused(reason)) if reason == "the code is wrong or has expired"
        ));
        for status in [400, 404, 421] {
            let refused = pair_outcome(status, b"");
            assert!(
                matches!(refused, Err(LinkError::Refused(code)) if code == status),
                "{status}"
            );
        }
        for status in [408, 429] {
            let error = pair_outcome(status, b"").unwrap_err();
            assert!(error.is_retryable(), "{status}: {error:?}");
        }
        assert!(matches!(
            pair_outcome(500, b""),
            Err(LinkError::Protocol(_))
        ));
    }

    #[test]
    fn a_chunked_body_is_complete_only_at_its_final_crlf() {
        assert!(!chunked_complete(b"3\r\nabc\r\n"));
        assert!(!chunked_complete(b"3\r\nabc\r\n0"));
        assert!(chunked_complete(b"3\r\nabc\r\n0\r\n\r\n"));
    }

    #[test]
    fn authorities_bracket_ipv6_hosts() {
        let v4 = Endpoint::parse("wss://192.168.1.5:9443/rpc").unwrap();
        assert_eq!(v4.authority(), "192.168.1.5:9443");
        let v6 = Endpoint::parse("wss://[::1]:9443/rpc").unwrap();
        assert_eq!(v6.authority(), "[::1]:9443");
    }

    #[test]
    fn tailnet_hosts() {
        for host in ["pc.tail1234.ts.net", "PC.Tail1234.TS.NET", "a.ts.net"] {
            assert!(is_tailnet_host(host), "{host}");
        }
        for host in [
            "ts.net",
            ".ts.net",
            "evil-ts.net",
            "example.com",
            "localhost",
            "10.0.0.1",
            "a..ts.net",
            "-a.ts.net",
            "pc.ts.net.evil.com",
        ] {
            assert!(!is_tailnet_host(host), "{host}");
        }
    }

    #[test]
    fn system_trust_refuses_other_hosts() {
        assert!(SystemTls::new("wss://pc.tail1234.ts.net").is_ok());
        for url in [
            "wss://example.com",
            "wss://127.0.0.1:9443",
            "wss://localhost",
        ] {
            assert!(
                matches!(SystemTls::new(url), Err(LinkError::InvalidUrl(_))),
                "{url}"
            );
        }
    }

    #[test]
    fn http_refusals_are_retryable_only_when_waiting_helps() {
        let refused = |status: u16| {
            let response = tungstenite::http::Response::builder()
                .status(status)
                .body(None)
                .expect("response");
            ws_error(tungstenite::Error::Http(Box::new(response)))
        };
        assert!(matches!(refused(401), LinkError::Unauthorized));
        assert!(matches!(refused(403), LinkError::Unauthorized));
        for status in [400, 404, 421, 426] {
            let error = refused(status);
            assert!(
                matches!(error, LinkError::Refused(code) if code == status),
                "{error:?}"
            );
            assert!(!error.is_retryable(), "{status}");
        }
        for status in [408, 429, 500, 503] {
            assert!(refused(status).is_retryable(), "{status}");
        }
    }
}
