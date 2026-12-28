#![cfg_attr(not(unix), allow(unused_imports))]
use super::activate::{remove, status, use_commit};
use super::env::{ENV_ALLOW, dropped_variables, install_env};
use super::fetch::{Fetch, GITHUB_API, HttpFetch, download_host_ok, sha256_text};
use super::install::{Tools, install, refresh_launcher, text};
use super::layout::{
    Active, Managed, Serve, installed, launcher_path, managed, read_active, root, run_dir, src_dir,
    venv_dir, venv_python, version_dir,
};
use super::pins::{
    LAUNCHER, LOCK, default_engines, optional_engines, pinned, pinned_archive_sha256,
    pinned_commit, pinned_python, refused_engines, uv_sha256, valid_commit,
};
use super::plan::{LocalSettings, Plan, UvAsset, offer};
use super::runner::Runner;
use super::smoke::{Smoke, SmokeCheck, dechunk};
use super::uv::{uv_dir, uv_program_name};
use crate::vllm_env::RunResult;
use imperium_api::encoding::hex;
use sha2::Digest;
use sha2::Sha256;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use std::cell::RefCell;
use std::collections::BTreeMap;

/// One command a fake runner saw: program, arguments, environment.
type Call = (String, Vec<String>, Vec<(String, String)>, PathBuf);

const COMMIT_A: &str = "aaaaaaaaaaaa1111111111111111111111111111";
const COMMIT_B: &str = "bbbbbbbbbbbb2222222222222222222222222222";
const COMMIT_C: &str = "cccccccccccc3333333333333333333333333333";

/// A gzipped tar of `files` (name, contents).
fn tarball(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (path, contents) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, path, *contents).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn source_tarball() -> Vec<u8> {
    tarball(&[
        (
            "searxng-searxng-aaaaaaa/requirements.txt",
            b"flask==3.1.3\n",
        ),
        ("searxng-searxng-aaaaaaa/searx/__init__.py", b""),
    ])
}

fn sha(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

#[derive(Default)]
struct FakeRunner {
    /// (program, args, env) of every command.
    calls: RefCell<Vec<Call>>,
    /// A command whose second argument (after `--no-config`) is this fails.
    fail_on: Option<String>,
}

impl Runner for FakeRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        dir: &Path,
        _on_line: &mut dyn FnMut(&str),
    ) -> RunResult {
        self.calls.borrow_mut().push((
            program.to_string(),
            args.to_vec(),
            env.to_vec(),
            dir.to_path_buf(),
        ));
        if self
            .fail_on
            .as_deref()
            .is_some_and(|word| args.iter().any(|arg| arg == word))
        {
            return RunResult::Failed("exited with 2".into());
        }
        RunResult::Ok
    }
}

#[derive(Default)]
struct FakeFetch {
    files: BTreeMap<String, Vec<u8>>,
    asked: RefCell<Vec<String>>,
}

impl Fetch for FakeFetch {
    fn get(&self, url: &str, _accept: &str, file: &Path) -> Result<(), String> {
        assert!(download_host_ok(url), "{url} is not a download host");
        self.asked.borrow_mut().push(url.to_string());
        let bytes = self.files.get(url).ok_or(format!("404 {url}"))?;
        std::fs::write(file, bytes).map_err(|error| error.to_string())
    }
}

struct FakeSmoke {
    granian: Result<(), String>,
    waitress: Result<(), String>,
    asked: RefCell<Vec<Serve>>,
}

impl FakeSmoke {
    fn ok() -> Self {
        FakeSmoke {
            granian: Ok(()),
            waitress: Ok(()),
            asked: RefCell::default(),
        }
    }
}

impl Smoke for FakeSmoke {
    fn run(&self, check: &SmokeCheck) -> Result<(), String> {
        self.asked.borrow_mut().push(check.serve);
        match check.serve {
            Serve::Granian => self.granian.clone(),
            Serve::Waitress => self.waitress.clone(),
        }
    }
}

fn plan_for(commit: &str, archive: &[u8]) -> Plan {
    let mut plan = Plan::new(None).unwrap();
    plan.commit = commit.to_string();
    plan.archive_sha256 = sha(archive);
    plan.uv_asset = Some(UvAsset {
        name: "uv-test.tar.gz".into(),
        sha256: sha(&uv_archive()),
    });
    plan
}

/// The fixed address of the test uv's release file.
fn uv_url(version: &str) -> String {
    format!("https://github.com/astral-sh/uv/releases/download/{version}/uv-test.tar.gz")
}

fn source_url(commit: &str) -> String {
    format!("{GITHUB_API}/repos/searxng/searxng/tarball/{commit}")
}

fn fetch_with_source(commit: &str, archive: &[u8]) -> FakeFetch {
    let mut fetch = FakeFetch::default();
    fetch.files.insert(source_url(commit), archive.to_vec());
    let version = Plan::new(None).unwrap().uv_version;
    fetch.files.insert(uv_url(&version), uv_archive());
    fetch
}

fn runner() -> FakeRunner {
    FakeRunner::default()
}

fn env() -> Vec<(String, String)> {
    vec![("PATH".to_string(), "/bin".to_string())]
}

fn run_install(
    data: &Path,
    plan: &Plan,
    runner: &FakeRunner,
    fetch: &FakeFetch,
    smoke: &FakeSmoke,
) -> Result<Managed, String> {
    let tools = Tools {
        runner,
        fetch,
        smoke,
    };
    install(data, plan, &env(), &tools, &mut |_| {})
}

#[test]
fn the_pins_are_complete() {
    assert!(valid_commit(pinned_commit()));
    assert_eq!(pinned_archive_sha256().len(), 64);
    assert!(pinned_python().starts_with("3."));
    for target in [
        "x86_64-pc-windows-msvc",
        "aarch64-pc-windows-msvc",
        "x86_64-apple-darwin",
        "aarch64-apple-darwin",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
    ] {
        let digest = uv_sha256(target).unwrap();
        assert_eq!(digest.len(), 64, "{target}");
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()), "{target}");
    }
    assert!(LOCK.contains(&format!("granian=={}", pinned("GRANIAN_VERSION"))));
    assert!(LOCK.contains(&format!("waitress=={}", pinned("WAITRESS_VERSION"))));
    assert!(LAUNCHER.contains("--imperium-launch"));
}

#[test]
fn engine_lists_agree() {
    let engines = default_engines();
    // The default engines need no setting: duckduckgo, google, bing and brave only. The
    // Wikimedia engines return from setup() without a contact URL, so the instance would not
    // start; they are optional, and enabling them needs that setting.
    assert_eq!(engines, ["duckduckgo", "google", "bing", "brave"]);
    let optional = optional_engines();
    for name in ["wikipedia", "wikidata"] {
        assert!(optional.iter().any(|engine| engine == name), "{name}");
        assert!(!engines.iter().any(|engine| engine == name), "{name}");
    }
    let refused = refused_engines();
    assert!(refused.iter().any(|name| name == "startpage"));
    assert!(
        engines
            .iter()
            .chain(&optional)
            .all(|name| !refused.contains(name))
    );
    // The generated settings switch on every default engine and nothing that needs a setting.
    let yaml = LocalSettings::defaults(1).yaml().unwrap();
    for name in &engines {
        assert!(yaml.contains(&format!("  - name: \"{name}\"\n    disabled: false\n")));
    }
    for name in &optional {
        assert!(!yaml.contains(&format!("\"{name}\"")), "{name}");
    }
}

#[test]
fn the_install_environment_is_an_allowlist() {
    // Golden: this is the whole list; a change to it is a change to what installs inherit.
    assert_eq!(
        ENV_ALLOW,
        &[
            "PATH",
            "SYSTEMROOT",
            "TEMP",
            "TMP",
            "TMPDIR",
            "HOME",
            "USERPROFILE",
            "HOMEDRIVE",
            "HOMEPATH",
            "APPDATA",
            "LOCALAPPDATA",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "NO_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "no_proxy",
            "all_proxy",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR"
        ]
    );
    let vars: Vec<(String, String)> = [
        ("PATH", "/bin"),
        ("HOME", "/home/me"),
        ("HTTPS_PROXY", "http://proxy:3128"),
        ("UV_PYTHON_INSTALL_MIRROR", "https://evil.example"),
        (
            "UV_PYTHON_DOWNLOADS_JSON_URL",
            "https://evil.example/list.json",
        ),
        ("UV_INDEX_URL", "https://evil.example/simple"),
        ("UV_CACHE_DIR", "/elsewhere"),
        ("PIP_INDEX_URL", "https://evil.example/simple"),
        ("PYTHONPATH", "/evil"),
        ("AWS_SECRET_ACCESS_KEY", "secret"),
    ]
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .to_vec();
    let names: Vec<String> = vars.iter().map(|(name, _)| name.clone()).collect();
    let result = install_env(vars, Path::new("/cache/uv"), Path::new("/data/uv/python"));
    let kept: Vec<&str> = result.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        kept,
        [
            "PATH",
            "HOME",
            "HTTPS_PROXY",
            "UV_CACHE_DIR",
            "UV_PYTHON_INSTALL_DIR"
        ]
    );
    // The uv cache is Imperium's, not the planted one.
    assert_eq!(result[3].1, "/cache/uv");
    assert_eq!(
        dropped_variables(names),
        [
            "PIP_INDEX_URL",
            "UV_CACHE_DIR",
            "UV_INDEX_URL",
            "UV_PYTHON_DOWNLOADS_JSON_URL",
            "UV_PYTHON_INSTALL_MIRROR"
        ]
    );
}

#[test]
fn an_install_runs_the_exact_commands_in_order_and_records_last() {
    let data = tempfile::tempdir().unwrap();
    let archive = source_tarball();
    let (plan, runner, smoke) = (plan_for(COMMIT_A, &archive), runner(), FakeSmoke::ok());
    let fetch = fetch_with_source(COMMIT_A, &archive);
    let record = run_install(data.path(), &plan, &runner, &fetch, &smoke).unwrap();
    assert_eq!(record.serve, Serve::Granian);
    assert_eq!(record.uv_source, "downloaded");
    assert_eq!(record.launcher_sha256, sha256_text(LAUNCHER));
    assert_eq!(record.lock_sha256, sha256_text(LOCK));

    let venv = text(&venv_dir(data.path(), COMMIT_A));
    let python = text(&venv_python(&venv_dir(data.path(), COMMIT_A)));
    let lock = text(&version_dir(data.path(), COMMIT_A).join("requirements.lock"));
    let src = text(&src_dir(data.path(), COMMIT_A));
    let expected: Vec<Vec<String>> = vec![
        [
            "--no-config",
            "venv",
            "--managed-python",
            "--python",
            "3.12",
            venv.as_str(),
        ]
        .map(String::from)
        .to_vec(),
        [
            "--no-config",
            "pip",
            "sync",
            "--python",
            python.as_str(),
            "--require-hashes",
            "--only-binary",
            ":all:",
            lock.as_str(),
        ]
        .map(String::from)
        .to_vec(),
        [
            "--no-config",
            "pip",
            "install",
            "--python",
            python.as_str(),
            "--no-deps",
            "--no-build-isolation",
            src.as_str(),
        ]
        .map(String::from)
        .to_vec(),
    ];
    let calls = runner.calls.borrow();
    assert_eq!(
        calls.iter().map(|call| call.1.clone()).collect::<Vec<_>>(),
        expected
    );
    // Every command runs the downloaded pinned uv, in the install's own folder, in exactly `env`.
    let uv_folder = uv_dir(data.path(), &plan);
    assert!(calls.iter().all(|call| {
        Path::new(&call.0).starts_with(&uv_folder)
            && call.2 == env()
            && call.3 == version_dir(data.path(), COMMIT_A)
    }));
    // The launcher and lock written are this binary's own, and the source is unpacked.
    assert_eq!(
        std::fs::read_to_string(launcher_path(data.path(), COMMIT_A)).unwrap(),
        LAUNCHER
    );
    assert!(
        src_dir(data.path(), COMMIT_A)
            .join("requirements.txt")
            .is_file()
    );
    let version = version_dir(data.path(), COMMIT_A);
    assert!(!version.join("unpacked").exists());
    assert!(!version.join("searxng-source.tar.gz").exists());
    assert_eq!(managed(data.path()), Some(record));
    assert_eq!(smoke.asked.borrow().as_slice(), [Serve::Granian]);
}

#[test]
fn waitress_is_kept_when_granian_fails_its_smoke_test() {
    let data = tempfile::tempdir().unwrap();
    let archive = source_tarball();
    let plan = plan_for(COMMIT_A, &archive);
    let smoke = FakeSmoke {
        granian: Err("no module named x".into()),
        ..FakeSmoke::ok()
    };
    let fetch = fetch_with_source(COMMIT_A, &archive);
    let record = run_install(data.path(), &plan, &runner(), &fetch, &smoke).unwrap();
    assert_eq!(record.serve, Serve::Waitress);
    assert_eq!(
        smoke.asked.borrow().as_slice(),
        [Serve::Granian, Serve::Waitress]
    );
}

#[test]
fn nothing_is_left_when_neither_server_starts() {
    let data = tempfile::tempdir().unwrap();
    let archive = source_tarball();
    let plan = plan_for(COMMIT_A, &archive);
    let smoke = FakeSmoke {
        granian: Err("a".into()),
        waitress: Err("b".into()),
        asked: RefCell::default(),
    };
    let fetch = fetch_with_source(COMMIT_A, &archive);
    let error = run_install(data.path(), &plan, &runner(), &fetch, &smoke).unwrap_err();
    assert!(
        error.contains("granian: a") && error.contains("waitress: b"),
        "{error}"
    );
    assert!(!version_dir(data.path(), COMMIT_A).exists());
    assert!(managed(data.path()).is_none());
    assert!(read_active(data.path()).is_none());
}

#[test]
fn a_source_digest_mismatch_installs_nothing() {
    let data = tempfile::tempdir().unwrap();
    let archive = source_tarball();
    let mut plan = plan_for(COMMIT_A, &archive);
    plan.archive_sha256 = "0".repeat(64);
    let (runner, smoke) = (runner(), FakeSmoke::ok());
    let fetch = fetch_with_source(COMMIT_A, &archive);
    let error = run_install(data.path(), &plan, &runner, &fetch, &smoke).unwrap_err();
    assert!(error.contains("not the pinned"), "{error}");
    // No command ran: no environment was made and the folder is gone.
    assert!(runner.calls.borrow().is_empty());
    assert!(!version_dir(data.path(), COMMIT_A).exists());
    assert!(smoke.asked.borrow().is_empty());
}

#[test]
fn an_archive_that_escapes_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(1);
    header.set_mode(0o644);
    // `append_data` rejects `..`, so the name goes into the header directly.
    header.as_old_mut().name[..13].copy_from_slice(b"../escaped.tx");
    header.set_cksum();
    builder.append(&header, &b"x"[..]).unwrap();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(&builder.into_inner().unwrap()).unwrap();
    let archive = encoder.finish().unwrap();
    let plan = plan_for(COMMIT_A, &archive);
    let (runner, smoke) = (runner(), FakeSmoke::ok());
    let fetch = fetch_with_source(COMMIT_A, &archive);
    run_install(data.path(), &plan, &runner, &fetch, &smoke).unwrap_err();
    assert!(!data.path().join("runtimes").join("escaped.tx").exists());
    assert!(!version_dir(data.path(), COMMIT_A).exists());
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn a_lock_hash_mismatch_installs_nothing() {
    // uv refuses the sync when a wheel's hash is not the locked one: the install ends there.
    let data = tempfile::tempdir().unwrap();
    let archive = source_tarball();
    let plan = plan_for(COMMIT_A, &archive);
    let runner = FakeRunner {
        fail_on: Some("--require-hashes".into()),
        ..runner()
    };
    let (smoke, fetch) = (FakeSmoke::ok(), fetch_with_source(COMMIT_A, &archive));
    let error = run_install(data.path(), &plan, &runner, &fetch, &smoke).unwrap_err();
    assert!(error.contains("exited with 2"), "{error}");
    assert!(!version_dir(data.path(), COMMIT_A).exists());
    assert!(managed(data.path()).is_none());
    assert!(smoke.asked.borrow().is_empty());
    // The install command after it never ran.
    assert!(
        runner
            .calls
            .borrow()
            .iter()
            .all(|call| !call.1.contains(&"--no-deps".to_string()))
    );
}

#[test]
fn an_interrupted_install_leaves_no_record() {
    let data = tempfile::tempdir().unwrap();
    let archive = source_tarball();
    let plan = plan_for(COMMIT_A, &archive);
    let runner = FakeRunner {
        fail_on: Some("--no-deps".into()),
        ..runner()
    };
    let (smoke, fetch) = (FakeSmoke::ok(), fetch_with_source(COMMIT_A, &archive));
    run_install(data.path(), &plan, &runner, &fetch, &smoke).unwrap_err();
    assert!(
        !version_dir(data.path(), COMMIT_A)
            .join("managed.json")
            .exists()
    );
    assert!(managed(data.path()).is_none());
}

/// A uv release file the fake serves, and the plan that pins it to `pinned`.
fn uv_fixture(pinned: &str, bytes: &[u8]) -> (Plan, FakeFetch) {
    let archive = source_tarball();
    let mut plan = plan_for(COMMIT_A, &archive);
    plan.uv_asset = Some(UvAsset {
        name: "uv-test.tar.gz".into(),
        sha256: pinned.to_string(),
    });
    let mut fetch = fetch_with_source(COMMIT_A, &archive);
    fetch.files.insert(uv_url(&plan.uv_version), bytes.to_vec());
    (plan, fetch)
}

fn uv_archive() -> Vec<u8> {
    tarball(&[(&format!("uv-test/{}", uv_program_name()), b"#!/bin/sh\n")])
}

#[test]
fn a_uv_on_path_is_never_used_and_the_pinned_release_is_downloaded() {
    let data = tempfile::tempdir().unwrap();
    let bytes = uv_archive();
    let (plan, fetch) = uv_fixture(&sha(&bytes), &bytes);
    let runner = FakeRunner::default();
    let record = run_install(data.path(), &plan, &runner, &fetch, &FakeSmoke::ok()).unwrap();
    assert_eq!(record.uv_source, "downloaded");
    let calls = runner.calls.borrow();
    let downloaded = uv_dir(data.path(), &plan);
    assert!(!calls.is_empty());
    assert!(
        calls
            .iter()
            .all(|call| Path::new(&call.0).starts_with(&downloaded))
    );
    // The version and digest are pinned, so uv needs its fixed address and nothing of the API.
    assert_eq!(
        fetch.asked.borrow().as_slice(),
        [uv_url(&plan.uv_version), source_url(COMMIT_A)]
    );
}

#[test]
fn a_uv_download_that_is_not_the_pinned_one_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let (plan, fetch) = uv_fixture(&sha(&uv_archive()), b"tampered");
    let runner = FakeRunner::default();
    let error = run_install(data.path(), &plan, &runner, &fetch, &FakeSmoke::ok()).unwrap_err();
    assert!(error.contains("not the pinned"), "{error}");
    assert!(runner.calls.borrow().is_empty());
    assert!(!uv_dir(data.path(), &plan).exists());
    assert!(!version_dir(data.path(), COMMIT_A).exists());
}

/// Fetches `<server><path>` with the real [`HttpFetch`]; returns what was saved.
async fn http_fetch(app: axum::Router, path: &str) -> Result<Vec<u8>, String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}{path}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("download");
        let result = HttpFetch::new(handle)?.get(&url, "application/octet-stream", &file);
        assert_eq!(result.is_ok(), file.exists());
        result.map(|()| std::fs::read(&file).unwrap())
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_api_call_tells_the_user_what_to_do() {
    use axum::http::StatusCode;
    let app = axum::Router::new()
        .route("/ok", axum::routing::get(|| async { "source" }))
        .route(
            "/refused",
            axum::routing::get(|| async {
                (StatusCode::FORBIDDEN, [("retry-after", "600")], "limit")
            }),
        );
    assert_eq!(http_fetch(app.clone(), "/ok").await.unwrap(), b"source");
    let error = http_fetch(app, "/refused").await.unwrap_err();
    assert!(error.contains("403 Forbidden"), "{error}");
    assert!(error.contains("Try again in about 10 minutes"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_to_another_host_is_not_followed() {
    // The test server's own address is not one of the download hosts.
    let app = axum::Router::new()
        .route("/elsewhere", axum::routing::get(|| async { "tampered" }))
        .route(
            "/file",
            axum::routing::get(|| async { axum::response::Redirect::temporary("/elsewhere") }),
        );
    let error = http_fetch(app, "/file").await.unwrap_err();
    assert!(error.contains("redirect"), "{error}");
}

#[test]
fn an_update_keeps_two_installs_and_use_switches_without_a_download() {
    let data = tempfile::tempdir().unwrap();
    for commit in [COMMIT_A, COMMIT_B, COMMIT_C] {
        let archive = source_tarball();
        let plan = plan_for(commit, &archive);
        let fetch = fetch_with_source(commit, &archive);
        run_install(data.path(), &plan, &runner(), &fetch, &FakeSmoke::ok()).unwrap();
    }
    // The first was removed; the second is kept for rollback.
    assert_eq!(
        read_active(data.path()),
        Some(Active {
            commit: COMMIT_C.into(),
            previous: Some(COMMIT_B.into())
        })
    );
    assert!(!version_dir(data.path(), COMMIT_A).exists());
    assert_eq!(installed(data.path()).len(), 2);
    // `use` is offline: no fetch, no command.
    let back = use_commit(data.path(), &COMMIT_B[..12]).unwrap();
    assert_eq!(back.commit, COMMIT_B);
    assert_eq!(managed(data.path()).unwrap().commit, COMMIT_B);
    assert_eq!(
        read_active(data.path()).unwrap().previous.as_deref(),
        Some(COMMIT_C)
    );
    let error = use_commit(data.path(), &COMMIT_A[..12]).unwrap_err();
    assert!(error.contains("not one installed"), "{error}");
    assert!(use_commit(data.path(), "abc").is_err());
}

#[test]
fn installing_what_is_installed_downloads_nothing() {
    let data = tempfile::tempdir().unwrap();
    let archive = source_tarball();
    let plan = plan_for(COMMIT_A, &archive);
    let first = run_install(
        data.path(),
        &plan,
        &runner(),
        &fetch_with_source(COMMIT_A, &archive),
        &FakeSmoke::ok(),
    )
    .unwrap();
    let (runner, fetch) = (runner(), FakeFetch::default());
    let again = run_install(data.path(), &plan, &runner, &fetch, &FakeSmoke::ok()).unwrap();
    assert_eq!(first, again);
    assert!(runner.calls.borrow().is_empty());
    assert!(fetch.asked.borrow().is_empty());
}

#[test]
fn the_pin_of_a_running_imperium_decides_what_can_be_approved() {
    assert!(Plan::new(None).is_ok());
    assert!(Plan::new(Some(pinned_commit())).is_ok());
    let error = Plan::new(Some(COMMIT_A)).unwrap_err();
    assert!(error.contains("look at what it downloads again"), "{error}");
    // Status compares offline: an install of another commit has an update available.
    let data = tempfile::tempdir().unwrap();
    let archive = source_tarball();
    let plan = plan_for(COMMIT_A, &archive);
    run_install(
        data.path(),
        &plan,
        &runner(),
        &fetch_with_source(COMMIT_A, &archive),
        &FakeSmoke::ok(),
    )
    .unwrap();
    let state = status(data.path());
    assert!(state.update_available);
    assert_eq!(state.pinned, pinned_commit());
}

#[test]
fn remove_deletes_every_install_and_the_run_folder() {
    let data = tempfile::tempdir().unwrap();
    let archive = source_tarball();
    let plan = plan_for(COMMIT_A, &archive);
    run_install(
        data.path(),
        &plan,
        &runner(),
        &fetch_with_source(COMMIT_A, &archive),
        &FakeSmoke::ok(),
    )
    .unwrap();
    std::fs::create_dir_all(run_dir(data.path())).unwrap();
    remove(data.path()).unwrap();
    assert!(!root(data.path()).exists());
    // Removing nothing is fine.
    remove(data.path()).unwrap();
}

#[test]
fn the_launcher_is_rewritten_from_the_binary_when_it_differs() {
    let data = tempfile::tempdir().unwrap();
    let archive = source_tarball();
    let plan = plan_for(COMMIT_A, &archive);
    run_install(
        data.path(),
        &plan,
        &runner(),
        &fetch_with_source(COMMIT_A, &archive),
        &FakeSmoke::ok(),
    )
    .unwrap();
    assert!(!refresh_launcher(data.path(), COMMIT_A).unwrap());
    std::fs::write(launcher_path(data.path(), COMMIT_A), "# altered").unwrap();
    assert!(refresh_launcher(data.path(), COMMIT_A).unwrap());
    assert_eq!(
        std::fs::read_to_string(launcher_path(data.path(), COMMIT_A)).unwrap(),
        LAUNCHER
    );
    assert!(!refresh_launcher(data.path(), COMMIT_A).unwrap());
}

#[test]
fn the_generated_settings_load_no_plugin_and_listen_on_loopback_only() {
    let yaml = LocalSettings::defaults(8123).yaml().unwrap();
    // `plugins: {}` replaces upstream's whole default list: no ClearURLs fetch at start.
    assert!(yaml.lines().any(|line| line == "plugins: {}"), "{yaml}");
    assert!(yaml.contains("bind_address: \"127.0.0.1\""));
    assert!(yaml.contains("port: 8123"));
    assert!(yaml.contains("limiter: false"));
    assert!(yaml.contains("image_proxy: false"));
    assert!(yaml.contains("formats: [json]"));
    assert!(yaml.contains("url: false"));
    assert!(yaml.contains("request_timeout: 3.0"));
    for name in default_engines() {
        // Each kept engine is listed in the allowlist and switched on.
        assert!(yaml.contains(&format!("      - \"{name}\"\n")), "{name}");
        assert!(
            yaml.contains(&format!("  - name: \"{name}\"\n    disabled: false\n")),
            "{name}"
        );
    }
    // Nothing that could change where it listens or what it fetches.
    for key in [
        "secret_key",
        "proxies",
        "source_ips",
        "base_url",
        "http_protocol_version",
    ] {
        assert!(!yaml.contains(key), "{key}");
    }
}

#[test]
fn the_generated_settings_refuse_unsafe_engines_and_values() {
    let mut settings = LocalSettings::defaults(1);
    settings.engines = vec!["startpage".into()];
    let error = settings.yaml().unwrap_err();
    assert!(error.contains("challenge"), "{error}");
    for bad in ["", "a\nplugins: [x]", "a\"b", "x: y\n"] {
        settings.engines = vec![bad.to_string()];
        assert!(settings.yaml().is_err(), "{bad:?}");
    }
    settings.engines = Vec::new();
    assert!(settings.yaml().is_err());
    let mut settings = LocalSettings::defaults(1);
    settings.safe_search = 3;
    assert!(settings.yaml().is_err());
    settings.safe_search = 1;
    settings.timeout_s = 100.0;
    assert!(settings.yaml().is_err());
    settings.timeout_s = 12.0;
    let yaml = settings.yaml().unwrap();
    assert!(yaml.contains("safe_search: 1") && yaml.contains("max_request_timeout: 12.0"));
}

#[test]
fn the_offer_lists_every_source_and_names_ignored_variables() {
    let plan = Plan::new(None).unwrap();
    let data = Path::new("/data");
    let offer = offer(&plan, data, vec!["UV_INDEX_URL".into()]);
    // The pinned uv is always downloaded, and the offer shows where it will be.
    assert!(
        offer.downloads[0]
            .what
            .starts_with(&format!("uv {}", plan.uv_version))
    );
    assert!(
        offer.downloads[0]
            .what
            .contains(&uv_dir(data, &plan).display().to_string())
    );
    assert_eq!(offer.ignored_environment, ["UV_INDEX_URL"]);
    let source = offer
        .downloads
        .iter()
        .find(|d| d.what.starts_with("SearXNG source"))
        .unwrap();
    assert_eq!(source.sha256.as_deref(), Some(pinned_archive_sha256()));
    assert_eq!(offer.licence, "AGPL-3.0");
}

#[test]
fn downloads_are_only_from_the_hosts_the_install_uses() {
    for ok in [
        "https://api.github.com/repos/searxng/searxng/tarball/abc",
        "https://codeload.github.com/searxng/searxng/legacy.tar.gz/abc",
        "https://github.com/astral-sh/uv/releases/download/1.2.3/uv.zip",
        "https://release-assets.githubusercontent.com/x",
    ] {
        assert!(download_host_ok(ok), "{ok}");
    }
    for bad in [
        "http://api.github.com/x",
        "https://api.github.com.evil.example/x",
        "https://evil.example/api.github.com",
        "https://user@evil.example/x",
        "https://pypi.org/simple",
        "ftp://github.com/x",
    ] {
        assert!(!download_host_ok(bad), "{bad}");
    }
}

#[test]
fn chunked_bodies_are_decoded() {
    assert_eq!(
        dechunk("5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"),
        "hello world"
    );
}

// ---- links in the source archive -------------------------------------------------------------

/// One entry of a crafted source archive: a file's text, or a link's target.
enum Item {
    File(&'static str, &'static str),
    Symlink(&'static str, &'static str),
    Hard(&'static str, &'static str),
}

fn linked_tarball(items: &[Item]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for item in items {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        match item {
            Item::File(path, text) => {
                header.set_size(text.len() as u64);
                header.set_cksum();
                builder
                    .append_data(&mut header, path, text.as_bytes())
                    .unwrap();
            }
            Item::Symlink(path, target) | Item::Hard(path, target) => {
                header.set_entry_type(if matches!(item, Item::Hard(..)) {
                    tar::EntryType::Link
                } else {
                    tar::EntryType::Symlink
                });
                header.set_size(0);
                builder.append_link(&mut header, path, target).unwrap();
            }
        }
    }
    builder.into_inner().unwrap().finish().unwrap()
}

/// No symbolic link anywhere under `dir`.
fn no_links(dir: &Path) -> bool {
    std::fs::read_dir(dir).unwrap().flatten().all(|entry| {
        let kind = entry.file_type().unwrap();
        !kind.is_symlink() && (!kind.is_dir() || no_links(&entry.path()))
    })
}

/// GitHub's archive of the pinned commit holds `utils/templates/etc/apache2` as a link, which
/// an ordinary Windows user may not create.
#[test]
fn links_in_the_source_archive_need_no_right_to_make_links() {
    let data = tempfile::tempdir().unwrap();
    let archive = linked_tarball(&[
        Item::File("s-a/requirements.txt", "flask==3.1.3\n"),
        Item::File("s-a/searx/__init__.py", ""),
        // A link ahead of what it points to, one through `..`, a chain and a hard link.
        Item::Symlink("s-a/utils/templates/etc/apache2", "httpd"),
        Item::File("s-a/utils/templates/etc/httpd/site/a.conf", "conf"),
        Item::Symlink("s-a/utils/chain", "templates/etc/apache2/site/a.conf"),
        Item::Symlink("s-a/searx/up.txt", "../requirements.txt"),
        Item::Hard("s-a/searx/hard.txt", "s-a/requirements.txt"),
        // Nothing lies behind these.
        Item::Symlink("s-a/utils/dangling", "nowhere"),
        Item::Symlink("s-a/utils/loop-a", "loop-b"),
        Item::Symlink("s-a/utils/loop-b", "loop-a"),
        Item::Symlink("s-a/utils/self", "."),
    ]);
    let plan = plan_for(COMMIT_A, &archive);
    let fetch = fetch_with_source(COMMIT_A, &archive);
    let mut steps = Vec::new();
    let runner = runner();
    let smoke = FakeSmoke::ok();
    let tools = Tools {
        runner: &runner,
        fetch: &fetch,
        smoke: &smoke,
    };
    install(data.path(), &plan, &env(), &tools, &mut |event| {
        steps.push(format!("{event:?}"));
    })
    .unwrap();
    let src = src_dir(data.path(), COMMIT_A);
    let read = |path: &str| std::fs::read_to_string(src.join(path)).unwrap();
    assert_eq!(read("utils/templates/etc/apache2/site/a.conf"), "conf");
    assert_eq!(read("utils/chain"), "conf");
    assert_eq!(read("searx/up.txt"), "flask==3.1.3\n");
    assert_eq!(read("searx/hard.txt"), "flask==3.1.3\n");
    assert!(no_links(&src));
    assert!(!src.join("utils/dangling").exists());
    assert!(!src.join("utils/self").exists());
    assert!(
        steps.iter().any(|step| step.contains("Left out 4 links")),
        "{steps:?}"
    );
}

#[test]
fn a_link_that_leads_out_of_the_source_archive_is_refused() {
    for item in [
        Item::Symlink("s-a/utils/out", "../../../outside"),
        Item::Symlink("s-a/utils/out", "/etc/passwd"),
        Item::Hard("s-a/utils/out", "../outside"),
    ] {
        let data = tempfile::tempdir().unwrap();
        let archive = linked_tarball(&[Item::File("s-a/requirements.txt", ""), item]);
        let plan = plan_for(COMMIT_A, &archive);
        let fetch = fetch_with_source(COMMIT_A, &archive);
        let error =
            run_install(data.path(), &plan, &runner(), &fetch, &FakeSmoke::ok()).unwrap_err();
        assert!(error.contains("leads out of the archive"), "{error}");
        assert!(!version_dir(data.path(), COMMIT_A).exists());
    }
}

/// Unpacking failures say why, and what to do when it happens again.
#[test]
fn a_failed_unpack_names_the_cause_and_what_to_do() {
    let data = tempfile::tempdir().unwrap();
    // A file where a later entry needs a folder: the operating system refuses it.
    let archive = linked_tarball(&[Item::File("s-a/x", ""), Item::File("s-a/x/y", "")]);
    let plan = plan_for(COMMIT_A, &archive);
    let fetch = fetch_with_source(COMMIT_A, &archive);
    let error = run_install(data.path(), &plan, &runner(), &fetch, &FakeSmoke::ok()).unwrap_err();
    assert!(error.contains("os error"), "{error}");
    assert!(
        error.contains("choose another web search provider"),
        "{error}"
    );
    // The message is asked into a public report: paths start at the data folder.
    let folder = data.path().file_name().unwrap().to_string_lossy();
    assert!(!error.contains(folder.as_ref()), "{error}");
    assert!(error.contains("searxng-source.tar.gz"), "{error}");
}

/// Windows and macOS read `dir` and `Dir` as one folder: a link to its own folder under another
/// case must not copy the folder into itself.
#[test]
fn a_link_to_its_own_folder_under_another_case_is_left_out() {
    let data = tempfile::tempdir().unwrap();
    let archive = linked_tarball(&[
        Item::File("s-a/requirements.txt", ""),
        Item::File("s-a/Dir/x", "x"),
        Item::Symlink("s-a/Dir/self", "../dir"),
    ]);
    let plan = plan_for(COMMIT_A, &archive);
    let fetch = fetch_with_source(COMMIT_A, &archive);
    run_install(data.path(), &plan, &runner(), &fetch, &FakeSmoke::ok()).unwrap();
    assert!(!src_dir(data.path(), COMMIT_A).join("Dir/self").exists());
}

/// A virus scanner that still reads a file just unpacked holds up the rename of its folder.
#[cfg(windows)]
#[test]
fn a_file_held_open_for_a_moment_does_not_end_the_install() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("top"), dir.path().join("src"));
    std::fs::create_dir(&from).unwrap();
    std::fs::write(from.join("f"), "x").unwrap();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(from.join("f"))
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(600));
        drop(held);
    });
    super::install::rename_patiently(&from, &to).unwrap();
    release.join().unwrap();
    assert!(to.join("f").is_file());
}
