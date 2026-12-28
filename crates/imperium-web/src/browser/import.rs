//! Reading one site's cookies from another browser's store, to sign this browser in to it.
//!
//! A library with no caller of its own: [`list_profiles`], [`Importer::count`] and
//! [`Importer::read`]. Nothing here works around a browser's protection: no injection, no
//! elevation, no copied keys, no start of the other browser. A value it cannot open with the
//! user's own system key is counted by reason ([`SkipReason`]) and left where it is.
//!
//! The source is never written. A database is opened immutable; one with a write-ahead log or a
//! rollback journal is copied first, with it, into a user-only folder under the browser data
//! folder, and the copy is removed when the call ends, however it ends. Cookie values and names are in no `Debug` output and no
//! error text. The calls block (files, SQLite, a system prompt): call them off the async runtime.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use imperium_policy::browser_sites::site_of;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use serde_json::{Value, json};
use url::{Host, Url};
use zeroize::Zeroizing;

mod chromium;
mod firefox;
mod keys;

pub use keys::{KeyRequest, KeySource, KeyUnavailable, SystemKeys};

/// The folder for private copies, under the browser data folder.
const COPIES: &str = "import-copies";

/// The operating system a profile's files are laid out and sealed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Windows,
    MacOs,
    Linux,
}

impl System {
    /// The system this daemon runs on.
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// A browser cookies can be read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BrowserKind {
    Chrome,
    Chromium,
    Edge,
    Brave,
    Firefox,
}

impl BrowserKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Chromium => "Chromium",
            Self::Edge => "Edge",
            Self::Brave => "Brave",
            Self::Firefox => "Firefox",
        }
    }
}

/// One profile of another browser, as [`list_profiles`] found it. A caller names a source by
/// [`Profile::id`], never by a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    browser: BrowserKind,
    system: System,
    id: String,
    name: String,
    folder: String,
    dir: PathBuf,
    /// The folder holding Chromium's `Local State`; the profile's parent.
    user_data: PathBuf,
}

impl Profile {
    fn new(browser: BrowserKind, system: System, root: usize, dir: PathBuf) -> Self {
        let folder = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let user_data = dir.parent().map(Path::to_path_buf).unwrap_or_default();
        Self {
            browser,
            system,
            id: format!("{}:{root}:{folder}", browser.name().to_ascii_lowercase()),
            name: folder.clone(),
            folder,
            dir,
            user_data,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn browser(&self) -> BrowserKind {
        self.browser
    }

    /// The name the user gave the profile. It may hold a person's name or address, so it is
    /// for a dialog only, never a log or a record.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The profile's folder name (`Default`, `Profile 1`), which errors use.
    pub fn folder(&self) -> &str {
        &self.folder
    }

    /// Where the profile keeps its cookies.
    fn database(&self) -> PathBuf {
        if self.browser == BrowserKind::Firefox {
            return self.dir.join("cookies.sqlite");
        }
        let network = self.dir.join("Network").join("Cookies");
        if network.exists() {
            network
        } else {
            self.dir.join("Cookies")
        }
    }

    fn error(&self, kind: Failure) -> ImportError {
        let (browser, profile) = (self.browser.name(), self.folder.clone());
        match kind {
            Failure::Missing => ImportError::Missing { browser, profile },
            Failure::Locked => ImportError::Locked { browser, profile },
            Failure::Newer(found) => ImportError::NewerSchema {
                browser,
                profile,
                found,
            },
            Failure::Unreadable => ImportError::Unreadable { browser, profile },
            Failure::Changing => ImportError::Changing { browser, profile },
            Failure::Copy => ImportError::Copy { browser, profile },
        }
    }
}

/// The profiles of the supported browsers in this user's home folder.
pub fn list_profiles() -> Vec<Profile> {
    std::env::home_dir()
        .map(|home| list_profiles_in(System::current(), &home))
        .unwrap_or_default()
}

/// The profiles under `home`, laid out as `system` lays them out.
pub fn list_profiles_in(system: System, home: &Path) -> Vec<Profile> {
    let mut profiles = Vec::new();
    for (root, (browser, path)) in roots(system).iter().enumerate() {
        let root_dir = path
            .split('/')
            .fold(home.to_path_buf(), |dir, part| dir.join(part));
        if *browser == BrowserKind::Firefox {
            profiles.extend(firefox::profiles(system, root, &root_dir));
        } else {
            profiles.extend(chromium::profiles(*browser, system, root, &root_dir));
        }
    }
    profiles
}

/// Where each system keeps each browser's data, relative to the home folder.
fn roots(system: System) -> &'static [(BrowserKind, &'static str)] {
    use BrowserKind::{Brave, Chrome, Chromium, Edge, Firefox};
    match system {
        System::Windows => &[
            (Chrome, "AppData/Local/Google/Chrome/User Data"),
            (Chromium, "AppData/Local/Chromium/User Data"),
            (Edge, "AppData/Local/Microsoft/Edge/User Data"),
            (Brave, "AppData/Local/BraveSoftware/Brave-Browser/User Data"),
            (Firefox, "AppData/Roaming/Mozilla/Firefox"),
        ],
        System::MacOs => &[
            (Chrome, "Library/Application Support/Google/Chrome"),
            (Chromium, "Library/Application Support/Chromium"),
            (Edge, "Library/Application Support/Microsoft Edge"),
            (
                Brave,
                "Library/Application Support/BraveSoftware/Brave-Browser",
            ),
            (Firefox, "Library/Application Support/Firefox"),
        ],
        System::Linux => &[
            (Chrome, ".config/google-chrome"),
            (Chromium, ".config/chromium"),
            (Edge, ".config/microsoft-edge"),
            (Brave, ".config/BraveSoftware/Brave-Browser"),
            (Firefox, ".mozilla/firefox"),
            (Chromium, "snap/chromium/common/chromium"),
            (Firefox, "snap/firefox/common/.mozilla/firefox"),
            (Firefox, ".var/app/org.mozilla.firefox/.mozilla/firefox"),
        ],
    }
}

/// The one site an import is for: a registrable domain or a host below one, an IP address, or
/// `localhost`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    host: String,
    /// The registrable domain; `None` for an address or `localhost`, which match exactly.
    domain: Option<String>,
}

impl Site {
    /// Reads a site as the user or `site_of` writes it (`example.com`, `example.com:8443`).
    /// Public suffixes (`co.uk`, `github.io`, a bare TLD), wildcards, userinfo and paths are
    /// refused. A port is dropped: cookies have none.
    pub fn parse(input: &str) -> Result<Self, ImportError> {
        let input = input.trim();
        if input.is_empty() || input.contains(['*', '@', '/', '\\', '?', '#']) {
            return Err(ImportError::InvalidSite);
        }
        let url = Url::parse(&format!("https://{input}")).map_err(|_| ImportError::InvalidSite)?;
        let normal = site_of(url.as_str()).ok_or(ImportError::InvalidSite)?;
        let host = match url.port() {
            Some(port) => normal
                .strip_suffix(&format!(":{port}"))
                .unwrap_or(&normal)
                .to_string(),
            None => normal,
        };
        let exact = host == "localhost" || !matches!(url.host(), Some(Host::Domain(_)));
        let domain = if exact {
            None
        } else {
            let domain = psl::domain_str(&host).ok_or(ImportError::InvalidSite)?;
            Some(domain.to_string())
        };
        Ok(Self { host, domain })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// Whether a cookie of `host_key` belongs to this site: the host or a dot-subdomain of it
    /// with the same registrable domain, so a tenant under a private suffix is not swept in.
    /// Cookies of a parent domain are not taken.
    fn includes(&self, host_key: &str) -> bool {
        let bare = host_key.strip_prefix('.').unwrap_or(host_key);
        match &self.domain {
            None => unbracketed(bare) == unbracketed(&self.host),
            Some(domain) => {
                (bare == self.host
                    || bare
                        .strip_suffix(&self.host)
                        .is_some_and(|head| head.ends_with('.')))
                    && psl::domain_str(bare) == Some(domain.as_str())
            }
        }
    }

    /// The bound parameters of the query that selects this site's rows: the host, the domain
    /// cookie's spelling of it (for an IPv6 address, the bare one), and the `LIKE` pattern (escape `\`) for its subdomains.
    fn query_parameters(&self) -> [String; 3] {
        let escaped = self
            .host
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        // Firefox writes an IPv6 host without the brackets.
        let other = match self.host.strip_prefix('[') {
            Some(inner) => inner.trim_end_matches(']').to_string(),
            None => format!(".{}", self.host),
        };
        [self.host.clone(), other, format!("%.{escaped}")]
    }
}

fn unbracketed(host: &str) -> &str {
    host.trim_start_matches('[').trim_end_matches(']')
}

/// Why a cookie of the site is left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SkipReason {
    /// Sealed by the browser to itself (app-bound encryption): never worked around.
    AppBound,
    /// A sealed or stored form this does not know.
    UnknownFormat,
    /// The user's system key was refused or is not there.
    KeyUnavailable,
    /// The key did not open the value.
    Undecryptable,
    /// The value was sealed for another host.
    HostMismatch,
    /// A Firefox container or private-window cookie.
    Container,
    /// A partitioned cookie, which may not become an unpartitioned one.
    Partitioned,
    Expired,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AppBound => "app_bound",
            Self::UnknownFormat => "unknown_format",
            Self::KeyUnavailable => "key_unavailable",
            Self::Undecryptable => "undecryptable",
            Self::HostMismatch => "host_mismatch",
            Self::Container => "container",
            Self::Partitioned => "partitioned",
            Self::Expired => "expired",
        }
    }
}

/// How many cookies were left out, by reason.
pub type Skipped = BTreeMap<SkipReason, usize>;

/// What an import of a site would find, from the stores' plain columns alone: no key is asked
/// for and nothing is opened, so `readable` is what can be tried.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub readable: usize,
    pub skipped: Skipped,
}

/// What [`Importer::read`] got. No `Debug`: it holds the values.
pub struct Cookies {
    pub cookies: Vec<Cookie>,
    pub skipped: Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SameSite {
    None,
    Lax,
    Strict,
}

/// One cookie. No `Debug`, `Clone` or `Serialize`: its value is a sign-in secret and is wiped
/// when dropped.
pub struct Cookie {
    /// A leading dot marks a domain cookie; without one the cookie is host-only.
    host: String,
    name: String,
    value: Zeroizing<String>,
    path: String,
    /// Seconds since 1970; `None` for a session cookie.
    expires: Option<i64>,
    secure: bool,
    http_only: bool,
    same_site: Option<SameSite>,
}

impl Cookie {
    /// The cookie as `Storage.setCookies` takes it, with its scope kept: a host-only cookie is
    /// given by `url` with no `domain`. The answer holds the value in plain text: send it and
    /// drop it, never log it.
    pub fn param(&self) -> Value {
        let mut param = json!({
            "name": self.name,
            "value": self.value.as_str(),
            "path": self.path,
            "secure": self.secure,
            "httpOnly": self.http_only,
        });
        if self.host.starts_with('.') {
            param["domain"] = json!(self.host);
        } else {
            let scheme = if self.secure { "https" } else { "http" };
            let host = if self.host.contains(':') && !self.host.starts_with('[') {
                format!("[{}]", self.host)
            } else {
                self.host.clone()
            };
            param["url"] = json!(format!("{scheme}://{host}/"));
        }
        if let Some(expires) = self.expires {
            param["expires"] = json!(expires);
        }
        match self.same_site {
            // The browser refuses `None` without `Secure`, and with it the whole batch.
            Some(SameSite::None) if self.secure => param["sameSite"] = json!("None"),
            Some(SameSite::Lax) => param["sameSite"] = json!("Lax"),
            Some(SameSite::Strict) => param["sameSite"] = json!("Strict"),
            Some(SameSite::None) | None => {}
        }
        param
    }
}

/// Why a store gave nothing. It names the browser and the profile's folder, never a path or
/// anything a database holds.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    #[error(
        "not a site cookies can be imported for: name one domain such as example.com (not a \
         public suffix), an IP address or localhost"
    )]
    InvalidSite,
    #[error("{browser} profile \"{profile}\" has no cookie database")]
    Missing {
        browser: &'static str,
        profile: String,
    },
    #[error(
        "the cookie database of {browser} profile \"{profile}\" is locked; close {browser} and \
         try again"
    )]
    Locked {
        browser: &'static str,
        profile: String,
    },
    #[error(
        "the cookie database of {browser} profile \"{profile}\" is newer (version {found}) than \
         Imperium reads"
    )]
    NewerSchema {
        browser: &'static str,
        profile: String,
        found: i64,
    },
    #[error("the cookie database of {browser} profile \"{profile}\" could not be read")]
    Unreadable {
        browser: &'static str,
        profile: String,
    },
    #[error(
        "the cookie database of {browser} profile \"{profile}\" changed while it was copied; \
         close {browser} and try again"
    )]
    Changing {
        browser: &'static str,
        profile: String,
    },
    #[error("could not make a private copy of {browser} profile \"{profile}\"'s cookie database")]
    Copy {
        browser: &'static str,
        profile: String,
    },
}

#[derive(Debug, Clone, Copy)]
enum Failure {
    Missing,
    Locked,
    Newer(i64),
    Unreadable,
    Changing,
    Copy,
}

/// Reads other browsers' cookie stores, with `keys` for the system's keys.
#[derive(Debug)]
pub struct Importer<K = SystemKeys> {
    copies: PathBuf,
    keys: K,
}

impl Importer {
    /// `browser_data` is Imperium's own browser data folder, which file tools cannot reach.
    pub fn new(browser_data: &Path) -> Self {
        Self::with_keys(browser_data, SystemKeys)
    }
}

impl<K: KeySource> Importer<K> {
    pub fn with_keys(browser_data: &Path, keys: K) -> Self {
        Self {
            copies: browser_data.join(COPIES),
            keys,
        }
    }

    /// How many of the site's cookies could be tried and how many are left out, by reason. No
    /// value is read and no key asked for.
    pub fn count(&self, site: &Site, profile: &Profile) -> Result<Counts, ImportError> {
        let source = Source::open(&self.copies, profile)?;
        let counts = if profile.browser == BrowserKind::Firefox {
            firefox::count(&source.connection, site, profile)
        } else {
            chromium::count(&source.connection, site, profile)
        };
        counts.map_err(|failure| profile.error(failure))
    }

    /// The site's cookies, ready for `Storage.setCookies`. This may make the system prompt for
    /// the browser's key, once; a refusal leaves the sealed cookies out.
    pub fn read(&self, site: &Site, profile: &Profile) -> Result<Cookies, ImportError> {
        let source = Source::open(&self.copies, profile)?;
        let cookies = if profile.browser == BrowserKind::Firefox {
            firefox::read(&source.connection, site, profile)
        } else {
            chromium::read(&source.connection, site, profile, &self.keys)
        };
        cookies.map_err(|failure| profile.error(failure))
    }
}

/// Removes copies a stopped daemon left behind. For the daemon's start, before any import.
pub fn sweep_leftovers(browser_data: &Path) -> io::Result<()> {
    match fs::remove_dir_all(browser_data.join(COPIES)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// What a failed query says about the store; never the database's own message.
fn query_failure(error: rusqlite::Error) -> Failure {
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Failure::Locked,
        _ => Failure::Unreadable,
    }
}

fn file_failure(error: &io::Error, otherwise: Failure) -> Failure {
    // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION: Chromium holds its cookie file on
    // Windows.
    if cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)) {
        Failure::Locked
    } else if error.kind() == io::ErrorKind::NotFound {
        Failure::Missing
    } else {
        otherwise
    }
}

/// An open cookie database: the source itself, or a private copy of it.
struct Source {
    // Dropped before the copy it reads is removed.
    connection: Connection,
    _copy: Option<PrivateCopy>,
}

impl Source {
    fn open(copies: &Path, profile: &Profile) -> Result<Self, ImportError> {
        Self::open_database(copies, &profile.database()).map_err(|failure| profile.error(failure))
    }

    fn open_database(copies: &Path, database: &Path) -> Result<Self, Failure> {
        fs::File::open(database).map_err(|error| file_failure(&error, Failure::Unreadable))?;
        let log = beside(database, "-wal");
        // Chromium keeps a rollback journal: during a transaction, or after a crash in one, the
        // database is partly written and only the journal holds the committed pages.
        let journal = beside(database, "-journal");
        let stamps = || (stamp(database), stamp(&log), stamp(&journal));
        let before = stamps();
        let holds = |file: &Option<(u64, _)>| file.as_ref().is_some_and(|(length, _)| *length > 0);
        let logged = holds(&before.1);
        let journaled = holds(&before.2);
        if !logged && !journaled {
            // Immutable: SQLite takes no lock and makes no file beside the source.
            let mut uri = Url::from_file_path(database).map_err(|()| Failure::Unreadable)?;
            uri.set_query(Some("immutable=1"));
            let connection = Connection::open_with_flags(
                uri.as_str(),
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_URI
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(query_failure)?;
            return Ok(Self {
                connection,
                _copy: None,
            });
        }
        let copy = PrivateCopy::make(copies).map_err(|_| Failure::Copy)?;
        let target = copy.dir.join("cookies");
        copy_private(database, &target).map_err(|error| file_failure(&error, Failure::Copy))?;
        for (present, from, suffix) in [(logged, &log, "-wal"), (journaled, &journal, "-journal")] {
            if present {
                copy_private(from, &beside(&target, suffix))
                    .map_err(|error| file_failure(&error, Failure::Changing))?;
            }
        }
        if before != stamps() {
            return Err(Failure::Changing);
        }
        // Not immutable, so that the log is applied or the journal rolled back; the writes go to
        // the copy's own files.
        let connection = Connection::open_with_flags(
            &target,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(query_failure)?;
        Ok(Self {
            connection,
            _copy: Some(copy),
        })
    }
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

fn stamp(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    fs::metadata(path)
        .ok()
        .map(|metadata| (metadata.len(), metadata.modified().ok()))
}

/// A folder of the user's alone holding one copy, removed on drop.
struct PrivateCopy {
    dir: PathBuf,
}

impl PrivateCopy {
    fn make(copies: &Path) -> io::Result<Self> {
        create_private_dir(copies)?;
        restrict_folder(copies)?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let dir = copies.join(imperium_api::encoding::hex(&random));
        create_private_dir(&dir)?;
        Ok(Self { dir })
    }
}

impl Drop for PrivateCopy {
    fn drop(&mut self) {
        if fs::remove_dir_all(&self.dir).is_err() {
            // The next daemon start sweeps it.
            tracing::warn!("a private copy of a cookie database could not be removed");
        }
    }
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

#[cfg(unix)]
fn restrict_folder(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

/// A protected DACL for the current user, inherited by what is made inside.
#[cfg(windows)]
fn restrict_folder(path: &Path) -> io::Result<()> {
    imperium_ipc::restrict_folder_to_current_user(path)
}

#[cfg(not(any(unix, windows)))]
fn restrict_folder(_path: &Path) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Copies `from` into a new file that only the user can read.
fn copy_private(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = fs::File::open(from)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    io::copy(&mut source, &mut options.open(to)?)?;
    Ok(())
}

#[cfg(test)]
mod tests;
