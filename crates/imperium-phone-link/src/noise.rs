//! The Noise transport: TLS as for [`PinnedTls`](crate::PinnedTls), a WebSocket on `/noise`, and
//! inside its binary frames a Noise session with the computer's static key. The phone's private
//! key is what the credential store holds as this computer's [`Token`].

use std::sync::Arc;

use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use imperium_remote_proto::keys::{KEY_LEN, NoiseKeypair, NoisePublicKey, PairingSecret};
use imperium_remote_proto::limits::{MAX_LARGE_REASSEMBLED, MAX_NOISE_MESSAGE};
use imperium_remote_proto::noise::{Channel, Initiator, Mode};
use rustls::ClientConfig;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::credential::Token;
use crate::error::LinkError;
use crate::tls::{
    CONNECT_TIMEOUT, Endpoint, Paired, SpkiPin, pinned_config, tls_connect, ws_error,
};
use crate::transport::{Duplex, Transport};

/// The close code of a key or pairing secret the computer does not accept.
const UNPAIRED: u16 = 4401;

/// A computer paired by its Noise key, over TLS pinned to its certificate's key.
pub struct NoiseTransport {
    endpoint: Endpoint,
    config: Arc<ClientConfig>,
    daemon: [u8; KEY_LEN],
}

impl NoiseTransport {
    /// `url` is the computer's `wss://` address (with `/rpc` or `/noise`), `daemon` its Noise
    /// public key as the pairing link gave it.
    pub fn new(url: &str, pin: SpkiPin, daemon: [u8; KEY_LEN]) -> Result<Self, LinkError> {
        let base = url.strip_suffix("/rpc").unwrap_or(url);
        let base = base.strip_suffix("/noise").unwrap_or(base);
        Ok(NoiseTransport {
            endpoint: Endpoint::parse(&format!("{base}/noise"))?,
            config: Arc::new(pinned_config(pin)?),
            daemon,
        })
    }

    /// Pairs with the computer under the link's `secret`, as this device's `name`. The returned
    /// token is the private key made here.
    pub async fn pair(&self, secret: &[u8; KEY_LEN], name: &str) -> Result<Paired, LinkError> {
        tokio::time::timeout(CONNECT_TIMEOUT, async {
            let socket = self.socket().await?;
            Ok(pair_over(socket, &self.daemon, secret, name, None).await?.0)
        })
        .await
        .map_err(|_| LinkError::Timeout)?
    }

    /// [`NoiseTransport::pair`], also giving the computer this phone's relay public key (hex).
    /// The second value is the relay ticket, when the computer can be reached through the relay.
    pub async fn pair_with_relay_key(
        &self,
        secret: &[u8; KEY_LEN],
        name: &str,
        relay_key: &str,
    ) -> Result<(Paired, Option<String>), LinkError> {
        tokio::time::timeout(CONNECT_TIMEOUT, async {
            let socket = self.socket().await?;
            pair_over(socket, &self.daemon, secret, name, Some(relay_key)).await
        })
        .await
        .map_err(|_| LinkError::Timeout)?
    }

    async fn socket(
        &self,
    ) -> Result<WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>, LinkError>
    {
        let tls = tls_connect(&self.config, &self.endpoint).await?;
        let request = self
            .endpoint
            .url
            .as_str()
            .into_client_request()
            .map_err(|error| LinkError::InvalidUrl(error.to_string()))?;
        let websocket = WebSocketConfig::default()
            .max_message_size(Some(MAX_NOISE_MESSAGE))
            .max_frame_size(Some(MAX_NOISE_MESSAGE));
        let (socket, _) =
            tokio_tungstenite::client_async_with_config(request, tls, Some(websocket))
                .await
                .map_err(ws_error)?;
        Ok(socket)
    }
}

impl Transport for NoiseTransport {
    fn connect<'a>(
        &'a self,
        token: &'a Token,
    ) -> BoxFuture<'a, Result<Box<dyn Duplex>, LinkError>> {
        Box::pin(async move {
            let key = keypair(token)?;
            tokio::time::timeout(CONNECT_TIMEOUT, async {
                let mut socket = self.socket().await?;
                let channel = handshake(&mut socket, Mode::Bound, &key, &self.daemon)
                    .await?
                    .ok_or(LinkError::Unauthorized)?;
                Ok(Box::new(NoiseDuplex { socket, channel }) as Box<dyn Duplex>)
            })
            .await
            .map_err(|_| LinkError::Timeout)?
        })
    }
}

fn keypair(token: &Token) -> Result<NoiseKeypair, LinkError> {
    crate::pair_uri::hex_key(token.expose())
        .map(|private| NoiseKeypair::from_private(&private))
        .ok_or_else(|| LinkError::Credential("the stored key is not a Noise key".into()))
}

fn failed(error: impl std::fmt::Display) -> LinkError {
    LinkError::Protocol(error.to_string())
}

/// Runs the handshake; `None` when the computer refused the key or the secret.
async fn handshake<S>(
    socket: &mut WebSocketStream<S>,
    mode: Mode<'_>,
    key: &NoiseKeypair,
    daemon: &[u8; KEY_LEN],
) -> Result<Option<Channel>, LinkError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (initiator, first) =
        Initiator::start(mode, key, &NoisePublicKey(*daemon), None).map_err(failed)?;
    socket
        .send(Message::Binary(first.into()))
        .await
        .map_err(ws_error)?;
    let Some(reply) = frame(socket).await? else {
        return Ok(None);
    };
    let mut channel = initiator.finish(&reply).map_err(failed)?;
    channel.set_receive_cap(MAX_LARGE_REASSEMBLED);
    Ok(Some(channel))
}

async fn pair_over<S>(
    mut socket: WebSocketStream<S>,
    daemon: &[u8; KEY_LEN],
    secret: &[u8; KEY_LEN],
    name: &str,
    relay_key: Option<&str>,
) -> Result<(Paired, Option<String>), LinkError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let refused = || LinkError::PairingRefused("the pairing link is wrong or has expired".into());
    let key = NoiseKeypair::generate();
    let psk = PairingSecret::from_bytes(secret).derive_direct();
    let channel = handshake(&mut socket, Mode::Pairing(&psk), &key, daemon)
        .await?
        .ok_or_else(refused)?;
    let mut duplex = NoiseDuplex { socket, channel };
    let mut hello = serde_json::json!({ "name": name });
    if let Some(relay_key) = relay_key {
        hello["relay_key"] = relay_key.into();
    }
    duplex.send(hello.to_string()).await?;
    let answer = duplex.recv().await?.ok_or_else(refused)?;
    let answer = serde_json::from_str::<serde_json::Value>(&answer).unwrap_or_default();
    let device_id = answer["device_id"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| failed("the computer's answer to the pairing has no device id"))?;
    let private: String = key
        .private_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let paired = Paired {
        device_id,
        token: Token::new(private),
    };
    Ok((paired, answer["ticket"].as_str().map(str::to_string)))
}

/// The next binary frame, `None` when the computer closed as for an unpaired key.
async fn frame<S>(socket: &mut WebSocketStream<S>) -> Result<Option<Vec<u8>>, LinkError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(frame))) => return Ok(Some(frame.to_vec())),
            Some(Ok(Message::Close(Some(close)))) if u16::from(close.code) == UNPAIRED => {
                return Ok(None);
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Err(error)) => return Err(ws_error(error)),
            None | Some(Ok(_)) => return Err(LinkError::Closed),
        }
    }
}

struct NoiseDuplex<S> {
    socket: WebSocketStream<S>,
    channel: Channel,
}

impl<S> Duplex for NoiseDuplex<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    fn send(&mut self, message: String) -> BoxFuture<'_, Result<(), LinkError>> {
        Box::pin(async move {
            for part in self.channel.seal(message.as_bytes()).map_err(failed)? {
                self.socket
                    .send(Message::Binary(part.into()))
                    .await
                    .map_err(ws_error)?;
            }
            Ok(())
        })
    }

    fn recv(&mut self) -> BoxFuture<'_, Result<Option<String>, LinkError>> {
        Box::pin(async move {
            loop {
                let part = match frame(&mut self.socket).await {
                    Ok(Some(part)) => part,
                    Ok(None) => return Err(LinkError::Unauthorized),
                    Err(LinkError::Closed) => return Ok(None),
                    Err(error) => return Err(error),
                };
                if let Some(message) = self.channel.open(&part).map_err(failed)? {
                    let text = std::str::from_utf8(&message).map_err(failed)?;
                    return Ok(Some(text.to_string()));
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use imperium_remote_proto::noise::Responder;
    use tokio::io::{DuplexStream, duplex};
    use tokio_tungstenite::tungstenite::protocol::Role;
    use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;

    use super::*;

    async fn ends() -> (WebSocketStream<DuplexStream>, WebSocketStream<DuplexStream>) {
        let (near, far) = duplex(1 << 16);
        (
            WebSocketStream::from_raw_socket(near, Role::Client, None).await,
            WebSocketStream::from_raw_socket(far, Role::Server, None).await,
        )
    }

    #[tokio::test]
    async fn a_reply_over_4_mib_arrives_whole() {
        let (mut phone, mut daemon) = ends().await;
        let daemon_key = NoiseKeypair::generate();
        let public = daemon_key.public().0;
        let large = "a".repeat(6 * 1024 * 1024);
        let expected = large.clone();
        let server = tokio::spawn(async move {
            let first = frame(&mut daemon).await.unwrap().unwrap();
            let responder = Responder::read(Mode::Bound, &daemon_key, None, &first).unwrap();
            let (mut channel, reply) = responder.accept().unwrap();
            channel.set_send_cap(MAX_LARGE_REASSEMBLED);
            daemon.send(Message::Binary(reply.into())).await.unwrap();
            for part in channel.seal(large.as_bytes()).unwrap() {
                assert!(part.len() <= MAX_NOISE_MESSAGE);
                daemon.send(Message::Binary(part.into())).await.unwrap();
            }
            daemon
        });
        let key = NoiseKeypair::generate();
        let channel = handshake(&mut phone, Mode::Bound, &key, &public)
            .await
            .unwrap()
            .unwrap();
        let mut link = NoiseDuplex {
            socket: phone,
            channel,
        };
        assert_eq!(link.recv().await.unwrap(), Some(expected));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_refused_key_reads_as_unpaired() {
        let (mut phone, mut daemon) = ends().await;
        let public = NoiseKeypair::generate().public().0;
        let server = tokio::spawn(async move {
            frame(&mut daemon).await.unwrap();
            let close = CloseFrame {
                code: UNPAIRED.into(),
                reason: "not paired".into(),
            };
            daemon.send(Message::Close(Some(close))).await.unwrap();
            daemon
        });
        let key = NoiseKeypair::generate();
        let answer = handshake(&mut phone, Mode::Bound, &key, &public).await;
        assert!(matches!(answer, Ok(None)));
        server.await.unwrap();
    }
}
