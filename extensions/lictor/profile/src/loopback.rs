//! The only network code: plain HTTP to a model server on this machine. Anything that does not
//! resolve to loopback addresses is refused, no proxy is used and no redirect followed. Errors
//! carry no request or reply text.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

const MAX_REPLY: u64 = 1 << 20;
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub struct Endpoint {
    address: SocketAddr,
    host: String,
    path: String,
}

impl Endpoint {
    /// `http://127.0.0.1:8080/v1` and the like.
    pub fn parse(url: &str) -> Option<Endpoint> {
        let rest = url.strip_prefix("http://")?;
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        if host.contains(['@', ' ', '\r', '\n']) || path.contains([' ', '\r', '\n', '?', '#']) {
            return None;
        }
        let addresses: Vec<SocketAddr> = host.to_socket_addrs().ok()?.collect();
        if addresses.iter().any(|a| !a.ip().is_loopback()) {
            return None;
        }
        let path = path.trim_end_matches('/');
        let path = if path.is_empty() {
            "/chat/completions".to_string()
        } else {
            format!("/{path}/chat/completions")
        };
        Some(Endpoint {
            address: *addresses.first()?,
            host: host.to_string(),
            path,
        })
    }

    /// One chat completion; the reply's text.
    pub fn complete(&self, model: &str, system: &str, user: &str) -> Option<String> {
        let body = serde_json::json!({
            "model": model,
            "temperature": 0,
            "max_tokens": 300,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": user },
            ],
        })
        .to_string();
        let mut stream = TcpStream::connect_timeout(&self.address, TIMEOUT).ok()?;
        stream.set_read_timeout(Some(TIMEOUT)).ok()?;
        stream.set_write_timeout(Some(TIMEOUT)).ok()?;
        // HTTP/1.0 so the reply is not chunked.
        write!(
            stream,
            "POST {} HTTP/1.0\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.path,
            self.host,
            body.len()
        )
        .ok()?;
        let mut reply = String::new();
        stream.take(MAX_REPLY).read_to_string(&mut reply).ok()?;
        let (head, body) = reply.split_once("\r\n\r\n")?;
        if head.split_whitespace().nth(1) != Some("200") {
            return None;
        }
        let json: serde_json::Value = serde_json::from_str(body).ok()?;
        Some(
            json.pointer("/choices/0/message/content")?
                .as_str()?
                .to_string(),
        )
    }
}
