//! A bounded on-disk cache of pages `web_fetch` has read, keyed by URL.
//!
//! One JSON file per page in one folder, readable by the owner only on Unix. The folder is
//! trimmed to its size cap (the oldest files go first) after every write and when a cache is
//! opened, so it is only briefly over the cap while sessions write at the same moment; entries
//! expire after their lifetime, at most [`MAX_TTL`]. `web_fetch` sends no cookies and no
//! credentials, so a cached page is what any visitor sees; even so, a response is stored only
//! when [`cacheable_lifetime`] says it may be shared: no `Set-Cookie`, no `Cache-Control:
//! no-store`, `private` or `no-cache`, no `WWW-Authenticate`, no `Vary` on a cookie or an
//! authorization header, and no credentials in the URL or in a query parameter that looks like
//! one (`token`, `key`, `sig`, `auth`, ...).

use imperium_api::time::unix_ms;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{CACHE_CONTROL, HeaderMap, SET_COOKIE, VARY, WWW_AUTHENTICATE};
use serde::{Deserialize, Serialize};
use url::Url;

/// The longest any entry lives, whatever the setting.
pub const MAX_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// A temporary file older than this is left over from an interrupted write.
const STALE_TEMP: Duration = Duration::from_secs(600);
static WRITES: AtomicU64 = AtomicU64::new(0);

/// Query parameter names (parts of names) that usually carry a credential.
const SECRET_PARAMS: &[&str] = &[
    "token",
    "key",
    "sig",
    "auth",
    "secret",
    "pass",
    "pwd",
    "session",
    "credential",
    "jwt",
    "bearer",
    "code",
    "signature",
];

/// A fetched page as `web_fetch` keeps it: the text is whole (not one chunk) so later
/// `offset` calls are answered from the cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub title: Option<String>,
    pub final_url: String,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    url: String,
    expires_at: u64,
    #[serde(flatten)]
    page: Page,
}

/// A `web_search` answer as it is kept: who answered and what was found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Hits {
    pub provider: String,
    pub hits: Vec<crate::Hit>,
}

#[derive(Serialize, Deserialize)]
struct SearchEntry {
    url: String,
    expires_at: u64,
    #[serde(flatten)]
    found: Hits,
}

/// The cache folder with its lifetime and size cap.
#[derive(Debug, Clone)]
pub struct FetchCache {
    dir: PathBuf,
    ttl: Duration,
    max_bytes: u64,
}

impl FetchCache {
    /// A cache in `dir`, or `None` when `ttl` or `max_bytes` is zero (caching off).
    pub fn new(dir: PathBuf, ttl: Duration, max_bytes: u64) -> Option<Self> {
        let cache = (!ttl.is_zero() && max_bytes > 0).then_some(FetchCache {
            dir,
            ttl: ttl.min(MAX_TTL),
            max_bytes,
        })?;
        // Expired files and files over a lowered cap go when the cache is opened.
        cache.trim();
        Some(cache)
    }

    /// The configured lifetime, the longest any entry lives.
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// The cache key for `url`: the URL without its fragment. Credentials in the URL, or a
    /// URL that does not parse, are never cached (`None`).
    pub fn key(url: &Url) -> Option<String> {
        if !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        let secret_query = url.query_pairs().any(|(name, _)| {
            let name = name.to_ascii_lowercase();
            SECRET_PARAMS.iter().any(|secret| name.contains(secret))
        });
        if secret_query {
            return None;
        }
        let mut url = url.clone();
        url.set_fragment(None);
        Some(url.into())
    }

    fn file(&self, key: &str) -> PathBuf {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        self.dir.join(format!("{:016x}.json", hasher.finish()))
    }

    /// The key of a search: its own prefix, which no page key (a URL with a scheme of
    /// `http` or `https`) has.
    pub(crate) fn search_key(backend: &str, count: usize, query: &str) -> String {
        format!("search:{backend}:{count}:{query}")
    }

    /// The search answer stored for `key` if it is still fresh.
    pub(crate) fn get_search(&self, key: &str) -> Option<Hits> {
        let bytes = fs::read(self.file(key)).ok()?;
        let entry: SearchEntry = serde_json::from_slice(&bytes).ok()?;
        (entry.url == key && entry.expires_at > unix_ms()).then_some(entry.found)
    }

    /// Stores a search answer for the configured lifetime.
    pub(crate) fn put_search(&self, key: &str, found: Hits) {
        let entry = SearchEntry {
            url: key.to_string(),
            expires_at: unix_ms() + (self.ttl.as_millis() as u64).max(1),
            found,
        };
        if let Ok(bytes) = serde_json::to_vec(&entry) {
            self.write(key, &bytes);
        }
    }

    /// Drops whatever is stored for `key`.
    pub fn remove(&self, key: &str) {
        let _ = fs::remove_file(self.file(key));
    }

    /// The page stored for `key` if it is still fresh. Expired or unreadable files are deleted.
    pub fn get(&self, key: &str) -> Option<Page> {
        let file = self.file(key);
        let bytes = fs::read(&file).ok()?;
        match serde_json::from_slice::<Entry>(&bytes) {
            Ok(entry) if entry.url == key && entry.expires_at > unix_ms() => Some(entry.page),
            // A hash collision keeps the other URL's entry.
            Ok(entry) if entry.url != key => None,
            _ => {
                let _ = fs::remove_file(&file);
                None
            }
        }
    }

    /// Stores `page` for `key` for `lifetime` (at most the configured one), then trims the
    /// folder to its cap. Failures are ignored: the cache only ever saves a request.
    pub fn put(&self, key: &str, page: &Page, lifetime: Duration) {
        let lifetime = lifetime.min(self.ttl);
        if lifetime.is_zero() {
            return;
        }
        let entry = Entry {
            url: key.to_string(),
            expires_at: unix_ms() + (lifetime.as_millis() as u64).max(1),
            page: page.clone(),
        };
        if let Ok(bytes) = serde_json::to_vec(&entry) {
            self.write(key, &bytes);
        }
    }

    fn write(&self, key: &str, bytes: &[u8]) {
        if bytes.len() as u64 > self.max_bytes || create_private_dir(&self.dir).is_err() {
            return;
        }
        let file = self.file(key);
        // A name of its own per write, so concurrent writers never share a temporary file.
        let temporary = file.with_extension(format!(
            "{}-{}.tmp",
            std::process::id(),
            WRITES.fetch_add(1, Ordering::Relaxed)
        ));
        if write_private(&temporary, bytes).is_ok() && fs::rename(&temporary, &file).is_err() {
            let _ = fs::remove_file(&temporary);
        }
        self.trim();
    }

    /// Deletes files older than the lifetime, then the oldest until the folder fits its cap.
    fn trim(&self) {
        let Ok(listing) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut files = Vec::new();
        let mut total = 0u64;
        for item in listing.flatten() {
            let path = item.path();
            let Ok(meta) = item.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            let age = SystemTime::now()
                .duration_since(modified)
                .unwrap_or(Duration::ZERO);
            if path.extension().is_none_or(|extension| extension != "json") {
                // A temporary file is a write in flight unless it is old.
                if age >= STALE_TEMP {
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
            // No entry lives longer than the configured lifetime from when it was written.
            if age >= self.ttl {
                let _ = fs::remove_file(&path);
                continue;
            }
            total += meta.len();
            files.push((modified, meta.len(), path));
        }
        files.sort();
        for (_, length, path) in files {
            if total <= self.max_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total -= length;
            }
        }
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn write_private(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)?;
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    fs::write(file, bytes)
}

/// How long a response may be reused, or `None` when it must not be stored at all. The
/// shared-cache rules: only a 200 answer; nothing that sets a cookie, asks for authentication,
/// varies on who is asking, or says `no-store`, `private` or `no-cache`; `max-age` (or
/// `s-maxage`) of zero or less than the configured lifetime shortens it.
pub fn cacheable_lifetime(
    status: reqwest::StatusCode,
    headers: &HeaderMap,
    ttl: Duration,
) -> Option<Duration> {
    if status != reqwest::StatusCode::OK
        || headers.contains_key(SET_COOKIE)
        || headers.contains_key(WWW_AUTHENTICATE)
    {
        return None;
    }
    let joined = |name: reqwest::header::HeaderName| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect::<Vec<_>>()
            .join(",")
            .to_ascii_lowercase()
    };
    let vary = joined(VARY);
    if vary
        .split(',')
        .map(str::trim)
        .any(|field| matches!(field, "*" | "cookie" | "authorization"))
    {
        return None;
    }
    let mut lifetime = ttl;
    for directive in joined(CACHE_CONTROL).split(',').map(str::trim) {
        let (name, value) = directive.split_once('=').unwrap_or((directive, ""));
        match name.trim() {
            "no-store" | "private" | "no-cache" => return None,
            "max-age" | "s-maxage" => {
                let seconds = value.trim().trim_matches('"').parse::<u64>().ok()?;
                lifetime = lifetime.min(Duration::from_secs(seconds));
            }
            _ => {}
        }
    }
    (!lifetime.is_zero()).then_some(lifetime)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::StatusCode;
    use reqwest::header::HeaderValue;

    fn page(text: &str) -> Page {
        Page {
            title: Some("T".into()),
            final_url: "https://example.com/final".into(),
            text: text.into(),
        }
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, HeaderValue::from_static(value));
        }
        map
    }

    #[test]
    fn pages_round_trip_and_expire() {
        let dir = tempfile::tempdir().unwrap();
        let cache =
            FetchCache::new(dir.path().join("web"), Duration::from_secs(60), 1 << 20).expect("on");
        assert_eq!(cache.get("https://a/"), None);
        cache.put("https://a/", &page("hello"), Duration::from_secs(60));
        assert_eq!(cache.get("https://a/"), Some(page("hello")));
        assert_eq!(cache.get("https://b/"), None, "keyed by URL");
        // An entry written already expired is dropped when read.
        let file = cache.file("https://a/");
        let stale = Entry {
            url: "https://a/".into(),
            expires_at: 1,
            page: page("old"),
        };
        fs::write(&file, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert_eq!(cache.get("https://a/"), None);
        assert!(!file.exists());
        // Corrupt files are dropped too.
        fs::write(&file, b"not json").unwrap();
        assert_eq!(cache.get("https://a/"), None);
        assert!(!file.exists());
    }

    #[test]
    fn the_folder_stays_under_its_cap_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let cache =
            FetchCache::new(dir.path().to_path_buf(), Duration::from_secs(600), 3000).expect("on");
        let text = "x".repeat(900);
        for index in 0..8 {
            cache.put(
                &format!("https://a/{index}"),
                &page(&text),
                Duration::from_secs(600),
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let size: u64 = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|item| item.metadata().unwrap().len())
            .sum();
        assert!(size <= 3000, "{size} bytes");
        assert!(cache.get("https://a/7").is_some(), "the newest is kept");
        assert!(cache.get("https://a/0").is_none(), "the oldest went first");
        // A page larger than the whole cap is not stored.
        cache.put(
            "https://a/big",
            &page(&"y".repeat(5000)),
            Duration::from_secs(60),
        );
        assert!(cache.get("https://a/big").is_none());
    }

    #[test]
    fn a_huge_lifetime_is_clamped_and_old_files_go_when_the_cache_opens() {
        let dir = tempfile::tempdir().unwrap();
        let cache = FetchCache::new(dir.path().to_path_buf(), Duration::MAX, 1 << 20).unwrap();
        assert_eq!(cache.ttl(), MAX_TTL);
        cache.put("https://a/", &page("x"), Duration::MAX);
        assert!(cache.get("https://a/").is_some());
        // A leftover temporary file from a long-gone writer is removed; a fresh one is kept.
        let stale = dir.path().join("old.1-1.tmp");
        let fresh = dir.path().join("new.1-2.tmp");
        fs::write(&stale, b"x").unwrap();
        fs::write(&fresh, b"x").unwrap();
        let old = SystemTime::now() - STALE_TEMP - Duration::from_secs(5);
        fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();
        cache.trim();
        assert!(!stale.exists());
        assert!(fresh.exists(), "an in-flight write is left alone");
        // An entry older than the lifetime goes when the cache is opened again.
        let short =
            FetchCache::new(dir.path().to_path_buf(), Duration::from_secs(60), 1 << 20).unwrap();
        let entry = short.file("https://a/");
        let past = SystemTime::now() - Duration::from_secs(120);
        fs::File::options()
            .write(true)
            .open(&entry)
            .unwrap()
            .set_modified(past)
            .unwrap();
        FetchCache::new(dir.path().to_path_buf(), Duration::from_secs(60), 1 << 20).unwrap();
        assert!(!entry.exists());
    }

    #[test]
    fn urls_with_credential_like_queries_are_not_cached() {
        let key = |url: &str| FetchCache::key(&Url::parse(url).unwrap());
        assert!(key("https://example.com/a?page=2&sort=asc").is_some());
        for url in [
            "https://example.com/a?api_key=1",
            "https://example.com/a?X-Amz-Signature=abc",
            "https://example.com/a?access_token=1",
            "https://example.com/a?Auth=1",
            "https://example.com/a?sig=1",
        ] {
            assert_eq!(key(url), None, "{url}");
        }
    }

    #[test]
    fn zero_settings_turn_the_cache_off() {
        let dir = PathBuf::from("unused");
        assert!(FetchCache::new(dir.clone(), Duration::ZERO, 10).is_none());
        assert!(FetchCache::new(dir, Duration::from_secs(1), 0).is_none());
    }

    #[test]
    fn keys_drop_fragments_and_refuse_credentials() {
        let key = |url: &str| FetchCache::key(&Url::parse(url).unwrap());
        assert_eq!(
            key("https://example.com/a?b=1#frag").as_deref(),
            Some("https://example.com/a?b=1")
        );
        assert_eq!(key("https://user:pw@example.com/a"), None);
        assert_eq!(key("https://user@example.com/a"), None);
    }

    #[test]
    fn only_shareable_responses_are_cacheable() {
        let ttl = Duration::from_secs(900);
        let ok = StatusCode::OK;
        assert_eq!(cacheable_lifetime(ok, &headers(&[]), ttl), Some(ttl));
        assert_eq!(
            cacheable_lifetime(
                ok,
                &headers(&[("cache-control", "public, max-age=60")]),
                ttl
            ),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            cacheable_lifetime(ok, &headers(&[("cache-control", "max-age=99999")]), ttl),
            Some(ttl),
            "the configured lifetime is the ceiling"
        );
        for refused in [
            &[("cache-control", "no-store")][..],
            &[("cache-control", "max-age=60, private")],
            &[("cache-control", "No-Cache")],
            &[("cache-control", "max-age=0")],
            &[("set-cookie", "sid=1")],
            &[("www-authenticate", "Basic")],
            &[("vary", "Accept-Encoding, Cookie")],
            &[("vary", "*")],
            &[("vary", "Authorization")],
        ] {
            assert_eq!(
                cacheable_lifetime(ok, &headers(refused), ttl),
                None,
                "{refused:?}"
            );
        }
        assert_eq!(
            cacheable_lifetime(StatusCode::PARTIAL_CONTENT, &headers(&[]), ttl),
            None
        );
        assert_eq!(
            cacheable_lifetime(ok, &headers(&[("vary", "Accept-Encoding")]), ttl),
            Some(ttl)
        );
    }
}
