//! Fixture stores made here, in a made-up folder: no test reads the machine's own browsers or
//! key store.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockEncryptMut, KeyIvInit};
use ring::{aead, digest, pbkdf2};
use rusqlite::{Connection, params};
use zeroize::Zeroizing;

use super::*;

const SENTINEL: &str = "SENTINEL-cookie-value-4f1d";
const WINDOWS_KEY: [u8; 32] = [3; 32];
const PASSWORD: &[u8] = b"fixture-password";
/// 2100-01-01 in seconds since 1970.
const LATER: i64 = 4_102_444_800;

struct FakeKeys {
    asked: Cell<usize>,
    refuse: bool,
}

impl FakeKeys {
    fn new(refuse: bool) -> Self {
        Self {
            asked: Cell::new(0),
            refuse,
        }
    }
}

impl KeySource for &FakeKeys {
    fn secret(&self, request: &KeyRequest<'_>) -> Result<Zeroizing<Vec<u8>>, KeyUnavailable> {
        self.asked.set(self.asked.get() + 1);
        if self.refuse {
            return Err(KeyUnavailable);
        }
        Ok(Zeroizing::new(match request.system {
            System::Windows => WINDOWS_KEY.to_vec(),
            System::MacOs | System::Linux => PASSWORD.to_vec(),
        }))
    }
}

struct PanickingKeys;

impl KeySource for PanickingKeys {
    fn secret(&self, _request: &KeyRequest<'_>) -> Result<Zeroizing<Vec<u8>>, KeyUnavailable> {
        panic!("a count asked for a key");
    }
}

fn site(name: &str) -> Site {
    Site::parse(name).unwrap()
}

/// `value` sealed for `host` as Chromium does under `prefix` on `system`.
fn sealed(system: System, prefix: &[u8; 3], host: &str, value: &[u8]) -> Vec<u8> {
    let mut plain = digest::digest(&digest::SHA256, host.as_bytes())
        .as_ref()
        .to_vec();
    plain.extend_from_slice(value);
    let mut out = prefix.to_vec();
    if system == System::Windows {
        let key = aead::LessSafeKey::new(
            aead::UnboundKey::new(&aead::AES_256_GCM, &WINDOWS_KEY).unwrap(),
        );
        let nonce = [9u8; 12];
        key.seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::empty(),
            &mut plain,
        )
        .unwrap();
        out.extend_from_slice(&nonce);
        out.extend(plain);
    } else {
        let (password, rounds) = match system {
            System::MacOs => (PASSWORD, 1003),
            _ if prefix == b"v10" => (chromium::LINUX_FIXED, 1),
            _ => (PASSWORD, 1),
        };
        let mut key = [0u8; 16];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA1,
            std::num::NonZeroU32::new(rounds).unwrap(),
            b"saltysalt",
            password,
            &mut key,
        );
        let length = plain.len();
        plain.resize(length + 16, 0);
        let cipher = cbc::Encryptor::<aes::Aes128>::new_from_slices(&key, &[b' '; 16]).unwrap();
        out.extend_from_slice(
            cipher
                .encrypt_padded_mut::<Pkcs7>(&mut plain, length)
                .unwrap(),
        );
    }
    out
}

struct Chromium {
    host: &'static str,
    name: &'static str,
    value: &'static str,
    sealed: Vec<u8>,
    partition: &'static str,
    expires: i64,
}

fn plain_row(host: &'static str, name: &'static str) -> Chromium {
    Chromium {
        host,
        name,
        value: "plain",
        sealed: Vec::new(),
        partition: "",
        expires: LATER,
    }
}

fn sealed_row(
    system: System,
    prefix: &[u8; 3],
    host: &'static str,
    name: &'static str,
) -> Chromium {
    Chromium {
        value: "",
        sealed: sealed(system, prefix, host, name.as_bytes()),
        ..plain_row(host, name)
    }
}

fn chromium_tables(connection: &Connection, version: i64, rows: &[Chromium]) {
    connection
        .execute_batch(
            "CREATE TABLE meta(key TEXT, value TEXT);
             CREATE TABLE cookies(host_key TEXT NOT NULL, top_frame_site_key TEXT NOT NULL,
                 name TEXT NOT NULL, value TEXT NOT NULL, encrypted_value BLOB NOT NULL,
                 path TEXT NOT NULL, expires_utc INTEGER NOT NULL, is_secure INTEGER NOT NULL,
                 is_httponly INTEGER NOT NULL, has_expires INTEGER NOT NULL,
                 samesite INTEGER NOT NULL);",
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO meta VALUES ('version', ?1)",
            [version.to_string()],
        )
        .unwrap();
    for row in rows {
        connection
            .execute(
                "INSERT INTO cookies VALUES (?1, ?2, ?3, ?4, ?5, '/', ?6, 1, 1, 1, 1)",
                params![
                    row.host,
                    row.partition,
                    row.name,
                    row.value,
                    row.sealed,
                    (row.expires + 11_644_473_600) * 1_000_000,
                ],
            )
            .unwrap();
    }
}

/// A made-up home folder laid out as `system` does, with one Chrome profile holding `rows`.
fn chrome_home(system: System, version: i64, rows: &[Chromium]) -> (tempfile::TempDir, Profile) {
    let home = tempfile::tempdir().unwrap();
    let dir = chrome_root(system, home.path())
        .join("Default")
        .join("Network");
    fs::create_dir_all(&dir).unwrap();
    chromium_tables(
        &Connection::open(dir.join("Cookies")).unwrap(),
        version,
        rows,
    );
    let profile = list_profiles_in(system, home.path()).remove(0);
    (home, profile)
}

fn chrome_root(system: System, home: &Path) -> PathBuf {
    home.join(match system {
        System::Windows => "AppData/Local/Google/Chrome/User Data",
        System::MacOs => "Library/Application Support/Google/Chrome",
        System::Linux => ".config/google-chrome",
    })
}

struct Fox {
    host: &'static str,
    name: &'static str,
    value: &'static str,
    origin: &'static str,
    partitioned: i64,
}

fn fox(host: &'static str, name: &'static str) -> Fox {
    Fox {
        host,
        name,
        value: "fox",
        origin: "",
        partitioned: 0,
    }
}

fn firefox_tables(connection: &Connection, version: i64, rows: &[Fox]) {
    connection
        .execute_batch(&format!(
            "CREATE TABLE moz_cookies(originAttributes TEXT NOT NULL DEFAULT '', name TEXT,
                 value TEXT, host TEXT, path TEXT, expiry INTEGER, isSecure INTEGER,
                 isHttpOnly INTEGER, sameSite INTEGER, isPartitionedAttributeSet INTEGER);
             PRAGMA user_version = {version};"
        ))
        .unwrap();
    for row in rows {
        connection
            .execute(
                "INSERT INTO moz_cookies VALUES (?1, ?2, ?3, ?4, '/', ?5, 1, 0, 256, ?6)",
                params![
                    row.origin,
                    row.name,
                    row.value,
                    row.host,
                    LATER * 1000,
                    row.partitioned
                ],
            )
            .unwrap();
    }
}

/// A Linux home with one Firefox profile; the folder of the profile comes back with it.
fn firefox_home(version: i64, rows: &[Fox]) -> (tempfile::TempDir, Profile, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join(".mozilla/firefox");
    let dir = root.join("abc.default");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        root.join("profiles.ini"),
        "[General]\nStartWithLastProfile=1\n\n[Profile0]\nName=Work\nIsRelative=1\n\
         Path=abc.default\n",
    )
    .unwrap();
    firefox_tables(
        &Connection::open(dir.join("cookies.sqlite")).unwrap(),
        version,
        rows,
    );
    let profile = list_profiles_in(System::Linux, home.path()).remove(0);
    (home, profile, dir)
}

fn read<K: KeySource>(importer: &Importer<K>, name: &str, profile: &Profile) -> Cookies {
    importer.read(&site(name), profile).unwrap()
}

fn names(cookies: &Cookies) -> Vec<&str> {
    let mut names: Vec<&str> = cookies.cookies.iter().map(|c| c.name.as_str()).collect();
    names.sort_unstable();
    names
}

fn skipped(pairs: &[(SkipReason, usize)]) -> Skipped {
    pairs.iter().copied().collect()
}

#[test]
fn chromium_fixtures_give_the_chosen_sites_cookies() {
    for (system, prefix) in [
        (System::Windows, b"v10"),
        (System::MacOs, b"v10"),
        (System::Linux, b"v10"),
        (System::Linux, b"v11"),
    ] {
        let rows = [
            sealed_row(system, prefix, ".example.com", "session"),
            sealed_row(system, prefix, ".other.org", "other"),
        ];
        let (_home, profile) = chrome_home(system, 24, &rows);
        let data = tempfile::tempdir().unwrap();
        let keys = FakeKeys::new(false);
        let got = read(
            &Importer::with_keys(data.path(), &keys),
            "example.com",
            &profile,
        );
        assert_eq!(names(&got), ["session"], "{system:?} {prefix:?}");
        assert!(got.skipped.is_empty(), "{system:?} {prefix:?}");
        let param = got.cookies[0].param();
        // The fixture seals the cookie's name as its value.
        assert_eq!(param["value"], "session", "{system:?} {prefix:?}");
        assert_eq!(param["domain"], ".example.com");
        assert_eq!(param["expires"], LATER);
        assert_eq!(param["sameSite"], "Lax");
    }
}

#[test]
fn firefox_fixtures_give_the_chosen_sites_cookies() {
    // Before schema 16 the expiry is in seconds, from it on in milliseconds.
    let (_home, profile, _dir) = firefox_home(
        17,
        &[fox(".example.com", "session"), fox(".other.org", "other")],
    );
    let data = tempfile::tempdir().unwrap();
    let got = read(&Importer::new(data.path()), "example.com", &profile);
    assert_eq!(names(&got), ["session"]);
    let param = got.cookies[0].param();
    assert_eq!(param["value"], "fox");
    assert_eq!(param["expires"], LATER);
    assert_eq!(param["secure"], true);
    assert_eq!(param["httpOnly"], false);
    assert!(param.get("sameSite").is_none(), "unset stays unset");
}

#[test]
fn only_the_site_and_its_subdomains_come_back() {
    let (_home, profile, _dir) = firefox_home(
        17,
        &[
            fox("example.com", "host"),
            fox(".example.com", "domain"),
            fox("www.example.com", "www"),
            fox(".a.b.example.com", "deep"),
            fox("notexample.com", "lookalike"),
            fox("example.com.evil.test", "suffixed"),
            fox("exampleXcom", "wildcard"),
        ],
    );
    let data = tempfile::tempdir().unwrap();
    let importer = Importer::new(data.path());
    let got = read(&importer, "example.com:8443", &profile);
    assert_eq!(names(&got), ["deep", "domain", "host", "www"]);
    // A parent domain's cookies are not taken for a host below it.
    let below = read(&importer, "b.example.com", &profile);
    assert_eq!(names(&below), ["deep"]);
}

#[test]
fn public_suffixes_are_refused_after_normalization() {
    for refused in [
        "co.uk",
        "CO.UK.",
        "www.co.uk",
        "github.io",
        "com",
        "uk",
        "*.example.com",
        "user@example.com",
        "example.com/path",
        "https://example.com",
        "",
    ] {
        assert_eq!(
            Site::parse(refused),
            Err(ImportError::InvalidSite),
            "{refused}"
        );
    }
    for (input, host) in [
        ("example.com", "example.com"),
        ("WWW.Example.COM.", "example.com"),
        ("example.co.uk:8443", "example.co.uk"),
        ("me.github.io", "me.github.io"),
        ("bücher.de", "xn--bcher-kva.de"),
        ("127.0.0.1:3000", "127.0.0.1"),
        ("localhost", "localhost"),
    ] {
        assert_eq!(Site::parse(input).unwrap().host(), host, "{input}");
    }
    assert!(!site("localhost").includes("a.localhost"));
    assert!(site("[::1]:80").includes("::1") && site("[::1]").includes("[::1]"));
}

#[test]
fn a_private_suffix_tenant_is_not_swept_in() {
    let chosen = site("amazonaws.com");
    assert!(chosen.includes(".console.amazonaws.com"));
    assert!(!chosen.includes("tenant.s3.amazonaws.com"));
    assert!(!chosen.includes(".s3.amazonaws.com"));
}

#[test]
fn host_only_stays_host_only() {
    let (_home, profile, _dir) = firefox_home(17, &[fox("example.com", "__Host-id")]);
    let data = tempfile::tempdir().unwrap();
    let got = read(&Importer::new(data.path()), "example.com", &profile);
    let param = got.cookies[0].param();
    assert!(param.get("domain").is_none());
    assert_eq!(param["url"], "https://example.com/");
    assert_eq!(param["path"], "/");
    assert_eq!(param["name"], "__Host-id");
}

#[test]
fn containers_and_partitioned_cookies_are_skipped() {
    let (_home, profile, _dir) = firefox_home(
        17,
        &[
            fox(".example.com", "plain"),
            Fox {
                origin: "^userContextId=2",
                ..fox(".example.com", "container")
            },
            Fox {
                origin: "^privateBrowsingId=1",
                ..fox(".example.com", "private")
            },
            Fox {
                origin: "^partitionKey=%28https%2Cother.org%29",
                ..fox(".example.com", "keyed")
            },
            Fox {
                partitioned: 1,
                ..fox(".example.com", "marked")
            },
        ],
    );
    let data = tempfile::tempdir().unwrap();
    let got = read(&Importer::new(data.path()), "example.com", &profile);
    assert_eq!(names(&got), ["plain"]);
    assert_eq!(
        got.skipped,
        skipped(&[(SkipReason::Container, 2), (SkipReason::Partitioned, 2)])
    );

    let rows = [Chromium {
        partition: "https://other.org",
        ..plain_row(".example.com", "keyed")
    }];
    let (_home, profile) = chrome_home(System::Linux, 24, &rows);
    let got = read(&Importer::new(data.path()), "example.com", &profile);
    assert!(got.cookies.is_empty());
    assert_eq!(got.skipped, skipped(&[(SkipReason::Partitioned, 1)]));
}

#[test]
fn a_value_bound_to_another_host_is_skipped() {
    let mut moved = sealed_row(System::Windows, b"v10", ".example.com", "moved");
    moved.sealed = sealed(System::Windows, b"v10", ".other.org", b"moved");
    let (_home, profile) = chrome_home(System::Windows, 24, &[moved]);
    let data = tempfile::tempdir().unwrap();
    let keys = FakeKeys::new(false);
    let got = read(
        &Importer::with_keys(data.path(), &keys),
        "example.com",
        &profile,
    );
    assert!(got.cookies.is_empty());
    assert_eq!(got.skipped, skipped(&[(SkipReason::HostMismatch, 1)]));
}

/// A store with one cookie of each kind that is left out, and two that are not.
fn mixed() -> (tempfile::TempDir, Profile) {
    let system = System::Windows;
    let mut broken = sealed_row(system, b"v10", ".example.com", "broken");
    *broken.sealed.last_mut().unwrap() ^= 1;
    let rows = [
        sealed_row(system, b"v10", ".example.com", "good"),
        sealed_row(system, b"v20", ".example.com", "app-bound"),
        sealed_row(system, b"v20", ".example.com", "app-bound-too"),
        sealed_row(system, b"v99", ".example.com", "unknown"),
        Chromium {
            expires: 1,
            ..plain_row(".example.com", "old")
        },
        broken,
        plain_row(".example.com", "unsealed"),
    ];
    chrome_home(system, 24, &rows)
}

#[test]
fn sealed_values_are_skipped_by_reason_and_the_rest_go_on() {
    let (_home, profile) = mixed();
    let data = tempfile::tempdir().unwrap();
    let keys = FakeKeys::new(false);
    let got = read(
        &Importer::with_keys(data.path(), &keys),
        "example.com",
        &profile,
    );
    assert_eq!(names(&got), ["good", "unsealed"]);
    assert_eq!(
        got.skipped,
        skipped(&[
            (SkipReason::AppBound, 2),
            (SkipReason::UnknownFormat, 1),
            (SkipReason::Expired, 1),
            (SkipReason::Undecryptable, 1),
        ])
    );
}

#[test]
fn a_refused_key_counts_as_key_unavailable() {
    let (_home, profile) = mixed();
    let data = tempfile::tempdir().unwrap();
    let keys = FakeKeys::new(true);
    let got = read(
        &Importer::with_keys(data.path(), &keys),
        "example.com",
        &profile,
    );
    assert_eq!(names(&got), ["unsealed"]);
    assert_eq!(got.skipped.get(&SkipReason::KeyUnavailable), Some(&2));
    assert_eq!(keys.asked.get(), 1, "a refusal is not asked about again");
}

#[test]
fn count_gives_readable_and_skipped_by_reason() {
    let (_home, profile) = mixed();
    let data = tempfile::tempdir().unwrap();
    let counts = Importer::new(data.path())
        .count(&site("example.com"), &profile)
        .unwrap();
    // `broken` can only be found out by opening it, so a count has it as one to try.
    assert_eq!(counts.readable, 3);
    assert_eq!(
        counts.skipped,
        skipped(&[
            (SkipReason::AppBound, 2),
            (SkipReason::UnknownFormat, 1),
            (SkipReason::Expired, 1),
        ])
    );
    let (_home, profile, _dir) = firefox_home(
        17,
        &[
            fox(".example.com", "a"),
            Fox {
                origin: "^userContextId=1",
                ..fox(".example.com", "b")
            },
        ],
    );
    let counts = Importer::new(data.path())
        .count(&site("example.com"), &profile)
        .unwrap();
    assert_eq!(counts.readable, 1);
    assert_eq!(counts.skipped, skipped(&[(SkipReason::Container, 1)]));
}

#[test]
fn count_never_asks_the_key_source() {
    let (_home, profile) = mixed();
    let data = tempfile::tempdir().unwrap();
    let counts = Importer::with_keys(data.path(), PanickingKeys)
        .count(&site("example.com"), &profile)
        .unwrap();
    assert_eq!(counts.readable, 3);
}

/// Every file in `dir` with its bytes.
fn snapshot(dir: &Path) -> Vec<(OsString, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), fs::read(entry.path()).unwrap())
        })
        .collect();
    files.sort();
    files
}

/// A Firefox store whose rows are still in its write-ahead log; the writer stays open so that
/// the log and its index stay.
fn logged_firefox(version: i64) -> (tempfile::TempDir, Profile, PathBuf, Connection) {
    let (home, profile, dir) = firefox_home(17, &[]);
    let database = dir.join("cookies.sqlite");
    fs::remove_file(&database).unwrap();
    let writer = Connection::open(&database).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    firefox_tables(&writer, version, &[fox(".example.com", "logged")]);
    assert!(fs::metadata(dir.join("cookies.sqlite-wal")).unwrap().len() > 0);
    (home, profile, dir, writer)
}

#[test]
fn the_source_files_are_byte_identical_and_nothing_is_created_beside_them() {
    let data = tempfile::tempdir().unwrap();
    let importer = Importer::new(data.path());

    let (_home, profile, dir, _writer) = logged_firefox(17);
    let before = snapshot(&dir);
    assert_eq!(before.len(), 3, "database, -wal and -shm");
    importer.count(&site("example.com"), &profile).unwrap();
    assert_eq!(names(&read(&importer, "example.com", &profile)), ["logged"]);
    assert_eq!(snapshot(&dir), before);

    let (_home, profile, dir) = firefox_home(17, &[fox(".example.com", "closed")]);
    let before = snapshot(&dir);
    assert_eq!(names(&read(&importer, "example.com", &profile)), ["closed"]);
    assert_eq!(snapshot(&dir), before);
}

#[test]
fn an_open_chromium_transaction_is_rolled_back_in_a_copy() {
    const ROWS: usize = 200;
    let rows: Vec<Chromium> = (0..ROWS)
        .map(|_| plain_row(".example.com", "committed"))
        .collect();
    let (home, profile) = chrome_home(System::Linux, 24, &rows);
    let dir = chrome_root(System::Linux, home.path()).join("Default/Network");
    let database = dir.join("Cookies");
    let writer = Connection::open(&database).unwrap();
    writer
        .execute_batch(
            "UPDATE cookies SET value = printf('%.*c', 500, 'x'); PRAGMA cache_size = 1;",
        )
        .unwrap();
    let committed = fs::read(&database).unwrap();
    // The same length, so the rows are rewritten where they are.
    writer
        .execute_batch("BEGIN; UPDATE cookies SET name = 'torn-torn';")
        .unwrap();
    assert_ne!(fs::read(&database).unwrap(), committed, "nothing spilled");
    assert!(fs::metadata(dir.join("Cookies-journal")).unwrap().len() > 0);

    let before = snapshot(&dir);
    let data = tempfile::tempdir().unwrap();
    let got = read(&Importer::new(data.path()), "example.com", &profile);
    assert_eq!(names(&got), ["committed"; ROWS]);
    assert_eq!(snapshot(&dir), before);
    assert_eq!(copies_left(data.path()), 0);
}

fn copies_left(data: &Path) -> usize {
    fs::read_dir(data.join(COPIES)).map_or(0, |entries| entries.count())
}

#[test]
fn the_wal_copy_is_user_only_and_gone_after_success_and_after_error() {
    let data = tempfile::tempdir().unwrap();
    let copies = data.path().join(COPIES);
    let (_home, profile, _dir, _writer) = logged_firefox(17);

    let source = Source::open(&copies, &profile).unwrap();
    let copy = source._copy.as_ref().unwrap().dir.clone();
    assert!(copy.starts_with(&copies));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&copies), 0o700);
        assert_eq!(mode(&copy), 0o700);
        assert_eq!(mode(&copy.join("cookies")), 0o600);
    }
    drop(source);
    assert!(!copy.exists());

    Importer::new(data.path())
        .read(&site("example.com"), &profile)
        .map(drop)
        .unwrap();
    assert_eq!(copies_left(data.path()), 0);

    let (_home, newer, _dir, _writer) = logged_firefox(99);
    assert!(
        Importer::new(data.path())
            .count(&site("example.com"), &newer)
            .is_err()
    );
    assert!(copies.exists(), "a copy was made");
    assert_eq!(copies_left(data.path()), 0);
}

#[test]
fn a_leftover_copy_is_swept() {
    let data = tempfile::tempdir().unwrap();
    sweep_leftovers(data.path()).unwrap();
    let left = data.path().join(COPIES).join("0123");
    fs::create_dir_all(&left).unwrap();
    fs::write(left.join("cookies"), SENTINEL).unwrap();
    sweep_leftovers(data.path()).unwrap();
    assert!(!data.path().join(COPIES).exists());
    assert!(data.path().exists());
}

#[test]
fn a_missing_or_newer_store_is_an_error_naming_browser_and_profile() {
    let data = tempfile::tempdir().unwrap();
    let importer = Importer::new(data.path());

    let (_home, profile, dir) = firefox_home(18, &[fox(".example.com", "a")]);
    let newer = importer.count(&site("example.com"), &profile).unwrap_err();
    assert_eq!(
        newer,
        ImportError::NewerSchema {
            browser: "Firefox",
            profile: "abc.default".into(),
            found: 18
        }
    );
    fs::remove_file(dir.join("cookies.sqlite")).unwrap();
    let missing = importer.count(&site("example.com"), &profile).unwrap_err();
    assert!(matches!(missing, ImportError::Missing { .. }), "{missing}");

    let (home, chrome) = chrome_home(System::Linux, 25, &[]);
    let chrome_newer = importer.count(&site("example.com"), &chrome).unwrap_err();
    assert!(
        matches!(chrome_newer, ImportError::NewerSchema { found: 25, .. }),
        "{chrome_newer}"
    );
    for (error, browser, folder) in [
        (newer, "Firefox", "abc.default"),
        (missing, "Firefox", "abc.default"),
        (chrome_newer, "Chrome", "Default"),
    ] {
        let text = error.to_string();
        assert!(text.contains(browser) && text.contains(folder), "{text}");
        assert!(!text.contains(&*home.path().to_string_lossy()), "{text}");
        assert!(!text.contains("cookies.sqlite"), "{text}");
    }
}

/// Chromium holds its cookie file with no sharing on Windows; elsewhere its lock does not stop
/// an immutable read.
#[cfg(windows)]
#[test]
fn a_locked_store_is_an_error_naming_browser_and_profile() {
    use std::os::windows::fs::OpenOptionsExt;

    let (home, profile) = chrome_home(System::Windows, 24, &[]);
    let database = chrome_root(System::Windows, home.path()).join("Default/Network/Cookies");
    let _held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(database)
        .unwrap();
    let data = tempfile::tempdir().unwrap();
    let error = Importer::new(data.path())
        .count(&site("example.com"), &profile)
        .unwrap_err();
    assert_eq!(
        error,
        ImportError::Locked {
            browser: "Chrome",
            profile: "Default".into()
        }
    );
    assert!(error.to_string().contains("close Chrome"));
}

#[test]
fn a_sentinel_value_is_in_no_debug_or_error_text() {
    let system = System::Windows;
    let mut moved = sealed_row(system, b"v10", ".example.com", "moved");
    moved.sealed = sealed(system, b"v10", ".other.org", SENTINEL.as_bytes());
    let rows = [
        Chromium {
            value: SENTINEL,
            ..plain_row(".example.com", "plain")
        },
        moved,
    ];
    let (_home, profile) = chrome_home(system, 24, &rows);
    let data = tempfile::tempdir().unwrap();
    let keys = FakeKeys::new(false);
    let importer = Importer::with_keys(data.path(), &keys);
    let chosen = site("example.com");
    let counts = importer.count(&chosen, &profile).unwrap();
    let got = importer.read(&chosen, &profile).unwrap();
    assert_eq!(got.cookies[0].param()["value"], SENTINEL);

    let (_home, newer) = chrome_home(
        system,
        99,
        &[Chromium {
            value: SENTINEL,
            ..plain_row(".example.com", "plain")
        }],
    );
    let error = importer.count(&chosen, &newer).unwrap_err();
    let refused = Site::parse(&format!("{SENTINEL}@example.com")).unwrap_err();
    let text = format!(
        "{counts:?} {:?} {profile:?} {chosen:?} {error:?} {error} {refused:?} {refused}",
        got.skipped
    );
    assert!(!text.contains(SENTINEL), "{text}");
}

#[test]
fn only_launch_and_keys_opt_in_to_unsafe_code() {
    fn walk(dir: &Path, root: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, root, found);
            } else if fs::read_to_string(&path)
                .unwrap()
                .contains(concat!("allow(", "unsafe_code)"))
            {
                let relative = path.strip_prefix(root).unwrap();
                found.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    walk(&root, &root, &mut found);
    found.sort();
    assert_eq!(found, ["browser/import/keys.rs", "launch.rs"]);
}

#[test]
fn each_systems_browser_profiles_are_listed() {
    use BrowserKind::{Brave, Chrome, Chromium as Open, Edge, Firefox};
    let cases: [(System, [(BrowserKind, &str); 5]); 3] = [
        (
            System::Windows,
            [
                (Chrome, "AppData/Local/Google/Chrome/User Data"),
                (Open, "AppData/Local/Chromium/User Data"),
                (Edge, "AppData/Local/Microsoft/Edge/User Data"),
                (Brave, "AppData/Local/BraveSoftware/Brave-Browser/User Data"),
                (Firefox, "AppData/Roaming/Mozilla/Firefox"),
            ],
        ),
        (
            System::MacOs,
            [
                (Chrome, "Library/Application Support/Google/Chrome"),
                (Open, "Library/Application Support/Chromium"),
                (Edge, "Library/Application Support/Microsoft Edge"),
                (
                    Brave,
                    "Library/Application Support/BraveSoftware/Brave-Browser",
                ),
                (Firefox, "Library/Application Support/Firefox"),
            ],
        ),
        (
            System::Linux,
            [
                (Chrome, ".config/google-chrome"),
                (Open, ".config/chromium"),
                (Edge, ".config/microsoft-edge"),
                (Brave, ".config/BraveSoftware/Brave-Browser"),
                (Firefox, ".mozilla/firefox"),
            ],
        ),
    ];
    for (system, browsers) in cases {
        let home = tempfile::tempdir().unwrap();
        assert!(
            list_profiles_in(system, home.path()).is_empty(),
            "{system:?}"
        );
        for (browser, root) in browsers {
            let root = home.path().join(root);
            if browser == Firefox {
                let dir = root.join("Profiles/x.default");
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("cookies.sqlite"), b"").unwrap();
                fs::write(
                    root.join("profiles.ini"),
                    "[Profile0]\r\nName=Home\r\nIsRelative=1\r\nPath=Profiles/x.default\r\n",
                )
                .unwrap();
            } else {
                fs::create_dir_all(root.join("Default/Network")).unwrap();
                fs::write(root.join("Default/Network/Cookies"), b"").unwrap();
                fs::create_dir_all(root.join("Profile 1")).unwrap();
                fs::write(root.join("Profile 1/Cookies"), b"").unwrap();
                fs::create_dir_all(root.join("Crashpad")).unwrap();
                fs::write(
                    root.join("Local State"),
                    r#"{"profile":{"info_cache":{"Profile 1":{"name":"Work"}}}}"#,
                )
                .unwrap();
            }
        }
        let found = list_profiles_in(system, home.path());
        let listed: Vec<_> = found.iter().map(|p| (p.browser(), p.name())).collect();
        let mut expected = Vec::new();
        for browser in [Chrome, Open, Edge, Brave] {
            expected.push((browser, "Default"));
            expected.push((browser, "Work"));
        }
        expected.push((Firefox, "Home"));
        assert_eq!(listed, expected, "{system:?}");
        let mut ids: Vec<&str> = found.iter().map(Profile::id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), found.len(), "ids are unique");
    }
}
