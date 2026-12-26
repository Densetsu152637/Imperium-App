//! `files.write`: a save lands only in the file it was based on, inside the session's folders,
//! whatever is swapped under it meanwhile. Races are driven by the `test-hooks` barriers, so
//! nothing here depends on timing; each test uses file names of its own, because a barrier is
//! found by name.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use imperium_core::files::FilesError;
use imperium_core::{Connection, DaemonState, SessionOptions, TerminalCaller, TerminalGate};
use imperium_protocol::jsonrpc::Outcome;
use imperium_protocol::methods::{
    FILE_BUSY, FILE_CONFLICT, FileContent, FileEncoding, FileNeeds, FilesReadParams,
    FilesWriteBase, FilesWriteConflict, FilesWriteParams, FilesWriteResult,
};
use imperium_tools::file_locks::{self, hooks};
use imperium_tools::{Invocation, Workspace};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const FORBIDDEN: i32 = -32005;
const INVALID_PARAMS: i32 = -32602;

/// A daemon, a session in a folder of its own and a folder outside it.
struct Fixture {
    home: tempfile::TempDir,
    _keep: [tempfile::TempDir; 2],
    project: PathBuf,
    outside: PathBuf,
    daemon: Arc<DaemonState>,
    session: String,
}

/// A canonical, temporary folder (macOS' `/var` and Windows' short names resolved).
fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = fs::canonicalize(dir.path()).unwrap();
    (dir, path)
}

fn fixture() -> Fixture {
    fixture_with("")
}

/// [`fixture`] with more of the user's configuration.
fn fixture_with(config: &str) -> Fixture {
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            format!(
                "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\n\
                 base_url = \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false\n{config}"
            )
            .parse()
            .unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    let (keep_project, project) = folder();
    let (keep_outside, outside) = folder();
    let daemon = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let session = start(&daemon, &project);
    Fixture {
        home,
        _keep: [keep_project, keep_outside],
        project,
        outside,
        daemon,
        session,
    }
}

fn start(daemon: &DaemonState, folder: &Path) -> String {
    let (session, _) = daemon
        .create_session(&folder.display().to_string(), None)
        .unwrap();
    session.id().to_string()
}

fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn base_of(read: &FileContent) -> FilesWriteBase {
    FilesWriteBase {
        hash: read.hash.clone().unwrap(),
        file_id: read.file_id.clone().unwrap(),
    }
}

async fn read_in(daemon: &DaemonState, session: &str, root: u32, path: &str) -> FileContent {
    daemon
        .files_read(FilesReadParams {
            session_id: session.to_owned(),
            root,
            path: path.to_owned(),
            offset: None,
            length: None,
        })
        .await
        .unwrap()
}

impl Fixture {
    fn put(&self, path: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.project.join(path), bytes).unwrap();
    }

    fn bytes(&self, path: &str) -> Vec<u8> {
        fs::read(self.project.join(path)).unwrap()
    }

    async fn base(&self, path: &str) -> FilesWriteBase {
        base_of(&read_in(&self.daemon, &self.session, 0, path).await)
    }

    /// Params of a save of `text` as UTF-8; without a base it makes a new file.
    fn params(&self, path: &str, base: Option<FilesWriteBase>, text: &str) -> FilesWriteParams {
        FilesWriteParams {
            session_id: self.session.clone(),
            root: 0,
            path: path.to_owned(),
            create: base.is_none(),
            base,
            text: text.to_owned(),
            encoding: FileEncoding::Utf8,
            bom: false,
            confirmed: Vec::new(),
        }
    }

    async fn save(&self, params: FilesWriteParams) -> Result<FilesWriteResult, FilesError> {
        self.daemon.files_write(params).await
    }

    fn save_later(
        &self,
        params: FilesWriteParams,
    ) -> tokio::task::JoinHandle<Result<FilesWriteResult, FilesError>> {
        let daemon = Arc::clone(&self.daemon);
        tokio::spawn(async move { daemon.files_write(params).await })
    }

    fn names_outside(&self) -> usize {
        fs::read_dir(&self.outside).unwrap().count()
    }
}

fn conflict(result: Result<FilesWriteResult, FilesError>) -> FilesWriteConflict {
    match result {
        Err(FilesError::Conflict(now)) => *now,
        other => panic!("not a conflict: {other:?}"),
    }
}

fn refused(result: Result<FilesWriteResult, FilesError>) -> String {
    match result {
        Err(FilesError::Refused(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

/// Makes `link` lead to the folder `target`: a symbolic link, or on Windows (where that needs a
/// privilege a runner may lack) a junction. False when neither could be made.
fn link_dir(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link).is_ok()
            || std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .is_ok_and(|output| output.status.success())
    }
}

/// Makes `link` lead to the file `target`; false where the runner may not (Windows).
fn link_file(target: impl AsRef<Path>, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link).is_ok()
    }
}

fn leftovers(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".imperium-"))
        .collect()
}

// ---- What is written ----

#[tokio::test]
async fn a_save_writes_the_text_in_the_encoding_mark_and_line_endings_asked_for() {
    let f = fixture();
    let text = "caf\u{e9} \u{1f600}\r\nsecond\nthird";
    let wide = |mark: [u8; 2], unit: fn(u16) -> [u8; 2]| -> Vec<u8> {
        mark.into_iter()
            .chain(text.encode_utf16().flat_map(unit))
            .collect()
    };
    let cases = [
        (FileEncoding::Utf8, false, text.as_bytes().to_vec()),
        (
            FileEncoding::Utf8,
            true,
            [&[0xef, 0xbb, 0xbf][..], text.as_bytes()].concat(),
        ),
        (
            FileEncoding::Utf16le,
            true,
            wide([0xff, 0xfe], u16::to_le_bytes),
        ),
        (
            FileEncoding::Utf16be,
            true,
            wide([0xfe, 0xff], u16::to_be_bytes),
        ),
    ];
    for (number, (encoding, bom, expected)) in cases.into_iter().enumerate() {
        let name = format!("encoded-{number}.txt");
        f.put(
            &name,
            "an older and much longer text than the one that is saved\n".repeat(9),
        );
        let mut params = f.params(&name, Some(f.base(&name).await), text);
        (params.encoding, params.bom) = (encoding, bom);
        let saved = f.save(params).await.unwrap();
        assert_eq!(f.bytes(&name), expected, "{encoding:?}, mark {bom}");
        assert_eq!(saved.hash, sha256(&expected));
        assert_eq!(saved.size, expected.len() as u64);
        // What the save returned is the base of the next one.
        let now = read_in(&f.daemon, &f.session, 0, &name).await;
        assert_eq!(now.text.as_deref(), Some(text));
        assert_eq!(now.hash.as_ref(), Some(&saved.hash));
        assert_eq!(now.file_id.as_ref(), Some(&saved.file_id));
        let next = FilesWriteBase {
            hash: saved.hash,
            file_id: saved.file_id,
        };
        f.save(f.params(&name, Some(next), "next\n")).await.unwrap();
        assert_eq!(f.bytes(&name), b"next\n");
    }
    assert!(leftovers(&f.project).is_empty());
}

#[tokio::test]
async fn a_text_over_four_mebibytes_is_refused_before_anything_is_written() {
    let f = fixture();
    f.put("limit.txt", "small\n");
    let base = f.base("limit.txt").await;
    let limit = 4 * 1024 * 1024;
    let as_sent = f.params("limit.txt", Some(base.clone()), &"x".repeat(limit + 1));
    let mut as_encoded = f.params("limit.txt", Some(base.clone()), &"x".repeat(limit));
    as_encoded.bom = true;
    let new = f.params("limit-new.txt", None, &"x".repeat(limit + 1));
    for params in [as_sent, as_encoded, new] {
        assert!(matches!(f.save(params).await, Err(FilesError::BadSave(_))));
    }
    assert_eq!(f.bytes("limit.txt"), b"small\n");
    assert!(!f.project.join("limit-new.txt").exists());
    // Exactly the limit is saved.
    f.save(f.params("limit.txt", Some(base), &"x".repeat(limit)))
        .await
        .unwrap();
    assert_eq!(f.bytes("limit.txt").len(), limit);
}

#[tokio::test]
async fn a_new_file_is_made_only_where_none_is_and_makes_no_folder() {
    let f = fixture();
    f.save(f.params("made.txt", None, "new\n")).await.unwrap();
    assert_eq!(f.bytes("made.txt"), b"new\n");
    let now = conflict(f.save(f.params("made.txt", None, "again\n")).await);
    assert_eq!(now.hash, Some(sha256(b"new\n")));
    assert_eq!(f.bytes("made.txt"), b"new\n");
    assert!(matches!(
        f.save(f.params("no/such/made.txt", None, "x")).await,
        Err(FilesError::BadSave(_))
    ));
    assert!(!f.project.join("no").exists());
    // A save says which it is: a base, or a new file.
    let mut both = f.params("made.txt", Some(f.base("made.txt").await), "x");
    both.create = true;
    let mut neither = f.params("made.txt", None, "x");
    neither.create = false;
    for params in [both, neither] {
        assert!(matches!(f.save(params).await, Err(FilesError::BadSave(_))));
    }
    assert_eq!(f.bytes("made.txt"), b"new\n");
}

/// The name of a new file is taken by someone else just before it is made.
#[tokio::test]
async fn a_new_file_never_replaces_one_made_meanwhile() {
    let f = fixture();
    let hook = hooks::install("before_rename", "taken-meanwhile.txt");
    let save = f.save_later(f.params("taken-meanwhile.txt", None, "mine\n"));
    hook.arrived().await;
    f.put("taken-meanwhile.txt", "theirs\n");
    hook.release();
    assert_eq!(
        conflict(save.await.unwrap()).hash,
        Some(sha256(b"theirs\n"))
    );
    assert_eq!(f.bytes("taken-meanwhile.txt"), b"theirs\n");
}

// ---- Stale saves ----

#[tokio::test]
async fn a_stale_hash_or_file_id_is_a_conflict_and_leaves_the_file_unchanged() {
    let f = fixture();
    f.put("stale.txt", "one\n");
    let first = f.base("stale.txt").await;
    // Other bytes in the same file.
    f.put("stale.txt", "two\n");
    let now = conflict(
        f.save(f.params("stale.txt", Some(first.clone()), "mine"))
            .await,
    );
    assert_eq!(now.hash, Some(sha256(b"two\n")));
    assert_eq!(now.file_id.as_ref(), Some(&first.file_id));
    assert_eq!(now.size, Some(4));
    assert!(now.modified_ms.is_some() && !now.deleted);
    assert_eq!(f.bytes("stale.txt"), b"two\n");

    // The same bytes in another file.
    let second = f.base("stale.txt").await;
    f.put("stale.tmp", "two\n");
    fs::rename(f.project.join("stale.tmp"), f.project.join("stale.txt")).unwrap();
    let now = conflict(
        f.save(f.params("stale.txt", Some(second.clone()), "mine"))
            .await,
    );
    assert_eq!(now.hash.as_ref(), Some(&second.hash));
    assert_ne!(now.file_id.as_ref(), Some(&second.file_id));
    assert_eq!(f.bytes("stale.txt"), b"two\n");

    // No file.
    let third = f.base("stale.txt").await;
    fs::remove_file(f.project.join("stale.txt")).unwrap();
    let now = conflict(f.save(f.params("stale.txt", Some(third), "mine")).await);
    assert!(now.deleted && now.hash.is_none());
    assert!(!f.project.join("stale.txt").exists());
}

/// The editor read a mix of two versions (the file was rewritten during the read): no version
/// on disk has that hash, so the save is refused.
#[tokio::test]
async fn a_save_based_on_a_torn_read_is_a_conflict() {
    let f = fixture();
    f.put("torn-base.txt", "AAAA\nBBBB\n");
    let mut torn = f.base("torn-base.txt").await;
    torn.hash = sha256(b"AAAA\nbbbb\n");
    f.put("torn-base.txt", "aaaa\nbbbb\n");
    conflict(f.save(f.params("torn-base.txt", Some(torn), "x")).await);
    assert_eq!(f.bytes("torn-base.txt"), b"aaaa\nbbbb\n");
}

/// The file is replaced after it was compared and before the save lands.
#[tokio::test]
async fn a_file_replaced_during_the_save_is_a_conflict() {
    let f = fixture();
    f.put("replaced-late.txt", "one\n");
    let base = f.base("replaced-late.txt").await;
    let hook = hooks::install("before_rename", "replaced-late.txt");
    let save = f.save_later(f.params("replaced-late.txt", Some(base), "mine\n"));
    hook.arrived().await;
    f.put("other.tmp", "theirs\n");
    let replaced = fs::rename(
        f.project.join("other.tmp"),
        f.project.join("replaced-late.txt"),
    )
    .is_ok();
    hook.release();
    let saved = save.await.unwrap();
    if !replaced {
        // Windows may refuse to replace a file that is open.
        saved.unwrap();
        return;
    }
    assert_eq!(conflict(saved).hash, Some(sha256(b"theirs\n")));
    assert_eq!(f.bytes("replaced-late.txt"), b"theirs\n");
    assert!(leftovers(&f.project).is_empty());
}

/// Another program writes the same file in place after it was compared, before the save opens it
/// for writing or just before the save lands: its text stays.
#[tokio::test]
async fn a_file_rewritten_in_place_during_the_save_is_a_conflict() {
    let f = fixture();
    for (point, name) in [
        ("after_compare", "rewritten-early.txt"),
        ("before_rename", "rewritten-late.txt"),
    ] {
        f.put(name, "one\n");
        let base = f.base(name).await;
        let hook = hooks::install(point, name);
        let save = f.save_later(f.params(name, Some(base), "mine\n"));
        hook.arrived().await;
        f.put(name, "theirs\n");
        hook.release();
        let now = conflict(save.await.unwrap());
        assert_eq!(now.hash, Some(sha256(b"theirs\n")), "{point}");
        assert_eq!(f.bytes(name), b"theirs\n", "{point}");
    }
    assert!(leftovers(&f.project).is_empty());
}

#[tokio::test]
async fn a_save_waits_five_seconds_for_the_lock_and_no_longer() {
    let f = fixture();
    f.put("held-lock.txt", "one\n");
    let base = f.base("held-lock.txt").await;
    let key = file_locks::key_for(&f.project.join("held-lock.txt")).unwrap();
    let held = file_locks::lock(&key).await;
    let started = std::time::Instant::now();
    let saved = f
        .save(f.params("held-lock.txt", Some(base.clone()), "mine"))
        .await;
    assert!(matches!(saved, Err(FilesError::Busy)), "{saved:?}");
    assert!(started.elapsed() >= Duration::from_millis(4900));
    assert_eq!(f.bytes("held-lock.txt"), b"one\n");
    drop(held);
    f.save(f.params("held-lock.txt", Some(base), "mine"))
        .await
        .unwrap();
    assert!(!file_locks::holds(&key));
}

// ---- Escapes ----

#[tokio::test]
async fn a_path_that_leaves_the_folders_is_refused_and_nothing_is_written() {
    let f = fixture();
    let outside = f.outside.join("escaped.txt").display().to_string();
    let before = fs::read_dir(&f.project).unwrap().count();
    let base = FilesWriteBase {
        hash: sha256(b""),
        file_id: "x".into(),
    };
    for path in [
        "../escaped.txt",
        "a/../../escaped.txt",
        "/escaped.txt",
        "C:/escaped.txt",
        r"C:\escaped.txt",
        "//server/share/escaped.txt",
        r"\\server\share\escaped.txt",
        r"\\?\C:\escaped.txt",
        "a.txt:stream",
        "NUL",
        "NUL.txt",
        "con",
        "PRN.log",
        "aux",
        "COM1",
        "lpt9.txt",
        "CONIN$",
        "CONOUT$",
        "a/nul.txt",
        "...",
        outside.as_str(),
    ] {
        for base in [None, Some(base.clone())] {
            let saved = f.save(f.params(path, base, "escaped")).await;
            assert!(
                matches!(saved, Err(FilesError::BadPath(_))),
                "{path}: {saved:?}"
            );
        }
    }
    assert_eq!(fs::read_dir(&f.project).unwrap().count(), before);
    assert_eq!(f.names_outside(), 0);
}

#[tokio::test]
async fn a_link_that_leaves_the_folders_is_refused_as_the_target_and_as_a_parent() {
    let f = fixture();
    let victim = f.outside.join("victim.txt");
    fs::write(&victim, "untouched\n").unwrap();
    let base = FilesWriteBase {
        hash: sha256(b"untouched\n"),
        file_id: "x".into(),
    };
    if link_dir(&f.outside, &f.project.join("way-out")) {
        for (path, base) in [
            ("way-out/victim.txt", Some(base.clone())),
            ("way-out/made.txt", None),
            ("way-out", None),
        ] {
            let saved = f.save(f.params(path, base, "escaped")).await;
            assert!(saved.is_err(), "{path}: {saved:?}");
        }
    }
    if link_file(&victim, &f.project.join("victim-link.txt")) {
        let saved = f.save(f.params("victim-link.txt", Some(base), "x")).await;
        assert!(saved.is_err(), "{saved:?}");
    }
    // A new file through a link to a place where none is yet.
    if link_file(f.outside.join("made.txt"), &f.project.join("made-link.txt")) {
        let saved = f.save(f.params("made-link.txt", None, "x")).await;
        assert!(saved.is_err(), "{saved:?}");
    }
    assert_eq!(fs::read(&victim).unwrap(), b"untouched\n");
    assert_eq!(f.names_outside(), 1);
}

/// Swaps `work` for a link to the outside folder: the folder moves to `moved`. False where the
/// system does not let an open folder be renamed (Windows) or no link can be made.
fn swap_for_a_way_out(f: &Fixture) -> bool {
    fs::rename(f.project.join("work"), f.project.join("moved")).is_ok()
        && link_dir(&f.outside, &f.project.join("work"))
}

/// The parent is swapped for a link to outside once it is open: the save is refused, with nothing
/// written in the folder that was opened and nothing outside.
#[tokio::test]
async fn a_parent_swapped_after_it_was_opened_does_not_redirect_the_save() {
    for (name, exists) in [
        ("parent-open-new.txt", false),
        ("parent-open-old.txt", true),
    ] {
        let f = fixture();
        fs::create_dir(f.project.join("work")).unwrap();
        let path = format!("work/{name}");
        let base = if exists {
            f.put(&path, "old\n");
            Some(f.base(&path).await)
        } else {
            None
        };
        // Past the first open (which only finds the lock), so the parked one is the save's own.
        let before = hooks::install("before_save_lock", name);
        let save = f.save_later(f.params(&path, base, "saved\n"));
        before.arrived().await;
        let hook = hooks::install("after_parent_open", name);
        before.release();
        hook.arrived().await;
        let swapped = swap_for_a_way_out(&f);
        hook.release();
        let saved = save.await.unwrap();
        assert_eq!(f.names_outside(), 0, "{name}");
        if !swapped {
            saved.unwrap();
            continue;
        }
        // The moved folder's file has another lock, so the save started again by the path it was
        // given, and found the link.
        let error = saved.unwrap_err();
        assert!(
            matches!(error, FilesError::Outside | FilesError::Open(_)),
            "{error:?}"
        );
        let there = fs::read(f.project.join("moved").join(name)).ok();
        assert_eq!(there, exists.then(|| b"old\n".to_vec()));
    }
}

/// The same swap at the last moment before the file gets its name.
#[tokio::test]
async fn a_parent_swapped_before_the_rename_does_not_redirect_the_save() {
    for (name, exists) in [("late-swap-new.txt", false), ("late-swap-old.txt", true)] {
        let f = fixture();
        fs::create_dir(f.project.join("work")).unwrap();
        let path = format!("work/{name}");
        let base = if exists {
            f.put(&path, "old\n");
            Some(f.base(&path).await)
        } else {
            None
        };
        let hook = hooks::install("before_rename", name);
        let save = f.save_later(f.params(&path, base, "saved\n"));
        hook.arrived().await;
        let swapped = swap_for_a_way_out(&f);
        hook.release();
        save.await.unwrap().unwrap();
        assert_eq!(f.names_outside(), 0, "{name}");
        let landed = if swapped { "moved" } else { "work" };
        assert_eq!(f.bytes(&format!("{landed}/{name}")), b"saved\n");
        assert!(leftovers(&f.project.join(landed)).is_empty());
    }
}

/// A parent moved out of the session's folders altogether is not written to.
#[tokio::test]
async fn a_parent_moved_out_of_the_folders_gets_no_file() {
    let f = fixture();
    fs::create_dir(f.project.join("leaving")).unwrap();
    let hook = hooks::install("before_rename", "left-behind.txt");
    let save = f.save_later(f.params("leaving/left-behind.txt", None, "x"));
    hook.arrived().await;
    let moved = fs::rename(f.project.join("leaving"), f.outside.join("left")).is_ok();
    hook.release();
    let saved = save.await.unwrap();
    if moved {
        assert!(matches!(saved, Err(FilesError::Outside)), "{saved:?}");
        assert!(!f.outside.join("left/left-behind.txt").exists());
    }
}

// ---- Guarded targets ----

#[tokio::test]
async fn a_git_folder_is_refused_by_whatever_name_it_is_reached() {
    let f = fixture();
    fs::create_dir_all(f.project.join(".git/hooks")).unwrap();
    f.put(".git/config", "[core]\n");
    f.put(".git/hooks/x", "hook\n");
    let base = f.base(".git/config").await;
    for (path, base) in [
        (".git/config", Some(base.clone())),
        (".git/hooks/made", None),
    ] {
        assert!(refused(f.save(f.params(path, base, "x")).await).contains("git"));
    }
    if link_file(".git/config", &f.project.join("inside-link.txt")) {
        let saved = f.save(f.params("inside-link.txt", Some(base.clone()), "x"));
        assert!(refused(saved.await).contains("git"));
    }
    #[cfg(windows)]
    {
        // The final path of the open folder names `.git` whichever spelling reached it; a
        // spelling Windows would rewrite is refused before that.
        for path in [".git./config", "GIT~1/config"] {
            let saved = f.save(f.params(path, Some(base.clone()), "x")).await;
            assert!(saved.is_err(), "{path}: {saved:?}");
        }
    }
    assert_eq!(f.bytes(".git/config"), b"[core]\n");
    assert_eq!(
        fs::read_dir(f.project.join(".git/hooks")).unwrap().count(),
        1
    );
}

/// `.GIT` is refused on every OS. Where names are case-sensitive it is another folder than
/// `.git`, and refusing it there is intended over-caution: a repository copied from Windows or
/// macOS stays guarded.
#[tokio::test]
async fn a_git_folder_in_capitals_is_refused_on_every_os_out_of_caution() {
    let f = fixture();
    fs::create_dir(f.project.join(".GIT")).unwrap();
    f.put(".GIT/config", "[core]\n");
    let base = f.base(".GIT/config").await;
    assert!(refused(f.save(f.params(".GIT/config", Some(base), "x")).await).contains("git"));
    assert_eq!(f.bytes(".GIT/config"), b"[core]\n");
}

#[tokio::test]
async fn a_file_with_other_names_is_refused() {
    let f = fixture();
    fs::create_dir_all(f.project.join(".git/hooks")).unwrap();
    f.put(".git/hooks/x", "hook\n");
    let victim = f.outside.join("shared.txt");
    fs::write(&victim, "shared\n").unwrap();
    for (from, name) in [
        (f.project.join(".git/hooks/x"), "hook-alias.txt"),
        (victim.clone(), "shared-alias.txt"),
    ] {
        if fs::hard_link(&from, f.project.join(name)).is_err() {
            eprintln!("skipped {name}: no hard link could be made here");
            continue;
        }
        let base = f.base(name).await;
        let why = refused(f.save(f.params(name, Some(base), "x")).await);
        assert!(why.contains("hard links"), "{why}");
    }
    assert_eq!(f.bytes(".git/hooks/x"), b"hook\n");
    assert_eq!(fs::read(&victim).unwrap(), b"shared\n");
}

/// A second name given to the file during the save is found by the judgement before the rename.
#[tokio::test]
async fn a_name_added_during_the_save_is_refused() {
    let f = fixture();
    f.put("gains-a-name.txt", "one\n");
    let base = f.base("gains-a-name.txt").await;
    let hook = hooks::install("before_rename", "gains-a-name.txt");
    let save = f.save_later(f.params("gains-a-name.txt", Some(base), "x"));
    hook.arrived().await;
    let linked = fs::hard_link(
        f.project.join("gains-a-name.txt"),
        f.project.join("second-name.txt"),
    )
    .is_ok();
    hook.release();
    let saved = save.await.unwrap();
    if linked {
        assert!(refused(saved).contains("hard links"));
        assert_eq!(f.bytes("second-name.txt"), b"one\n");
    }
}

#[tokio::test]
async fn secret_and_harness_files_need_their_own_confirmation() {
    let f = fixture();
    for (path, needs, other) in [
        (".env", FileNeeds::Secret, FileNeeds::Harness),
        (".mcp.json", FileNeeds::Harness, FileNeeds::Secret),
    ] {
        // As a new file and as one that is there.
        for round in ["first\n", "second\n"] {
            let before = fs::read(f.project.join(path)).ok();
            let base = match before {
                Some(_) => Some(f.base(path).await),
                None => None,
            };
            for confirmed in [vec![], vec![other]] {
                let mut params = f.params(path, base.clone(), round);
                params.confirmed = confirmed;
                let saved = f.save(params).await;
                assert!(
                    matches!(&saved, Err(FilesError::Needs(asked)) if *asked == needs),
                    "{path}: {saved:?}"
                );
                assert_eq!(fs::read(f.project.join(path)).ok(), before, "{path}");
            }
            let mut params = f.params(path, base, round);
            params.confirmed = vec![needs];
            f.save(params).await.unwrap();
            assert_eq!(f.bytes(path), round.as_bytes());
        }
    }
}

/// A file that would not come back from the editor as it was is refused, whatever its base says.
#[tokio::test]
async fn a_file_that_is_not_editable_text_is_refused() {
    let f = fixture();
    let bytes = b"ok \xff\xfe ok";
    f.put("not-text.txt", bytes);
    let base = f.base("not-text.txt").await;
    assert!(refused(f.save(f.params("not-text.txt", Some(base), "x")).await).contains("UTF-8"));
    assert_eq!(f.bytes("not-text.txt"), bytes);
}

/// The daemon's default layout keeps sessions' folders inside `<data>`: those are saved to, and
/// everything else of `<data>` is refused.
#[tokio::test]
async fn sessions_folders_inside_the_data_folder_are_saved_to_and_the_rest_is_not() {
    let f = fixture();
    let data = f.home.path().join("data");
    let write = |session: &str, root: u32, path: &str, base, text: &str| {
        let mut params = f.params(path, base, text);
        params.session_id = session.to_owned();
        params.root = root;
        params
    };
    // Home's workspace and the session's scratch folder.
    let (home, _) = f
        .daemon
        .create_in_environment("home", None, SessionOptions::default())
        .unwrap();
    let home = home.id().to_string();
    let roots = f.daemon.files_roots(&home).unwrap();
    assert!(!roots.is_empty());
    for root in &roots {
        f.save(write(&home, root.index, "note.txt", None, "kept\n"))
            .await
            .unwrap_or_else(|error| panic!("{:?}: {error}", root.kind));
        assert_eq!(
            fs::read(Path::new(&root.path).join("note.txt")).unwrap(),
            b"kept\n"
        );
    }
    let worktree = data.join("worktrees/repo/pr-1");
    fs::create_dir_all(&worktree).unwrap();
    let tree = start(&f.daemon, &worktree);
    f.save(write(&tree, 0, "tree.txt", None, "kept\n"))
        .await
        .unwrap();
    assert_eq!(fs::read(worktree.join("tree.txt")).unwrap(), b"kept\n");

    fs::write(data.join("daemon.json"), "{}").unwrap();
    let inside = start(&f.daemon, &data);
    let base = base_of(&read_in(&f.daemon, &inside, 0, "daemon.json").await);
    refused(
        f.save(write(&inside, 0, "daemon.json", Some(base), "x"))
            .await,
    );
    refused(f.save(write(&inside, 0, "made.json", None, "x")).await);
    assert_eq!(fs::read(data.join("daemon.json")).unwrap(), b"{}");
    assert!(!data.join("made.json").exists());
}

#[tokio::test]
async fn a_workspace_root_cannot_reopen_the_gpu_recovery_folder() {
    let f = fixture();
    let data = f.home.path().join("data");
    let recovery = data.join(imperium_local::supervisor::GPU_RECOVERY_DIR);
    // The daemon makes no journal below a folder that other accounts can change.
    fs::create_dir_all(&recovery).unwrap();
    let canonical = fs::canonicalize(&recovery).unwrap();
    let session = start(&f.daemon, &canonical);
    fs::write(recovery.join("paused.json"), "synthetic recovery record").unwrap();

    let mut save = f.params("copy.json", None, "new record");
    save.session_id = session;
    assert!(refused(f.save(save).await).contains("GPU recovery journal"));

    let workspace = Workspace::new(&canonical).unwrap();
    let attempt = edit("synthetic recovery record", "changed", "paused.json")
        .execute(&workspace)
        .await
        .unwrap_err();
    assert!(
        attempt.to_string().contains("GPU recovery journal"),
        "{attempt}"
    );
    assert_eq!(
        fs::read_to_string(recovery.join("paused.json")).unwrap(),
        "synthetic recovery record"
    );
    assert!(!recovery.join("copy.json").exists());
}

/// `<data>` mounted under a root is refused by identity whatever it is called. Skipped where no
/// mount can be made (it needs root).
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_bind_mount_of_the_data_folder_is_refused_by_identity() {
    let f = fixture();
    let data = f.home.path().join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("daemon.json"), "{}").unwrap();
    let at = f.project.join("mounted");
    fs::create_dir(&at).unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new("sudo")
            .arg("-n")
            .args(args)
            .output()
            .is_ok_and(|output| output.status.success())
    };
    let (from, to) = (data.display().to_string(), at.display().to_string());
    if !run(&["mount", "--bind", &from, &to]) {
        eprintln!("skipped: no bind mount could be made here");
        return;
    }
    let base = FilesWriteBase {
        hash: sha256(b"{}"),
        file_id: "x".into(),
    };
    let saved = f
        .save(f.params("mounted/daemon.json", Some(base), "x"))
        .await;
    run(&["umount", &to]);
    refused(saved);
    assert_eq!(fs::read(data.join("daemon.json")).unwrap(), b"{}");
}

/// The held folder is renamed to `.git` after the first judgement: the one before the rename
/// refuses, and nothing is written there.
#[tokio::test]
async fn a_parent_renamed_into_a_git_folder_is_judged_again() {
    for (name, exists) in [("rejudged-new.txt", false), ("rejudged-old.txt", true)] {
        let f = fixture();
        fs::create_dir_all(f.project.join("work")).unwrap();
        fs::create_dir_all(f.project.join(".git")).unwrap();
        let path = format!("work/{name}");
        let base = if exists {
            f.put(&path, "old\n");
            Some(f.base(&path).await)
        } else {
            None
        };
        let hook = hooks::install("before_rename", name);
        let save = f.save_later(f.params(&path, base, "x"));
        hook.arrived().await;
        let moved = fs::rename(f.project.join("work"), f.project.join(".git/work")).is_ok();
        hook.release();
        let saved = save.await.unwrap();
        if !moved {
            // Windows may refuse to rename a folder that is open.
            saved.unwrap();
            continue;
        }
        assert!(refused(saved).contains("git"));
        let there = f.project.join(".git/work");
        assert_eq!(fs::read(there.join(name)).ok().is_some(), exists);
        if exists {
            assert_eq!(fs::read(there.join(name)).unwrap(), b"old\n");
        }
        assert!(leftovers(&there).is_empty());
    }
}

// ---- Replaced whole, or in place ----

/// Stopped just before the rename, the old file is whole and the new one is beside it.
#[tokio::test]
async fn a_save_stopped_before_the_rename_leaves_the_old_file_whole() {
    let f = fixture();
    f.put("stopped.txt", "old\n");
    let base = f.base("stopped.txt").await;
    let hook = hooks::install("before_rename", "stopped.txt");
    let save = f.save_later(f.params("stopped.txt", Some(base), "new\n"));
    hook.arrived().await;
    assert_eq!(f.bytes("stopped.txt"), b"old\n");
    let beside = leftovers(&f.project);
    assert_eq!(beside.len(), 1);
    for name in &beside {
        assert_eq!(f.bytes(name), b"new\n");
    }
    hook.release();
    let saved = save.await.unwrap().unwrap();
    assert!(saved.note.is_none(), "{:?}", saved.note);
    assert_eq!(f.bytes("stopped.txt"), b"new\n");
    assert!(leftovers(&f.project).is_empty());
}

/// Whatever step of a whole replacement fails, the full disk half way through the new bytes
/// included, the old file is as it was, nothing is left beside it and the next save works.
#[tokio::test]
async fn a_replacement_that_fails_at_any_step_leaves_the_old_file_whole() {
    for step in ["stage_write", "stage_flush", "rename"] {
        let f = fixture();
        let name = format!("fails-at-{step}.txt");
        f.put(&name, "the old text\n");
        let base = f.base(&name).await;
        let fails = hooks::install(step, &name);
        let saved = f
            .save(f.params(&name, Some(base.clone()), "the new text\n"))
            .await;
        assert!(
            matches!(saved, Err(FilesError::Io(_) | FilesError::Open(_))),
            "{step}: {saved:?}"
        );
        assert_eq!(f.bytes(&name), b"the old text\n", "{step}");
        assert!(leftovers(&f.project).is_empty(), "{step}");
        assert_eq!(f.base(&name).await.file_id, base.file_id, "{step}");
        drop(fails);
        let saved = f
            .save(f.params(&name, Some(base), "the new text\n"))
            .await
            .unwrap();
        assert!(saved.note.is_none(), "{step}: {:?}", saved.note);
        assert_eq!(f.bytes(&name), b"the new text\n", "{step}");
    }
}

/// The name on the disk keeps its case, however the request spells it.
#[tokio::test]
async fn a_replaced_file_keeps_the_case_of_its_name() {
    let f = fixture();
    f.put("Stored-Case.txt", "one\n");
    if !f.project.join("stored-case.TXT").exists() {
        return;
    }
    let base = f.base("stored-case.TXT").await;
    f.save(f.params("stored-case.TXT", Some(base), "two\n"))
        .await
        .unwrap();
    let names: Vec<_> = fs::read_dir(&f.project)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["Stored-Case.txt"]);
}

/// Where the first way to rename is not known the second one replaces the file whole; where
/// neither is, the save goes in place and says so.
#[cfg(windows)]
#[tokio::test]
async fn the_windows_renames_are_tried_in_order() {
    let f = fixture();
    f.put("rename-order.txt", "one\n");
    let base = f.base("rename-order.txt").await;
    let _no_posix = hooks::install("rename_posix", "rename-order.txt");
    let second = f
        .save(f.params("rename-order.txt", Some(base.clone()), "two\n"))
        .await
        .unwrap();
    assert!(second.note.is_none(), "{:?}", second.note);
    assert_ne!(second.file_id, base.file_id);
    assert_eq!(f.bytes("rename-order.txt"), b"two\n");

    let _no_plain = hooks::install("rename_plain", "rename-order.txt");
    let base = f.base("rename-order.txt").await;
    let third = f
        .save(f.params("rename-order.txt", Some(base.clone()), "3\n"))
        .await
        .unwrap();
    assert!(third.note.unwrap().contains("in place"));
    assert_eq!(third.file_id, base.file_id);
    assert_eq!(f.bytes("rename-order.txt"), b"3\n");
    assert!(leftovers(&f.project).is_empty());
}

/// While the rename waits for a program that holds the file, that program changes it: what it
/// wrote stays.
#[cfg(windows)]
#[tokio::test]
async fn a_file_changed_while_its_rename_waits_is_a_conflict() {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    let f = fixture();
    f.put("rename-waits.txt", "one\n");
    let base = f.base("rename-waits.txt").await;
    // FILE_SHARE_READ and FILE_SHARE_WRITE: it can be read and written, and not replaced.
    let mut held = fs::OpenOptions::new()
        .write(true)
        .share_mode(3)
        .open(f.project.join("rename-waits.txt"))
        .unwrap();
    let hook = hooks::install("before_rename", "rename-waits.txt");
    let save = f.save_later(f.params("rename-waits.txt", Some(base), "mine\n"));
    hook.arrived().await;
    hook.release();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!save.is_finished(), "the rename waits for the file");
    held.write_all(b"theirs\n").unwrap();
    drop(held);
    assert_eq!(
        conflict(save.await.unwrap()).hash,
        Some(sha256(b"theirs\n"))
    );
    assert_eq!(f.bytes("rename-waits.txt"), b"theirs\n");
    assert!(leftovers(&f.project).is_empty());
}

/// Saves a file in `folder`, on a file system that is only written in place, and checks that the
/// result says so. False when the daemon cannot show the folder at all.
#[cfg(windows)]
async fn saves_in_place_in(folder: &Path) -> bool {
    let f = fixture();
    let path = folder.join("other-volume.txt");
    fs::write(&path, "a longer old text\n").unwrap();
    let Ok((session, _)) = f.daemon.create_session(&folder.display().to_string(), None) else {
        return false;
    };
    let read = FilesReadParams {
        session_id: session.id().to_string(),
        root: 0,
        path: "other-volume.txt".to_owned(),
        offset: None,
        length: None,
    };
    let Ok(read) = f.daemon.files_read(read).await else {
        return false;
    };
    let mut params = f.params("other-volume.txt", Some(base_of(&read)), "new\n");
    params.session_id = session.id().to_string();
    let saved = f.save(params).await.unwrap();
    assert!(saved.note.unwrap().contains("in place"));
    assert_eq!(fs::read(&path).unwrap(), b"new\n");
    assert!(leftovers(folder).is_empty());
    true
}

/// A network share, here this machine's own administrative one, is written in place. Skipped
/// where the user may not open it.
#[cfg(windows)]
#[tokio::test]
async fn a_file_on_a_network_share_is_written_in_place() {
    let (_keep, folder) = folder();
    let shown = folder.display().to_string();
    let local = shown.trim_start_matches(r"\\?\");
    let share = PathBuf::from(format!(r"\\localhost\{}", local.replacen(':', "$", 1)));
    if fs::metadata(&share).is_err() || !saves_in_place_in(&share).await {
        eprintln!("skipped: the administrative share could not be used here");
    }
}

/// An exFAT volume is written in place. The volume is a virtual disk this test makes, so it runs
/// only on a hosted runner.
#[cfg(windows)]
#[tokio::test]
async fn a_file_on_an_exfat_volume_is_written_in_place() {
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        eprintln!("skipped: not on a hosted runner");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let disk = dir.path().join("exfat.vhd").display().to_string();
    let Some(letter) = ('P'..='Z').find(|letter| !Path::new(&format!(r"{letter}:\")).exists())
    else {
        eprintln!("skipped: no free drive letter");
        return;
    };
    let script = dir.path().join("script.txt");
    let diskpart = |lines: &str| {
        fs::write(&script, lines).unwrap();
        run("diskpart", &["/s", &script.display().to_string()])
    };
    let made = diskpart(&format!(
        "create vdisk file=\"{disk}\" maximum=64 type=expandable\nattach vdisk\n\
         create partition primary\nformat fs=exfat quick\nassign letter={letter}\n"
    ));
    let volume = PathBuf::from(format!(r"{letter}:\"));
    let used = made && volume.exists() && {
        let folder = volume.join("project");
        fs::create_dir(&folder).unwrap();
        // In a task of its own, so that the disk is detached when a check in it fails.
        let saved = tokio::spawn(async move { saves_in_place_in(&folder).await }).await;
        diskpart(&format!("select vdisk file=\"{disk}\"\ndetach vdisk\n"));
        saved.unwrap()
    };
    if !used {
        eprintln!("skipped: no exFAT volume could be used here");
    }
}

#[tokio::test]
async fn an_old_leftover_goes_when_the_root_is_opened_and_what_only_looks_like_one_stays() {
    let f = fixture();
    let name = |number: u32| format!(".a.txt.imperium-{number:016x}.tmp");
    let days_ago = SystemTime::now() - Duration::from_secs(3 * 24 * 60 * 60);
    let age = |path: &Path| {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(days_ago).unwrap();
    };
    for number in [1, 2, 3] {
        f.put(&name(number), "part of a save");
    }
    age(&f.project.join(name(1)));
    // 2 is young. 3 has a second name. 4 is a folder. 5 is a link. The last has no such name.
    age(&f.project.join(name(3)));
    let hard = fs::hard_link(f.project.join(name(3)), f.project.join("kept-name.txt")).is_ok();
    fs::create_dir(f.project.join(name(4))).unwrap();
    f.put("linked-to.txt", "x");
    age(&f.project.join("linked-to.txt"));
    let linked = link_file("linked-to.txt", &f.project.join(name(5)));
    f.put(".a.txt.imperium-1.tmp", "x");
    age(&f.project.join(".a.txt.imperium-1.tmp"));

    f.daemon.files().close_handles(&f.session);
    let _ = read_in(&f.daemon, &f.session, 0, "linked-to.txt").await;
    let left = leftovers(&f.project);
    assert!(!left.contains(&name(1)), "{left:?}");
    assert!(left.contains(&name(2)), "{left:?}");
    assert!(!hard || left.contains(&name(3)), "{left:?}");
    assert!(left.contains(&name(4)), "{left:?}");
    assert!(!linked || left.contains(&name(5)), "{left:?}");
    assert!(
        left.contains(&".a.txt.imperium-1.tmp".to_owned()),
        "{left:?}"
    );
}

/// An in-place save that has been judged goes to the file that was judged: its name is swapped
/// for a link to outside (on Windows for another file) and neither that nor anything outside is
/// written. A save whose name leads elsewhere by then does not claim to have saved the file.
#[tokio::test]
async fn an_in_place_save_never_follows_a_swapped_name() {
    let f = fixture();
    let victim = f.outside.join("victim.txt");
    fs::write(&victim, "untouched, and longer than the new text\n").unwrap();
    f.put("in-place.txt", "a much longer old text than the new one\n");
    // Only a file that cannot be replaced whole is written in place.
    let _in_place = hooks::install("metadata_copy", "in-place.txt");
    let base = f.base("in-place.txt").await;
    let hook = hooks::install("before_in_place", "in-place.txt");
    let save = f.save_later(f.params("in-place.txt", Some(base), "new\n"));
    hook.arrived().await;
    let name = f.project.join("in-place.txt");
    let moved = fs::rename(&name, f.project.join("judged.txt")).is_ok();
    if moved && !(cfg!(unix) && link_file(&victim, &name)) {
        fs::write(&name, "another file\n").unwrap();
    }
    hook.release();
    let saved = save.await.unwrap();
    assert_eq!(
        fs::read(&victim).unwrap(),
        b"untouched, and longer than the new text\n"
    );
    if !moved {
        saved.unwrap();
        return;
    }
    assert!(saved.is_err(), "{saved:?}");
    assert_eq!(f.bytes("judged.txt"), b"new\n", "no old bytes after it");
    if cfg!(windows) {
        assert_eq!(f.bytes("in-place.txt"), b"another file\n");
    }
}

/// A file whose attributes cannot be copied is written in place, says so and stays the same file.
#[tokio::test]
async fn a_failed_copy_of_the_attributes_falls_back_to_in_place() {
    let f = fixture();
    f.put("no-attributes.txt", "a longer old text\n");
    let _fails = hooks::install("metadata_copy", "no-attributes.txt");
    let base = f.base("no-attributes.txt").await;
    let saved = f
        .save(f.params("no-attributes.txt", Some(base.clone()), "new\n"))
        .await
        .unwrap();
    assert!(saved.note.unwrap().contains("in place"));
    assert_eq!(saved.file_id, base.file_id);
    assert_eq!(f.bytes("no-attributes.txt"), b"new\n");
    assert!(leftovers(&f.project).is_empty());
}

#[tokio::test]
async fn a_read_only_file_is_refused() {
    let f = fixture();
    f.put("read-only.txt", "one\n");
    let base = f.base("read-only.txt").await;
    let path = f.project.join("read-only.txt");
    let writable = fs::metadata(&path).unwrap().permissions();
    let mut locked = writable.clone();
    locked.set_readonly(true);
    fs::set_permissions(&path, locked).unwrap();
    if fs::OpenOptions::new().write(true).open(&path).is_ok() {
        eprintln!("skipped: this user may write any file");
        return;
    }
    assert!(
        refused(f.save(f.params("read-only.txt", Some(base), "x")).await).contains("read-only")
    );
    assert_eq!(f.bytes("read-only.txt"), b"one\n");
    fs::set_permissions(&path, writable).unwrap();
}

/// Runs a program of the runner's; false when it is missing or fails.
fn run(program: &str, args: &[&str]) -> bool {
    std::process::Command::new(program)
        .args(args)
        .output()
        .is_ok_and(|output| output.status.success())
}

fn printed(program: &str, args: &[&str]) -> String {
    let output = std::process::Command::new(program).args(args).output();
    output.map_or_else(
        |_| String::new(),
        |output| String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

/// The mode, the group, an extended attribute and a POSIX access list are all on the new file,
/// and it is a new file.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_replaced_file_keeps_its_mode_group_attributes_and_access_list() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
    let f = fixture();
    f.put("kept.txt", "one\n");
    let path = f.project.join("kept.txt");
    let shown = path.display().to_string();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    // A supplementary group, when the runner's user has one.
    let primary = fs::metadata(&path).unwrap().gid();
    let other = printed("id", &["-G"])
        .split_whitespace()
        .filter_map(|group| group.parse::<u32>().ok())
        .find(|group| *group != primary && chown(&path, None, Some(*group)).is_ok());
    let file = fs::File::open(&path).unwrap();
    let flags = rustix::fs::XattrFlags::empty();
    let attribute = rustix::fs::fsetxattr(&file, "user.test", b"value", flags).is_ok();
    let listed = run("setfacl", &["-m", "u:nobody:r", &shown]);
    let access = || printed("getfacl", &["-cpn", &shown]);
    let (mode, acl) = (fs::metadata(&path).unwrap().mode(), access());

    let base = f.base("kept.txt").await;
    let saved = f
        .save(f.params("kept.txt", Some(base.clone()), "two\n"))
        .await
        .unwrap();
    assert!(saved.note.is_none(), "{:?}", saved.note);
    assert_ne!(saved.file_id, base.file_id);
    let now = fs::metadata(&path).unwrap();
    assert_eq!(now.mode(), mode);
    assert_eq!(now.gid(), other.unwrap_or(primary));
    if attribute {
        let mut value = [0u8; 16];
        let file = fs::File::open(&path).unwrap();
        let length = rustix::fs::fgetxattr(&file, "user.test", &mut value[..]).unwrap();
        assert_eq!(&value[..length], b"value");
    } else {
        eprintln!("not checked: no extended attribute could be set here");
    }
    if listed {
        let users = acl.lines().filter(|line| line.starts_with("user:"));
        assert_eq!(users.count(), 2, "{acl}");
        assert_eq!(access(), acl);
    } else {
        eprintln!("not checked: no access list could be set here");
    }
}

/// A folder that gives new files an access list does not give one to a file that had none.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_replaced_file_gains_no_access_from_its_folder() {
    let f = fixture();
    f.put("private.txt", "one\n");
    let path = f.project.join("private.txt").display().to_string();
    let folder = f.project.display().to_string();
    if !run("setfacl", &["-d", "-m", "u:nobody:rw", &folder]) {
        eprintln!("skipped: no access list could be set here");
        return;
    }
    let before = printed("getfacl", &["-cpn", &path]);
    let base = f.base("private.txt").await;
    f.save(f.params("private.txt", Some(base), "two\n"))
        .await
        .unwrap();
    assert_eq!(printed("getfacl", &["-cpn", &path]), before);
}

/// Another user's file the caller may write is written in place, so it stays theirs. Skipped
/// without `sudo`.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn another_users_file_is_written_in_place() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let f = fixture();
    f.put("theirs.txt", "one\n");
    let path = f.project.join("theirs.txt");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    if fs::metadata(&path).unwrap().uid() == 0
        || !run(
            "sudo",
            &["-n", "chown", "root", &path.display().to_string()],
        )
    {
        eprintln!("skipped: the file could not be given to another user");
        return;
    }
    let base = f.base("theirs.txt").await;
    let saved = f
        .save(f.params("theirs.txt", Some(base), "two\n"))
        .await
        .unwrap();
    assert!(saved.note.unwrap().contains("another user"));
    assert_eq!(fs::metadata(&path).unwrap().uid(), 0);
    assert_eq!(f.bytes("theirs.txt"), b"two\n");
}

/// The mode, a supplementary group, the quarantine and another attribute, an access list entry, the
/// hidden flag and the creation time are all on the new file, and it is a new file.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_replaced_file_keeps_its_mode_group_attributes_access_list_and_flags() {
    use std::os::macos::fs::MetadataExt as _;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
    let f = fixture();
    f.put("kept.txt", "one\n");
    let file = f.project.join("kept.txt");
    let path = file.display().to_string();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    // Another group of the runner's user, when it has one.
    let first = fs::metadata(&file).unwrap().gid();
    let other = printed("id", &["-G"])
        .split_whitespace()
        .filter_map(|group| group.parse::<u32>().ok())
        .find(|group| *group != first && chown(&file, None, Some(*group)).is_ok());
    let mark = "0081;00000000;Test;";
    assert!(run("xattr", &["-w", "com.apple.quarantine", mark, &path]));
    assert!(run("xattr", &["-w", "user.test", "value", &path]));
    assert!(run("chmod", &["+a", "everyone allow read", &path]));
    assert!(run("chflags", &["hidden", &path]));
    assert!(printed("ls", &["-le", &path]).contains("everyone allow read"));
    let attribute = |name: &str| printed("xattr", &["-p", name, &path]);
    let quarantine = attribute("com.apple.quarantine");
    assert!(!quarantine.trim().is_empty());
    let before = fs::metadata(&file).unwrap();

    let base = f.base("kept.txt").await;
    let saved = f
        .save(f.params("kept.txt", Some(base.clone()), "two\n"))
        .await
        .unwrap();
    assert!(saved.note.is_none(), "{:?}", saved.note);
    assert_ne!(saved.file_id, base.file_id);
    assert_eq!(f.bytes("kept.txt"), b"two\n");
    let now = fs::metadata(&file).unwrap();
    assert_eq!(now.mode(), before.mode());
    assert_eq!(now.gid(), other.unwrap_or(first));
    assert_eq!(now.st_flags(), before.st_flags());
    assert_eq!(now.created().unwrap(), before.created().unwrap());
    assert!(printed("ls", &["-le", &path]).contains("everyone allow read"));
    assert_eq!(attribute("com.apple.quarantine"), quarantine);
    assert_eq!(attribute("user.test").trim(), "value");
}

/// A resource fork larger than any buffer it is first read into is not cut: it is whole on the new
/// file, or the file was written in place and the save says so.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_large_resource_fork_survives_a_save() {
    let f = fixture();
    f.put("forked.txt", "one\n");
    // The fork by its path, as `cp` and the Finder reach it.
    let fork = f.project.join("forked.txt/..namedfork/rsrc");
    let bytes: Vec<u8> = (0..300_000u32).map(|at| (at % 251) as u8).collect();
    fs::write(&fork, &bytes).unwrap();
    let base = f.base("forked.txt").await;
    let saved = f
        .save(f.params("forked.txt", Some(base.clone()), "two\n"))
        .await
        .unwrap();
    assert_eq!(f.bytes("forked.txt"), b"two\n");
    assert!(fs::read(&fork).unwrap() == bytes, "the fork was changed");
    assert!(
        saved.note.is_some() || saved.file_id != base.file_id,
        "{:?}",
        saved.note
    );
}

/// While the new bytes are written, the file they go to has no entry its folder gave it and the
/// saved file does not have.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn the_new_bytes_are_never_open_to_whom_the_folder_lets_in() {
    let f = fixture();
    f.put("guarded.txt", "one\n");
    let folder = f.project.display().to_string();
    let entry = "everyone allow read,file_inherit";
    assert!(run("chmod", &["+a", entry, &folder]));
    f.put("witness", "");
    let listed = |name: &str| {
        let path = f.project.join(name).display().to_string();
        printed("ls", &["-le", &path])
    };
    assert!(listed("witness").contains("everyone"), "the entry is given");
    assert!(!listed("guarded.txt").contains("everyone"));

    let base = f.base("guarded.txt").await;
    let hook = hooks::install("before_stage_write", "guarded.txt");
    let save = f.save_later(f.params("guarded.txt", Some(base), "two\n"));
    hook.arrived().await;
    let beside = leftovers(&f.project);
    assert_eq!(beside.len(), 1);
    let during = listed(&beside[0]);
    hook.release();
    assert!(!during.contains("everyone"), "{during}");
    let saved = save.await.unwrap().unwrap();
    assert!(saved.note.is_none(), "{:?}", saved.note);
    assert!(!listed("guarded.txt").contains("everyone"));
}

/// An access list entry and the `Zone.Identifier` stream are on the new file; a compressed and a
/// sparse file are written in place and stay what they are.
#[cfg(windows)]
#[tokio::test]
async fn a_saved_file_keeps_its_access_list_streams_and_attributes() {
    use std::os::windows::fs::MetadataExt;
    let f = fixture();
    f.put("kept.txt", "one\n");
    let path = f.project.join("kept.txt").display().to_string();
    let path = path.trim_start_matches(r"\\?\").to_owned();
    let stream = format!("{path}:Zone.Identifier");
    let zone = "[ZoneTransfer]\r\nZoneId=3\r\n";
    fs::write(&stream, zone).unwrap();
    // Everyone, by its well-known id.
    assert!(run("icacls", &[&path, "/grant", "*S-1-1-0:(R)"]));
    let access = printed("icacls", &[&path]);
    let base = f.base("kept.txt").await;
    let saved = f
        .save(f.params("kept.txt", Some(base.clone()), "two\n"))
        .await
        .unwrap();
    assert!(saved.note.is_none(), "{:?}", saved.note);
    assert_ne!(saved.file_id, base.file_id);
    assert_eq!(f.bytes("kept.txt"), b"two\n");
    assert_eq!(printed("icacls", &[&path]), access);
    assert_eq!(fs::read_to_string(&stream).unwrap(), zone);

    // FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_SPARSE_FILE
    for (name, attribute) in [("compressed.txt", 0x0800), ("sparse.txt", 0x0200)] {
        f.put(name, "one\n".repeat(4096));
        let path = f.project.join(name);
        let shown = path.display().to_string();
        let shown = shown.trim_start_matches(r"\\?\");
        if attribute == 0x0800 {
            run("compact", &["/c", shown]);
        } else {
            run("fsutil", &["sparse", "setflag", shown]);
        }
        if fs::metadata(&path).unwrap().file_attributes() & attribute == 0 {
            eprintln!("skipped {name}: the attribute could not be set here");
            continue;
        }
        let base = f.base(name).await;
        let saved = f.save(f.params(name, Some(base), "two\n")).await.unwrap();
        assert!(saved.note.is_some(), "{name}");
        assert_eq!(f.bytes(name), b"two\n", "{name}");
        assert_ne!(
            fs::metadata(&path).unwrap().file_attributes() & attribute,
            0,
            "{name}"
        );
    }
}

/// A file another program holds without sharing it for writing is waited for a moment, and then
/// the save is refused as busy.
#[cfg(windows)]
#[tokio::test]
async fn a_file_held_by_another_program_is_busy() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = fixture();
    f.put("held-open.txt", "one\n");
    let base = f.base("held-open.txt").await;
    // FILE_SHARE_READ alone.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(f.project.join("held-open.txt"))
        .unwrap();
    let saved = f
        .save(f.params("held-open.txt", Some(base.clone()), "x"))
        .await;
    assert!(matches!(saved, Err(FilesError::Busy)), "{saved:?}");
    assert_eq!(f.bytes("held-open.txt"), b"one\n");
    // Let go during the wait, the save goes through; so does one that is only not shared for
    // deleting, which cannot be replaced and is written in place.
    let save = f.save_later(f.params("held-open.txt", Some(base), "two\n"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(held);
    let saved = save.await.unwrap().unwrap();
    let _held = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(f.project.join("held-open.txt"))
        .unwrap();
    let next = FilesWriteBase {
        hash: saved.hash,
        file_id: saved.file_id,
    };
    let saved = f
        .save(f.params("held-open.txt", Some(next), "three\n"))
        .await;
    assert!(saved.unwrap().note.is_some());
}

/// The save waits for a program that holds the file for writing, and that program changes the
/// text before it lets go: what it wrote stays.
#[cfg(windows)]
#[tokio::test]
async fn a_file_changed_by_the_program_the_save_waited_for_is_a_conflict() {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    let f = fixture();
    f.put("held-writing.txt", "one\n");
    let base = f.base("held-writing.txt").await;
    // FILE_SHARE_READ alone: the save can read the file and not open it for writing.
    let mut held = fs::OpenOptions::new()
        .write(true)
        .share_mode(1)
        .open(f.project.join("held-writing.txt"))
        .unwrap();
    let hook = hooks::install("after_compare", "held-writing.txt");
    let save = f.save_later(f.params("held-writing.txt", Some(base), "mine\n"));
    hook.arrived().await;
    hook.release();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!save.is_finished(), "the save waits for the file");
    held.write_all(b"theirs\n").unwrap();
    drop(held);
    assert_eq!(
        conflict(save.await.unwrap()).hash,
        Some(sha256(b"theirs\n"))
    );
    assert_eq!(f.bytes("held-writing.txt"), b"theirs\n");
}

// ---- Agents and the user ----

fn edit(old: &str, new: &str, path: &str) -> Invocation {
    let arguments = json!({"path": path, "old_string": old, "new_string": new}).to_string();
    Invocation::parse("edit_file", &arguments).unwrap()
}

/// The agent's edit lands first, while the save waits for the lock: the save is a conflict.
#[tokio::test]
async fn a_save_that_waits_for_an_agents_edit_is_a_conflict() {
    let f = fixture();
    f.put("edit-first.txt", "alpha\n");
    let base = f.base("edit-first.txt").await;
    let workspace = Arc::new(Workspace::new(&f.project).unwrap());
    // The edit holds the file's lock here.
    let hook = hooks::install("before_write", "edit-first.txt");
    let editing = tokio::spawn({
        let workspace = Arc::clone(&workspace);
        async move {
            edit("alpha", "beta", "edit-first.txt")
                .execute(&workspace)
                .await
        }
    });
    hook.arrived().await;
    let waiting = hooks::install("before_save_lock", "edit-first.txt");
    let save = f.save_later(f.params("edit-first.txt", Some(base), "mine\n"));
    waiting.arrived().await;
    waiting.release();
    hook.release();
    editing.await.unwrap().unwrap();
    assert_eq!(conflict(save.await.unwrap()).hash, Some(sha256(b"beta\n")));
    assert_eq!(f.bytes("edit-first.txt"), b"beta\n");
}

/// The save lands first, while the agent's edit waits for the lock: the edit applies to the
/// saved text.
#[tokio::test]
async fn an_agents_edit_that_waits_for_a_save_applies_to_the_saved_text() {
    let f = fixture();
    f.put("save-first.txt", "alpha\n");
    let base = f.base("save-first.txt").await;
    let hook = hooks::install("before_rename", "save-first.txt");
    let save = f.save_later(f.params("save-first.txt", Some(base), "alpha\nsaved\n"));
    hook.arrived().await;
    let waiting = hooks::install("before_lock", "save-first.txt");
    let workspace = Arc::new(Workspace::new(&f.project).unwrap());
    let editing = tokio::spawn({
        let workspace = Arc::clone(&workspace);
        async move {
            edit("alpha", "beta", "save-first.txt")
                .execute(&workspace)
                .await
        }
    });
    waiting.arrived().await;
    waiting.release();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!editing.is_finished(), "the edit waits for the save");
    hook.release();
    save.await.unwrap().unwrap();
    editing.await.unwrap().unwrap();
    assert_eq!(f.bytes("save-first.txt"), b"beta\nsaved\n");
}

// ---- The protocol ----

/// A gate that answers what it was told to and notes that it was asked.
#[derive(Debug)]
struct Gate(Result<(), String>, Mutex<u32>);

impl TerminalGate for Gate {
    fn admit(&self, _caller: &TerminalCaller<'_>) -> Result<(), String> {
        *self.1.lock().unwrap() += 1;
        self.0.clone()
    }
}

async fn call(connection: &mut Connection, method: &str, params: Value) -> Outcome {
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let handled = connection.handle_text(&frame.to_string());
    match (handled.response, handled.deferred) {
        (Some(response), _) => response.outcome,
        (None, Some(later)) => later.await.outcome,
        (None, None) => panic!("no reply to {method}"),
    }
}

async fn connect(connection: Connection) -> Connection {
    let mut connection = connection;
    let shaken = call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"},
               "protocol": imperium_protocol::PROTOCOL_VERSION}),
    )
    .await;
    assert!(matches!(shaken, Outcome::Result(_)), "{shaken:?}");
    connection
}

fn error(outcome: Outcome) -> (i32, String, Option<Value>) {
    match outcome {
        Outcome::Error(error) => (error.code, error.message, error.data),
        Outcome::Result(value) => panic!("answered: {value}"),
    }
}

/// The editor tells the refusals apart by their code and data.
#[tokio::test]
async fn each_refusal_has_its_code_and_data() {
    let f = fixture();
    f.put("coded.txt", "one\n");
    let gate = Arc::new(Gate(Ok(()), Mutex::new(0)));
    let connection = Connection::new(Arc::clone(&f.daemon)).with_terminal_gate(gate.clone());
    let mut app = connect(connection).await;
    let base = f.base("coded.txt").await;
    let stale = FilesWriteBase {
        hash: sha256(b"never"),
        file_id: base.file_id.clone(),
    };
    let sent = |params: FilesWriteParams| serde_json::to_value(params).unwrap();

    let params = sent(f.params("coded.txt", Some(stale), "x"));
    let (code, _, data) = error(call(&mut app, "files.write", params).await);
    assert_eq!((code, FILE_CONFLICT), (-32011, -32011));
    let data = data.unwrap();
    assert_eq!(data["hash"], json!(base.hash));
    assert_eq!(data["file_id"], json!(base.file_id));
    assert_eq!(data["size"], 4);
    assert!(data["modified_ms"].is_u64());

    let params = sent(f.params("gone.txt", Some(base.clone()), "x"));
    let (code, _, data) = error(call(&mut app, "files.write", params).await);
    assert_eq!(
        (code, data),
        (FILE_CONFLICT, Some(json!({"deleted": true})))
    );

    let params = sent(f.params(".env", None, "x"));
    let (code, _, data) = error(call(&mut app, "files.write", params).await);
    assert_eq!((code, data), (FORBIDDEN, Some(json!({"needs": "secret"}))));

    let params = sent(f.params("../x", None, "x"));
    let (code, _, _) = error(call(&mut app, "files.write", params).await);
    assert_eq!(code, INVALID_PARAMS);

    let params = sent(f.params("coded.txt", Some(base.clone()), "x"));
    let key = file_locks::key_for(&f.project.join("coded.txt")).unwrap();
    let held = file_locks::lock(&key).await;
    let (code, _, _) = error(call(&mut app, "files.write", params.clone()).await);
    assert_eq!((code, FILE_BUSY), (-32012, -32012));
    drop(held);
    let saved = call(&mut app, "files.write", params).await;
    assert!(matches!(saved, Outcome::Result(_)), "{saved:?}");
    assert_eq!(f.bytes("coded.txt"), b"x");
    assert_eq!(*gate.1.lock().unwrap(), 1, "asked once per connection");
}

/// With `files.write_enabled` off the app itself saves nothing, whatever it confirms, and the
/// reads say so before anyone types.
#[tokio::test]
async fn no_save_is_taken_while_the_setting_is_off() {
    let f = fixture_with("[files]\nwrite_enabled = false\n");
    f.put("off.txt", "one\n");
    f.put(".env", "KEY=1\n");
    for path in ["off.txt", ".env"] {
        let read = read_in(&f.daemon, &f.session, 0, path).await;
        assert_eq!(
            read.text.as_deref().map(str::len),
            Some(f.bytes(path).len())
        );
        assert!(!read.writable, "{path}");
        assert!(read.write_refusal.unwrap().contains("files.write_enabled"));
        assert_eq!(read.needs, None, "{path}: no confirmation would help");
    }
    let gate = Arc::new(Gate(Ok(()), Mutex::new(0)));
    let connection = Connection::new(Arc::clone(&f.daemon)).with_terminal_gate(gate);
    let mut app = connect(connection).await;
    let confirmed = FilesWriteParams {
        confirmed: vec![FileNeeds::Secret, FileNeeds::Harness],
        ..f.params(".env", Some(f.base(".env").await), "x")
    };
    for params in [
        f.params("off.txt", Some(f.base("off.txt").await), "x"),
        f.params("new.txt", None, "x"),
        confirmed,
    ] {
        let path = params.path.clone();
        let params = serde_json::to_value(params).unwrap();
        let (code, message, data) = error(call(&mut app, "files.write", params).await);
        assert_eq!((code, data), (FORBIDDEN, None), "{path}");
        assert!(message.contains("files.write_enabled"), "{message}");
    }
    assert_eq!(f.bytes("off.txt"), b"one\n");
    assert_eq!(f.bytes(".env"), b"KEY=1\n");
    assert!(!f.project.join("new.txt").exists());
    // An agent may not turn it on or off.
    assert!(imperium_policy::settings::user_only("files.write_enabled"));
}

/// Whoever the desktop gate turns away saves nothing: a client on loopback TCP, a process that
/// is not the installed app, a paired device.
#[tokio::test]
async fn a_caller_the_gate_refuses_saves_nothing() {
    let f = fixture();
    let new = || Connection::new(Arc::clone(&f.daemon));
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let not_the_app = Arc::new(Gate(Err("not the installed app".into()), Mutex::new(0)));
    let phone = Connection::restricted(
        Arc::clone(&f.daemon),
        vec!["system.handshake", "files.write"],
    );
    for (who, connection) in [
        ("loopback TCP", new()),
        (
            "a process that is not the app",
            new().with_peer(Some((std::process::id(), now))),
        ),
        ("a stub identity", new().with_terminal_gate(not_the_app)),
        ("a paired device", phone),
    ] {
        let mut connection = connect(connection).await;
        let params = serde_json::to_value(f.params("refused.txt", None, "x")).unwrap();
        let (code, message, _) = error(call(&mut connection, "files.write", params).await);
        assert_eq!(code, FORBIDDEN, "{who}");
        assert!(message.contains("files are saved only"), "{who}: {message}");
        assert!(!f.project.join("refused.txt").exists(), "{who}");
    }
}
