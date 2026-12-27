//! [`FakeRelay`] behind a loopback WebSocket, for tests of an end that dials out: `/v1/daemon`
//! is a daemon link and every other path a phone link. The account is the request's bearer
//! token; a request without a known one is closed at once.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

use crate::{Endpoint, FakeRelay};

/// How often a link's queued messages are sent on.
const POLL: Duration = Duration::from_millis(5);

/// A listening fake relay; dropping it stops the listener.
pub struct Server {
    address: SocketAddr,
    task: JoinHandle<()>,
}

impl Server {
    /// Serves `relay` on a free loopback port.
    ///
    /// # Errors
    ///
    /// When no loopback port can be bound.
    pub async fn start(relay: FakeRelay) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(relay.clone(), stream));
            }
        });
        Ok(Self { address, task })
    }

    /// The URL a daemon registers at.
    #[must_use]
    pub fn daemon_url(&self) -> String {
        format!("ws://{}/v1/daemon", self.address)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(relay: FakeRelay, stream: TcpStream) {
    let asked = Arc::new(Mutex::new((Endpoint::Phone, String::new())));
    let seen = Arc::clone(&asked);
    // The callback's error type is the library's.
    #[allow(clippy::result_large_err)]
    let read = move |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        let endpoint = if request.uri().path() == "/v1/daemon" {
            Endpoint::Daemon
        } else if request.uri().path() == "/v1/computer" {
            Endpoint::Computer
        } else {
            Endpoint::Phone
        };
        let token = request
            .headers()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .unwrap_or_default()
            .to_string();
        *seen.lock().unwrap_or_else(PoisonError::into_inner) = (endpoint, token);
        Ok(response)
    };
    let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(stream, read).await else {
        return;
    };
    let (endpoint, token) = asked.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let Ok(link) = relay.open(endpoint, &token) else {
        let _ = socket.close(None).await;
        return;
    };
    loop {
        while let Some(bytes) = link.recv() {
            if socket.send(Message::Binary(bytes.into())).await.is_err() {
                return;
            }
        }
        if link.is_closed() {
            let _ = socket.close(None).await;
            return;
        }
        match tokio::time::timeout(POLL, socket.next()).await {
            Err(_) | Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            Ok(Some(Ok(Message::Binary(bytes)))) => {
                if link.send(&bytes).is_err() {
                    return;
                }
            }
            Ok(_) => return,
        }
    }
}
