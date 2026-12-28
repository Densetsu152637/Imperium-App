use super::*;
use crate::runtime::{Asset, official_asset_prefix};
use std::sync::atomic::{AtomicUsize, Ordering};

const RELEASE: &str = "b12180";
const PACK: &str = "windows-x64-cpu";
const ASSET: &str = "llama-b12180-bin-win-cpu-x64.zip";

fn trust(_: &Path) -> Result<(), String> {
    Ok(())
}

fn distrust(_: &Path) -> Result<(), String> {
    Err("a test says no".into())
}

fn zip(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, contents) in files {
        zip.start_file(*path, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(contents.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn server_name() -> String {
    format!("llama-server{}", std::env::consts::EXE_SUFFIX)
}

/// llama.cpp's archive of a build whose server says `marker`.
fn official(marker: &str) -> Vec<u8> {
    let server = format!("build/bin/{}", server_name());
    zip(&[
        (server.as_str(), &format!("server {marker}")),
        ("build/bin/ggml.dll", marker),
    ])
}

/// The release as GitHub lists it: one asset with `bytes`' digest.
fn release_of(tag: &str, bytes: &[u8]) -> Release {
    Release {
        tag_name: tag.into(),
        assets: vec![Asset {
            name: ASSET.replace(RELEASE, tag),
            url: format!("{}1", official_asset_prefix(GITHUB_API)),
            size: bytes.len() as u64,
            digest: Some(format!("sha256:{}", hex(&Sha256::digest(bytes)))),
        }],
        api: String::new(),
    }
}

/// A downloads folder holding `bytes` as the archive of `tag`.
fn downloads(dir: &Path, tag: &str, bytes: &[u8]) -> PathBuf {
    let archives = dir.join(format!("archives-{tag}"));
    std::fs::create_dir_all(&archives).unwrap();
    std::fs::write(archives.join(ASSET.replace(RELEASE, tag)), bytes).unwrap();
    archives
}

fn selection(tag: &str, bytes: &[u8]) -> Selection {
    select(&release_of(tag, bytes), PACK).unwrap()
}

fn server_text(machine: &Path, tag: &str) -> String {
    std::fs::read_to_string(server_in(&pack_dir_in(machine, tag, PACK))).unwrap()
}

fn hidden_left(machine: &Path, tag: &str) -> Vec<String> {
    let mut left: Vec<String> = std::fs::read_dir(releases_root(machine))
        .into_iter()
        .flatten()
        .chain(
            std::fs::read_dir(releases_root(machine).join(tag))
                .into_iter()
                .flatten(),
        )
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with('.'))
        .collect();
    left.sort();
    left
}

#[test]
fn a_release_archive_is_checked_unpacked_and_switched_to() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine");
    let bytes = official("one");
    let archives = downloads(dir.path(), RELEASE, &bytes);
    let server = promote(
        &selection(RELEASE, &bytes),
        &archives,
        &machine,
        trust,
        false,
    )
    .unwrap();
    assert_eq!(server, server_in(&pack_dir_in(&machine, RELEASE, PACK)));
    assert_eq!(server_text(&machine, RELEASE), "server one");
    assert!(
        pack_dir_in(&machine, RELEASE, PACK)
            .join("imperium-runtime.json")
            .is_file()
    );
    assert_eq!(read_active(&machine).unwrap().release, RELEASE);
    assert!(hidden_left(&machine, RELEASE).is_empty());
    // The user's downloads are read, never changed.
    assert!(archives.join(ASSET).is_file());
}

#[test]
fn an_update_switches_and_keeps_the_build_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine");
    let old = official("old");
    promote(
        &selection("b100", &old),
        &downloads(dir.path(), "b100", &old),
        &machine,
        trust,
        false,
    )
    .unwrap();
    let new = official("new");
    promote(
        &selection("b200", &new),
        &downloads(dir.path(), "b200", &new),
        &machine,
        trust,
        false,
    )
    .unwrap();
    let active = read_active(&machine).unwrap();
    assert_eq!(
        (active.release.as_str(), active.previous.as_deref()),
        ("b200", Some("b100"))
    );
    assert_eq!(server_text(&machine, "b200"), "server new");
    assert_eq!(server_text(&machine, "b100"), "server old");
    assert!(!releases_root(&machine).join("active.json.tmp").exists());
}

/// F1: what the user's side hands over (the archive, here self-consistent with a manifest it
/// could also have written) is checked against the release's own digest, which the user's
/// side does not provide; a forged archive puts nothing machine-wide.
#[test]
fn a_forged_archive_is_refused_and_nothing_is_installed() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine");
    let real = official("real");
    let forged = official("trojan");
    let archives = downloads(dir.path(), RELEASE, &forged);
    // The elevated run reads the release (and its digests) itself.
    let fetch = |tag: &str| Ok(release_of(tag, &real));
    let promotion = Promotion {
        release: RELEASE.into(),
        pack: PACK.into(),
        to: machine.clone(),
        archives: archives.clone(),
        rollback: false,
    };
    let error = helper(promotion.args(), Some(machine.clone()), &fetch, trust).unwrap_err();
    assert!(matches!(error, PromoteError::Mismatch(_)), "{error}");
    assert_eq!(error.exit_code(), 4);
    assert!(read_active(&machine).is_none());
    assert!(!releases_root(&machine).join(RELEASE).exists());
    assert!(hidden_left(&machine, RELEASE).is_empty());
    // The same archive the release lists goes through.
    std::fs::write(archives.join(ASSET), &real).unwrap();
    helper(promotion.args(), Some(machine.clone()), &fetch, trust).unwrap();
    assert_eq!(server_text(&machine, RELEASE), "server real");
}

/// F1/F3: the command line carries no digests, file lists or request files, and its
/// destination must be this machine's own machine-wide folder.
#[test]
fn the_elevated_run_takes_only_a_release_a_build_and_this_machines_folder() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine");
    let bytes = official("x");
    let fetch = |tag: &str| Ok(release_of(tag, &bytes));
    let good = Promotion {
        release: RELEASE.into(),
        pack: PACK.into(),
        to: machine.clone(),
        archives: downloads(dir.path(), RELEASE, &bytes),
        rollback: false,
    };
    assert_eq!(Promotion::parse(good.args()).unwrap(), good);
    let shown: Vec<String> = good
        .args()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(shown.contains(&RELEASE.to_string()));
    assert!(shown.contains(&machine.display().to_string()));
    let mut extra = good.args();
    extra.extend(["--sha256".into(), "0".repeat(64).into()]);
    let old_style: Vec<OsString> = vec![
        "--request".into(),
        dir.path().join("request.json").into(),
        "--sha256".into(),
        "0".repeat(64).into(),
    ];
    let mut bad_release = good.args();
    bad_release[1] = "../b1".into();
    let mut bad_pack = good.args();
    bad_pack[3] = "../cpu".into();
    for args in [extra, old_style, bad_release, bad_pack] {
        let error = helper(args, Some(machine.clone()), &fetch, trust).unwrap_err();
        assert!(matches!(error, PromoteError::Request(_)), "{error}");
    }
    let elsewhere = Promotion {
        to: dir.path().join("elsewhere"),
        ..good.clone()
    };
    let error = helper(elsewhere.args(), Some(machine.clone()), &fetch, trust).unwrap_err();
    assert!(matches!(error, PromoteError::Request(_)), "{error}");
    // GitHub naming another release is refused too.
    let other = |_: &str| Ok(release_of("b1", &bytes));
    let error = helper(good.args(), Some(machine.clone()), &other, trust).unwrap_err();
    assert!(matches!(error, PromoteError::Release(_)), "{error}");
    assert!(!machine.exists());
}

/// N2: the elevated run installs a release older than the machine-wide build in use only
/// when its command line (the one the administrator prompt shows) says `--rollback`.
#[test]
fn an_older_release_is_installed_machine_wide_only_as_a_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine");
    let new = official("new");
    promote(
        &selection("b200", &new),
        &downloads(dir.path(), "b200", &new),
        &machine,
        trust,
        false,
    )
    .unwrap();
    let old = official("old");
    let fetch = |tag: &str| Ok(release_of(tag, &old));
    let older = Promotion {
        release: "b100".into(),
        pack: PACK.into(),
        to: machine.clone(),
        archives: downloads(dir.path(), "b100", &old),
        rollback: false,
    };
    let error = helper(older.args(), Some(machine.clone()), &fetch, trust).unwrap_err();
    assert!(matches!(error, PromoteError::Request(_)), "{error}");
    assert!(error.to_string().contains(ROLLBACK_ARG), "{error}");
    assert_eq!(read_active(&machine).unwrap().release, "b200");
    assert!(!releases_root(&machine).join("b100").exists());
    // The flag is on the command line, last, and nowhere else.
    let rollback = Promotion {
        rollback: true,
        ..older.clone()
    };
    let args = rollback.args();
    assert_eq!(args.last().unwrap(), ROLLBACK_ARG);
    assert_eq!(Promotion::parse(args.clone()).unwrap(), rollback);
    let mut early = args.clone();
    early.rotate_right(1);
    let error = helper(early, Some(machine.clone()), &fetch, trust).unwrap_err();
    assert!(matches!(error, PromoteError::Request(_)), "{error}");
    helper(args, Some(machine.clone()), &fetch, trust).unwrap();
    assert_eq!(read_active(&machine).unwrap().release, "b100");
    assert_eq!(server_text(&machine, "b100"), "server old");
    // The same or a newer release needs no flag.
    assert_eq!(older_than_active(&machine, "b100"), None);
    assert_eq!(older_than_active(&machine, "b300"), None);
    assert_eq!(older_than_active(&machine, "b99"), Some("b100".into()));
}

/// N1: the elevated run follows redirects only to `https` on GitHub's API, a few times.
#[test]
fn the_elevated_run_is_redirected_only_to_githubs_api() {
    let url = |text: &str| reqwest::Url::parse(text).unwrap();
    let api = "https://api.github.com/repositories/1/releases/tags/b1";
    assert!(helper_redirect_ok(&url(api), 0).is_ok());
    assert!(helper_redirect_ok(&url(api), HELPER_REDIRECTS - 1).is_ok());
    assert!(helper_redirect_ok(&url(api), HELPER_REDIRECTS).is_err());
    for refused in [
        "http://api.github.com/repos/ggml-org/llama.cpp/releases/tags/b1",
        "https://api.github.com:8443/repos/ggml-org/llama.cpp/releases/tags/b1",
        "https://github.com/ggml-org/llama.cpp/releases/tag/b1",
        "https://api.github.com.example.net/releases/tags/b1",
        "https://example.net/releases/tags/b1",
        "https://127.0.0.1/releases/tags/b1",
    ] {
        assert!(helper_redirect_ok(&url(refused), 0).is_err(), "{refused}");
    }
    // The client builds with the certificate authorities in the program.
    assert!(webpki_root_certs::TLS_SERVER_ROOT_CERTS.len() > 50);
    helper_client().unwrap();
}

/// Set (to a proxy's address) only in the child process of
/// [`the_elevated_runs_client_ignores_proxy_settings`].
const PROXY_CHILD: &str = "IMPERIUM_TEST_HELPER_PROXY_CHILD";

/// N1: with every proxy variable naming a local proxy, the elevated run's client never
/// contacts it, while a default client does (so the variables are in effect). Run in a
/// child process, so the variables reach nothing else.
#[test]
fn the_elevated_runs_client_ignores_proxy_settings() {
    use std::io::BufRead;
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    let seen = std::thread::spawn(move || {
        let mut hosts = Vec::new();
        proxy.set_nonblocking(true).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < until {
            match proxy.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let mut line = String::new();
                    let mut reader = std::io::BufReader::new(&stream);
                    let _ = reader.read_line(&mut line);
                    hosts.push(line.trim().to_string());
                    let _ = (&stream).write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n");
                    if line.contains("default.invalid") {
                        break;
                    }
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        hosts
    });
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "runtime_shared::tests::proxy_child",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(PROXY_CHILD, &address);
    for name in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        child.env(name, &address);
    }
    child.env_remove("NO_PROXY").env_remove("no_proxy");
    let output = child.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
    let hosts = seen.join().unwrap();
    assert_eq!(hosts.len(), 1, "{hosts:?}");
    assert!(hosts[0].contains("default.invalid"), "{hosts:?}");
}

#[test]
#[ignore = "run by the_elevated_runs_client_ignores_proxy_settings in a child process"]
fn proxy_child() {
    assert!(
        std::env::var_os(PROXY_CHILD).is_some(),
        "run it through its parent test"
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        // No proxy: the name does not resolve, and nothing reaches the proxy.
        let helper = helper_client().unwrap();
        assert!(helper.get("https://helper.invalid/").send().await.is_err());
        // A default client goes through the proxy, which refuses.
        let default = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap();
        assert!(
            default
                .get("https://default.invalid/")
                .send()
                .await
                .is_err()
        );
    });
}

/// N3: the elevated run is started from the very path that was checked: the program's path
/// with links resolved, not a path through a link the user could re-point.
#[test]
fn the_program_checked_is_the_program_started() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join("imperium-core.exe"), "program").unwrap();
    let link = dir.path().join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    let checked = std::cell::RefCell::new(Vec::new());
    let program = checked_program(&link.join("imperium-core.exe"), |path| {
        checked.borrow_mut().push(path.to_path_buf());
        Ok(())
    })
    .unwrap();
    assert_eq!(checked.into_inner(), vec![program.clone()]);
    assert_eq!(
        program,
        dunce::canonicalize(real.join("imperium-core.exe")).unwrap()
    );
    assert!(!program.starts_with(&link));
    assert!(!program.to_string_lossy().starts_with(r"\\?\"));
    // A refused check starts nothing.
    let refused = checked_program(&link.join("imperium-core.exe"), |_| Err("no".into()));
    assert_eq!(refused, Err("no".to_string()));
}

/// F5: a machine-wide folder that is not administrators-only is not written to.
#[test]
fn an_untrusted_machine_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine");
    let bytes = official("x");
    let error = promote(
        &selection(RELEASE, &bytes),
        &downloads(dir.path(), RELEASE, &bytes),
        &machine,
        distrust,
        false,
    )
    .unwrap_err();
    assert!(matches!(error, PromoteError::Untrusted(_)), "{error}");
    assert!(!error.needs_elevation());
    assert!(!releases_root(&machine).exists());
}

#[test]
fn a_users_own_folder_is_not_administrators_only() {
    let dir = tempfile::tempdir().unwrap();
    assert!(admin_only(dir.path(), 1).is_err());
}

#[cfg(windows)]
#[test]
fn windows_own_programs_are_administrators_only() {
    let system =
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    admin_only(&system.join("System32").join("cmd.exe"), 2).unwrap();
}

#[cfg(unix)]
#[test]
fn system_programs_are_root_only() {
    admin_only(Path::new("/bin/sh"), 2).unwrap();
}

/// F4: replacing a build of the same release never leaves part of one. Where the old build's
/// files are in use (a running server holds them on Windows), the old build stays whole and
/// in use; otherwise the new one is switched to whole.
#[test]
fn replacing_a_build_in_use_is_all_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine");
    let bytes = official("new");
    let target = pack_dir_in(&machine, RELEASE, PACK);
    // A damaged earlier copy of the same release and build, in use.
    std::fs::create_dir_all(target.join("bin")).unwrap();
    std::fs::write(server_in(&target), "server old").unwrap();
    std::fs::write(target.join("bin").join("ggml.dll"), "old").unwrap();
    std::fs::write(target.join("bin").join("extra.dll"), "old").unwrap();
    activate(&machine, RELEASE).unwrap();
    let held = hold(&target.join("bin").join("ggml.dll"));
    let result = promote(
        &selection(RELEASE, &bytes),
        &downloads(dir.path(), RELEASE, &bytes),
        &machine,
        trust,
        false,
    );
    let files = tree_digests(&target).unwrap();
    let names: Vec<&str> = files.iter().map(|(path, _, _)| path.as_str()).collect();
    match result {
        Err(error) => {
            assert!(
                error.needs_elevation() || matches!(error, PromoteError::Io(..)),
                "{error}"
            );
            assert_eq!(
                names,
                [
                    "bin/extra.dll",
                    "bin/ggml.dll",
                    &format!("bin/{}", server_name())
                ]
            );
            assert_eq!(server_text(&machine, RELEASE), "server old");
        }
        Ok(_) => {
            assert!(!names.contains(&"bin/extra.dll"), "{names:?}");
            assert_eq!(server_text(&machine, RELEASE), "server new");
        }
    }
    assert_eq!(read_active(&machine).unwrap().release, RELEASE);
    drop(held);
    // Once nothing holds it, the replacement goes through and nothing is left aside.
    promote(
        &selection(RELEASE, &bytes),
        &downloads(dir.path(), RELEASE, &bytes),
        &machine,
        trust,
        false,
    )
    .unwrap();
    assert_eq!(server_text(&machine, RELEASE), "server new");
    assert!(
        hidden_left(&machine, RELEASE).is_empty(),
        "{:?}",
        hidden_left(&machine, RELEASE)
    );
}

/// Opens `file` so that it can be read but not deleted or renamed while open, as Windows
/// holds a running program's files.
fn hold(file: &Path) -> std::fs::File {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ only
            .open(file)
            .unwrap()
    }
    #[cfg(not(windows))]
    std::fs::File::open(file).unwrap()
}

/// F7: an archive that is a link (to a file the user could not otherwise read, as the
/// elevated run could) is refused, not followed. Symbolic links need Developer Mode or an
/// administrator on Windows; a hard link needs neither and is checked there instead (it is
/// the same file, so its bytes must still match the release).
#[test]
fn a_linked_archive_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine");
    let bytes = official("x");
    let archives = downloads(dir.path(), RELEASE, &bytes);
    let archive = archives.join(ASSET);
    let secret = dir.path().join("secret.zip");
    std::fs::rename(&archive, &secret).unwrap();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&secret, &archive);
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&secret, &archive);
    match linked {
        Ok(()) => {
            let error = promote(
                &selection(RELEASE, &bytes),
                &archives,
                &machine,
                trust,
                false,
            )
            .unwrap_err();
            assert!(matches!(error, PromoteError::Io(..)), "{error}");
            assert!(read_active(&machine).is_none());
        }
        Err(_) => {
            // No symbolic links here (Windows without Developer Mode): a junction for the
            // folder instead, whose target's bytes are what get checked.
            std::fs::remove_dir_all(&archives).unwrap();
            let real = dir.path().join("real");
            std::fs::create_dir_all(&real).unwrap();
            std::fs::write(real.join(ASSET), official("forged")).unwrap();
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&archives)
                .arg(&real)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
            let error = promote(
                &selection(RELEASE, &bytes),
                &archives,
                &machine,
                trust,
                false,
            )
            .unwrap_err();
            assert!(matches!(error, PromoteError::Mismatch(_)), "{error}");
            assert!(read_active(&machine).is_none());
        }
    }
}

/// The in-process path (a daemon that may write the machine-wide folder) refuses an older
/// release as the elevated run does, unless the user asked for a rollback.
#[test]
fn promoting_in_process_rolls_back_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine");
    let new = official("new");
    promote(
        &selection("b200", &new),
        &downloads(dir.path(), "b200", &new),
        &machine,
        trust,
        false,
    )
    .unwrap();
    let old = official("old");
    let archives = downloads(dir.path(), "b100", &old);
    let error = promote(&selection("b100", &old), &archives, &machine, trust, false).unwrap_err();
    assert!(matches!(error, PromoteError::Request(_)), "{error}");
    assert_eq!(read_active(&machine).unwrap().release, "b200");
    assert!(!releases_root(&machine).join("b100").exists());
    promote(&selection("b100", &old), &archives, &machine, trust, true).unwrap();
    assert_eq!(read_active(&machine).unwrap().release, "b100");
    assert_eq!(server_text(&machine, "b100"), "server old");
}

static ROLLBACK_ASKED: AtomicUsize = AtomicUsize::new(0);
static ROLLBACK_SHOWN: std::sync::Mutex<Vec<Vec<OsString>>> = std::sync::Mutex::new(Vec::new());

fn record_rollback(promotion: &Promotion) -> Result<(), String> {
    ROLLBACK_ASKED.fetch_add(1, Ordering::SeqCst);
    ROLLBACK_SHOWN.lock().unwrap().push(promotion.args());
    Err("declined".into())
}

/// An older release is not offered to an administrator unless the user asked for a
/// rollback; when they did, the elevated command line (what the prompt shows) says
/// `--rollback`.
#[test]
fn only_a_rollback_the_user_asked_for_is_put_to_an_administrator() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine");
    let new = official("new");
    promote(
        &selection("b200", &new),
        &downloads(dir.path(), "b200", &new),
        &machine,
        trust,
        false,
    )
    .unwrap();
    let old = official("old");
    let archives = downloads(dir.path(), "b100", &old);
    // This process cannot stage the build (a file is in the way), so it would need an
    // administrator.
    std::fs::write(
        releases_root(&machine).join(format!(".staging-b100-{PACK}")),
        "",
    )
    .unwrap();
    let elevation = Elevation {
        program_trusted: || Ok(()),
        run: record_rollback,
        secure: trust,
    };
    let build = dir.path().join("build");
    let why = promote_or_elevate(
        &build,
        &selection("b100", &old),
        &archives,
        &machine,
        elevation,
        false,
    )
    .unwrap_err();
    assert!(why.contains("machine-wide build b200 is newer"), "{why}");
    assert_eq!(ROLLBACK_ASKED.load(Ordering::SeqCst), 0);
    let why = promote_or_elevate(
        &build,
        &selection("b100", &old),
        &archives,
        &machine,
        elevation,
        true,
    )
    .unwrap_err();
    assert_eq!(why, "declined");
    assert_eq!(ROLLBACK_ASKED.load(Ordering::SeqCst), 1);
    let shown = ROLLBACK_SHOWN.lock().unwrap();
    assert_eq!(shown[0].last().unwrap(), ROLLBACK_ARG);
    assert_eq!(read_active(&machine).unwrap().release, "b200");
}

#[test]
fn a_failed_github_read_says_the_elevated_run_ignores_proxies() {
    let why = PromoteError::describe_exit(PromoteError::Release("x".into()).exit_code().into());
    assert!(why.contains("api.github.com"), "{why}");
    assert!(why.contains("ignores proxies"), "{why}");
    // The elevated run reports only an exit code, so this names a refusal and when to retry.
    assert!(why.contains("refuses requests"), "{why}");
    assert!(why.contains("try again in an hour"), "{why}");
}

static ELEVATED: AtomicUsize = AtomicUsize::new(0);

fn count_elevation(_: &Promotion) -> Result<(), String> {
    ELEVATED.fetch_add(1, Ordering::SeqCst);
    Err("declined".into())
}

fn per_user_program() -> Result<(), String> {
    Err("the program folder can be changed by S-1-5-21-test".into())
}

/// F2: when the program the elevated run would start is not administrators-only (Imperium
/// installed for one user), nothing is run elevated and the reason names a per-machine
/// install.
#[test]
fn a_per_user_imperium_never_elevates() {
    let dir = tempfile::tempdir().unwrap();
    // A machine-wide folder this process cannot create (a file is in the way), as Program
    // Files is for a user.
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, "").unwrap();
    let machine = blocker.join("machine");
    let bytes = official("x");
    let archives = downloads(dir.path(), RELEASE, &bytes);
    let build = dir.path().join("build");
    let elevation = Elevation {
        program_trusted: per_user_program,
        run: count_elevation,
        secure: trust,
    };
    let why = promote_or_elevate(
        &build,
        &selection(RELEASE, &bytes),
        &archives,
        &machine,
        elevation,
        false,
    )
    .unwrap_err();
    assert!(why.contains("per-machine"), "{why}");
    assert_eq!(ELEVATED.load(Ordering::SeqCst), 0);
    // With an administrators-only program the prompt is asked for.
    let elevation = Elevation {
        program_trusted: || Ok(()),
        ..elevation
    };
    let why = promote_or_elevate(
        &build,
        &selection(RELEASE, &bytes),
        &archives,
        &machine,
        elevation,
        false,
    )
    .unwrap_err();
    assert_eq!(why, "declined");
    assert_eq!(ELEVATED.load(Ordering::SeqCst), 1);
}

/// A folder of the user's own, as a per-user install or a changed copy is, is never taken for one
/// only administrators can change, and what they alone can change is, unless this process runs as one.
#[test]
fn only_a_folder_nobody_here_can_change_is_administrators_only() {
    let dir = tempfile::tempdir().unwrap();
    let pack = dir.path().join("policy").join("pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("AGENTS.md"), "x").unwrap();
    assert!(folder_admin_only(&pack, 1).is_err());
    assert!(folder_admin_only(&dir.path().join("none"), 1).is_err());
    #[cfg(windows)]
    {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let result = folder_admin_only(&system.join("drivers").join("etc"), 1);
        // A hosted runner is an administrator.
        assert!(
            match &result {
                Ok(()) => true,
                Err(why) => why.starts_with("this process can change"),
            },
            "{result:?}"
        );
    }
}
