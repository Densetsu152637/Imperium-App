//! The one Imperium Cloud host, and the check every sender of the Imperium key makes first.
//!
//! The key (`imk_live_…`) belongs to the gateway and goes nowhere else. So an `imperium`
//! endpoint's `base_url` defaults to [`DEFAULT_BASE_URL`], and a key is sent only when the URL's
//! origin (scheme, host and port) is exactly that of the built-in host, over TLS. A changed
//! `base_url` sends no key, and plain HTTP is refused. The config loader, model resolution and the
//! client itself all ask [`check`], so the rule has one definition.
//!
//! A test points the built-in host at a loopback fake with [`allow_test_origin`], which exists
//! only with the `cloud-test-origins` feature (a dev-dependency feature, never a release one); that
//! is also the only way to reach a host over plain HTTP.

/// The built-in gateway address. The domain is not settled, so for now this is
/// a reserved `.invalid` name that resolves nowhere: nothing can be sent to it by accident.
pub const DEFAULT_BASE_URL: &str = "https://api.imperium-cloud.invalid/v1";

/// The host a paired phone signs in to. A reserved name, like [`DEFAULT_BASE_URL`].
pub const API_HOST: &str = "api.imperium-cloud.invalid";

/// The one relay the daemon registers with for remote access. A reserved name, like
/// [`DEFAULT_BASE_URL`].
pub const RELAY_HOST: &str = "relay.imperium-cloud.invalid";

#[cfg(feature = "cloud-test-origins")]
static TEST_DEFAULT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The built-in host's base URL: [`DEFAULT_BASE_URL`], or in a test build the fake a test
/// pointed it at with `set_test_default`. The config loader, model resolution and the client all
/// read it here, so a test that sets it sees every one of them use the fake.
pub fn default_base_url() -> String {
    #[cfg(feature = "cloud-test-origins")]
    if let Some(url) = TEST_DEFAULT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    {
        return url;
    }
    DEFAULT_BASE_URL.to_string()
}

/// Points the built-in host at `origin` (such as `http://127.0.0.1:41234`) for this process and
/// names it an Imperium Cloud host, over plain HTTP. Test builds only.
#[cfg(feature = "cloud-test-origins")]
pub fn set_test_default(origin: &str) {
    allow_test_origin(origin);
    *TEST_DEFAULT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(format!("{origin}/v1"));
}

/// Why a `base_url` may not receive the Imperium key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The URL is not `http(s)://host[:port]/…` with a plain host.
    Malformed,
    /// The built-in host over plain HTTP.
    PlainHttp,
    /// Any other host, port or scheme than the built-in one.
    ForeignHost,
}

impl Refusal {
    /// A sentence for the user.
    pub fn message(self) -> &'static str {
        match self {
            Refusal::Malformed => "the endpoint's base_url is not a valid http(s) URL",
            Refusal::PlainHttp => {
                "plain HTTP is refused for the imperium endpoint: it uses https only"
            }
            Refusal::ForeignHost => {
                "the imperium endpoint's base_url is not the Imperium Cloud host, so no key is \
                 sent there; remove base_url to use the built-in host"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Origin {
    scheme: String,
    host: String,
    port: u16,
}

fn parse_origin(url: &str) -> Option<Origin> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    // No user information, no backslashes, no escapes, no spaces: only a plain host.
    if authority.is_empty()
        || authority
            .chars()
            .any(|c| matches!(c, '@' | '\\' | '%' | ' ') || !c.is_ascii())
    {
        return None;
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, after) = bracketed.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(port) => port.parse().ok()?,
            None if after.is_empty() => default_port,
            None => return None,
        };
        (host.to_string(), port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host.to_string(), port.parse().ok()?),
            None => (authority.to_string(), default_port),
        }
    };
    if host.is_empty() || host.ends_with('.') {
        return None;
    }
    Some(Origin {
        scheme,
        host: host.to_ascii_lowercase(),
        port,
    })
}

#[cfg(feature = "cloud-test-origins")]
static TEST_ORIGINS: std::sync::Mutex<Vec<(String, String, u16)>> =
    std::sync::Mutex::new(Vec::new());

/// Names `origin` (such as `http://127.0.0.1:41234`) an Imperium Cloud host for this process, so
/// a test can run the `imperium` endpoint against a fake. Test builds only.
#[cfg(feature = "cloud-test-origins")]
pub fn allow_test_origin(origin: &str) {
    if let Some(parsed) = parse_origin(origin) {
        TEST_ORIGINS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((parsed.scheme, parsed.host, parsed.port));
    }
}

#[cfg(feature = "cloud-test-origins")]
fn is_test_origin(origin: &Origin) -> bool {
    TEST_ORIGINS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|(scheme, host, port)| {
            *scheme == origin.scheme && *host == origin.host && *port == origin.port
        })
}

#[cfg(not(feature = "cloud-test-origins"))]
fn is_test_origin(_origin: &Origin) -> bool {
    false
}

/// Whether the Imperium key may be sent to `base_url`: its origin is the built-in host's, over
/// https (or a host a test allowed).
pub fn check(base_url: &str) -> Result<(), Refusal> {
    let origin = parse_origin(base_url).ok_or(Refusal::Malformed)?;
    if is_test_origin(&origin) {
        return Ok(());
    }
    let builtin = parse_origin(DEFAULT_BASE_URL).expect("the built-in URL is well formed");
    if origin.host == builtin.host {
        if origin.scheme == builtin.scheme && origin.port == builtin.port {
            return Ok(());
        }
        if origin.scheme == "http" {
            return Err(Refusal::PlainHttp);
        }
    }
    Err(Refusal::ForeignHost)
}

/// Whether `base_url` is the Imperium Cloud host (see [`check`]).
pub fn is_cloud_host(base_url: &str) -> bool {
    check(base_url).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_built_in_origin_over_tls_is_the_host() {
        assert_eq!(check(DEFAULT_BASE_URL), Ok(()));
        assert_eq!(check("https://api.imperium-cloud.invalid"), Ok(()));
        assert_eq!(check("https://API.Imperium-Cloud.invalid:443/v1/"), Ok(()));
        assert_eq!(
            check("http://api.imperium-cloud.invalid/v1"),
            Err(Refusal::PlainHttp)
        );
        for foreign in [
            "https://example.com/v1",
            "https://api.imperium-cloud.invalid.evil.example/v1",
            "https://evil.example/api.imperium-cloud.invalid",
            "https://api.imperium-cloud.invalid:8443/v1",
            "https://api.imperium-cloud.invalid@evil.example/v1",
            "https://evil.example\\@api.imperium-cloud.invalid/v1",
            "http://127.0.0.1:9/v1",
        ] {
            assert!(check(foreign).is_err(), "{foreign}");
        }
        for broken in [
            "",
            "api.imperium-cloud.invalid",
            "ftp://x/y",
            "https://",
            "https://a b/",
        ] {
            assert_eq!(check(broken), Err(Refusal::Malformed), "{broken:?}");
        }
    }
}
