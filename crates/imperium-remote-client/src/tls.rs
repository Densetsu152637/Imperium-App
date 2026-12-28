//! TLS 1.3 against the platform's roots, for the relay and the sign-in token request. On Android
//! the platform verifier must be initialised first (see `imperium-phone-link`).

use std::sync::Arc;

use imperium_phone_link::LinkError;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

#[allow(
    deprecated,
    reason = "ring's provider has no post-quantum key exchange; changing it needs another crypto backend"
)]
pub(crate) async fn connect(host: &str, port: u16) -> Result<TlsStream<TcpStream>, LinkError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let failed = |error: rustls::Error| LinkError::Tls(error.to_string());
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(failed)?
        .with_platform_verifier()
        .map_err(failed)?
        .with_no_client_auth();
    let name = ServerName::try_from(host.to_string())
        .map_err(|error| LinkError::InvalidUrl(error.to_string()))?;
    let io = |error: std::io::Error| LinkError::Io(error.to_string());
    let stream = TcpStream::connect((host, port)).await.map_err(io)?;
    TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .map_err(io)
}
