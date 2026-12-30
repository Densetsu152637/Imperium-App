//! Small helpers: randomness for a test fake, dates, and JSON error responses.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use imperium_cloud_client::error::{ErrorBody, RETRY_AFTER_HEADER};
use imperium_cloud_client::oauth::OAuthError;
use serde::Serialize;

const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// A random `u64`. Each `RandomState` has fresh random keys, which is plenty for a test fake.
pub(crate) fn random_u64() -> u64 {
    RandomState::new().build_hasher().finish()
}

/// `len` random base62 characters (not for production: modulo bias, std hasher randomness).
pub(crate) fn random_base62(len: usize) -> String {
    (0..len)
        .map(|_| char::from(BASE62[(random_u64() % 62) as usize]))
        .collect()
}

/// `len` random characters from `alphabet`.
pub(crate) fn random_from(alphabet: &[u8], len: usize) -> String {
    (0..len)
        .map(|_| char::from(alphabet[(random_u64() % alphabet.len() as u64) as usize]))
        .collect()
}

/// Seconds since the Unix epoch.
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Today's UTC date as `YYYY-MM-DD`.
pub(crate) fn today() -> String {
    date_of(unix_now())
}

/// The current UTC time as RFC 3339 (`2026-11-29T12:00:00Z`).
pub(crate) fn rfc3339_now() -> String {
    let now = unix_now();
    let secs = now % 86_400;
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        date_of(now),
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

fn date_of(unix_secs: u64) -> String {
    let days = i64::try_from(unix_secs / 86_400).unwrap_or(0);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// A JSON response with `status`.
pub(crate) fn json_response<T: Serialize>(status: u16, value: &T) -> Response {
    let mut response = (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        serde_json::to_string(value).expect("wire types serialise"),
    )
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// An error answer for a `/v1` route, with `Retry-After` when given.
pub(crate) fn api_error(body: &ErrorBody, retry_after: Option<u64>) -> Response {
    let mut response = json_response(body.error.code.status(), body);
    if let Some(seconds) = retry_after {
        response
            .headers_mut()
            .insert(RETRY_AFTER_HEADER, HeaderValue::from(seconds));
    }
    response
}

/// An OAuth error answer (never cached).
pub(crate) fn oauth_error(error: &OAuthError) -> Response {
    let mut response = json_response(error.error.status(), error);
    no_store(&mut response);
    response
}

/// Marks a token-endpoint response as uncacheable (RFC 6749 section 5.1).
pub(crate) fn no_store(response: &mut Response) {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
}
