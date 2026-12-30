//! Firefox stores: `cookies.sqlite`, whose values are kept as they are.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, Row, params_from_iter};
use zeroize::Zeroizing;

use super::{
    BrowserKind, Cookie, Cookies, Counts, Failure, Profile, SameSite, Site, SkipReason, Skipped,
    System, now, query_failure,
};

/// The newest cookie schema read, and the oldest.
const NEWEST: i64 = 17;
const OLDEST: i64 = 10;
/// From this schema on `expiry` is in milliseconds.
const MILLISECONDS: i64 = 16;
/// From this schema on a cookie set as partitioned is marked.
const PARTITION_MARK: i64 = 13;
/// From this schema on 0 is `SameSite=None` and an unset attribute has a value of its own;
/// before it, 1 may stand for either `Lax` or unset.
const UNSET_APART: i64 = 15;

/// The profiles `profiles.ini` names that hold cookies.
pub(super) fn profiles(system: System, root: usize, firefox: &Path) -> Vec<Profile> {
    let Ok(ini) = fs::read_to_string(firefox.join("profiles.ini")) else {
        return Vec::new();
    };
    let mut profiles = Vec::new();
    for section in ini.split("\n[") {
        if !section.trim_start_matches('[').starts_with("Profile") {
            continue;
        }
        let value = |key: &str| {
            section
                .lines()
                .filter_map(|line| line.trim().split_once('='))
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value)
        };
        let Some(path) = value("Path") else {
            continue;
        };
        let dir = if value("IsRelative") == Some("0") {
            PathBuf::from(path)
        } else {
            path.split('/')
                .fold(firefox.to_path_buf(), |dir, part| dir.join(part))
        };
        if !dir.join("cookies.sqlite").is_file() {
            continue;
        }
        let mut profile = Profile::new(BrowserKind::Firefox, system, root, dir);
        if let Some(name) = value("Name") {
            profile.name = name.to_owned();
        }
        profiles.push(profile);
    }
    profiles
}

fn schema(connection: &Connection) -> Result<i64, Failure> {
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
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
    expires: i64,
    secure: bool,
    http_only: bool,
    same_site: Option<SameSite>,
    /// The container, private window or partition the cookie belongs to.
    origin_attributes: String,
    partitioned: bool,
}

impl Plain {
    fn from_row(row: &Row<'_>, version: i64) -> rusqlite::Result<Self> {
        let expiry: i64 = row.get(3)?;
        Ok(Self {
            host: row.get(0)?,
            name: row.get(1)?,
            path: row.get(2)?,
            expires: if version >= MILLISECONDS {
                expiry / 1000
            } else {
                expiry
            },
            secure: row.get(4)?,
            http_only: row.get(5)?,
            same_site: match row.get::<_, i64>(6)? {
                0 => Some(SameSite::None),
                1 if version >= UNSET_APART => Some(SameSite::Lax),
                2 => Some(SameSite::Strict),
                _ => None,
            },
            origin_attributes: row.get(7)?,
            partitioned: row.get(8)?,
        })
    }

    fn skip(&self, now: i64) -> Option<SkipReason> {
        if self.expires <= now {
            Some(SkipReason::Expired)
        } else if self.partitioned || self.origin_attributes.contains("partitionKey") {
            Some(SkipReason::Partitioned)
        } else if !self.origin_attributes.is_empty() {
            Some(SkipReason::Container)
        } else {
            None
        }
    }
}

/// Calls `each` with every row of the site; with `values`, the value is the column after the
/// plain ones.
fn rows(
    connection: &Connection,
    site: &Site,
    version: i64,
    values: bool,
    mut each: impl FnMut(Plain, &Row<'_>) -> rusqlite::Result<()>,
) -> Result<(), Failure> {
    let partitioned = if version >= PARTITION_MARK {
        "coalesce(isPartitionedAttributeSet, 0)"
    } else {
        "0"
    };
    let extra = if values { ", value" } else { "" };
    let query = format!(
        "SELECT host, name, path, expiry, isSecure, isHttpOnly, coalesce(sameSite, -1), \
         originAttributes, {partitioned}{extra} FROM moz_cookies \
         WHERE host = ?1 OR host = ?2 OR host LIKE ?3 ESCAPE '\\'"
    );
    let mut statement = connection.prepare(&query).map_err(query_failure)?;
    let mut rows = statement
        .query(params_from_iter(site.query_parameters()))
        .map_err(query_failure)?;
    while let Some(row) = rows.next().map_err(query_failure)? {
        let plain = Plain::from_row(row, version).map_err(query_failure)?;
        if site.includes(&plain.host) {
            each(plain, row).map_err(query_failure)?;
        }
    }
    Ok(())
}

pub(super) fn count(
    connection: &Connection,
    site: &Site,
    _profile: &Profile,
) -> Result<Counts, Failure> {
    let version = schema(connection)?;
    let mut counts = Counts::default();
    let now = now();
    rows(connection, site, version, false, |plain, _| {
        match plain.skip(now) {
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
    _profile: &Profile,
) -> Result<Cookies, Failure> {
    let version = schema(connection)?;
    let mut cookies = Vec::new();
    let mut skipped = Skipped::new();
    let now = now();
    rows(connection, site, version, true, |plain, row| {
        if let Some(reason) = plain.skip(now) {
            *skipped.entry(reason).or_default() += 1;
            return Ok(());
        }
        let Ok(value) = std::str::from_utf8(row.get_ref(9)?.as_bytes()?) else {
            *skipped.entry(SkipReason::UnknownFormat).or_default() += 1;
            return Ok(());
        };
        cookies.push(Cookie {
            value: Zeroizing::new(value.to_owned()),
            host: plain.host,
            name: plain.name,
            path: plain.path,
            expires: Some(plain.expires),
            secure: plain.secure,
            http_only: plain.http_only,
            same_site: plain.same_site,
        });
        Ok(())
    })?;
    Ok(Cookies { cookies, skipped })
}
