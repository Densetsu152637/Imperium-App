//! Signing in to Imperium Cloud: authorization code with PKCE in the system browser (never a web
//! view of the app), a one-request loopback listener for the redirect, and the token request.
//! Neither the verifier, the code nor the key appears in an error.

use std::time::Duration;

use imperium_cloud_client::oauth::{
    AuthorizeQuery, CALLBACK_PATH, Callback, DeviceKeyKind, TokenRequest, TokenResponse,
    generate_state, generate_verifier, percent_encode,
};
use imperium_cloud_client::routes;
use imperium_phone_link::Token;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;

pub const CLIENT_ID: &str = "imperium-phone";
/// Imperium Cloud. No domain exists yet, so it is a reserved name that resolves nowhere.
pub use imperium_config::CLOUD_HOST;
const WAIT: Duration = Duration::from_secs(300);
const MAX_ANSWER: u64 = 64 * 1024;
const FAILED: &str = "signing in did not finish";

/// A sign-in that is waiting for the browser.
pub struct SignIn {
    listener: TcpListener,
    redirect: String,
    state: String,
    verifier: String,
}

fn pairs(fields: &[(&'static str, String)]) -> String {
    fields
        .iter()
        .map(|(name, value)| format!("{name}={}", percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

impl SignIn {
    /// Starts listening on a free loopback port, only until [`SignIn::finish`] returns.
    pub async fn start() -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| FAILED.to_string())?;
        let port = listener
            .local_addr()
            .map_err(|_| FAILED.to_string())?
            .port();
        Ok(SignIn {
            listener,
            redirect: format!("http://127.0.0.1:{port}{CALLBACK_PATH}"),
            state: generate_state(),
            verifier: generate_verifier(),
        })
    }

    /// The address to open in the system browser.
    pub fn url(&self) -> String {
        let query = AuthorizeQuery::new(CLIENT_ID, &self.redirect, &self.state, &self.verifier);
        format!(
            "https://{CLOUD_HOST}{}?{}",
            routes::OAUTH_AUTHORIZE,
            pairs(&query.to_pairs())
        )
    }

    /// The code of the redirect that carries this sign-in's state; other requests are ignored.
    async fn code(&self) -> Result<String, String> {
        loop {
            let (mut stream, _) = self
                .listener
                .accept()
                .await
                .map_err(|_| FAILED.to_string())?;
            let mut head = vec![0; 8192];
            let read = stream.read(&mut head).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&head[..read]);
            let target = head.split_whitespace().nth(1).unwrap_or_default();
            let answer = match Callback::parse(target) {
                Callback::Approved { code, state } if state == self.state => Some(Ok(code)),
                Callback::Denied { state, .. } if state == self.state => {
                    Some(Err(FAILED.to_string()))
                }
                _ => None,
            };
            let status = if answer.is_some() {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let page = "Return to the Imperium app.";
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
            if let Some(answer) = answer {
                return answer;
            }
        }
    }

    /// Waits for the browser and exchanges the code for this phone's own device key.
    pub async fn finish(self) -> Result<Token, String> {
        let work = async {
            let code = self.code().await?;
            let stream = crate::tls::connect(CLOUD_HOST, 443)
                .await
                .map_err(|_| FAILED.to_string())?;
            exchange(
                stream,
                CLOUD_HOST,
                code,
                self.verifier.clone(),
                &self.redirect,
            )
            .await
        };
        tokio::time::timeout(WAIT, work)
            .await
            .map_err(|_| FAILED.to_string())?
    }
}

async fn exchange(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    host: &str,
    code: String,
    verifier: String,
    redirect: &str,
) -> Result<Token, String> {
    let failed = |_| FAILED.to_string();
    let request = TokenRequest::AuthorizationCode {
        client_id: CLIENT_ID.into(),
        code,
        code_verifier: verifier,
        redirect_uri: redirect.into(),
    };
    let body = pairs(&request.to_form());
    // HTTP/1.0, so the answer is never chunked.
    let head = format!(
        "POST {} HTTP/1.0\r\nHost: {host}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        routes::OAUTH_TOKEN,
        body.len()
    );
    stream.write_all(head.as_bytes()).await.map_err(failed)?;
    stream.write_all(body.as_bytes()).await.map_err(failed)?;
    let mut answer = Vec::new();
    let read = stream.take(MAX_ANSWER).read_to_end(&mut answer).await;
    // A server that closes TLS without saying so still sent the whole answer.
    if read.is_err() && answer.is_empty() {
        return Err(FAILED.into());
    }
    let answer = String::from_utf8(answer).map_err(|_| FAILED.to_string())?;
    let (head, body) = answer.split_once("\r\n\r\n").ok_or(FAILED)?;
    if head.split_whitespace().nth(1) != Some("200") {
        return Err(FAILED.into());
    }
    let response: TokenResponse = serde_json::from_str(body).map_err(|_| FAILED.to_string())?;
    // Only a relay-capable phone grant may reach the phone's credential store.
    // Cloud issues space-separated scopes. Never accept an extra grant or a substring.
    if response.key_kind != DeviceKeyKind::Phone
        || response.token_type != "Bearer"
        || !matches!(
            response.scope.as_str(),
            "relay" | "relay read_account" | "read_account relay"
        )
    {
        return Err(FAILED.into());
    }
    Ok(Token::new(
        response.access_token.expose_secret().to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_cloud_client::key::{ApiKey, KeyKind};
    use serde_json::{Value, json};

    fn phone_grant() -> Value {
        let key = ApiKey::from_body(KeyKind::Test, &"a".repeat(32)).unwrap();
        json!({
            "access_token": key.expose_secret(),
            "token_type": "Bearer",
            "scope": "read_account relay",
            "key_kind": "phone",
            "account": { "email": "test@example.com", "provider": "google" }
        })
    }

    async fn exchange_grant(body: &Value) -> Result<Token, String> {
        let (stream, mut server) = tokio::io::duplex(4096);
        let answer = format!("HTTP/1.0 200 OK\r\n\r\n{body}");
        server.write_all(answer.as_bytes()).await.unwrap();
        server.shutdown().await.unwrap();
        exchange(
            stream,
            "example.test",
            "code".into(),
            "verifier".into(),
            "http://127.0.0.1/",
        )
        .await
    }

    #[tokio::test]
    async fn phone_accepts_only_relay_with_optional_account_read_access() {
        for scope in ["relay", "read_account relay", "relay read_account"] {
            let mut grant = phone_grant();
            grant["scope"] = json!(scope);
            let token = exchange_grant(&grant).await.unwrap();
            assert!(Some(token.expose()) == grant["access_token"].as_str());
        }
    }

    #[tokio::test]
    async fn invalid_phone_grants_return_only_the_generic_error() {
        for (field, value) in [
            ("key_kind", "computer"),
            ("key_kind", "other"),
            ("token_type", "Basic"),
            ("token_type", "bearer"),
            ("access_token", "malformed"),
            ("scope", ""),
            ("scope", " "),
            ("scope", "read_account"),
            ("scope", "not_relay"),
            ("scope", "relay_admin"),
            ("scope", "relay inference"),
            ("scope", "read_account relay inference"),
            ("scope", "relay unknown"),
            ("scope", "relay relay"),
        ] {
            let mut grant = phone_grant();
            grant[field] = json!(value);
            assert_eq!(exchange_grant(&grant).await.unwrap_err(), FAILED, "{field}");
        }
        for missing in ["access_token", "key_kind", "token_type", "scope", "account"] {
            let mut grant = phone_grant();
            grant.as_object_mut().unwrap().remove(missing);
            assert_eq!(
                exchange_grant(&grant).await.unwrap_err(),
                FAILED,
                "{missing}"
            );
        }
    }

    #[tokio::test]
    async fn the_browser_gets_pkce_and_only_this_sign_ins_redirect_is_taken() {
        let signin = SignIn::start().await.unwrap();
        let url = signin.url();
        assert!(url.starts_with("https://"));
        assert!(url.contains("code_challenge="));
        assert!(url.contains("client_id=imperium-phone"));
        assert!(!url.contains(&signin.verifier));
        let port = signin.listener.local_addr().unwrap().port();
        let state = signin.state.clone();
        let browser = tokio::spawn(async move {
            for query in [
                "code=bad&state=other".to_string(),
                format!("code=good&state={state}"),
            ] {
                let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap();
                let request = format!("GET {CALLBACK_PATH}?{query} HTTP/1.1\r\n\r\n");
                stream.write_all(request.as_bytes()).await.unwrap();
                let mut answer = Vec::new();
                let _ = stream.read_to_end(&mut answer).await;
            }
        });
        assert_eq!(signin.code().await.unwrap(), "good");
        browser.await.unwrap();
    }
}
