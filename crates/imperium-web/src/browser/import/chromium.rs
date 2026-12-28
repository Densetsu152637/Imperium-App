//! Chromium-family stores (Chrome, Chromium, Edge, Brave): `Cookies`, an SQLite database whose
//! values are sealed with a key the system keeps for the user.

use std::collections::BTreeMap;
use std::fs;
use std::num::NonZeroU32;
use std::path::Path;

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockDecryptMut, KeyIvInit};
use ring::{aead, digest, pbkdf2};
use rusqlite::{Connection, Row, params_from_iter};
use serde::Deserialize;
use zeroize::Zeroizing;

use super::{
    BrowserKind, Cookie, Cookies, Counts, Failure, KeyRequest, KeySource, Profile, SameSite, Site,
    SkipReason, Skipped, System, now, query_failure,
};

/// The newest cookie schema read, and the oldest (partitioned cookies are marked from it on).
const NEWEST: i64 = 24;
const OLDEST: i64 = 15;
/// From this schema on a sealed value starts with the SHA-256 of its host.
const HOST_BOUND: i64 = 24;
/// Seconds between 1601, where Chromium's clock starts, and 1970.
const EPOCH_1601: i64 = 11_644_473_600;

const SALT: &[u8] = b"saltysalt";
const MAC_ROUNDS: NonZeroU32 = NonZeroU32::new(1003).unwrap();
const LINUX_ROUNDS: NonZeroU32 = NonZeroU32::MIN;
/// The fixed password Chromium publishes for `v10` on Linux, where it has no keyring.
pub(super) const LINUX_FIXED: &[u8] = b"peanuts";
const IV: [u8; 16] = [b' '; 16];

/// What of `Local State` names the profiles. Nothing else of the file is kept.
#[derive(Deserialize, Default)]
struct LocalState {
    #[serde(default)]
    profile: ProfileList,
}

#[derive(Deserialize, Default)]
struct ProfileList {
    #[serde(default)]
    info_cache: BTreeMap<String, ProfileInfo>,
}

#[derive(Deserialize)]
struct ProfileInfo {
    #[serde(default)]
    name: String,
}

pub(super) fn profiles(
    browser: BrowserKind,
    system: System,
    root: usize,
    user_data: &Path,
) -> Vec<Profile> {
    let Ok(entries) = fs::read_dir(user_data) else {
        return Vec::new();
    };
    let state: LocalState = fs::read(user_data.join("Local State"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let mut profiles: Vec<Profile> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|dir| {
            dir.join("Network").join("Cookies").is_file() || dir.join("Cookies").is_file()
        })
        .filter(|dir| dir.file_name().is_none_or(|name| name != "System Profile"))
        .map(|dir| {
            let mut profile = Profile::new(browser, system, root, dir);
            if let Some(info) = state.profile.info_cache.get(&profile.folder)
                && !info.name.is_empty()
            {
                profile.name.clone_from(&info.name);
            }
            profile
        })
        .collect();
    profiles.sort_by(|a, b| a.folder.cmp(&b.folder));
    profiles
}

fn schema(connection: &Connection) -> Result<i64, Failure> {
    let version: i64 = connection
        .query_row(
            "SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'version'",
            [],
            |row| row.get(0),
        )
        .map_err(query_failure)?;
    match version {
        OLDEST..=NEWEST => Ok(version),
        newer if newer > NEWEST => Err(Failure::Newer(newer)),
        _ => Err(Failure::Unreadable),
    }
}

/// The plain columns of one row: everything but the value.
struct Plain {
    host: String,
    name: String,
    path: String,
    expires: Option<i64>,
    secure: bool,
    http_only: bool,
    same_site: Option<SameSite>,
    partitioned: bool,
    /// The first bytes of the sealed value; empty when the value is stored as it is.
    prefix: Vec<u8>,
    /// Both a plain and a sealed value, which Chromium itself refuses.
    both: bool,
}

const PLAIN_COLUMNS: &str = "host_key, name, path, has_expires, expires_utc, is_secure, \
    is_httponly, samesite, top_frame_site_key <> '', substr(encrypted_value, 1, 3), \
    length(value) > 0 AND length(encrypted_value) > 0";

impl Plain {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let has_expires: bool = row.get(3)?;
        let expires: i64 = row.get(4)?;
        Ok(Self {
            host: row.get(0)?,
            name: row.get(1)?,
            path: row.get(2)?,
            expires: (has_expires && expires != 0).then(|| expires / 1_000_000 - EPOCH_1601),
            secure: row.get(5)?,
            http_only: row.get(6)?,
            same_site: match row.get::<_, i64>(7)? {
                0 => Some(SameSite::None),
                1 => Some(SameSite::Lax),
                2 => Some(SameSite::Strict),
                _ => None,
            },
            partitioned: row.get(8)?,
            prefix: row
                .get_ref(9)?
                .as_bytes_or_null()?
                .unwrap_or_default()
                .to_vec(),
            both: row.get(10)?,
        })
    }

    /// Why the row is left out before any key is asked for, if it is.
    fn skip(&self, system: System, now: i64) -> Option<SkipReason> {
        if self.expires.is_some_and(|expires| expires <= now) {
            return Some(SkipReason::Expired);
        }
        if self.partitioned {
            return Some(SkipReason::Partitioned);
        }
        if self.both {
            return Some(SkipReason::UnknownFormat);
        }
        match self.prefix.as_slice() {
            b"" | b"v10" => None,
            b"v11" if system == System::Linux => None,
            b"v20" => Some(SkipReason::AppBound),
            _ => Some(SkipReason::UnknownFormat),
        }
    }
}

/// Calls `each` with every row of the site, its plain columns and, with `values`, the sealed
/// and the plain value as the two columns after them.
fn rows(
    connection: &Connection,
    site: &Site,
    values: bool,
    mut each: impl FnMut(Plain, &Row<'_>) -> rusqlite::Result<()>,
) -> Result<(), Failure> {
    let extra = if values {
        ", encrypted_value, value"
    } else {
        ""
    };
    let query = format!(
        "SELECT {PLAIN_COLUMNS}{extra} FROM cookies \
         WHERE host_key = ?1 OR host_key = ?2 OR host_key LIKE ?3 ESCAPE '\\'"
    );
    let mut statement = connection.prepare(&query).map_err(query_failure)?;
    let mut rows = statement
        .query(params_from_iter(site.query_parameters()))
        .map_err(query_failure)?;
    while let Some(row) = rows.next().map_err(query_failure)? {
        let plain = Plain::from_row(row).map_err(query_failure)?;
        if site.includes(&plain.host) {
            each(plain, row).map_err(query_failure)?;
        }
    }
    Ok(())
}

pub(super) fn count(
    connection: &Connection,
    site: &Site,
    profile: &Profile,
) -> Result<Counts, Failure> {
    schema(connection)?;
    let mut counts = Counts::default();
    let now = now();
    rows(connection, site, false, |plain, _| {
        match plain.skip(profile.system, now) {
            Some(reason) => *counts.skipped.entry(reason).or_default() += 1,
            None => counts.readable += 1,
        }
        Ok(())
    })?;
    Ok(counts)
}

pub(super) fn read(
    connection: &Connection,
    site: &Site,
    profile: &Profile,
    keys: &dyn KeySource,
) -> Result<Cookies, Failure> {
    let version = schema(connection)?;
    let mut cookies = Vec::new();
    let mut skipped = Skipped::new();
    let mut opener = Opener {
        profile,
        keys,
        opened: BTreeMap::new(),
    };
    let now = now();
    rows(connection, site, true, |plain, row| {
        if let Some(reason) = plain.skip(profile.system, now) {
            *skipped.entry(reason).or_default() += 1;
            return Ok(());
        }
        let value = if plain.prefix.is_empty() {
            text(row.get_ref(12)?.as_bytes()?)
        } else {
            let host = (version >= HOST_BOUND).then_some(plain.host.as_str());
            opener.open(row.get_ref(11)?.as_bytes()?, host)
        };
        match value {
            Ok(value) => cookies.push(Cookie {
                host: plain.host,
                name: plain.name,
                value,
                path: plain.path,
                expires: plain.expires,
                secure: plain.secure,
                http_only: plain.http_only,
                same_site: plain.same_site,
            }),
            Err(reason) => *skipped.entry(reason).or_default() += 1,
        }
        Ok(())
    })?;
    Ok(Cookies { cookies, skipped })
}

fn text(bytes: &[u8]) -> Result<Zeroizing<String>, SkipReason> {
    std::str::from_utf8(bytes)
        .map(|text| Zeroizing::new(text.to_owned()))
        .map_err(|_| SkipReason::UnknownFormat)
}

/// Opens sealed values, asking for each key once.
struct Opener<'a> {
    profile: &'a Profile,
    keys: &'a dyn KeySource,
    /// By prefix; `None` for a key that was refused, which is not asked for again.
    opened: BTreeMap<[u8; 3], Option<Zeroizing<Vec<u8>>>>,
}

impl Opener<'_> {
    fn key(&mut self, prefix: [u8; 3]) -> Option<&[u8]> {
        let (profile, keys) = (self.profile, self.keys);
        self.opened
            .entry(prefix)
            .or_insert_with(|| {
                let request = KeyRequest {
                    system: profile.system,
                    browser: profile.browser,
                    user_data: &profile.user_data,
                };
                match profile.system {
                    System::Windows => keys.secret(&request).ok(),
                    System::MacOs => keys
                        .secret(&request)
                        .ok()
                        .map(|password| derive(&password, MAC_ROUNDS)),
                    System::Linux if &prefix == b"v10" => Some(derive(LINUX_FIXED, LINUX_ROUNDS)),
                    System::Linux => keys
                        .secret(&request)
                        .ok()
                        .map(|password| derive(&password, LINUX_ROUNDS)),
                }
            })
            .as_ref()
            .map(|key| key.as_slice())
    }

    /// The value of `sealed`, which must be bound to `host` when the schema binds it.
    fn open(&mut self, sealed: &[u8], host: Option<&str>) -> Result<Zeroizing<String>, SkipReason> {
        let system = self.profile.system;
        let (prefix, body) = sealed
            .split_first_chunk::<3>()
            .ok_or(SkipReason::UnknownFormat)?;
        let key = self.key(*prefix).ok_or(SkipReason::KeyUnavailable)?;
        let plain = match system {
            System::Windows => open_gcm(key, body),
            System::MacOs | System::Linux => open_cbc(key, body),
        }
        .ok_or(SkipReason::Undecryptable)?;
        let value = match host {
            Some(host) => plain
                .strip_prefix(digest::digest(&digest::SHA256, host.as_bytes()).as_ref())
                .ok_or(SkipReason::HostMismatch)?,
            None => &plain,
        };
        text(value)
    }
}

fn derive(password: &[u8], rounds: NonZeroU32) -> Zeroizing<Vec<u8>> {
    let mut key = Zeroizing::new(vec![0u8; 16]);
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA1, rounds, SALT, password, &mut key);
    key
}

/// Windows: a 12-byte nonce, then AES-256-GCM with its tag.
fn open_gcm(key: &[u8], body: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (nonce, sealed) = body.split_at_checked(aead::NONCE_LEN)?;
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, key).ok()?);
    let nonce = aead::Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut buffer = Zeroizing::new(sealed.to_vec());
    let length = key
        .open_in_place(nonce, aead::Aad::empty(), &mut buffer)
        .ok()?
        .len();
    buffer.truncate(length);
    Some(buffer)
}

/// macOS and Linux: AES-128-CBC with a fixed IV.
fn open_cbc(key: &[u8], body: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let cipher = cbc::Decryptor::<aes::Aes128>::new_from_slices(key, &IV).ok()?;
    let mut buffer = Zeroizing::new(body.to_vec());
    let length = cipher.decrypt_padded_mut::<Pkcs7>(&mut buffer).ok()?.len();
    buffer.truncate(length);
    Some(buffer)
}
