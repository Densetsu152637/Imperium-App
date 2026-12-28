use super::*;
use std::cell::RefCell;
use std::io::Write;

struct FakeFetch {
    archive: Vec<u8>,
    urls: RefCell<Vec<String>>,
}

impl Fetch for FakeFetch {
    fn get(&self, url: &str, _accept: &str, file: &Path) -> Result<(), String> {
        self.urls.borrow_mut().push(url.to_owned());
        std::fs::write(file, &self.archive).map_err(|error| error.to_string())
    }
}

enum Run {
    Good,
    Fail,
    Panic,
}

/// A command's arguments and environment.
type Call = (Vec<String>, Vec<(String, String)>);

struct FakeRunner {
    run: Run,
    calls: RefCell<Vec<Call>>,
}

impl Runner for FakeRunner {
    fn run(
        &self,
        _program: &str,
        args: &[String],
        env: &[(String, String)],
        dir: &Path,
        _on_line: &mut dyn FnMut(&str),
    ) -> RunResult {
        self.calls.borrow_mut().push((args.to_vec(), env.to_vec()));
        match self.run {
            Run::Fail => return RunResult::Failed("no network".into()),
            Run::Panic => panic!("interrupted"),
            Run::Good => {}
        }
        // What `uv sync` leaves behind, as far as the setup reads it.
        let prefix = dir.join("python").join("cpython");
        let (home, program) = if cfg!(windows) {
            (prefix, "python.exe".to_owned())
        } else {
            (prefix.join("bin"), format!("python{}", python_minor()))
        };
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(program), b"").unwrap();
        std::fs::create_dir_all(dir.join("venv")).unwrap();
        std::fs::write(
            dir.join("venv").join("pyvenv.cfg"),
            format!("home = {}\n", home.display()),
        )
        .unwrap();
        RunResult::Ok
    }
}

fn archive() -> Vec<u8> {
    let name = if cfg!(windows) { "uv.exe" } else { "uv" };
    let mut bytes = Vec::new();
    if cfg!(windows) {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut bytes));
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"uv").unwrap();
        zip.finish().unwrap();
    } else {
        let gz = flate2::write::GzEncoder::new(&mut bytes, flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_size(2);
        header.set_mode(0o755);
        tar.append_data(&mut header, name, &b"uv"[..]).unwrap();
        tar.into_inner().unwrap().finish().unwrap();
    }
    bytes
}

fn pins() -> Pins {
    Pins {
        uv_version: "0.14.0".into(),
        target: uv_target().unwrap().into(),
        uv_sha256: hex(&Sha256::digest(archive())),
    }
}

struct Rig {
    fetch: FakeFetch,
    runner: FakeRunner,
    granted: RefCell<Vec<PathBuf>>,
    data: tempfile::TempDir,
}

impl Rig {
    fn new(run: Run) -> Rig {
        Rig {
            fetch: FakeFetch {
                archive: archive(),
                urls: RefCell::default(),
            },
            runner: FakeRunner {
                run,
                calls: RefCell::default(),
            },
            granted: RefCell::default(),
            data: tempfile::tempdir().unwrap(),
        }
    }

    fn setup(&self, pins: &Pins) -> Result<Outcome, String> {
        let grant = |dir: &Path| {
            // The record is written after everything else.
            assert!(!record_path(self.data.path()).exists());
            self.granted.borrow_mut().push(dir.to_path_buf());
            Ok(())
        };
        let tools = Tools {
            fetch: &self.fetch,
            runner: &self.runner,
            vars: Vec::new(),
            grant: &grant,
        };
        setup(self.data.path(), pins, &tools, &mut |_| {})
    }

    fn folders(&self) -> usize {
        std::fs::read_dir(root(self.data.path()))
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().path().is_dir())
            .count()
    }

    fn ready(&self, pins: &Pins) -> Ready {
        match status(self.data.path(), pins) {
            Status::Ready(ready) => ready,
            other => panic!("not ready: {other:?}"),
        }
    }
}

#[test]
fn uv_is_run_with_exactly_these_arguments() {
    let args = sync_args(Path::new("p"));
    assert_eq!(
        args,
        [
            "sync",
            "--frozen",
            "--no-build",
            "--no-dev",
            "--python-preference",
            "only-managed",
            "--compile-bytecode",
            "--project",
            "p"
        ]
    );
}

#[test]
fn the_child_environment_is_exactly_the_allow_list() {
    let vars = [
        ("UV_PYTHON_DOWNLOADS_JSON_URL", "x"),
        ("UV_INDEX_URL", "x"),
        ("PIP_INDEX_URL", "x"),
        ("PATH", "x"),
        ("SECRET_TOKEN", "x"),
        ("HTTPS_PROXY", "http://proxy"),
        ("SSL_CERT_FILE", "ca.pem"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()));
    let env = child_env(vars, Path::new("cache"), Path::new("env"));
    let mut names: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "HTTPS_PROXY",
            "SSL_CERT_FILE",
            "UV_CACHE_DIR",
            "UV_NO_CONFIG",
            "UV_PROJECT_ENVIRONMENT",
            "UV_PYTHON_DOWNLOADS",
            "UV_PYTHON_INSTALL_BIN",
            "UV_PYTHON_INSTALL_DIR",
            "UV_PYTHON_INSTALL_REGISTRY",
        ]
    );
    let value = |name: &str| env.iter().find(|(n, _)| n == name).unwrap().1.as_str();
    assert_eq!(value("UV_PYTHON_INSTALL_REGISTRY"), "0");
    assert_eq!(value("UV_PYTHON_INSTALL_BIN"), "0");
}

#[test]
fn setup_writes_the_path_file_and_the_probe_under_the_base_interpreter() {
    let rig = Rig::new(Run::Good);
    let pins = pins();
    assert_eq!(rig.setup(&pins), Ok(Outcome::Built));
    let ready = rig.ready(&pins);
    assert!(ready.dir.ends_with(env_digest(&pins)));
    assert!(ready.python.starts_with(ready.dir.join("python")));
    let prefix = prefix_of(ready.python.parent().unwrap());
    assert!(prefix.join(PROBE).is_file());
    let pth = std::fs::read_to_string(site_packages(&prefix).join(PTH)).unwrap();
    let lines: Vec<PathBuf> = pth.lines().map(PathBuf::from).collect();
    assert_eq!(
        lines,
        [
            site_packages(&ready.dir.join("venv")),
            ready.dir.join("project").join("src")
        ]
    );
    assert_eq!(*rig.granted.borrow(), std::slice::from_ref(&ready.dir));
    assert!(!ready.dir.join("cache").exists() && !ready.dir.join("uv").exists());
    assert!(rig.fetch.urls.borrow()[0].contains("/astral-sh/uv/releases/download/0.14.0/"));
}

#[test]
fn a_wrong_uv_digest_is_refused_and_nothing_is_kept() {
    let rig = Rig::new(Run::Good);
    let mut pins = pins();
    pins.uv_sha256 = "0".repeat(64);
    assert!(rig.setup(&pins).unwrap_err().contains("not the pinned"));
    assert!(rig.runner.calls.borrow().is_empty());
    assert_eq!(rig.folders(), 0);
    assert!(!record_path(rig.data.path()).exists());
}

#[test]
fn a_missing_digest_downloads_nothing() {
    let rig = Rig::new(Run::Good);
    let mut pins = pins();
    pins.uv_sha256 = String::new();
    assert!(rig.setup(&pins).is_err());
    assert!(rig.fetch.urls.borrow().is_empty());
}

#[test]
fn a_failure_or_an_interruption_leaves_no_record_and_no_folder() {
    let rig = Rig::new(Run::Fail);
    assert!(rig.setup(&pins()).is_err());
    assert_eq!(rig.folders(), 0);
    assert!(!record_path(rig.data.path()).exists());
    let rig = Rig::new(Run::Panic);
    let pins = pins();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rig.setup(&pins)));
    assert!(result.is_err());
    assert_eq!(rig.folders(), 0);
    assert!(!record_path(rig.data.path()).exists());
}

#[test]
fn setting_up_again_changes_nothing_and_new_code_rewrites_the_project_only() {
    let rig = Rig::new(Run::Good);
    let pins = pins();
    rig.setup(&pins).unwrap();
    assert_eq!(rig.setup(&pins), Ok(Outcome::Unchanged));
    let ready = rig.ready(&pins);
    let mut record = read_record(rig.data.path()).unwrap();
    record.source_digest = "old".into();
    write_record(rig.data.path(), &record).unwrap();
    assert_eq!(status(rig.data.path(), &pins), Status::Outdated);
    std::fs::write(ready.dir.join("project").join("stale"), b"").unwrap();
    std::fs::write(ready.dir.join("venv").join("mark"), b"").unwrap();
    assert_eq!(rig.setup(&pins), Ok(Outcome::Updated));
    assert!(!ready.dir.join("project").join("stale").exists());
    assert!(ready.dir.join("venv").join("mark").exists());
    assert_eq!(rig.fetch.urls.borrow().len(), 1);
    assert_eq!(rig.runner.calls.borrow().len(), 1);
}

#[test]
fn an_environment_digest_change_rebuilds() {
    let rig = Rig::new(Run::Good);
    let mut pins = pins();
    rig.setup(&pins).unwrap();
    let old = rig.ready(&pins).dir;
    pins.uv_version = "0.14.1".into();
    assert_eq!(status(rig.data.path(), &pins), Status::Outdated);
    assert_eq!(rig.setup(&pins), Ok(Outcome::Built));
    assert!(!old.exists());
    assert_eq!(rig.runner.calls.borrow().len(), 2);
}

#[test]
fn a_second_setup_while_the_lock_is_held_says_already_running() {
    let rig = Rig::new(Run::Good);
    let held = lock(rig.data.path()).unwrap();
    assert!(rig.setup(&pins()).unwrap_err().contains("already running"));
    assert!(rig.fetch.urls.borrow().is_empty());
    drop(held);
}

#[test]
fn remove_clears_the_approval_and_a_refusal_is_remembered() {
    let rig = Rig::new(Run::Good);
    let pins = pins();
    rig.setup(&pins).unwrap();
    remove(rig.data.path()).unwrap();
    assert_eq!(status(rig.data.path(), &pins), Status::NotSetUp);
    assert_eq!(rig.folders(), 0);
    decline(rig.data.path()).unwrap();
    assert_eq!(status(rig.data.path(), &pins), Status::Declined);
    remove(rig.data.path()).unwrap();
    assert_eq!(status(rig.data.path(), &pins), Status::NotSetUp);
}

fn walk(dir: &Path, at: &str, into: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if at.is_empty() {
            name.clone()
        } else {
            format!("{at}/{name}")
        };
        if !entry.path().is_dir() {
            into.push(path);
        } else if name != "__pycache__" && name != ".venv" {
            walk(&entry.path(), &path, into);
        }
    }
}

#[test]
fn the_embedded_files_are_the_tracked_copy_and_the_lock_list() {
    let sidecars = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sidecars");
    let mut embedded: Vec<String> = FILES.iter().map(|(name, _)| (*name).to_owned()).collect();
    embedded.sort();
    let mut present = Vec::new();
    walk(&sidecars.join("cas"), "", &mut present);
    present.sort();
    assert_eq!(embedded, present);
    let lock: serde_json::Value =
        serde_json::from_slice(&std::fs::read(sidecars.join("cas.lock.json")).unwrap()).unwrap();
    let mut listed: Vec<String> = lock["files"].as_object().unwrap().keys().cloned().collect();
    listed.sort();
    assert_eq!(embedded, listed);
}

#[test]
fn the_lock_holds_two_runtime_packages_and_uv_is_pinned_at_the_floor_or_above() {
    let lock: toml::Value = toml::from_str(embedded_file("uv.lock")).unwrap();
    let own = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"].as_str() == Some("imperium-cas"))
        .unwrap();
    let mut runtime: Vec<&str> = own["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|dependency| dependency["name"].as_str().unwrap())
        .collect();
    runtime.sort_unstable();
    assert_eq!(runtime, ["mpmath", "sympy"]);
    let pins = Pins::current().unwrap();
    let mut version = pins
        .uv_version
        .split('.')
        .map(|n| n.parse::<u32>().unwrap());
    assert!((version.next().unwrap(), version.next().unwrap()) >= (0, 14));
}

/// Setup refuses a platform without a digest, so a release with one missing ships a calculator
/// nobody there can set up.
#[test]
fn every_platform_has_a_well_formed_uv_digest() {
    for target in [
        "x86_64_pc_windows_msvc",
        "aarch64_pc_windows_msvc",
        "x86_64_apple_darwin",
        "aarch64_apple_darwin",
        "x86_64_unknown_linux_gnu",
        "aarch64_unknown_linux_gnu",
    ] {
        let digest = pinned(&format!("UV_SHA256_{target}"));
        assert!(
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "runtimes/cas.env: UV_SHA256_{target} is {digest:?}"
        );
    }
}
