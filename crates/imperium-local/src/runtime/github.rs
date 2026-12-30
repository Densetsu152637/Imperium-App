//! Asking GitHub without an account. It limits such requests per network address, and an address
//! shared by many machines (an office, a provider, a CI runner) can use the limit up for all of
//! them. A refusal that names a short wait is waited for and asked again; every other refusal
//! ends with an error that says what happened and what to do.

use std::time::Duration;

use imperium_api::time::unix_secs as unix_now;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{RequestBuilder, Response, StatusCode};

/// How the error for a refused request begins: a caller tells by it a refusal from a failure of
/// what was asked for.
pub const REFUSED: &str = "GitHub refused the request";
/// How often a refused request is asked again.
const MAX_RETRIES: u32 = 2;
/// The longest single wait. An answer that names a longer one is an error at once.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// Sends `request` and returns its successful answer. A 403 or 429 is asked again after the time
/// the answer names, at most [`MAX_RETRIES`] times and [`MAX_WAIT`] each.
pub(crate) async fn send(request: RequestBuilder) -> Result<Response, String> {
    let mut retries = 0;
    loop {
        let this_try = request
            .try_clone()
            .ok_or("the request cannot be sent twice")?;
        let response = this_try.send().await.map_err(|error| error.to_string())?;
        let status = response.status();
        if !matches!(
            status,
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
        ) {
            return response
                .error_for_status()
                .map_err(|error| error.to_string());
        }
        let wait = named_wait(response.headers(), unix_now());
        match wait {
            Some(wait) if wait <= MAX_WAIT && retries < MAX_RETRIES => {
                tracing::info!(%status, wait_s = wait.as_secs(), "GitHub's request limit is used up; waiting");
                tokio::time::sleep(wait).await;
                retries += 1;
            }
            _ => return Err(refusal(&response, wait)),
        }
    }
}

/// The wait a refusal names: `Retry-After` in seconds, else, when no request is left, the time
/// until the limit resets. `None` when it names none, as a refusal that is not about the limit.
fn named_wait(headers: &HeaderMap, now: u64) -> Option<Duration> {
    let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<u64>().ok();
    let seconds = number(RETRY_AFTER.as_str()).or_else(|| {
        let reset = number("x-ratelimit-reset")?;
        // One second more: the reset time is a whole second, and the clocks may differ a little.
        (number("x-ratelimit-remaining")? == 0).then(|| reset.saturating_sub(now).saturating_add(1))
    })?;
    Some(Duration::from_secs(seconds))
}

/// What the user reads when GitHub refuses. The address is shown without its query, which can
/// hold a signature.
fn refusal(response: &Response, wait: Option<Duration>) -> String {
    let status = response.status();
    let mut url = response.url().clone();
    url.set_query(None);
    if wait.is_none() && status == StatusCode::FORBIDDEN {
        return format!(
            "{REFUSED} ({status} for {url}). Its limit for this network address \
             may be used up, or a proxy or firewall may block it: try again in an hour, or from \
             another network"
        );
    }
    let when = match wait.map(|wait| wait.as_secs().div_ceil(60)) {
        None => "later".to_string(),
        Some(0 | 1) => "in about a minute".to_string(),
        Some(minutes) => format!("in about {minutes} minutes"),
    };
    format!(
        "{REFUSED} ({status} for {url}): its limit for requests from this network \
         address is used up. Try again {when}, or from another network"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::searxng_env::{Fetch, HttpFetch};
    use axum::Router;
    use axum::http::HeaderName;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Instant;

    /// Refuses the first `refusals` requests with `status` and `headers`, then answers `ok`.
    /// Returns its address and how many requests it got.
    async fn refusing(
        refusals: u32,
        status: StatusCode,
        headers: &[(&'static str, String)],
    ) -> (String, Arc<AtomicU32>) {
        let asked = Arc::new(AtomicU32::new(0));
        let headers: HeaderMap = headers
            .iter()
            .map(|&(name, ref value)| (HeaderName::from_static(name), value.parse().unwrap()))
            .collect();
        let count = asked.clone();
        let app = Router::new().fallback(move || {
            let refused = count.fetch_add(1, Ordering::SeqCst) < refusals;
            let headers = headers.clone();
            async move {
                if refused {
                    (status, headers, "refused")
                } else {
                    (StatusCode::OK, HeaderMap::new(), "ok")
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (url, asked)
    }

    async fn ask(url: &str) -> Result<String, String> {
        let request = reqwest::Client::new().get(format!("{url}/file?signature=secret"));
        let response = send(request).await?;
        response.text().await.map_err(|error| error.to_string())
    }

    #[tokio::test]
    async fn a_refusal_is_asked_again_after_the_time_it_names() {
        for status in [StatusCode::FORBIDDEN, StatusCode::TOO_MANY_REQUESTS] {
            let (url, asked) = refusing(1, status, &[("retry-after", "1".into())]).await;
            let started = Instant::now();
            assert_eq!(ask(&url).await.unwrap(), "ok");
            assert!(started.elapsed() >= Duration::from_secs(1));
            assert_eq!(asked.load(Ordering::SeqCst), 2);
        }
    }

    #[tokio::test]
    async fn a_server_that_keeps_refusing_is_given_up() {
        let refused = StatusCode::TOO_MANY_REQUESTS;
        let (url, asked) = refusing(u32::MAX, refused, &[("retry-after", "0".into())]).await;
        let error = ask(&url).await.unwrap_err();
        assert_eq!(asked.load(Ordering::SeqCst), MAX_RETRIES + 1);
        assert!(error.contains("Try again in about a minute"), "{error}");
    }

    #[tokio::test]
    async fn a_long_wait_is_an_error_that_says_when_to_try_again() {
        let headers = [
            ("x-ratelimit-remaining", "0".to_string()),
            ("x-ratelimit-reset", (unix_now() + 41 * 60 + 30).to_string()),
        ];
        let (url, asked) = refusing(u32::MAX, StatusCode::FORBIDDEN, &headers).await;
        let error = ask(&url).await.unwrap_err();
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(error.contains("403 Forbidden"), "{error}");
        assert!(error.contains("Try again in about 42 minutes"), "{error}");
        assert!(!error.contains("secret"), "{error}");
    }

    #[tokio::test]
    async fn a_refusal_that_names_no_wait_is_not_repeated() {
        let (url, asked) = refusing(u32::MAX, StatusCode::FORBIDDEN, &[]).await;
        let error = ask(&url).await.unwrap_err();
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(error.contains("proxy or firewall"), "{error}");
    }

    #[tokio::test]
    async fn a_refused_llama_cpp_release_says_what_to_do() {
        let headers = [("retry-after", "3600".to_string())];
        let (url, asked) = refusing(u32::MAX, StatusCode::FORBIDDEN, &headers).await;
        let error = crate::runtime::fetch_release(&reqwest::Client::new(), &url, "b12180")
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(error.contains("Try again in about 60 minutes"), "{error}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_searxng_download_names_the_cause_and_leaves_no_file() {
        let (url, _) = refusing(u32::MAX, StatusCode::FORBIDDEN, &[]).await;
        let fetch = HttpFetch::new(tokio::runtime::Handle::current()).unwrap();
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("source.tar.gz");
        let to = file.clone();
        let error = tokio::task::spawn_blocking(move || {
            fetch.get(&url, "application/vnd.github+json", &to)
        })
        .await
        .unwrap()
        .unwrap_err();
        assert!(error.starts_with(REFUSED), "{error}");
        assert!(error.contains("try again in an hour"), "{error}");
        assert!(!file.exists());
    }

    #[test]
    fn the_reset_time_counts_only_when_no_request_is_left() {
        let headers = |remaining: &str, reset: &str| {
            HeaderMap::from_iter([
                (
                    HeaderName::from_static("x-ratelimit-remaining"),
                    remaining.parse().unwrap(),
                ),
                (
                    HeaderName::from_static("x-ratelimit-reset"),
                    reset.parse().unwrap(),
                ),
            ])
        };
        let seconds = |headers: HeaderMap| named_wait(&headers, 1000).map(|wait| wait.as_secs());
        assert_eq!(seconds(headers("0", "1030")), Some(31));
        assert_eq!(seconds(headers("0", "900")), Some(1));
        assert_eq!(seconds(headers("12", "1030")), None);
        assert_eq!(seconds(headers("0", "soon")), None);
    }
}
