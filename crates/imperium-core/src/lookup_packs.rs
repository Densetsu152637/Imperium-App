//! The lookup pack store: `<data>/lookup/packs/<pack>/<version>/`, filled only from the lock
//! file compiled into this build. Nothing here runs by itself: an install is a user's own call.
//!
//! The daemon's marker of each installed pack (hash, size, modification time, last full hash)
//! is kept in `<data>/lookup/state.json`, not beside the pack. The hash a served pack must have
//! comes from the compiled lock, and only [`Hashed`], which lives in memory, lets it be skipped.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imperium_lookup::hash::{rehash_due, sha256_file};
use imperium_protocol::methods::{LookupPack, LookupPacksResult};
use reqwest::Url;
use serde::{Deserialize, Serialize};

/// The pinned packs of this build.
pub const LOCK: &str = include_str!("../../../packs/lookup.lock");
/// `lookup.disk_budget_mb`. The settings table has no row for it yet, so the default is fixed.
pub const DISK_BUDGET_MB: u64 = 1500;

const ATTEMPTS: u32 = 4;
const REDIRECTS: u32 = 5;
const LICENCE_CAP: u64 = 1 << 20;
const PACK_FILE: &str = "pack.db";

/// The lock file, with only the fields the installer reads.
#[derive(Debug, Clone, Deserialize)]
pub struct Lock {
    pub schema: u32,
    #[serde(default)]
    pub pack: Vec<Entry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    pub name: String,
    pub version: String,
    pub tier: String,
    pub licence: String,
    pub attribution: String,
    pub share_alike: bool,
    #[serde(default)]
    pub licence_cleared: bool,
    #[serde(default = "licence_name")]
    pub licence_file: String,
    pub release: Release,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub state: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub redirect_hosts: Vec<String>,
    #[serde(default)]
    pub licence_sha256: String,
}

fn licence_name() -> String {
    "LICENSE".to_owned()
}

/// A name that is safe as one folder or file name.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

impl Lock {
    /// Parses a lock file and refuses names that would leave the store.
    pub fn parse(text: &str) -> Result<Lock, String> {
        let lock: Lock = toml::from_str(text).map_err(|error| format!("lookup lock: {error}"))?;
        if lock.schema != 1 {
            return Err("lookup lock: unknown format".into());
        }
        for entry in &lock.pack {
            if ![&entry.name, &entry.version, &entry.licence_file]
                .iter()
                .all(|name| plain(name))
                || entry.licence_file == PACK_FILE
            {
                return Err("lookup lock: a pack has an unsafe name".into());
            }
        }
        Ok(lock)
    }

    fn entry(&self, name: &str) -> Option<&Entry> {
        self.pack.iter().find(|entry| entry.name == name)
    }
}

impl Entry {
    pub fn core(&self) -> bool {
        self.tier == "core"
    }

    /// Why this entry cannot be installed, if it cannot.
    fn blocked(&self) -> Option<&'static str> {
        let release = &self.release;
        if release.state != "built" {
            Some("it is not published yet")
        } else if self.share_alike && !self.licence_cleared {
            Some("its share-alike licence is not cleared")
        } else if release.url.is_empty()
            || release.size == 0
            || release.sha256.len() != 64
            || release.licence_sha256.len() != 64
        {
            Some("its release entry is incomplete")
        } else {
            None
        }
    }
}

/// One hop of a download.
pub enum Reply {
    /// The server points elsewhere. The installer decides whether to follow.
    Redirect(String),
    /// The bytes from offset `start`: the one asked for, or 0 when the range was ignored.
    Body { start: u64, reader: Box<dyn Read> },
}

/// Reads one address without following redirects. Errors must not hold the address.
pub trait PackSource {
    fn get(&self, url: &Url, from: u64) -> Result<Reply, String>;
}

/// What the installer needs from the machine.
pub struct Installer<'a> {
    pub data_dir: &'a Path,
    pub lock: &'a Lock,
    pub source: &'a dyn PackSource,
    /// Free bytes on the drive of a path; `None` when unknown, which refuses the install.
    pub free_bytes: &'a dyn Fn(&Path) -> Option<u64>,
    pub sleep: &'a dyn Fn(Duration),
    pub budget_bytes: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    packs: BTreeMap<String, Marker>,
    /// Core packs the user removed: a core install does not bring them back.
    #[serde(default)]
    removed: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Marker {
    version: String,
    sha256: String,
    size: u64,
    modified: u64,
    hashed_at: u64,
}

/// Installs and removals run one at a time.
static CHANGES: Mutex<()> = Mutex::new(());

fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("lookup")
}

fn pack_dir(data_dir: &Path, name: &str, version: &str) -> PathBuf {
    root(data_dir).join("packs").join(name).join(version)
}

fn state(data_dir: &Path) -> State {
    fs::read(root(data_dir).join("state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save(data_dir: &Path, state: &State) -> Result<(), String> {
    let folder = root(data_dir);
    let text = serde_json::to_vec_pretty(state).map_err(|error| error.to_string())?;
    let next = folder.join("state.json.new");
    fs::create_dir_all(&folder)
        .and_then(|()| fs::write(&next, text))
        .and_then(|()| fs::rename(&next, folder.join("state.json")))
        .map_err(|error| format!("cannot record the lookup packs: {error}"))
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn stat(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), seconds(meta.modified().ok()?)))
}

fn installed(data_dir: &Path, state: &State, entry: &Entry) -> bool {
    state.packs.get(&entry.name).is_some_and(|marker| {
        marker.version == entry.version
            && pack_dir(data_dir, &entry.name, &entry.version)
                .join(PACK_FILE)
                .is_file()
    })
}

/// Every pack of the lock and whether it is installed.
pub fn view(data_dir: &Path, lock: &Lock) -> LookupPacksResult {
    let state = state(data_dir);
    LookupPacksResult {
        packs: lock
            .pack
            .iter()
            .map(|entry| LookupPack {
                id: entry.name.clone(),
                version: entry.version.clone(),
                licence: entry.licence.clone(),
                attribution: entry.attribution.clone(),
                bytes: entry.release.size,
                digest: entry.release.sha256.clone(),
                url: entry.release.url.clone(),
                core: entry.core(),
                installed: installed(data_dir, &state, entry),
            })
            .collect(),
    }
}

/// A file's size and modification time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    size: u64,
    modified: SystemTime,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Stamp> {
        let meta = fs::metadata(path).ok()?;
        Some(Stamp {
            size: meta.len(),
            modified: meta.modified().ok()?,
        })
    }
}

/// The pack files this run of the program has hashed itself. A new process starts empty.
#[derive(Debug, Default)]
pub struct Hashed(Mutex<BTreeMap<PathBuf, Seen>>);

#[derive(Debug)]
struct Seen {
    stamp: Stamp,
    sha256: String,
    at: SystemTime,
}

impl Hashed {
    pub const fn new() -> Self {
        Hashed(Mutex::new(BTreeMap::new()))
    }

    /// Records that the file at `path` had `sha256`. `stamp` is taken before the file is read,
    /// so a change made during the read is seen.
    pub fn record(&self, path: &Path, stamp: Stamp, sha256: &str, now: SystemTime) {
        let seen = Seen {
            stamp,
            sha256: sha256.to_ascii_lowercase(),
            at: now,
        };
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(path.to_owned(), seen);
    }

    /// True while the file still has the size and time it had when it was found to have
    /// `sha256`, less than seven days ago.
    fn vouches(&self, path: &Path, sha256: &str, now: SystemTime) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(path)
            .is_some_and(|seen| {
                Stamp::of(path) == Some(seen.stamp)
                    && seen.sha256.eq_ignore_ascii_case(sha256)
                    && !rehash_due(seen.at, now)
            })
    }
}

/// An installed pack to hand to the reference server, with the lock's hash of it unless this
/// run has already checked the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServedPack {
    pub name: String,
    pub path: PathBuf,
    pub sha256: Option<String>,
}

/// The enabled packs: the installed core ones (no setting names others yet).
pub fn served(data_dir: &Path, lock: &Lock, hashed: &Hashed, now: SystemTime) -> Vec<ServedPack> {
    let state = state(data_dir);
    lock.pack
        .iter()
        .filter(|entry| entry.core() && installed(data_dir, &state, entry))
        .map(|entry| {
            let path = pack_dir(data_dir, &entry.name, &entry.version).join(PACK_FILE);
            let expected = &entry.release.sha256;
            let check = !hashed.vouches(&path, expected, now);
            ServedPack {
                name: entry.name.clone(),
                sha256: check.then(|| expected.to_ascii_lowercase()),
                path,
            }
        })
        .collect()
}

/// Removes packs. A removed core pack is remembered and not fetched again unasked.
pub fn remove(data_dir: &Path, lock: &Lock, names: &[String]) -> Result<(), String> {
    let _one = CHANGES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut state = state(data_dir);
    if let Some(unknown) = names.iter().find(|name| {
        !plain(name) || (lock.entry(name).is_none() && !state.packs.contains_key(*name))
    }) {
        return Err(format!("there is no lookup pack named {unknown:?}"));
    }
    for name in names {
        for folder in ["packs", "staging"] {
            match fs::remove_dir_all(root(data_dir).join(folder).join(name)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("cannot remove the pack {name}: {error}"));
                }
                _ => {}
            }
        }
        state.packs.remove(name);
        if lock.entry(name).is_some_and(Entry::core) {
            state.removed.insert(name.clone());
        }
    }
    save(data_dir, &state)
}

/// Why a download stopped, and whether another attempt may help.
enum Stop {
    Retry(String),
    Refuse(String),
}

impl Installer<'_> {
    /// Installs the named packs, or with no names the published core packs the user has not
    /// removed. Everything is checked before anything is fetched.
    pub fn install(&self, names: &[String], accepted: &[String]) -> Result<(), String> {
        let _one = CHANGES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut state = state(self.data_dir);
        let mut wanted: Vec<&Entry> = Vec::new();
        if names.is_empty() {
            wanted.extend(self.lock.pack.iter().filter(|entry| {
                entry.core() && entry.blocked().is_none() && !state.removed.contains(&entry.name)
            }));
        }
        for name in names {
            let entry = self
                .lock
                .entry(name)
                .ok_or_else(|| format!("there is no lookup pack named {name:?}"))?;
            if let Some(why) = entry.blocked() {
                return Err(format!("{name} cannot be installed: {why}"));
            }
            if !entry.core()
                && !accepted
                    .iter()
                    .any(|a| *a == entry.name || *a == entry.licence)
            {
                return Err(format!(
                    "{name} needs your approval of its licence: {}",
                    entry.licence
                ));
            }
            if !wanted.iter().any(|w| w.name == entry.name) {
                wanted.push(entry);
            }
        }
        wanted.retain(|entry| !installed(self.data_dir, &state, entry));
        if !wanted.is_empty() {
            self.room(&state, &wanted)?;
        }
        for name in names {
            state.removed.remove(name);
        }
        for entry in wanted {
            let marker = self.fetch_pack(entry)?;
            state.packs.insert(entry.name.clone(), marker);
            save(self.data_dir, &state)?;
        }
        save(self.data_dir, &state)?;
        self.drop_old_versions(&state);
        Ok(())
    }

    /// Deletes the version folders no marker names, which the disk budget does not count. One
    /// a running server still holds open is tried again at the next install.
    fn drop_old_versions(&self, state: &State) {
        for (name, marker) in &state.packs {
            let folder = root(self.data_dir).join("packs").join(name);
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                if entry.file_name() != marker.version.as_str()
                    && let Err(error) = fs::remove_dir_all(entry.path())
                {
                    tracing::warn!(pack = %name, %error, "an old lookup pack version was not deleted");
                }
            }
        }
    }

    fn room(&self, state: &State, wanted: &[&Entry]) -> Result<(), String> {
        let add = wanted
            .iter()
            .fold(0u64, |sum, e| sum.saturating_add(e.release.size));
        let used = state
            .packs
            .iter()
            .filter(|(name, _)| !wanted.iter().any(|e| e.name == **name))
            .fold(0u64, |sum, (_, m)| sum.saturating_add(m.size));
        if used.saturating_add(add) > self.budget_bytes {
            return Err(format!(
                "the lookup packs would pass their disk budget of {} MB",
                self.budget_bytes / (1 << 20)
            ));
        }
        if (self.free_bytes)(self.data_dir).is_none_or(|free| free < add) {
            return Err("there is not enough free disk space for the lookup packs".into());
        }
        Ok(())
    }

    fn fetch_pack(&self, entry: &Entry) -> Result<Marker, String> {
        let io = |error: std::io::Error| format!("cannot write the pack {}: {error}", entry.name);
        let release = &entry.release;
        let url = Url::parse(&release.url).map_err(|_| "the lock holds a bad address")?;
        let licence_url = url
            .join(&entry.licence_file)
            .map_err(|_| "the lock holds a bad address")?;
        let staging = root(self.data_dir)
            .join("staging")
            .join(&entry.name)
            .join(&entry.version);
        fs::create_dir_all(&staging).map_err(io)?;

        let licence = staging.join(&entry.licence_file);
        let _ = fs::remove_file(&licence);
        self.download(entry, &licence_url, &url, &licence, LICENCE_CAP, None)?;
        self.matches(&licence, &release.licence_sha256, "licence")?;

        let pack = staging.join(PACK_FILE);
        self.download(entry, &url, &url, &pack, release.size, Some(release.size))?;
        self.matches(&pack, &release.sha256, "pack")?;

        let target = pack_dir(self.data_dir, &entry.name, &entry.version);
        if target.exists() {
            fs::remove_dir_all(&target).map_err(io)?;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(io)?;
        }
        fs::rename(&staging, &target).map_err(io)?;
        let (size, modified) = stat(&target.join(PACK_FILE)).ok_or("the pack is gone")?;
        Ok(Marker {
            version: entry.version.clone(),
            sha256: release.sha256.to_ascii_lowercase(),
            size,
            modified,
            hashed_at: seconds(SystemTime::now()),
        })
    }

    fn matches(&self, file: &Path, expected: &str, what: &str) -> Result<(), String> {
        let found = sha256_file(file).map_err(|error| error.to_string())?;
        if found.eq_ignore_ascii_case(expected) {
            return Ok(());
        }
        let _ = fs::remove_file(file);
        Err(format!(
            "the downloaded {what} does not have the pinned SHA-256"
        ))
    }

    /// Fetches into `file`, resuming what is there. A partial file stays in staging only.
    fn download(
        &self,
        entry: &Entry,
        url: &Url,
        pinned: &Url,
        file: &Path,
        cap: u64,
        exact: Option<u64>,
    ) -> Result<(), String> {
        let mut wait = Duration::from_secs(1);
        for attempt in 1.. {
            match self.attempt(entry, url, pinned, file, cap, exact) {
                Ok(()) => return Ok(()),
                Err(Stop::Retry(why)) if attempt < ATTEMPTS => {
                    tracing::warn!("lookup pack {}: {why}; trying again", entry.name);
                    (self.sleep)(wait);
                    wait *= 2;
                }
                Err(Stop::Retry(why)) => return Err(why),
                Err(Stop::Refuse(why)) => {
                    let _ = fs::remove_file(file);
                    return Err(why);
                }
            }
        }
        unreachable!("the loop returns by the last attempt")
    }

    fn attempt(
        &self,
        entry: &Entry,
        url: &Url,
        pinned: &Url,
        file: &Path,
        cap: u64,
        exact: Option<u64>,
    ) -> Result<(), Stop> {
        let local = |error: std::io::Error| Stop::Refuse(format!("cannot write the pack: {error}"));
        let have = fs::metadata(file).map_or(0, |meta| meta.len());
        if exact == Some(have) {
            return Ok(());
        }
        let mut at = url.clone();
        for _ in 0..=REDIRECTS {
            allowed(&at, pinned, &entry.release.redirect_hosts)?;
            match self.source.get(&at, have).map_err(Stop::Retry)? {
                Reply::Redirect(location) => {
                    at = at
                        .join(&location)
                        .map_err(|_| Stop::Refuse("the download was redirected nowhere".into()))?;
                }
                Reply::Body { start, mut reader } => {
                    if start != 0 && start != have {
                        return Err(Stop::Refuse("the server answered another range".into()));
                    }
                    // Windows refuses to shorten a file that was opened for appending.
                    let mut options = OpenOptions::new();
                    if start == 0 {
                        options.write(true).truncate(true);
                    } else {
                        options.append(true);
                    }
                    let mut out = options.create(true).open(file).map_err(local)?;
                    let written = copy(&mut *reader, &mut out, start, cap)?;
                    return match exact {
                        Some(size) if written < size => {
                            Err(Stop::Retry("the download ended early".into()))
                        }
                        _ => Ok(()),
                    };
                }
            }
        }
        Err(Stop::Refuse("the download was redirected too often".into()))
    }
}

/// HTTPS only, to the host the lock pins or one it lists. Never names the path or query.
fn allowed(url: &Url, pinned: &Url, hosts: &[String]) -> Result<(), Stop> {
    let host = url.host_str().unwrap_or_default();
    let listed = Some(host) == pinned.host_str() || hosts.iter().any(|h| h == host);
    if url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && !host.is_empty()
        && listed
    {
        Ok(())
    } else {
        Err(Stop::Refuse(format!(
            "the download was sent to an address the lock does not allow (host {host:?})"
        )))
    }
}

fn copy(reader: &mut dyn Read, out: &mut File, from: u64, cap: u64) -> Result<u64, Stop> {
    let mut written = from;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| Stop::Retry(format!("the download was interrupted: {error}")))?;
        if read == 0 {
            return Ok(written);
        }
        written = written.saturating_add(read as u64);
        if written > cap {
            return Err(Stop::Refuse(
                "the download is larger than the lock says".into(),
            ));
        }
        out.write_all(&buffer[..read])
            .map_err(|error| Stop::Refuse(format!("cannot write the pack: {error}")))?;
    }
}

/// The real [`PackSource`]. Call it only from a thread that may block.
pub struct HttpSource {
    client: reqwest::Client,
    handle: tokio::runtime::Handle,
}

impl HttpSource {
    pub fn new(handle: tokio::runtime::Handle) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(60))
            .user_agent(concat!("imperium/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| error.to_string())?;
        Ok(HttpSource { client, handle })
    }
}

struct HttpBody {
    response: reqwest::Response,
    handle: tokio::runtime::Handle,
    chunk: Vec<u8>,
    used: usize,
}

impl Read for HttpBody {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        while self.used == self.chunk.len() {
            let next = self
                .handle
                .block_on(self.response.chunk())
                .map_err(|error| std::io::Error::other(error.without_url().to_string()))?;
            let Some(next) = next else { return Ok(0) };
            (self.chunk, self.used) = (next.to_vec(), 0);
        }
        let count = buffer.len().min(self.chunk.len() - self.used);
        buffer[..count].copy_from_slice(&self.chunk[self.used..self.used + count]);
        self.used += count;
        Ok(count)
    }
}

impl PackSource for HttpSource {
    fn get(&self, url: &Url, from: u64) -> Result<Reply, String> {
        let mut request = self.client.get(url.clone());
        if from > 0 {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let response = self
            .handle
            .block_on(request.send())
            .map_err(|error| error.without_url().to_string())?;
        let status = response.status();
        if status.is_redirection() {
            return response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .map(|location| Reply::Redirect(location.to_owned()))
                .ok_or_else(|| "a redirect named no address".to_owned());
        }
        let start = match status.as_u16() {
            200 => 0,
            206 => from,
            code => return Err(format!("the server answered {code}")),
        };
        Ok(Reply::Body {
            start,
            reader: Box::new(HttpBody {
                response,
                handle: self.handle.clone(),
                chunk: Vec::new(),
                used: 0,
            }),
        })
    }
}
