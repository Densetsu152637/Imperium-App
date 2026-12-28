//! The file pane's read side (`files.roots`, `files.read`): paths are confined to a session's
//! folders, nothing is read through a link that leaves them, handles are bounded and closed
//! before a session is archived, and what a file holds decides how it is shown.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use imperium_core::files::{FilesError, MAX_HANDLES};
use imperium_core::{DaemonState, SessionOptions};
use imperium_protocol::methods::{
    BaselineSource, FileContent, FileKind, FileNeeds, FileRef, FileRootKind, FilesBaselineParams,
    FilesReadParams, FilesStatParams,
};
use imperium_tools::file_locks::hooks;
use sha2::{Digest, Sha256};

fn settings() -> imperium_config::Settings {
    imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             [workflow]\nenabled = false"
                .parse()
                .unwrap(),
        ),
    ])
    .settings()
    .unwrap()
}

fn daemon(home: &Path) -> Arc<DaemonState> {
    DaemonState::new(imperium_config::Paths::under(home), settings(), None)
}

fn start(daemon: &DaemonState, folder: &Path) -> String {
    daemon
        .create_session(&folder.display().to_string(), None)
        .unwrap()
        .0
        .id()
        .to_string()
}

fn params(session: &str, root: u32, path: &str) -> FilesReadParams {
    FilesReadParams {
        session_id: session.to_string(),
        root,
        path: path.to_string(),
        offset: None,
        length: None,
    }
}

async fn text(daemon: &DaemonState, session: &str, path: &str) -> String {
    daemon
        .files_read(params(session, 0, path))
        .await
        .unwrap()
        .text
        .unwrap()
}

fn refused(result: Result<imperium_protocol::methods::FileContent, FilesError>) -> String {
    result.expect_err("the read should be refused").to_string()
}

/// A canonical, temporary folder (macOS' `/var` and Windows' short names resolved).
fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = fs::canonicalize(dir.path()).unwrap();
    (dir, path)
}

/// Makes `link` lead to the folder `target`: a symbolic link, or on Windows (where that needs a
/// privilege a runner may lack) a junction, which needs none. False when neither could be made.
fn link_dir(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|output| output.status.success())
    }
}

fn unlink_dir(link: &Path) {
    // A symbolic link to a folder on Unix is a file; a junction or directory link on Windows
    // is removed as a folder (which does not touch what it leads to).
    if fs::remove_file(link).is_err() {
        let _ = fs::remove_dir(link);
    }
}

#[tokio::test]
async fn reads_inside_the_roots_work_and_the_roots_are_listed() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::create_dir_all(project.join("src/deep")).unwrap();
    fs::write(project.join("src/deep/a.txt"), "hello\n").unwrap();
    fs::write(project.join("top.txt"), "top").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);

    let roots = daemon.files_roots(&session).unwrap();
    assert_eq!(roots[0].index, 0);
    assert_eq!(roots[0].kind, FileRootKind::Folder);
    assert_eq!(
        roots[0].label,
        project.file_name().unwrap().to_string_lossy()
    );
    assert_eq!(text(&daemon, &session, "src/deep/a.txt").await, "hello\n");
    assert_eq!(
        text(&daemon, &session, "./src//deep/./a.txt").await,
        "hello\n"
    );
    assert_eq!(text(&daemon, &session, "top.txt").await, "top");
    let read = daemon
        .files_read(params(&session, 0, "top.txt"))
        .await
        .unwrap();
    assert_eq!((read.kind, read.size, read.offset), (FileKind::Text, 3, 0));
    assert!(read.next_offset.is_none() && !read.etag.is_empty() && read.modified_ms > 0);
    // A file that is not there, a folder, and a root that is not.
    assert!(refused(daemon.files_read(params(&session, 0, "nope.txt")).await).contains("no such"));
    assert!(refused(daemon.files_read(params(&session, 0, "src")).await).contains("regular"));
    assert!(matches!(
        daemon.files_read(params(&session, 9, "top.txt")).await,
        Err(FilesError::NoRoot(9))
    ));
    assert!(matches!(
        daemon
            .files_read(params("no-such-session", 0, "top.txt"))
            .await,
        Err(FilesError::NoSession(_))
    ));
}

#[tokio::test]
async fn escaping_and_device_spellings_are_refused_before_anything_opens() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::write(project.join("a.txt"), "x").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let outside = project.parent().unwrap().display().to_string();
    for path in [
        "../a.txt",
        "a/../../a.txt",
        "/etc/passwd",
        &outside,
        r"C:\Windows\win.ini",
        "C:/Windows/win.ini",
        r"\\server\share\x",
        r"\\?\C:\Windows",
        r"\\?\UNC\server\share",
        "a.txt:stream",
        "a.txt::$DATA",
        "NUL.txt",
        "con",
        "dir/CONIN$",
        "CONOUT$",
        "COM\u{b9}",
        "LPT\u{b3}.log",
        "nul.",
        "nul ",
    ] {
        let result = daemon.files_read(params(&session, 0, path)).await;
        assert!(
            matches!(result, Err(FilesError::BadPath(_))),
            "{path:?} should be refused: {result:?}"
        );
    }
}

#[tokio::test]
async fn a_link_to_outside_is_refused_and_a_link_to_inside_reads() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let (_keep_outside, outside) = folder();
    fs::write(outside.join("secret.txt"), "OUTSIDE").unwrap();
    fs::create_dir(project.join("real")).unwrap();
    fs::write(project.join("real/in.txt"), "inside").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    if !link_dir(&outside, &project.join("out")) {
        eprintln!("skipped: this runner can make neither a symbolic link nor a junction");
        return;
    }
    let result = daemon
        .files_read(params(&session, 0, "out/secret.txt"))
        .await;
    assert!(
        result.is_err(),
        "a link to outside must not be followed: {result:?}"
    );
    if link_dir(&project.join("real"), &project.join("alias")) {
        let inside = daemon.files_read(params(&session, 0, "alias/in.txt")).await;
        // Where the platform's links are followed inside, this reads; a platform that refuses
        // every link says so, and never serves bytes from outside.
        match inside {
            Ok(content) => assert_eq!(content.text.as_deref(), Some("inside")),
            Err(error) => eprintln!("a link to inside was refused: {error}"),
        }
    } else {
        eprintln!("skipped the inside link: none could be made");
    }
}

#[tokio::test]
async fn a_folder_swapped_for_a_link_while_reading_never_gives_outside_bytes() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let (_keep_outside, outside) = folder();
    fs::write(outside.join("f.txt"), "OUTSIDE").unwrap();
    let swap = project.join("swap");
    fs::create_dir(&swap).unwrap();
    fs::write(swap.join("f.txt"), "inside").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    // One link first, so a runner that cannot make links skips instead of testing nothing.
    if !link_dir(&outside, &project.join("probe")) {
        eprintln!("skipped: this runner can make neither a symbolic link nor a junction");
        return;
    }
    unlink_dir(&project.join("probe"));

    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let (stop, swap, outside) = (stop.clone(), swap.clone(), outside.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let _ = fs::remove_dir_all(&swap);
                link_dir(&outside, &swap);
                std::thread::sleep(Duration::from_micros(200));
                unlink_dir(&swap);
                let _ = fs::create_dir(&swap);
                let _ = fs::write(swap.join("f.txt"), "inside");
                std::thread::sleep(Duration::from_micros(200));
            }
        })
    };
    let mut inside = 0;
    for _ in 0..600 {
        if let Ok(content) = daemon.files_read(params(&session, 0, "swap/f.txt")).await {
            let read = content.text.unwrap();
            assert_ne!(read, "OUTSIDE", "bytes from outside the root were served");
            inside += 1;
        }
    }
    stop.store(true, Ordering::SeqCst);
    swapper.join().unwrap();
    eprintln!("{inside} of 600 reads got through while the folder was swapped");
}

#[tokio::test]
async fn a_root_swapped_for_a_link_before_its_first_open_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, base) = folder();
    let (_keep_outside, outside) = folder();
    fs::write(outside.join("a.txt"), "OUTSIDE").unwrap();
    let project = base.join("proj");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), "inside").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    // After the session exists and before any `files.*` call.
    fs::rename(&project, base.join("proj-old")).unwrap();
    if !link_dir(&outside, &project) {
        eprintln!("skipped: this runner can make neither a symbolic link nor a junction");
        return;
    }
    let error = refused(daemon.files_read(params(&session, 0, "a.txt")).await);
    assert!(error.contains("replaced"), "{error}");
    unlink_dir(&project);
}

#[tokio::test]
async fn a_root_whose_folder_above_leads_elsewhere_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, base) = folder();
    let (_keep_other, other) = folder();
    // `base/up/proj` is the root; `other/proj` is a different plain folder.
    fs::create_dir_all(base.join("up/proj")).unwrap();
    fs::write(base.join("up/proj/a.txt"), "inside").unwrap();
    fs::create_dir_all(other.join("proj")).unwrap();
    fs::write(other.join("proj/a.txt"), "OTHER").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &base.join("up/proj"));
    fs::rename(base.join("up"), base.join("up-old")).unwrap();
    if !link_dir(&other, &base.join("up")) {
        eprintln!("skipped: this runner can make neither a symbolic link nor a junction");
        return;
    }
    let error = refused(daemon.files_read(params(&session, 0, "a.txt")).await);
    assert!(error.contains("replaced"), "{error}");
    unlink_dir(&base.join("up"));
}

fn record_path(home: &Path, session: &str) -> PathBuf {
    imperium_config::Paths::under(home)
        .data_dir()
        .join("sessions")
        .join(format!("{session}.meta.json"))
}

#[tokio::test]
async fn a_plain_folder_at_its_unchanged_path_is_accepted_and_recorded_again() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::write(project.join("a.txt"), "inside").unwrap();
    let first = daemon(home.path());
    let session = start(&first, &project);
    drop(first);
    // The stored identity no longer matches the folder: a remount whose ids are not stable.
    let path = record_path(home.path(), &session);
    let mut meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let real = meta["root_ids"][0]["id"].as_str().unwrap().to_string();
    assert!(meta["root_ids"][0]["path"].as_str().is_some());
    meta["root_ids"][0]["id"] = "edited".into();
    fs::write(&path, meta.to_string()).unwrap();

    let second = daemon(home.path());
    assert_eq!(second.resume_sessions(), 1);
    assert_eq!(text(&second, &session, "a.txt").await, "inside");
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        after["root_ids"][0]["id"], real,
        "the identity is recorded again"
    );
}

#[tokio::test]
async fn an_old_record_without_identities_loads_and_gets_them() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::write(project.join("a.txt"), "inside").unwrap();
    let first = daemon(home.path());
    let session = start(&first, &project);
    drop(first);
    let path = record_path(home.path(), &session);
    let mut meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    meta.as_object_mut().unwrap().remove("root_ids");
    fs::write(&path, meta.to_string()).unwrap();

    let second = daemon(home.path());
    assert_eq!(second.resume_sessions(), 1);
    assert_eq!(text(&second, &session, "a.txt").await, "inside");
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(
        after["root_ids"][0]["id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
}

#[tokio::test]
async fn five_hundred_sessions_hold_at_most_sixty_four_handles() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, base) = folder();
    let daemon = daemon(home.path());
    let mut sessions = Vec::new();
    for number in 0..500 {
        let (first, second) = (
            base.join(format!("a{number}")),
            base.join(format!("b{number}")),
        );
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(first.join("f.txt"), format!("a{number}")).unwrap();
        fs::write(second.join("f.txt"), format!("b{number}")).unwrap();
        let (session, _) = daemon
            .create_session_with(
                &first.display().to_string(),
                None,
                SessionOptions {
                    folders: vec![second.display().to_string()],
                    ..SessionOptions::default()
                },
            )
            .unwrap();
        sessions.push(session.id().to_string());
    }
    for (number, session) in sessions.iter().enumerate() {
        assert_eq!(daemon.files_roots(session).unwrap().len(), 2);
        assert_eq!(text(&daemon, session, "f.txt").await, format!("a{number}"));
        let second = daemon
            .files_read(params(session, 1, "f.txt"))
            .await
            .unwrap();
        assert_eq!(second.text.unwrap(), format!("b{number}"));
        assert!(daemon.files().open_handles() <= MAX_HANDLES);
    }
    assert_eq!(daemon.files().open_handles(), MAX_HANDLES);
}

#[tokio::test]
async fn archiving_with_roots_open_lets_the_folders_be_removed() {
    let home = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let project = fs::canonicalize(base.path()).unwrap().join("proj");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), "inside").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    assert_eq!(text(&daemon, &session, "a.txt").await, "inside");
    assert_eq!(daemon.files().open_handles(), 1);

    daemon.archive(&session).unwrap();
    assert_eq!(daemon.files().open_handles(), 0);
    // On Windows an open handle would make this fail.
    fs::remove_dir_all(&project).unwrap();
    assert!(matches!(
        daemon.files_read(params(&session, 0, "a.txt")).await,
        Err(FilesError::Archived(_))
    ));
    assert!(matches!(
        daemon.files_roots(&session),
        Err(FilesError::Archived(_))
    ));
}

#[tokio::test]
async fn deleting_a_session_closes_its_handles_first() {
    let home = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let project = fs::canonicalize(base.path()).unwrap().join("proj");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), "inside").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    assert_eq!(text(&daemon, &session, "a.txt").await, "inside");
    daemon.delete_session(&session, false).unwrap();
    assert_eq!(daemon.files().open_handles(), 0);
    fs::remove_dir_all(&project).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_pipe_is_refused_at_once_without_blocking() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let made = std::process::Command::new("mkfifo")
        .arg(project.join("pipe"))
        .status()
        .unwrap();
    assert!(made.success());
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        daemon.files_read(params(&session, 0, "pipe")),
    )
    .await
    .expect("a pipe must not block the read");
    assert!(matches!(result, Err(FilesError::NotAFile)), "{result:?}");
}

#[tokio::test]
async fn text_is_paged_in_mebibytes_and_what_is_in_a_file_decides_its_kind() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    // 3 MiB of lines that end in a two-byte character at every position a cut can fall.
    let mut big = String::new();
    while big.len() < 3 * 1024 * 1024 {
        big.push_str("line \u{e9}\u{e9}\u{e9} and more\n");
    }
    fs::write(project.join("big.txt"), &big).unwrap();
    fs::write(project.join("zero.bin"), b"abc\0def").unwrap();
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend("hi \u{1f600}\n".encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(project.join("wide.txt"), &utf16).unwrap();
    let png: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
    fs::write(project.join("looks-like-text.txt"), png).unwrap();
    fs::write(project.join("really-text.png"), "just words").unwrap();
    fs::write(
        project.join("logo.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    )
    .unwrap();
    fs::write(project.join("bad.txt"), b"ok \xff\xfe ok").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);

    // The pages, each cut at a character, put the file back together.
    let mut joined = String::new();
    let mut offset = 0;
    let mut pages = 0;
    loop {
        let mut call = params(&session, 0, "big.txt");
        call.offset = Some(offset);
        let page = daemon.files_read(call).await.unwrap();
        assert_eq!(page.offset, offset);
        assert!(page.text.as_ref().unwrap().len() <= 1024 * 1024);
        joined.push_str(&page.text.unwrap());
        pages += 1;
        match page.next_offset {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert!(pages >= 3, "{pages} pages");
    assert_eq!(joined, big);
    // An offset inside a character starts at the next one.
    let mut inside = params(&session, 0, "big.txt");
    inside.offset = Some(("line \u{e9}".len() - 1) as u64);
    let page = daemon.files_read(inside).await.unwrap();
    assert_eq!(page.offset, "line \u{e9}".len() as u64);

    let binary = daemon
        .files_read(params(&session, 0, "zero.bin"))
        .await
        .unwrap();
    assert_eq!(binary.kind, FileKind::Binary);
    assert!(binary.text.is_none());

    let wide = daemon
        .files_read(params(&session, 0, "wide.txt"))
        .await
        .unwrap();
    assert_eq!(wide.kind, FileKind::Text);
    assert_eq!(wide.encoding.as_deref(), Some("utf-16le"));
    assert_eq!(wide.text.as_deref(), Some("hi \u{1f600}\n"));

    let image = daemon
        .files_read(params(&session, 0, "looks-like-text.txt"))
        .await
        .unwrap();
    assert_eq!(image.kind, FileKind::Image);
    assert_eq!(image.image.as_ref().unwrap().mime, "image/png");
    let words = daemon
        .files_read(params(&session, 0, "really-text.png"))
        .await
        .unwrap();
    assert_eq!(
        (words.kind, words.text.as_deref()),
        (FileKind::Text, Some("just words"))
    );
    let svg = daemon
        .files_read(params(&session, 0, "logo.svg"))
        .await
        .unwrap();
    assert_eq!(svg.kind, FileKind::Text);

    let bad = daemon
        .files_read(params(&session, 0, "bad.txt"))
        .await
        .unwrap();
    assert_eq!(bad.text.as_deref(), Some("ok \u{fffd}\u{fffd} ok"));
    assert!(bad.note.is_some());
}

#[tokio::test]
async fn an_etag_changes_with_the_file() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::write(project.join("a.txt"), "one").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let first = daemon
        .files_read(params(&session, 0, "a.txt"))
        .await
        .unwrap();
    let again = daemon
        .files_read(params(&session, 0, "a.txt"))
        .await
        .unwrap();
    assert_eq!(first.etag, again.etag);
    fs::write(project.join("a.txt"), "two!").unwrap();
    let changed = daemon
        .files_read(params(&session, 0, "a.txt"))
        .await
        .unwrap();
    assert_ne!(first.etag, changed.etag);
}

fn list_params(session: &str, path: Option<&str>) -> imperium_protocol::methods::FilesListParams {
    imperium_protocol::methods::FilesListParams {
        session_id: session.to_string(),
        root: 0,
        path: path.map(str::to_string),
        show_ignored: false,
    }
}

/// `files.list`: a folder's entries, folders first; links listed as links and never followed
/// out of the root; spelling refused as `files.read` refuses it.
#[tokio::test]
async fn folders_are_listed_inside_the_root_only() {
    use imperium_protocol::methods::FileEntryKind;
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let (_keep_outside, outside) = folder();
    fs::write(outside.join("secret.txt"), "OUTSIDE").unwrap();
    fs::create_dir_all(project.join("src/deep")).unwrap();
    fs::write(project.join("src/a.txt"), "hello").unwrap();
    fs::write(project.join("b.txt"), "bb").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let linked = link_dir(&outside, &project.join("out"));

    let top = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    let names: Vec<_> = top.entries.iter().map(|e| e.name.as_str()).collect();
    if linked {
        assert_eq!(names, ["src", "b.txt", "out"]);
        let out = top.entries.iter().find(|e| e.name == "out").unwrap();
        assert_eq!(out.kind, FileEntryKind::Link);
    } else {
        assert_eq!(names, ["src", "b.txt"]);
    }
    assert_eq!(top.entries[1].size, 2);
    assert!(!top.truncated);

    let src = daemon
        .files_list(list_params(&session, Some("src")))
        .await
        .unwrap();
    let names: Vec<_> = src
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("deep", FileEntryKind::Folder),
            ("a.txt", FileEntryKind::File)
        ]
    );

    for bad in ["../", "/etc", "C:/x", r"src\deep"] {
        let refused = daemon.files_list(list_params(&session, Some(bad))).await;
        assert!(refused.is_err(), "{bad}: {refused:?}");
    }
    assert!(
        daemon
            .files_list(list_params(&session, Some("b.txt")))
            .await
            .is_err()
    );
    assert!(
        daemon
            .files_list(list_params(&session, Some("nope")))
            .await
            .is_err()
    );
    if linked {
        let through = daemon.files_list(list_params(&session, Some("out"))).await;
        assert!(
            through.is_err(),
            "a link out must not be listed: {through:?}"
        );
        unlink_dir(&project.join("out"));
    }
    let other = daemon
        .files_list(imperium_protocol::methods::FilesListParams {
            session_id: "no-such-session".into(),
            root: 0,
            path: None,
            show_ignored: false,
        })
        .await;
    assert!(other.is_err());
}

fn show(session: &str, path: Option<&str>) -> imperium_protocol::methods::FilesListParams {
    imperium_protocol::methods::FilesListParams {
        show_ignored: true,
        ..list_params(session, path)
    }
}

async fn names(
    daemon: &DaemonState,
    params: imperium_protocol::methods::FilesListParams,
) -> Vec<String> {
    daemon
        .files_list(params)
        .await
        .unwrap()
        .entries
        .into_iter()
        .map(|entry| entry.name)
        .collect()
}

/// An ignored file is hidden unless `show_ignored`, and then marked; a nested `.gitignore`
/// applies to its own folder only; `.git` counts as ignored; negations and folder patterns work.
#[tokio::test]
async fn ignored_entries_are_hidden_unless_asked_for() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::create_dir_all(project.join("sub/deep")).unwrap();
    fs::create_dir_all(project.join("target")).unwrap();
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::write(project.join(".gitignore"), "*.log\ntarget/\n!keep.log\n").unwrap();
    fs::write(project.join("a.log"), "").unwrap();
    fs::write(project.join("keep.log"), "").unwrap();
    fs::write(project.join("a.txt"), "").unwrap();
    fs::write(project.join("target/out.bin"), "").unwrap();
    fs::write(project.join("sub/.gitignore"), "*.tmp\n").unwrap();
    fs::write(project.join("sub/x.tmp"), "").unwrap();
    fs::write(project.join("sub/x.log"), "").unwrap();
    fs::write(project.join("sub/deep/y.tmp"), "").unwrap();
    fs::write(project.join("top.tmp"), "").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);

    assert_eq!(
        names(&daemon, list_params(&session, None)).await,
        ["sub", ".gitignore", "a.txt", "keep.log", "top.tmp"]
    );
    let all = daemon.files_list(show(&session, None)).await.unwrap();
    let marked: Vec<_> = all
        .entries
        .iter()
        .filter(|entry| entry.ignored)
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(marked, [".git", "target", "a.log"]);
    // The nested file hides `*.tmp` in its folder and below, and not above it.
    assert_eq!(
        names(&daemon, list_params(&session, Some("sub"))).await,
        ["deep", ".gitignore"]
    );
    assert_eq!(
        names(&daemon, list_params(&session, Some("sub/deep"))).await,
        Vec::<String>::new()
    );
    // Shown, the root's `*.log` and the nested `*.tmp` still list `x.log` and `x.tmp`.
    assert_eq!(
        names(&daemon, show(&session, Some("sub"))).await,
        ["deep", ".gitignore", "x.log", "x.tmp"]
    );
    // An ignored folder hides what it holds, even when asked for by name.
    assert!(
        names(&daemon, list_params(&session, Some("target")))
            .await
            .is_empty()
    );
    let inside = daemon
        .files_list(show(&session, Some("target")))
        .await
        .unwrap();
    assert!(inside.entries.iter().all(|entry| entry.ignored));
    assert_eq!(inside.entries.len(), 1);
}

/// A link to outside is listed with `link_outside` and its target's names are never listed; a
/// link inside is not marked.
#[tokio::test]
async fn a_link_to_outside_is_marked_and_never_followed() {
    use imperium_protocol::methods::FileEntryKind;
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let (_keep_outside, outside) = folder();
    fs::write(outside.join("secret.txt"), "OUTSIDE").unwrap();
    fs::create_dir_all(project.join("real")).unwrap();
    fs::write(project.join("real/a.txt"), "a").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    if !link_dir(&outside, &project.join("out")) {
        eprintln!("skipped: no link could be made on this runner");
        return;
    }
    assert!(link_dir(&project.join("real"), &project.join("inside")));
    let listed = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    let out = listed.entries.iter().find(|e| e.name == "out").unwrap();
    assert_eq!((out.kind, out.link_outside), (FileEntryKind::Link, true));
    let inside = listed.entries.iter().find(|e| e.name == "inside").unwrap();
    assert!(!inside.link_outside);
    assert!(listed.entries.iter().all(|e| e.name != "secret.txt"));
    assert!(
        daemon
            .files_list(list_params(&session, Some("out")))
            .await
            .is_err()
    );
    unlink_dir(&project.join("out"));
    unlink_dir(&project.join("inside"));
}

/// An absolute link to a nested folder under the root is not marked, while one to a sibling
/// folder whose name merely starts with the root's name is.
#[tokio::test]
async fn an_absolute_link_is_inside_only_when_it_resolves_under_the_root() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::create_dir_all(project.join("real/deeper")).unwrap();
    let sibling = PathBuf::from(format!("{}-sibling", project.display()));
    fs::create_dir_all(&sibling).unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let made = link_dir(&project.join("real/deeper"), &project.join("nested"))
        && link_dir(&sibling, &project.join("near"));
    if !made {
        eprintln!("skipped: no link could be made on this runner");
        let _ = fs::remove_dir_all(&sibling);
        return;
    }
    let listed = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    let nested = listed.entries.iter().find(|e| e.name == "nested").unwrap();
    assert!(!nested.link_outside);
    let near = listed.entries.iter().find(|e| e.name == "near").unwrap();
    assert!(near.link_outside);
    unlink_dir(&project.join("nested"));
    unlink_dir(&project.join("near"));
    let _ = fs::remove_dir_all(&sibling);
}

/// A link whose target is a network share path is marked outside, and resolving it is never
/// tried (that could reach out over SMB).
#[cfg(windows)]
#[tokio::test]
async fn a_link_to_a_network_share_is_marked_outside() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    if !link_dir(
        Path::new(r"\\imperium-test-host.invalid\share"),
        &project.join("unc"),
    ) {
        eprintln!("skipped: no link could be made on this runner");
        return;
    }
    let listed = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    let unc = listed.entries.iter().find(|e| e.name == "unc").unwrap();
    assert!(unc.link_outside);
    unlink_dir(&project.join("unc"));
}

/// A link to a path below the root that runs through another link to a network share is marked
/// outside, and the share is never opened.
#[cfg(windows)]
#[tokio::test]
async fn a_link_through_an_in_root_link_to_a_share_is_marked_outside() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let share = Path::new(r"\\imperium-test-host.invalid\share");
    if !link_dir(share, &project.join("l2"))
        || !link_dir(&project.join("l2").join("x"), &project.join("chain"))
    {
        eprintln!("skipped: no link could be made on this runner");
        unlink_dir(&project.join("l2"));
        return;
    }
    let listed = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    let chain = listed.entries.iter().find(|e| e.name == "chain").unwrap();
    assert!(chain.link_outside);
    unlink_dir(&project.join("chain"));
    unlink_dir(&project.join("l2"));
}

/// A FIFO lists as `other`.
#[cfg(unix)]
#[tokio::test]
async fn a_pipe_lists_as_other() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(project.join("pipe"))
            .status()
            .unwrap()
            .success()
    );
    // A pipe named `.gitignore` must not make a listing wait.
    assert!(
        std::process::Command::new("mkfifo")
            .arg(project.join(".gitignore"))
            .status()
            .unwrap()
            .success()
    );
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let listed = tokio::time::timeout(
        Duration::from_secs(10),
        daemon.files_list(list_params(&session, None)),
    )
    .await
    .expect("a pipe must not block a listing")
    .unwrap();
    let pipe = listed.entries.iter().find(|e| e.name == "pipe").unwrap();
    assert_eq!(pipe.kind, imperium_protocol::methods::FileEntryKind::Other);
}

/// 2500 entries list as 2000 with `truncated`, and the cut keeps the first by order: a folder
/// made last and a name sorting first are present, folders first.
#[tokio::test]
async fn more_than_two_thousand_entries_are_cut_with_truncated() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    for number in 0..2500 {
        fs::write(project.join(format!("f{number:04}.txt")), "").unwrap();
    }
    // Made last, so directory order cannot be what puts them first.
    fs::create_dir(project.join("zfolder")).unwrap();
    fs::write(project.join("a-first.txt"), "").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let listed = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    assert_eq!(listed.entries.len(), 2000);
    assert!(listed.truncated);
    assert_eq!(listed.entries[0].name, "zfolder");
    assert_eq!(listed.entries[1].name, "a-first.txt");
    assert_eq!(listed.entries[2].name, "f0000.txt");
}

fn locate(session: &str, path: &str) -> imperium_protocol::methods::FilesLocateParams {
    imperium_protocol::methods::FilesLocateParams {
        session_id: session.to_string(),
        path: path.to_string(),
    }
}

/// `locate` maps an absolute path and one relative to the working folder to `{root, path}`,
/// picks the right root of several, and refuses anything outside (another session's folder, a
/// link that leaves, `..`) with the reason.
#[tokio::test]
async fn locate_maps_paths_inside_and_refuses_the_rest() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, first) = folder();
    let (_keep2, second) = folder();
    let (_keep3, other_session) = folder();
    fs::create_dir_all(first.join("src")).unwrap();
    fs::write(first.join("src/a.rs"), "").unwrap();
    fs::write(second.join("b.txt"), "").unwrap();
    fs::write(other_session.join("c.txt"), "").unwrap();
    let daemon = daemon(home.path());
    let (session, _) = daemon
        .create_session_with(
            &first.display().to_string(),
            None,
            SessionOptions {
                folders: vec![second.display().to_string()],
                ..SessionOptions::default()
            },
        )
        .unwrap();
    let session = session.id().to_string();
    let _sibling = start(&daemon, &other_session);

    let at = |located: imperium_protocol::methods::FilesLocateResult| (located.root, located.path);
    let abs = first.join("src").join("a.rs").display().to_string();
    assert_eq!(
        at(daemon.files_locate(locate(&session, &abs)).await.unwrap()),
        (0, "src/a.rs".to_string())
    );
    assert_eq!(
        at(daemon
            .files_locate(locate(&session, "src/a.rs"))
            .await
            .unwrap()),
        (0, "src/a.rs".to_string())
    );
    assert_eq!(
        at(daemon
            .files_locate(locate(&session, "./src/../src/a.rs"))
            .await
            .unwrap()),
        (0, "src/a.rs".to_string())
    );
    assert_eq!(
        at(daemon
            .files_locate(locate(
                &session,
                &second.join("b.txt").display().to_string()
            ))
            .await
            .unwrap()),
        (1, "b.txt".to_string())
    );
    // The root itself, and a file not made yet.
    assert_eq!(
        at(daemon
            .files_locate(locate(&session, &first.display().to_string()))
            .await
            .unwrap()),
        (0, String::new())
    );
    assert_eq!(
        at(daemon
            .files_locate(locate(&session, "src/new.rs"))
            .await
            .unwrap()),
        (0, "src/new.rs".to_string())
    );
    // What the locate says the other methods read.
    assert!(
        daemon
            .files_read(params(&session, 1, "b.txt"))
            .await
            .is_ok()
    );

    let sibling_file = other_session.join("c.txt").display().to_string();
    for bad in [
        sibling_file.as_str(),
        "../",
        "src/../../x",
        "missing/../../x",
        "a\0b",
    ] {
        let refused = daemon.files_locate(locate(&session, bad)).await;
        let message = refused.expect_err(bad).to_string();
        assert!(!message.is_empty(), "{bad}");
    }
    let message = daemon
        .files_locate(locate(&session, &sibling_file))
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("not inside any folder"), "{message}");

    // A link inside the folder that leads out is outside.
    if link_dir(&other_session, &first.join("gate")) {
        let through = daemon.files_locate(locate(&session, "gate/c.txt")).await;
        assert!(through.is_err(), "{through:?}");
        unlink_dir(&first.join("gate"));
    }
    assert!(
        daemon
            .files_locate(locate("no-such-session", "a"))
            .await
            .is_err()
    );
}

/// A path outside every root is refused by its spelling, before any file system call: a UNC name
/// (an attacker's share) is answered at once and never opens a network connection.
#[tokio::test]
async fn locate_refuses_a_path_outside_the_roots_before_touching_the_file_system() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, first) = folder();
    let daemon = daemon(home.path());
    let (session, _) = daemon
        .create_session_with(
            &first.display().to_string(),
            None,
            SessionOptions::default(),
        )
        .unwrap();
    let session = session.id().to_string();
    let climb = format!("{}/../../../../x.md", first.display());
    for crafted in [
        r"\\attacker.invalid\share\x.md",
        "//attacker.invalid/share/x.md",
        r"\\?\UNC\attacker.invalid\share\x.md",
        climb.as_str(),
    ] {
        let started = std::time::Instant::now();
        let message = daemon
            .files_locate(locate(&session, crafted))
            .await
            .expect_err(crafted)
            .to_string();
        assert!(
            // On Linux a backslash name is no UNC path but a relative name, refused by its
            // spelling below the root (names.rs); elsewhere it lies outside every folder.
            message.contains("not inside any folder")
                || message.contains("outside")
                || message.contains("is absolute")
                || message.contains("holds a backslash"),
            "{crafted}: {message}"
        );
        // A network attempt would take far longer than a spelling check.
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "{crafted}"
        );
    }
}

/// A name made only of dots and spaces, or ending in a dot or space, is refused by `locate` as by
/// every other `files.*` method: Windows could read `.. ` or `...` as `..`.
#[tokio::test]
async fn locate_refuses_names_of_dots_and_spaces() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, first) = folder();
    fs::create_dir_all(first.join("src")).unwrap();
    fs::write(first.join("src/a.rs"), "").unwrap();
    let daemon = daemon(home.path());
    let (session, _) = daemon
        .create_session_with(
            &first.display().to_string(),
            None,
            SessionOptions::default(),
        )
        .unwrap();
    let session = session.id().to_string();
    let absolute = first
        .join("src")
        .join(".. ")
        .join("a.rs")
        .display()
        .to_string();
    let mut crafted_paths = vec![
        "src/.. /a.rs",
        "src/... /a.rs",
        "src/./. /a.rs",
        absolute.as_str(),
    ];
    // Only Windows rewrites a name that ends in a dot or a space; elsewhere it is a plain name.
    if cfg!(windows) {
        crafted_paths.extend(["src./a.rs", "src/a.rs ", "src/a.rs."]);
    } else {
        assert!(
            daemon
                .files_locate(locate(&session, "src/a.rs."))
                .await
                .is_ok()
        );
    }
    for crafted in crafted_paths {
        let message = daemon
            .files_locate(locate(&session, crafted))
            .await
            .expect_err(crafted)
            .to_string();
        assert!(
            message.contains("dots and spaces") || message.contains("ends in a dot or a space"),
            "{crafted}: {message}"
        );
    }
    assert!(
        daemon
            .files_locate(locate(&session, "src/a.rs"))
            .await
            .is_ok()
    );
}

/// Only the names below the root are judged: a session folder under a folder called `aux` (a
/// Windows device name, an ordinary name elsewhere) is located like any other.
#[cfg(unix)]
#[tokio::test]
async fn locate_judges_only_the_names_below_the_root() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, outer) = folder();
    let root = outer.join("aux").join("proj.");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.rs"), "").unwrap();
    let daemon = daemon(home.path());
    let (session, _) = daemon
        .create_session_with(&root.display().to_string(), None, SessionOptions::default())
        .unwrap();
    let session = session.id().to_string();
    let absolute = root.join("src").join("a.rs").display().to_string();
    for path in ["src/a.rs", absolute.as_str()] {
        let located = daemon.files_locate(locate(&session, path)).await.unwrap();
        assert_eq!(
            (located.root, located.path.as_str()),
            (0, "src/a.rs"),
            "{path}"
        );
    }
    // Below the root the same rules as files.read still hold.
    assert!(
        daemon
            .files_locate(locate(&session, "src/.. /a.rs"))
            .await
            .is_err()
    );
    assert!(
        daemon
            .files_locate(locate(&session, "src/nul.txt"))
            .await
            .is_err()
    );
}

/// `files.locate` opens the path it checked: `<root>/.. /../x` is worked out by its spelling to
/// `<root>/x` (the `.. ` name is cancelled by the `..` after it) and is resolved strictly as that,
/// so nothing above the root is touched; Windows never sees the `.. ` it could read as `..`.
#[tokio::test]
async fn locate_opens_the_path_it_checked() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, outer) = folder();
    let root = outer.join("proj");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("x"), "").unwrap();
    // A file of the same name above the root, which a climb would find instead.
    fs::write(outer.join("x"), "").unwrap();
    let daemon = daemon(home.path());
    let (session, _) = daemon
        .create_session_with(&root.display().to_string(), None, SessionOptions::default())
        .unwrap();
    let session = session.id().to_string();
    let crafted = root.join(".. ").join("..").join("x").display().to_string();
    for path in [crafted.as_str(), ".. /../x"] {
        let located = daemon.files_locate(locate(&session, path)).await.unwrap();
        assert_eq!((located.root, located.path.as_str()), (0, "x"), "{path}");
    }
    // A `.. ` that is not cancelled is a name below the root, and refused.
    assert!(
        daemon
            .files_locate(locate(&session, ".. /x"))
            .await
            .is_err()
    );
}

// ---- Stage E1a: the editable read, stat, baseline and the judged open ----

fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The text encoded back the way the read said the file was.
fn encoded(content: &FileContent) -> Vec<u8> {
    let text = content.text.clone().unwrap();
    let bom = content.bom == Some(true);
    match content.encoding.as_deref().unwrap() {
        "utf-8" => {
            let mut bytes = if bom {
                vec![0xef, 0xbb, 0xbf]
            } else {
                Vec::new()
            };
            bytes.extend(text.as_bytes());
            bytes
        }
        "utf-16le" => {
            let mut bytes = if bom { vec![0xff, 0xfe] } else { Vec::new() };
            bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            bytes
        }
        "utf-16be" => {
            let mut bytes = if bom { vec![0xfe, 0xff] } else { Vec::new() };
            bytes.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
            bytes
        }
        other => panic!("{other}"),
    }
}

async fn whole(daemon: &DaemonState, session: &str, path: &str) -> FileContent {
    daemon.files_read(params(session, 0, path)).await.unwrap()
}

#[tokio::test]
async fn the_editable_read_is_one_response_and_its_hash_covers_exactly_its_bytes() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let utf16le: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain(
            "caf\u{e9} \u{1f600}\r\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        )
        .collect();
    let utf16be: Vec<u8> = [0xfe, 0xff]
        .into_iter()
        .chain(
            "caf\u{e9} \u{1f600}\n"
                .encode_utf16()
                .flat_map(u16::to_be_bytes),
        )
        .collect();
    let fixtures: Vec<(&str, Vec<u8>, &str, bool)> = vec![
        ("plain.txt", b"hello\nworld\n".to_vec(), "utf-8", false),
        (
            "accents.txt",
            "caf\u{e9}\r\n".as_bytes().to_vec(),
            "utf-8",
            false,
        ),
        (
            "bom.txt",
            b"\xef\xbb\xbfwith a mark\n".to_vec(),
            "utf-8",
            true,
        ),
        ("le.txt", utf16le, "utf-16le", true),
        ("be.txt", utf16be, "utf-16be", true),
        ("empty.txt", Vec::new(), "utf-8", false),
    ];
    for (name, bytes, _, _) in &fixtures {
        fs::write(project.join(name), bytes).unwrap();
    }
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    for (name, bytes, encoding, bom) in &fixtures {
        let read = whole(&daemon, &session, name).await;
        assert_eq!(read.kind, FileKind::Text, "{name}");
        assert_eq!(read.encoding.as_deref(), Some(*encoding), "{name}");
        assert_eq!(read.bom, Some(*bom), "{name}");
        assert_eq!(read.hash.as_deref(), Some(sha256(bytes).as_str()), "{name}");
        assert_eq!(
            sha256(&encoded(&read)),
            sha256(bytes),
            "{name}: text encodes back"
        );
        assert_eq!(
            (read.size, read.offset, read.next_offset),
            (bytes.len() as u64, 0, None)
        );
        assert!(
            read.writable && read.write_refusal.is_none() && read.needs.is_none(),
            "{name}"
        );
        assert!(read.file_id.is_some(), "{name}");
    }
}

/// With the read parked right after the open, the file is rewritten in place (the open handle
/// sees it): the hash still describes exactly the bytes the read returned.
#[tokio::test]
async fn a_file_rewritten_during_the_read_still_hashes_the_bytes_returned() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let path = project.join("torn-read.txt");
    fs::write(&path, "first version of the text\n").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let hook = hooks::install("after_open", "torn-read.txt");
    let read = tokio::spawn({
        let (daemon, session) = (Arc::clone(&daemon), session.clone());
        async move {
            daemon
                .files_read(params(&session, 0, "torn-read.txt"))
                .await
        }
    });
    hook.arrived().await;
    {
        use std::io::Write;
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(b"second, longer, version of the text\n")
            .unwrap();
        file.set_len(36).unwrap();
    }
    hook.release();
    let read = read.await.unwrap().unwrap();
    assert_eq!(read.hash.as_deref(), Some(sha256(&encoded(&read)).as_str()));
    assert_eq!(
        read.text.as_deref(),
        Some("second, longer, version of the text\n")
    );
}

/// A 6 MiB file rewritten between the first and second page reports another identity, size or
/// time on the second page.
#[tokio::test]
async fn a_paged_read_names_the_file_it_read_on_every_page() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let line = "a line of text that makes the file long enough to be paged\n";
    let big = line.repeat(6 * 1024 * 1024 / line.len() + 1);
    fs::write(project.join("six.txt"), &big).unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let mut first = params(&session, 0, "six.txt");
    first.offset = Some(0);
    let first = daemon.files_read(first).await.unwrap();
    assert!(first.hash.is_none() && !first.writable);
    assert!(first.file_id.is_some());
    let next = first.next_offset.expect("a second page");
    // Replaced by a longer file under the same name.
    fs::write(project.join("six.tmp"), format!("{big}more\n")).unwrap();
    fs::rename(project.join("six.tmp"), project.join("six.txt")).unwrap();
    let mut second = params(&session, 0, "six.txt");
    second.offset = Some(next);
    let second = daemon.files_read(second).await.unwrap();
    assert!(
        (second.file_id.as_ref(), second.size, second.modified_ms)
            != (first.file_id.as_ref(), first.size, first.modified_ms)
    );
    assert_ne!(second.size, first.size);
}

#[tokio::test]
async fn line_endings_and_encodings_are_reported_and_what_cannot_be_saved_says_why() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("lf.txt", b"a\nb\n".to_vec()),
        ("crlf.txt", b"a\r\nb\r\n".to_vec()),
        ("mixed-crlf.txt", b"a\r\nb\r\nc\n".to_vec()),
        ("mixed-lf.txt", b"a\nb\nc\r\n".to_vec()),
        ("lone-cr.txt", b"a\rb\n".to_vec()),
        ("none.txt", b"no line break".to_vec()),
        ("bad.txt", b"ok \xff\xfe ok".to_vec()),
        // UTF-16 LE without a byte order mark: NULs, so not text to the viewer.
        (
            "nomark.txt",
            "text".encode_utf16().flat_map(u16::to_le_bytes).collect(),
        ),
    ];
    for (name, bytes) in &files {
        fs::write(project.join(name), bytes).unwrap();
    }
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let expected = [
        ("lf.txt", "lf", None),
        ("crlf.txt", "crlf", None),
        ("mixed-crlf.txt", "mixed", Some("crlf")),
        ("mixed-lf.txt", "mixed", Some("lf")),
        ("lone-cr.txt", "mixed", Some("lf")),
        ("none.txt", "none", None),
    ];
    for (name, eol, majority) in expected {
        let read = whole(&daemon, &session, name).await;
        assert_eq!(read.eol.as_deref(), Some(eol), "{name}");
        assert_eq!(read.eol_majority.as_deref(), majority, "{name}");
        assert!(read.writable, "{name}");
    }
    let bad = whole(&daemon, &session, "bad.txt").await;
    assert!(!bad.writable);
    assert!(
        bad.write_refusal.as_deref().unwrap().contains("UTF-8"),
        "{:?}",
        bad.write_refusal
    );
    let nomark = whole(&daemon, &session, "nomark.txt").await;
    assert!(!nomark.writable && nomark.write_refusal.is_some());
}

#[tokio::test]
async fn guarded_files_say_what_a_save_needs_and_what_it_refuses() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    for dir in [".imperium", ".claude", ".claude-plugin", ".git"] {
        fs::create_dir_all(project.join(dir)).unwrap();
    }
    let secret = [".env", "server.pem"];
    let harness = [
        ".imperium/config.toml",
        ".claude/settings.json",
        ".mcp.json",
        ".claude-plugin/plugin.json",
    ];
    for name in secret.iter().chain(&harness) {
        fs::write(project.join(name), "x=1\n").unwrap();
    }
    fs::write(project.join(".git/config"), "[core]\n").unwrap();
    fs::write(project.join("big.txt"), "x".repeat(5 * 1024 * 1024)).unwrap();
    fs::write(project.join("linked.txt"), "shared\n").unwrap();
    fs::write(project.join("ordinary.txt"), "free\n").unwrap();
    let hard = fs::hard_link(project.join("linked.txt"), project.join("other-name.txt")).is_ok();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    for name in secret {
        let read = whole(&daemon, &session, name).await;
        assert_eq!(
            (read.writable, read.needs),
            (true, Some(FileNeeds::Secret)),
            "{name}"
        );
    }
    for name in harness {
        let read = whole(&daemon, &session, name).await;
        assert_eq!(
            (read.writable, read.needs),
            (true, Some(FileNeeds::Harness)),
            "{name}"
        );
    }
    let git = whole(&daemon, &session, ".git/config").await;
    assert!(!git.writable && git.needs.is_none());
    assert!(git.write_refusal.as_deref().unwrap().contains("git"));
    let big = whole(&daemon, &session, "big.txt").await;
    assert!(!big.writable && big.hash.is_none());
    assert!(big.write_refusal.as_deref().unwrap().contains("4 MiB"));
    assert!(big.next_offset.is_some(), "the first page of a larger file");
    let ordinary = whole(&daemon, &session, "ordinary.txt").await;
    assert!(ordinary.writable && ordinary.needs.is_none());
    if hard {
        let linked = whole(&daemon, &session, "linked.txt").await;
        assert!(!linked.writable);
        assert!(
            linked
                .write_refusal
                .as_deref()
                .unwrap()
                .contains("hard links")
        );
    }
}

/// The daemon's own folders are refused by identity; the folders of sessions inside them (the
/// scratch folders and Home's workspace under `workspaces.root`, the worktree folders) are not.
#[tokio::test]
async fn the_daemons_folders_are_refused_and_its_sessions_folders_are_not() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let config = home.path().join("config");
    let (_keep, project) = folder();
    let daemon = daemon(home.path());
    let worktree = data.join("worktrees").join("repo").join("pr-1");
    fs::create_dir_all(&worktree).unwrap();
    fs::write(worktree.join("a.txt"), "a\n").unwrap();
    // Home works in a folder of its own under `workspaces.root`; its sessions' scratch folders
    // are made there too.
    let (home_session, _) = daemon
        .create_in_environment("home", None, SessionOptions::default())
        .unwrap();
    let home_session = home_session.id().to_string();
    let roots = daemon.files_roots(&home_session).unwrap();
    assert!(!roots.is_empty());
    for root in &roots {
        fs::write(
            Path::new(&root.path).join("note.txt"),
            "in the workspace
",
        )
        .unwrap();
        let read = daemon
            .files_read(params(&home_session, root.index, "note.txt"))
            .await
            .unwrap();
        assert!(
            read.writable,
            "{:?} under workspaces.root: {:?}",
            root.kind, read.write_refusal
        );
    }
    let _ = &project;

    // A session that works in a worktree folder under <data>/worktrees.
    let tree_session = start(&daemon, &worktree);
    let read = daemon
        .files_read(params(&tree_session, 0, "a.txt"))
        .await
        .unwrap();
    assert!(
        read.writable,
        "a worktree under <data>/worktrees: {:?}",
        read.write_refusal
    );

    // A session that works in <data> itself, and one in <config>: nothing there is written.
    fs::create_dir_all(data.join("ipc")).unwrap();
    for (name, body) in [
        ("daemon.json", "{}"),
        ("secrets.enc", "x"),
        ("devices.json", "[]"),
        ("config.toml", ""),
    ] {
        fs::write(data.join(name), body).unwrap();
    }
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.toml"), "x").unwrap();
    let data_session = start(&daemon, &data);
    fs::create_dir_all(data.join("remotes")).unwrap();
    fs::create_dir_all(data.join("mods")).unwrap();
    fs::create_dir_all(data.join("plugins")).unwrap();
    for name in ["ipc/x", "remotes/x.json", "mods/x", "plugins/x"] {
        fs::write(data.join(name), "x").unwrap();
    }
    for name in [
        "daemon.json",
        "devices.json",
        "secrets.enc",
        "config.toml",
        "ipc/x",
        "remotes/x.json",
        "mods/x",
        "plugins/x",
    ] {
        let read = daemon
            .files_read(params(&data_session, 0, name))
            .await
            .unwrap();
        assert!(!read.writable, "{name}");
        assert!(read.write_refusal.is_some(), "{name}");
    }
}

/// On Linux a bind mount of `<data>` placed under a root is refused by identity whatever it is
/// called. Skipped where no mount can be made (it needs root).
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_bind_mount_of_the_data_folder_under_a_root_is_refused_by_identity() {
    use std::process::Command;
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("daemon.json"), "{}").unwrap();
    let (_keep, project) = folder();
    let mount_point = project.join("mounted");
    fs::create_dir_all(&mount_point).unwrap();
    let mount = |program: &str, args: &[&str]| {
        Command::new(program)
            .args(args)
            .output()
            .is_ok_and(|output| output.status.success())
    };
    let bound = |data: &Path, at: &Path| {
        let (data, at) = (data.display().to_string(), at.display().to_string());
        mount("mount", &["--bind", &data, &at])
            || mount("sudo", &["-n", "mount", "--bind", &data, &at])
    };
    let daemon = daemon(home.path());
    // `<data>` must exist when the daemon notes its folders; it is made before the daemon reads.
    let session = start(&daemon, &project);
    if !bound(&data, &mount_point) {
        eprintln!("skipped: no bind mount could be made here");
        return;
    }
    let read = daemon
        .files_read(params(&session, 0, "mounted/daemon.json"))
        .await;
    let unmount = || {
        let at = mount_point.display().to_string();
        mount("umount", &[&at]) || mount("sudo", &["-n", "umount", &at])
    };
    let read = read.unwrap();
    unmount();
    assert!(!read.writable, "{:?}", read.write_refusal);
}

#[tokio::test]
async fn the_judged_open_reads_a_last_component_link_at_its_target_and_refuses_what_it_cannot() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::write(project.join(".git/config"), "[core]\n").unwrap();
    fs::write(project.join(".env"), "KEY=1\n").unwrap();
    fs::write(project.join("real.txt"), "real\n").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("real.txt", project.join("alias.txt")).unwrap();
        symlink(".env", project.join("quiet.txt")).unwrap();
        symlink(".git/config", project.join("hook.txt")).unwrap();
        let real = whole(&daemon, &session, "real.txt").await;
        let alias = whole(&daemon, &session, "alias.txt").await;
        assert_eq!((alias.hash, alias.file_id), (real.hash, real.file_id));
        // Judged at the target: a link to `.env` asks like `.env`; a link into `.git` refuses.
        let quiet = whole(&daemon, &session, "quiet.txt").await;
        assert_eq!(quiet.needs, Some(FileNeeds::Secret));
        let hook = whole(&daemon, &session, "hook.txt").await;
        assert!(!hook.writable && hook.write_refusal.as_deref().unwrap().contains("git"));
        symlink("../outside.txt", project.join("escape.txt")).unwrap();
        assert!(
            daemon
                .files_read(params(&session, 0, "escape.txt"))
                .await
                .is_err()
        );
    }
    // A folder link (a junction on Windows) as the last component is never a file read.
    let target = project.join("elsewhere");
    fs::create_dir_all(&target).unwrap();
    if link_dir(&target, &project.join("dirlink")) {
        assert!(
            daemon
                .files_read(params(&session, 0, "dirlink"))
                .await
                .is_err()
        );
        unlink_dir(&project.join("dirlink"));
    }
}

/// With the open parked once the parent is open, an ancestor renamed to `.git` is what the
/// judgement sees: what is judged is the folder that was opened, not the spelling asked for.
#[tokio::test]
async fn an_ancestor_renamed_during_the_open_is_judged_as_what_was_opened() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::create_dir_all(project.join("work")).unwrap();
    fs::write(project.join("work/parked.txt"), "x\n").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let hook = hooks::install("after_parent_open", "work/parked.txt");
    let read = tokio::spawn({
        let (daemon, session) = (Arc::clone(&daemon), session.clone());
        async move {
            daemon
                .files_read(params(&session, 0, "work/parked.txt"))
                .await
        }
    });
    hook.arrived().await;
    let renamed = fs::rename(project.join("work"), project.join(".git")).is_ok();
    hook.release();
    let read = read.await.unwrap();
    if !renamed {
        // Windows refuses to rename a folder that is open.
        assert!(read.unwrap().writable);
        return;
    }
    let read = read.unwrap();
    assert!(!read.writable, "judged where it was opened");
    assert!(read.write_refusal.as_deref().unwrap().contains("git"));
}

fn stat_params(session: &str, paths: &[&str], with_hash: bool) -> FilesStatParams {
    FilesStatParams {
        session_id: session.to_owned(),
        files: paths
            .iter()
            .map(|path| FileRef {
                root: 0,
                path: (*path).to_owned(),
            })
            .collect(),
        with_hash,
    }
}

#[tokio::test]
async fn stat_answers_fifty_files_refuses_fifty_one_and_says_when_a_file_is_gone() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::write(project.join("here.txt"), "content\n").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let many = vec!["here.txt"; 51];
    let refused = daemon.files_stat(stat_params(&session, &many, false)).await;
    assert!(
        matches!(refused, Err(FilesError::TooMany(51))),
        "{refused:?}"
    );
    let fifty = daemon
        .files_stat(stat_params(&session, &many[..50], false))
        .await
        .unwrap();
    assert_eq!(fifty.files.len(), 50);
    assert!(
        fifty
            .files
            .iter()
            .all(|file| file.exists && file.hash.is_none())
    );

    let read = whole(&daemon, &session, "here.txt").await;
    let found = daemon
        .files_stat(stat_params(
            &session,
            &["here.txt", "gone.txt", "no/such/dir/x.txt"],
            true,
        ))
        .await
        .unwrap();
    let (here, gone, deep) = (&found.files[0], &found.files[1], &found.files[2]);
    assert_eq!((here.exists, here.size), (true, Some(8)));
    assert_eq!(
        (here.hash.clone(), here.file_id.clone()),
        (read.hash, read.file_id)
    );
    assert_eq!(here.modified_ms, Some(read.modified_ms));
    assert_eq!(
        (gone.exists, gone.size, gone.hash.clone()),
        (false, None, None)
    );
    assert!(!deep.exists);
    // A file that was there and is removed.
    fs::remove_file(project.join("here.txt")).unwrap();
    let after = daemon
        .files_stat(stat_params(&session, &["here.txt"], false))
        .await
        .unwrap();
    assert!(!after.files[0].exists);
    // The same spelling rules as a read.
    for bad in ["../outside.txt", "/etc/passwd", "a:b"] {
        assert!(
            daemon
                .files_stat(stat_params(&session, &[bad], false))
                .await
                .is_err(),
            "{bad}"
        );
    }
}

fn run_git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn baseline_params(session: &str, path: &str) -> FilesBaselineParams {
    FilesBaselineParams {
        session_id: session.to_owned(),
        root: 0,
        path: path.to_owned(),
    }
}

/// Without a checkpoint the baseline is `HEAD`'s file, a new file has none, and the paths are
/// refused like a read's. (The checkpoint source is covered with a real turn in `checkpoints`.)
#[tokio::test]
async fn the_baseline_is_head_without_a_checkpoint_and_none_for_a_new_file() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    run_git(&project, &["init", "-q", "-b", "main"]);
    fs::write(project.join("a.txt"), "committed\n").unwrap();
    run_git(&project, &["add", "."]);
    run_git(&project, &["commit", "-q", "-m", "init"]);
    fs::write(project.join("a.txt"), "edited since\n").unwrap();
    fs::write(project.join("new.txt"), "brand new\n").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let head = daemon
        .files_baseline(baseline_params(&session, "a.txt"))
        .await
        .unwrap();
    assert_eq!(head.source, BaselineSource::Head);
    assert_eq!(head.text.as_deref(), Some("committed\n"));
    assert!(!head.agent_changed_this_session);
    for path in ["new.txt", "not-there.txt"] {
        let none = daemon
            .files_baseline(baseline_params(&session, path))
            .await
            .unwrap();
        assert_eq!(
            (none.source, none.text),
            (BaselineSource::None, None),
            "{path}"
        );
    }
    for bad in ["../outside.txt", "/etc/hosts", "a:b"] {
        assert!(
            daemon
                .files_baseline(baseline_params(&session, bad))
                .await
                .is_err(),
            "{bad}"
        );
    }
    #[cfg(unix)]
    {
        let (_other, outside) = folder();
        fs::write(outside.join("o.txt"), "o\n").unwrap();
        std::os::unix::fs::symlink(outside.join("o.txt"), project.join("out.txt")).unwrap();
        assert!(
            daemon
                .files_baseline(baseline_params(&session, "out.txt"))
                .await
                .is_err()
        );
    }
}

/// `<config>` as a whole is refused, and a name that is only a Windows short name is not read.
#[tokio::test]
async fn the_config_folder_is_refused_and_a_short_name_is_not_read() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("settings.toml"), "x").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &config);
    let read = daemon
        .files_read(params(&session, 0, "settings.toml"))
        .await
        .unwrap();
    assert!(!read.writable && read.write_refusal.is_some());
    #[cfg(windows)]
    {
        let (_keep, project) = folder();
        fs::create_dir_all(project.join("LongFolderName")).unwrap();
        fs::write(project.join("LongFolderName/f.txt"), "x").unwrap();
        let session = start(&daemon, &project);
        if fs::metadata(project.join("LONGFO~1")).is_ok() {
            assert!(
                daemon
                    .files_read(params(&session, 0, "LONGFO~1/f.txt"))
                    .await
                    .is_err()
            );
        }
    }
}

/// A new file in a folder that does not exist yet has no baseline (it is not an error).
#[tokio::test]
async fn the_baseline_of_a_new_file_in_a_new_folder_is_none() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let found = daemon
        .files_baseline(baseline_params(&session, "new/dir/x.txt"))
        .await
        .unwrap();
    assert_eq!((found.source, found.text), (BaselineSource::None, None));
}

/// A file bind-mounted from the same file system is on another mount than its folder, which
/// `st_dev` does not show: the mount id does. Skipped where no mount can be made.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_file_bind_mount_on_the_same_file_system_is_refused() {
    use std::process::Command;
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let (_other, outside) = folder();
    fs::write(outside.join("real.txt"), "mounted\n").unwrap();
    fs::write(project.join("x.txt"), "").unwrap();
    let run = |program: &str, args: &[String]| {
        Command::new(program)
            .args(args)
            .output()
            .is_ok_and(|output| output.status.success())
    };
    let bind = vec![
        "--bind".to_owned(),
        outside.join("real.txt").display().to_string(),
        project.join("x.txt").display().to_string(),
    ];
    let mut with_sudo = vec!["-n".to_owned(), "mount".to_owned()];
    with_sudo.extend(bind.clone());
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    if !(run("mount", &bind) || run("sudo", &with_sudo)) {
        eprintln!("skipped: no bind mount could be made here");
        return;
    }
    let refused = daemon.files_read(params(&session, 0, "x.txt")).await;
    let target = [project.join("x.txt").display().to_string()];
    if !run("umount", &target) {
        let mut sudo = vec!["-n".to_owned(), "umount".to_owned()];
        sudo.extend(target);
        run("sudo", &sudo);
    }
    assert!(refused.is_err(), "a mount point was read");
}

/// A file the open refuses (here one that cannot be opened) is answered as there with nothing
/// reported, and the other files of the call still answer.
#[tokio::test]
async fn a_refused_file_does_not_fail_the_rest_of_a_stat_batch() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::write(
        project.join("fine.txt"),
        "ok
",
    )
    .unwrap();
    fs::write(
        project.join("locked.txt"),
        "x
",
    )
    .unwrap();
    #[cfg(windows)]
    let _held = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(project.join("locked.txt"))
            .unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(project.join("locked.txt"), fs::Permissions::from_mode(0o0)).unwrap();
        if fs::File::open(project.join("locked.txt")).is_ok() {
            eprintln!("skipped: permissions do not apply here (running as root)");
            return;
        }
    }
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let found = daemon
        .files_stat(stat_params(
            &session,
            &["fine.txt", "locked.txt", "gone.txt"],
            false,
        ))
        .await
        .unwrap();
    assert!(found.files[0].exists && found.files[0].size == Some(3));
    assert!(
        found.files[1].exists && found.files[1].size.is_none() && found.files[1].file_id.is_none()
    );
    assert!(!found.files[2].exists);
    assert!(found.files[1].refusal.is_some() && !found.files[1].folder);
    assert!(found.files[0].refusal.is_none());
}

/// A folder is answered as a folder, with no refusal; neither carries an id or a hash.
#[tokio::test]
async fn a_folder_in_a_stat_batch_says_it_is_a_folder() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::create_dir_all(project.join("dir")).unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let found = daemon
        .files_stat(stat_params(&session, &["dir"], true))
        .await
        .unwrap();
    let entry = &found.files[0];
    assert!(entry.exists && entry.folder && entry.refusal.is_none());
    assert!(entry.file_id.is_none() && entry.hash.is_none());
}
