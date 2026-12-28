//! A browser agents drive over the Chrome DevTools Protocol: Chrome, Chromium, or Edge, started
//! with its own profile under Imperium's data folder (never the user's), visible or headless.
//!
//! The daemon owns one [`BrowserService`]. It runs one browser process per profile and gives
//! each session a [`Browser`] of its own in it: a browser context (an isolated cookie jar, or
//! the profile's default one) holding only that session's tabs. The pieces:
//!
//! - [`conn`]: the process's one debugger connection, shared by every session in it;
//! - [`host`]: starting a process through a [`Launcher`] and waiting until it is ready;
//! - [`proxy`]: the daemon's proxy, the only way out of a process, which refuses private addresses;
//! - [`session`]: a session's tabs and the actions on them ([`Browser`]);
//! - [`input`]: clicks, keys and form values as the browser's own input events, and the one
//!   key table the agent's tools and the user's panel share;
//! - [`page_model`]: the page as an agent reads it (the accessibility tree with refs, what is
//!   visible, what is masked, how page content is framed as data), and [`find`], the model
//!   `browser_find` falls back on;
//! - [`screencast`]: the live picture of a tab, while something shows it;
//! - [`shot`]: pictures of the page for a model that reads images, secrets blacked out;
//! - [`service`]: which process a session's context goes in, and the bounds on them;
//! - [`tools`]: the `browser_*` tools ([`BrowserTools`]) and the user's takeover.

use std::path::{Path, PathBuf};
use std::time::Duration;

mod blob;
mod cleanup;
mod conn;
mod cookies;
mod diagnostics;
mod fetch_guard;
#[cfg(test)]
mod fetch_guard_tests;
mod find;
mod guards;
mod host;
pub mod import;
mod input;
#[cfg(test)]
mod input_tests;
mod page_model;
mod pane;
mod proxy;
#[cfg(test)]
mod read_tests;
mod screencast;
mod service;
mod session;
mod shot;
#[cfg(test)]
mod shot_tests;
mod sites;
#[cfg(test)]
mod testing;
pub use sites::{FILE_NAME as SITES_FILE_NAME, SiteStore, Verdict as SiteVerdictOnFile};
mod tools;

pub use cookies::{BrowserPolicy, CookieBadge, SIGNED_IN_REFUSED};
pub use find::{FindFuture, FindModel, FindRequest};
pub use host::{DirectLauncher, Launched, Launcher};
pub use pane::{MousePhase, PaneInput};
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub use proxy::allow_loopback_for_tests;
pub use proxy::{
    PortGrant, PreviewPorts, ProxyConfig, ProxyLimits, SessionPorts, SystemUpstream, Upstream,
};
pub use screencast::Screencast;
pub use service::{Bounds, BrowserConfig, BrowserService, ProfileMode};
pub use session::Browser;
pub(crate) use tools::escaped;
#[cfg(test)]
pub(crate) use tools::size_label;
pub use tools::{BROWSER_INSTRUCTIONS, BrowserSetup, BrowserTools, Takeover, USER_DRIVING};
#[cfg(test)]
pub(crate) use tools::{BROWSER_TOOLS, render_notices, render_tabs};

/// Longest one quick request to the browser's debugger (listing or closing tabs) may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);
/// Longest page text returned by `read`.
#[cfg(test)]
const MAX_TEXT: usize = 20_000;
/// How much of the browser's output an error reports, in bytes and in lines.
const LOG_TAIL: usize = 2_000;
const LOG_LINES: usize = 10;
/// The most tabs open at once in a session, the pages a page opens by itself included; further
/// ones are closed again.
pub const MAX_TABS: usize = 8;
/// How long, after an action, to wait for the browser to report a download the action started.
const DOWNLOAD_POLL: Duration = Duration::from_millis(150);
/// Downloads remembered so the agent can save one without naming its URL.
const MAX_PENDING_DOWNLOADS: usize = 10;

/// What the page looks like after an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub url: String,
    pub title: String,
    /// A JPEG screenshot, base64-encoded.
    pub screenshot: String,
    /// The tab this is (the active one), as `browser_tabs` names it.
    pub tab: String,
    /// Every open tab, in the order they were opened.
    pub tabs: Vec<TabInfo>,
}

/// One open tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabInfo {
    pub id: String,
    pub url: String,
    pub title: String,
    pub active: bool,
}

/// A download a page started, which the browser refused (downloads are denied; the agent saves
/// one deliberately with `browser_download`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDownload {
    pub url: String,
    /// The name the page suggested; page-controlled, so not trusted as a file name.
    pub filename: String,
}

/// Chrome, Chromium, or Edge in its usual install location, or on `PATH`.
pub fn find_browser() -> Option<PathBuf> {
    let candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        ]
    } else if cfg!(target_os = "macos") {
        &[
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ]
    } else {
        &[]
    };
    if let Some(found) = candidates
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
    {
        return Some(found);
    }
    let names = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
    ];
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
}

/// The browser for a test that needs one: where it is installed; where it is not, a skip with a
/// note, except where a browser is required: `IMPERIUM_REQUIRE_BROWSER=1` (CI's Rust job sets
/// it; its runners have Chrome installed) or the `CI` variable. There its absence fails the
/// test, which would otherwise pass without testing anything (the real-browser proxy tests, an
/// `off` context's own proxy among them).
#[doc(hidden)]
pub fn browser_for_tests() -> Option<PathBuf> {
    let found = find_browser();
    if found.is_none() {
        let required = std::env::var("IMPERIUM_REQUIRE_BROWSER").as_deref() == Ok("1")
            || std::env::var_os("CI").is_some();
        if required {
            panic!(
                "no Chrome, Chromium, or Edge found where a browser is required \
                 (IMPERIUM_REQUIRE_BROWSER or CI); the browser tests would not run"
            );
        }
        eprintln!("no Chrome, Chromium, or Edge found; skipping");
    }
    found
}

/// The last part of the browser's output, for error messages: at most `LOG_LINES` lines, with
/// the debugging endpoint hidden (see `redact`).
fn log_tail(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    let tail = &bytes[bytes.len().saturating_sub(LOG_TAIL)..];
    let text = String::from_utf8_lossy(tail);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let lines = &lines[lines.len().saturating_sub(LOG_LINES)..];
    if lines.is_empty() {
        "none".into()
    } else {
        redact(&lines.join("\n"))
    }
}

/// `text` without the browser's debugging endpoint. Errors go to the model, and the address the
/// browser prints (`DevTools listening on ws://127.0.0.1:<port>/devtools/browser/<id>`) would let
/// it drive the browser directly, past the approvals and the refusal of `file:` URLs. Every word
/// naming a socket address or a debugger path is replaced.
fn redact(text: &str) -> String {
    text.lines()
        .map(|line| {
            line.split(' ')
                .map(|word| {
                    if names_endpoint(word) {
                        "[redacted]"
                    } else {
                        word
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn names_endpoint(word: &str) -> bool {
    [
        "ws://",
        "wss://",
        "/devtools/",
        "127.0.0.1:",
        "localhost:",
        "[::1]:",
    ]
    .iter()
    .any(|marker| word.contains(marker))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTENING: &str =
        "DevTools listening on ws://127.0.0.1:9222/devtools/browser/0a1b2c3d-secret";

    #[test]
    fn the_debugging_endpoint_is_hidden_and_the_tail_is_short() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let mut text = format!("{LISTENING}\n");
        for n in 0..30 {
            text.push_str(&format!("line {n}\n"));
        }
        text.push_str("error sending request for url (http://127.0.0.1:9222/json/list)\n");
        std::fs::write(&path, &text).unwrap();
        let tail = log_tail(&path);
        assert_eq!(tail.lines().count(), LOG_LINES, "{tail}");
        assert!(tail.contains("line 29"), "{tail}");
        assert!(!tail.contains("ws://") && !tail.contains("9222"), "{tail}");

        std::fs::write(&path, LISTENING).unwrap();
        let tail = log_tail(&path);
        assert_eq!(tail, "DevTools listening on [redacted]");
        assert!(!tail.contains("secret"));

        for hidden in [
            "ws://localhost:1/devtools/page/x",
            "wss://host/x",
            "http://localhost:5/json/list",
            "http://[::1]:5/json",
            "/devtools/browser/abc",
        ] {
            assert_eq!(
                redact(&format!("a {hidden} b")),
                "a [redacted] b",
                "{hidden}"
            );
        }
        assert_eq!(redact("plain words only"), "plain words only");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(log_tail(&path), "none");
    }
}
