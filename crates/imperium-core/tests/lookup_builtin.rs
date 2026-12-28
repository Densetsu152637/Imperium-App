//! The lookup pack store, with a fake downloader.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Cursor, Read};
use std::path::Path;
use std::time::{Duration, SystemTime};

use imperium_core::lookup_packs::{
    Hashed, Installer, Lock, PackSource, Reply, Stamp, remove, served, view,
};
use reqwest::Url;
use sha2::{Digest, Sha256};

const PACK: &[u8] = b"the pack bytes, long enough to be cut in two";
const LICENCE: &[u8] = b"licence text";

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn entry(name: &str, tier: &str, state: &str, share_alike: bool) -> String {
    format!(
        "[[pack]]\nname = \"{name}\"\nversion = \"1\"\ntier = \"{tier}\"\nlicence = \"MIT\"\n\
         attribution = \"a\"\nshare_alike = {share_alike}\n[pack.release]\nstate = \"{state}\"\n\
         url = \"https://packs.example/{name}/pack.db\"\nsize = {}\nsha256 = \"{}\"\n\
         redirect_hosts = [\"cdn.example\"]\nlicence_sha256 = \"{}\"\n",
        PACK.len(),
        sha(PACK),
        sha(LICENCE),
    )
}

fn lock(entries: &[String]) -> Lock {
    Lock::parse(&format!("schema = 1\n{}", entries.concat())).unwrap()
}

/// What the fake does for the next request of a pack; when none is queued it serves it whole.
enum Next {
    Redirect(&'static str),
    Cut(usize),
    Bytes(Vec<u8>),
    /// The whole file from the start, whatever range was asked for.
    Whole,
}

#[derive(Default)]
struct Fake {
    next: RefCell<VecDeque<Next>>,
    asked: RefCell<Vec<(String, u64)>>,
}

impl PackSource for Fake {
    fn get(&self, url: &Url, from: u64) -> Result<Reply, String> {
        self.asked.borrow_mut().push((url.to_string(), from));
        let body = |start, bytes: Vec<u8>| {
            Ok(Reply::Body {
                start,
                reader: Box::new(Cursor::new(bytes)) as Box<dyn Read>,
            })
        };
        if url.path().ends_with("LICENSE") {
            return body(0, LICENCE.to_vec());
        }
        match self.next.borrow_mut().pop_front() {
            Some(Next::Redirect(to)) => Ok(Reply::Redirect(to.to_owned())),
            Some(Next::Cut(at)) => body(from, PACK[from as usize..at].to_vec()),
            Some(Next::Bytes(bytes)) => body(from, bytes),
            Some(Next::Whole) => body(0, PACK.to_vec()),
            None => body(from, PACK[from as usize..].to_vec()),
        }
    }
}

fn install(
    home: &Path,
    lock: &Lock,
    fake: &Fake,
    names: &[&str],
    free: u64,
    budget: u64,
) -> Result<(), String> {
    let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    Installer {
        data_dir: home,
        lock,
        source: fake,
        free_bytes: &move |_| Some(free),
        sleep: &|_| {},
        budget_bytes: budget,
    }
    .install(&names, &[])
}

fn installed(home: &Path, lock: &Lock) -> Vec<String> {
    view(home, lock)
        .packs
        .into_iter()
        .filter(|p| p.installed)
        .map(|p| p.id)
        .collect()
}

#[test]
fn a_core_install_fetches_exactly_the_published_core_packs() {
    let home = tempfile::tempdir().unwrap();
    let lock = lock(&[
        entry("core", "core", "built", false),
        entry("later", "core", "pending", false),
        entry("alike", "core", "built", true),
        entry("extra", "optional", "built", false),
    ]);
    let fake = Fake::default();
    install(home.path(), &lock, &fake, &[], 1 << 30, 1 << 30).unwrap();
    assert_eq!(installed(home.path(), &lock), ["core"]);
    assert!(
        fake.asked
            .borrow()
            .iter()
            .all(|(u, _)| u.contains("/core/"))
    );
    assert!(home.path().join("lookup/packs/core/1/LICENSE").is_file());
}

#[test]
fn what_may_not_be_installed_fetches_nothing() {
    let home = tempfile::tempdir().unwrap();
    let lock = lock(&[
        entry("core", "core", "built", false),
        entry("later", "core", "pending", false),
        entry("alike", "core", "built", true),
        entry("extra", "optional", "built", false),
    ]);
    let fake = Fake::default();
    for name in ["later", "alike", "extra", "unknown"] {
        install(home.path(), &lock, &fake, &["core", name], 1 << 30, 1 << 30).unwrap_err();
    }
    install(home.path(), &lock, &fake, &[], 3, 1 << 30).unwrap_err();
    install(home.path(), &lock, &fake, &[], 1 << 30, 3).unwrap_err();
    assert!(fake.asked.borrow().is_empty());
    assert!(installed(home.path(), &lock).is_empty());
}

#[test]
fn a_bad_redirect_size_or_hash_installs_nothing() {
    let lock = lock(&[entry("core", "core", "built", false)]);
    let mut wrong = PACK.to_vec();
    wrong[0] ^= 1;
    let mut long = PACK.to_vec();
    long.push(0);
    for next in [
        Next::Redirect("https://elsewhere.example/pack.db"),
        Next::Redirect("http://cdn.example/pack.db"),
        Next::Bytes(wrong),
        Next::Bytes(long),
    ] {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        fake.next.borrow_mut().push_back(next);
        let why = install(home.path(), &lock, &fake, &[], 1 << 30, 1 << 30).unwrap_err();
        assert!(!why.contains("pack.db"), "{why}");
        assert!(installed(home.path(), &lock).is_empty());
        assert!(!home.path().join("lookup/packs/core").exists());
    }
}

#[test]
fn an_interrupted_download_resumes_and_a_listed_redirect_is_followed() {
    let home = tempfile::tempdir().unwrap();
    let lock = lock(&[entry("core", "core", "built", false)]);
    let fake = Fake::default();
    fake.next
        .borrow_mut()
        .extend([Next::Redirect("https://cdn.example/x"), Next::Cut(10)]);
    install(home.path(), &lock, &fake, &[], 1 << 30, 1 << 30).unwrap();
    assert_eq!(installed(home.path(), &lock), ["core"]);
    assert_eq!(fake.asked.borrow().last().unwrap().1, 10);
}

#[test]
fn a_server_that_ignores_the_range_restarts_the_file() {
    let home = tempfile::tempdir().unwrap();
    let lock = lock(&[entry("core", "core", "built", false)]);
    let fake = Fake::default();
    fake.next.borrow_mut().extend([Next::Cut(10), Next::Whole]);
    install(home.path(), &lock, &fake, &[], 1 << 30, 1 << 30).unwrap();
    assert_eq!(installed(home.path(), &lock), ["core"]);
    assert_eq!(fake.asked.borrow().last().unwrap().1, 10);
    let stored = std::fs::read(home.path().join("lookup/packs/core/1/pack.db")).unwrap();
    assert_eq!(stored, PACK);
}

#[test]
fn a_removed_core_pack_stays_removed_until_named() {
    let home = tempfile::tempdir().unwrap();
    let lock = lock(&[entry("core", "core", "built", false)]);
    let fake = Fake::default();
    install(home.path(), &lock, &fake, &[], 1 << 30, 1 << 30).unwrap();
    remove(home.path(), &lock, &["core".to_owned()]).unwrap();
    let asked = fake.asked.borrow().len();
    install(home.path(), &lock, &fake, &[], 1 << 30, 1 << 30).unwrap();
    assert_eq!(fake.asked.borrow().len(), asked);
    install(home.path(), &lock, &fake, &["core"], 1 << 30, 1 << 30).unwrap();
    assert_eq!(installed(home.path(), &lock), ["core"]);
    remove(home.path(), &lock, &["..".to_owned()]).unwrap_err();
}

#[test]
fn the_hash_is_asked_for_when_the_marker_no_longer_vouches() {
    let home = tempfile::tempdir().unwrap();
    let lock = lock(&[entry("core", "core", "built", false)]);
    install(home.path(), &lock, &Fake::default(), &[], 1 << 30, 1 << 30).unwrap();
    let path = home.path().join("lookup/packs/core/1/pack.db");
    let hashed = Hashed::new();
    let now = SystemTime::now();
    let hash = |now| served(home.path(), &lock, &hashed, now)[0].sha256.clone();
    let record = || hashed.record(&path, Stamp::of(&path).unwrap(), &sha(PACK), now);
    let set_time = |time| {
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(time).unwrap();
    };
    assert_eq!(hash(now), Some(sha(PACK)));
    record();
    assert_eq!(hash(now), None);
    let day = Duration::from_secs(24 * 60 * 60);
    assert_eq!(hash(now + day * 8), Some(sha(PACK)));
    set_time(now - day);
    assert_eq!(hash(now), Some(sha(PACK)));
    record();
    assert_eq!(hash(now), None);
    std::fs::write(&path, b"changed").unwrap();
    set_time(now - day);
    assert_eq!(hash(now), Some(sha(PACK)));
}

#[test]
fn a_pack_and_its_marker_swapped_together_are_checked_against_the_lock() {
    let home = tempfile::tempdir().unwrap();
    let lock = lock(&[entry("core", "core", "built", false)]);
    install(home.path(), &lock, &Fake::default(), &[], 1 << 30, 1 << 30).unwrap();
    let path = home.path().join("lookup/packs/core/1/pack.db");
    let swapped = b"other bytes";
    std::fs::write(&path, swapped).unwrap();
    let now = SystemTime::now();
    let seconds = |time: SystemTime| {
        time.duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let meta = std::fs::metadata(&path).unwrap();
    let marker = serde_json::json!({"packs": {"core": {
        "version": "1",
        "sha256": sha(swapped),
        "size": meta.len(),
        "modified": seconds(meta.modified().unwrap()),
        "hashed_at": seconds(now),
    }}});
    std::fs::write(home.path().join("lookup/state.json"), marker.to_string()).unwrap();
    let packs = served(home.path(), &lock, &Hashed::new(), now);
    assert_eq!(packs[0].sha256, Some(sha(PACK)));
}

#[test]
fn the_state_file_keeps_its_fields_and_an_earlier_one_still_reads() {
    let home = tempfile::tempdir().unwrap();
    let lock = lock(&[
        entry("core", "core", "built", false),
        entry("other", "core", "built", false),
    ]);
    let folder = home.path().join("lookup/packs/core/1");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("pack.db"), PACK).unwrap();
    let earlier = format!(
        "{{\n  \"packs\": {{\n    \"core\": {{\n      \"version\": \"1\",\n      \
         \"sha256\": \"{}\",\n      \"size\": {},\n      \"modified\": 1,\n      \
         \"hashed_at\": 2\n    }}\n  }},\n  \"removed\": [\n    \"other\"\n  ]\n}}",
        sha(PACK),
        PACK.len(),
    );
    let state = home.path().join("lookup/state.json");
    std::fs::write(&state, earlier).unwrap();
    assert_eq!(installed(home.path(), &lock), ["core"]);

    install(
        home.path(),
        &lock,
        &Fake::default(),
        &["other"],
        1 << 30,
        1 << 30,
    )
    .unwrap();
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    assert!(written["removed"].is_array());
    for name in ["core", "other"] {
        let marker = written["packs"][name].as_object().unwrap();
        let mut fields: Vec<&str> = marker.keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            ["hashed_at", "modified", "sha256", "size", "version"]
        );
    }
}

#[test]
fn the_compiled_lock_parses() {
    let lock = Lock::parse(imperium_core::lookup_packs::LOCK).unwrap();
    assert!(lock.pack.iter().any(|pack| pack.core()));
}

#[test]
fn installing_a_new_version_deletes_the_old_one() {
    let home = tempfile::tempdir().unwrap();
    let fake = Fake::default();
    let first = entry("core", "core", "built", false);
    let second = first.replace("version = \"1\"", "version = \"2\"");
    install(home.path(), &lock(&[first]), &fake, &[], 1 << 30, 1 << 30).unwrap();
    let newer = lock(&[second]);
    install(home.path(), &newer, &fake, &[], 1 << 30, 1 << 30).unwrap();
    assert!(!home.path().join("lookup/packs/core/1").exists());
    assert!(home.path().join("lookup/packs/core/2/pack.db").is_file());
    assert_eq!(installed(home.path(), &newer), ["core"]);
}
