//! One phone link through the relay: an outbound WebSocket, admitted by a daemon-signed ticket,
//! carrying a Noise session with the computer.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use imperium_phone_link::{Duplex, LinkError, Token, Transport, hex_key};
use imperium_remote_proto::control::{Connect, Control, LinkMessage, RelayHost};
use imperium_remote_proto::frame::{CREDIT_WINDOW, RelayMessage};
use imperium_remote_proto::keys::{
    Addr, KEY_LEN, NoiseKeypair, NoisePublicKey, PairingSecret, RelaySigningKey,
};
use imperium_remote_proto::limits::MAX_LARGE_REASSEMBLED;
use imperium_remote_proto::noise::{Channel, Initiator, Mode};
use imperium_remote_proto::ticket::Ticket;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};

use crate::push::Push;
use crate::ticket::{decode_hex, encode_hex};

const CONNECT: Duration = Duration::from_secs(12);
/// The one text for every way the relay path fails: the relay gives no reason, so none is shown.
const REFUSED: &str = "the computer could not be reached through the relay";

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
type Socket = WebSocketStream<Box<dyn Io>>;

fn refused() -> LinkError {
    // Retryable on purpose: an untrusted relay must not be able to unpair the phone.
    LinkError::Io(REFUSED.into())
}

/// The relay's phone endpoint for `host`. Only the hosted relay gets the account key, so a
/// pairing link that names another host is refused.
pub fn relay_url(host: &str) -> Result<String, LinkError> {
    if host != imperium_config::DEFAULT_RELAY_HOST {
        return Err(LinkError::InvalidUrl("not the Imperium relay".into()));
    }
    Ok(format!("wss://{host}/v1/connect"))
}

/// Where a computer is at the relay, and the key that signs the phone's connects.
pub struct RelayRoute {
    /// From [`relay_url`]; `ws://` is accepted for loopback only (tests).
    pub url: String,
    /// The host both ends sign.
    pub host: String,
    /// The computer's address.
    pub addr: [u8; 16],
}

/// A computer reached through the relay. `connect`'s token is the phone's Noise private key.
pub struct RelayTransport {
    route: RelayRoute,
    daemon: [u8; KEY_LEN],
    account: Token,
    phone: RelaySigningKey,
    ticket: Arc<Mutex<Vec<u8>>>,
    push: Option<Arc<Push>>,
}

impl RelayTransport {
    /// `ticket` is the bound ticket; its holder may replace it when the computer sends a new one.
    pub fn new(
        route: RelayRoute,
        daemon: [u8; KEY_LEN],
        account: Token,
        phone: RelaySigningKey,
        ticket: Arc<Mutex<Vec<u8>>>,
    ) -> Self {
        RelayTransport {
            route,
            daemon,
            account,
            phone,
            ticket,
            push: None,
        }
    }

    /// Registers for push on each bound session.
    #[must_use]
    pub fn with_push(mut self, push: Arc<Push>) -> Self {
        self.push = Some(push);
        self
    }

    async fn open(&self, token: &Token) -> Result<Box<dyn Duplex>, LinkError> {
        let key = hex_key(token.expose())
            .map(|private| NoiseKeypair::from_private(&private))
            .ok_or_else(|| LinkError::Credential("the stored key is not a Noise key".into()))?;
        let ticket = self
            .ticket
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let ticket = Ticket::decode(&ticket).map_err(|_| refused())?;
        let host = RelayHost::new(self.route.host.clone()).map_err(|_| refused())?;
        let addr = Addr(self.route.addr);
        let (mut socket, challenge) = dial(&self.route.url, &self.account).await?;
        let connect = Connect::bound(&self.phone, addr, ticket, &challenge, &host);
        admit(&mut socket, connect).await?;
        let mut asked = register_push(&mut socket, self.push.as_ref()).await?;
        let mut credit = 0;
        let channel = handshake(
            &mut socket,
            Mode::Bound,
            &key,
            &self.daemon,
            &addr,
            &mut credit,
            &mut asked,
        )
        .await?;
        Ok(Box::new(RelayDuplex {
            socket,
            channel,
            owed: 0,
            ready: VecDeque::new(),
            credit,
            asked,
        }))
    }
}

impl Transport for RelayTransport {
    fn connect<'a>(
        &'a self,
        token: &'a Token,
    ) -> BoxFuture<'a, Result<Box<dyn Duplex>, LinkError>> {
        Box::pin(async move {
            tokio::time::timeout(CONNECT, self.open(token))
                .await
                .map_err(|_| refused())?
        })
    }
}

/// What a pairing through the relay gives the phone to keep.
pub struct RelayPaired {
    pub device_id: String,
    /// The phone's Noise private key.
    pub token: Token,
    /// The first bound ticket.
    pub ticket: Vec<u8>,
}

/// Pairs through the relay with the pairing link's `secret` and pairing `ticket`. `phone` is a
/// fresh relay key for this computer only.
pub async fn pair_through_relay(
    route: &RelayRoute,
    daemon: &[u8; KEY_LEN],
    secret: &[u8; KEY_LEN],
    ticket: &[u8],
    account: &Token,
    phone: &RelaySigningKey,
    name: &str,
) -> Result<RelayPaired, LinkError> {
    let pairing = async {
        let ticket = Ticket::decode(ticket).map_err(|_| refused())?;
        let addr = Addr(route.addr);
        let (psk, proof) = PairingSecret::from_bytes(secret).derive(&addr);
        let (mut socket, _) = dial(&route.url, account).await?;
        admit(&mut socket, Connect::pairing(addr, ticket, proof)).await?;
        let key = NoiseKeypair::generate();
        let mut credit = 0;
        let channel = handshake(
            &mut socket,
            Mode::Pairing(&psk),
            &key,
            daemon,
            &addr,
            &mut credit,
            &mut None,
        )
        .await?;
        let mut duplex = RelayDuplex {
            socket,
            channel,
            owed: 0,
            ready: VecDeque::new(),
            credit,
            asked: None,
        };
        let hello = serde_json::json!({
            "name": name,
            "relay_key": encode_hex(&phone.public().to_bytes()),
        });
        duplex.send(hello.to_string()).await?;
        let answer = duplex.recv().await?.ok_or_else(refused)?;
        let answer: serde_json::Value = serde_json::from_str(&answer).map_err(|_| refused())?;
        let device_id = answer["device_id"]
            .as_str()
            .ok_or_else(refused)?
            .to_string();
        let ticket = answer["ticket"]
            .as_str()
            .and_then(decode_hex)
            .ok_or_else(refused)?;
        Ok(RelayPaired {
            device_id,
            token: Token::new(encode_hex(&*key.private_bytes())),
            ticket,
        })
    };
    tokio::time::timeout(CONNECT, pairing)
        .await
        .map_err(|_| refused())?
}

/// Opens the WebSocket with the account key and returns the relay's challenge.
async fn dial(url: &str, account: &Token) -> Result<(Socket, [u8; 32]), LinkError> {
    let mut request = url.into_client_request().map_err(|_| refused())?;
    let mut bearer =
        HeaderValue::from_str(&format!("Bearer {}", account.expose())).map_err(|_| refused())?;
    bearer.set_sensitive(true);
    request.headers_mut().insert(header::AUTHORIZATION, bearer);
    let uri = request.uri();
    let secure = uri.scheme_str() == Some("wss");
    let host = uri.host().ok_or_else(refused)?.to_string();
    let port = uri.port_u16().unwrap_or(443);
    let stream: Box<dyn Io> = if secure {
        Box::new(crate::tls::connect(&host, port).await?)
    } else if host == "127.0.0.1" {
        let stream = tokio::net::TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|_| refused())?;
        Box::new(stream)
    } else {
        return Err(refused());
    };
    let (mut socket, _) = tokio_tungstenite::client_async(request, stream)
        .await
        .map_err(|_| refused())?;
    match control(&mut socket).await? {
        Control::Challenge(challenge) => Ok((socket, challenge)),
        _ => Err(refused()),
    }
}

async fn admit(socket: &mut Socket, connect: Connect) -> Result<(), LinkError> {
    send(socket, Control::Connect(connect).encode()).await?;
    match control(socket).await? {
        Control::Accepted => Ok(()),
        _ => Err(refused()),
    }
}

async fn control(socket: &mut Socket) -> Result<Control, LinkError> {
    let bytes = binary(socket).await?.ok_or_else(refused)?;
    match LinkMessage::decode(&bytes) {
        Ok(LinkMessage::Control(control)) => Ok(*control),
        _ => Err(refused()),
    }
}

/// Sends what push asks of the relay; `Some` while the relay still owes the handle.
async fn register_push(
    socket: &mut Socket,
    push: Option<&Arc<Push>>,
) -> Result<Option<Arc<Push>>, LinkError> {
    let Some(push) = push else {
        return Ok(None);
    };
    let Some(request) = push.relay_request() else {
        return Ok(None);
    };
    let registering = matches!(request, Control::PushRegister { .. });
    send(socket, request.encode()).await?;
    if registering {
        return Ok(Some(Arc::clone(push)));
    }
    push.unregistered();
    Ok(None)
}

async fn handshake(
    socket: &mut Socket,
    mode: Mode<'_>,
    key: &NoiseKeypair,
    daemon: &[u8; KEY_LEN],
    addr: &Addr,
    credit: &mut u64,
    asked: &mut Option<Arc<Push>>,
) -> Result<Channel, LinkError> {
    let (initiator, first) =
        Initiator::start(mode, key, &NoisePublicKey(*daemon), Some(addr)).map_err(|_| refused())?;
    // Grant first, then wait for the computer's grant: the relay closes a peer that sends
    // without credit.
    grant(socket, CREDIT_WINDOW as usize).await;
    socket.flush().await.map_err(|_| refused())?;
    while (*credit as usize) < first.len() {
        match next_frame(socket, asked).await? {
            Some(Incoming::Credit(bytes)) => *credit += u64::from(bytes),
            _ => return Err(refused()),
        }
    }
    *credit -= first.len() as u64;
    send_data(socket, first).await?;
    let reply = loop {
        match next_frame(socket, asked).await? {
            Some(Incoming::Credit(bytes)) => *credit += u64::from(bytes),
            Some(Incoming::Data(message)) => break message,
            None => return Err(refused()),
        }
    };
    grant(socket, reply.len()).await;
    let mut channel = initiator.finish(&reply).map_err(|_| refused())?;
    channel.set_receive_cap(MAX_LARGE_REASSEMBLED);
    Ok(channel)
}

async fn send(socket: &mut Socket, bytes: Vec<u8>) -> Result<(), LinkError> {
    socket
        .send(Message::Binary(bytes.into()))
        .await
        .map_err(|_| refused())
}

async fn send_data(socket: &mut Socket, message: Vec<u8>) -> Result<(), LinkError> {
    // The relay rewrites a phone's peer id, so it is always 0 here.
    let data = RelayMessage::Data {
        peer_id: 0,
        message,
    };
    send(socket, data.encode().map_err(|_| refused())?).await
}

/// The next binary message, `None` when the link closed. Safe to cancel.
async fn binary(socket: &mut Socket) -> Result<Option<Vec<u8>>, LinkError> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(bytes))) => return Ok(Some(bytes.to_vec())),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            None | Some(Ok(Message::Close(_))) => return Ok(None),
            Some(_) => return Err(refused()),
        }
    }
}

/// What the computer sent that the connection acts on.
enum Incoming {
    Data(Vec<u8>),
    Credit(u32),
}

/// The next Noise message or grant of the computer, `None` when the link closed. Safe to cancel.
/// A push handle is taken only while one is `asked` for, once; it never reaches the channel.
async fn next_frame(
    socket: &mut Socket,
    asked: &mut Option<Arc<Push>>,
) -> Result<Option<Incoming>, LinkError> {
    loop {
        let Some(bytes) = binary(socket).await? else {
            return Ok(None);
        };
        match RelayMessage::decode(&bytes) {
            Ok(RelayMessage::Data { message, .. }) => return Ok(Some(Incoming::Data(message))),
            Ok(RelayMessage::Credit { bytes, .. }) => return Ok(Some(Incoming::Credit(bytes))),
            Ok(RelayMessage::Close { .. }) => return Ok(None),
            Ok(RelayMessage::Ping { .. }) => {}
            _ => match LinkMessage::decode(&bytes) {
                Ok(LinkMessage::Control(control)) => match *control {
                    Control::PushRegistered { handle } => {
                        if let Some(push) = asked.take() {
                            push.registered(handle);
                        }
                    }
                    _ => return Err(refused()),
                },
                _ => return Err(refused()),
            },
        }
    }
}

/// Queues the credit for `bytes` the computer sent. A lost grant shows as a lost link.
async fn grant(socket: &mut Socket, bytes: usize) {
    if let Ok(bytes) = u32::try_from(bytes)
        && let Ok(credit) = (RelayMessage::Credit { peer_id: 0, bytes }).encode()
    {
        let _ = socket.feed(Message::Binary(credit.into())).await;
    }
}

struct RelayDuplex {
    socket: Socket,
    channel: Channel,
    /// Bytes not yet granted back, and messages not yet handed out: a dropped `recv` leaves
    /// both for the next one, so no frame is lost to the awaits after it was read.
    owed: usize,
    ready: VecDeque<Vec<u8>>,
    /// What the computer lets this side send before it grants more.
    credit: u64,
    /// Set while the relay owes a push handle.
    asked: Option<Arc<Push>>,
}

impl RelayDuplex {
    /// Decrypted before any await: the channel counts every frame.
    fn take(&mut self, part: &[u8]) -> Result<(), LinkError> {
        self.owed += part.len();
        if let Some(message) = self.channel.open(part).map_err(|_| refused())? {
            self.ready.push_back(message);
        }
        Ok(())
    }

    async fn grant_owed(&mut self) {
        if self.owed > 0 {
            grant(&mut self.socket, self.owed).await;
            self.owed = 0;
        }
        let _ = self.socket.flush().await;
    }
}

impl Duplex for RelayDuplex {
    fn send(&mut self, message: String) -> BoxFuture<'_, Result<(), LinkError>> {
        Box::pin(async move {
            for part in self
                .channel
                .seal(message.as_bytes())
                .map_err(|_| refused())?
            {
                // Wait for credit, still reading: the computer's own messages are kept for
                // `recv` and granted back, or neither side could go on.
                while self.credit < part.len() as u64 {
                    self.grant_owed().await;
                    match next_frame(&mut self.socket, &mut self.asked)
                        .await?
                        .ok_or_else(refused)?
                    {
                        Incoming::Credit(bytes) => self.credit += u64::from(bytes),
                        Incoming::Data(data) => self.take(&data)?,
                    }
                }
                self.credit -= part.len() as u64;
                send_data(&mut self.socket, part).await?;
            }
            Ok(())
        })
    }

    fn recv(&mut self) -> BoxFuture<'_, Result<Option<String>, LinkError>> {
        Box::pin(async move {
            loop {
                self.grant_owed().await;
                if let Some(message) = self.ready.pop_front() {
                    return String::from_utf8(message).map(Some).map_err(|_| refused());
                }
                match next_frame(&mut self.socket, &mut self.asked).await? {
                    None => return Ok(None),
                    Some(Incoming::Credit(bytes)) => self.credit += u64::from(bytes),
                    Some(Incoming::Data(part)) => self.take(&part)?,
                }
            }
        })
    }
}
