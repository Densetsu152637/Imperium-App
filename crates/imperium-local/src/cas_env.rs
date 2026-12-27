//! The environment of the exact calculator: a pinned `uv`, a managed Python and the two-package
//! lock of `sidecars/cas`, installed only when the user says yes.
//!
//! Layout, under `<data dir>/runtimes/cas`: `<env digest>/{project,python,venv}`, `setup.lock` and
//! `managed.json` (written last: without it nothing is ready). The environment digest is over
//! `uv.lock`, `.python-version`, the uv version and the platform; the source digest is over
//! `pyproject.toml` and `src`, so a source change rewrites `project/` alone, with no download.

use crate::searxng_env::{Fetch, Runner, fetch_uv, uv_target};
use crate::vllm_env::{RunResult, redact};
use imperium_api::encoding::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long one step of the setup may run.
pub const TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The file the workers check they cannot change (`pool.py`).
pub const PROBE: &str = "imperium-cas-probe";
/// The path file that puts the packages and the calculator on the base interpreter's path.
pub const PTH: &str = "imperium_cas.pth";
/// Where the Python and the packages come from, as the user is told before saying yes.
pub const SOURCE: &str = "uv from github.com/astral-sh/uv, Python from uv's managed Python \
                          downloads, SymPy and mpmath from pypi.org";
/// The size the user is told before saying yes (an estimate).
pub const SIZE: &str = "about 70 MB to download, about 250 MB on disk";

const PINS: &str = include_str!("../../../runtimes/cas.env");
const ENV_ALLOW: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];
const ENV_ALLOW_WINDOWS: &[&str] = &["SYSTEMROOT", "TEMP", "TMP", "USERPROFILE"];

macro_rules! embedded {
    ($($path:literal),* $(,)?) => {
        /// The files of `sidecars/cas` this binary carries, by their path inside it.
        pub const FILES: &[(&str, &str)] =
            &[$(($path, include_str!(concat!("../../../sidecars/cas/", $path)))),*];
    };
}

embedded!(
    ".python-version",
    "pyproject.toml",
    "uv.lock",
    "src/imperium_cas/__init__.py",
    "src/imperium_cas/__main__.py",
    "src/imperium_cas/broker.py",
    "src/imperium_cas/build.py",
    "src/imperium_cas/checker.py",
    "src/imperium_cas/cli.py",
    "src/imperium_cas/format.py",
    "src/imperium_cas/framing.py",
    "src/imperium_cas/functions.py",
    "src/imperium_cas/guard.py",
    "src/imperium_cas/landlock.py",
    "src/imperium_cas/limits_macos.py",
    "src/imperium_cas/limits_posix.py",
    "src/imperium_cas/limits_windows.py",
    "src/imperium_cas/lockdown.py",
    "src/imperium_cas/nocodegen.py",
    "src/imperium_cas/output.py",
    "src/imperium_cas/parent.py",
    "src/imperium_cas/parse.py",
    "src/imperium_cas/pool.py",
    "src/imperium_cas/request.py",
    "src/imperium_cas/runner.py",
    "src/imperium_cas/schemas.py",
    "src/imperium_cas/tools.py",
    "src/imperium_cas/worker.py",
);

fn embedded_file(path: &str) -> &'static str {
    FILES
        .iter()
        .find(|(name, _)| *name == path)
        .map_or("", |(_, text)| *text)
}

fn pinned(key: &str) -> &'static str {
    PINS.lines()
        .filter_map(|line| line.trim().split_once('='))
        .find(|(name, _)| *name == key)
        .map_or("", |(_, value)| value)
}

/// What the setup installs: the uv release and the machine it is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pins {
    pub uv_version: String,
    /// The target uv names its assets with.
    pub target: String,
    /// Empty when no digest is pinned for this machine.
    pub uv_sha256: String,
}

impl Pins {
    /// The pins of `runtimes/cas.env` for this machine, if uv publishes a build for it.
    pub fn current() -> Option<Pins> {
        let target = uv_target()?;
        Some(Pins {
            uv_version: pinned("UV_VERSION").to_owned(),
            target: target.to_owned(),
            uv_sha256: pinned(&format!("UV_SHA256_{}", target.replace('-', "_"))).to_owned(),
        })
    }

    fn asset(&self) -> String {
        let kind = if self.target.contains("windows") {
            "zip"
        } else {
            "tar.gz"
        };
        format!("uv-{}.{kind}", self.target)
    }
}

fn digest_of<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.len().to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hex(&hasher.finalize())
}

/// The digest that names the environment folder (16 hex digits).
pub fn env_digest(pins: &Pins) -> String {
    let mut digest = digest_of([
        embedded_file("uv.lock"),
        embedded_file(".python-version"),
        &pins.uv_version,
        &pins.target,
    ]);
    digest.truncate(16);
    digest
}

/// The digest of the calculator's own code.
pub fn source_digest() -> String {
    digest_of(
        FILES
            .iter()
            .filter(|(name, _)| *name == "pyproject.toml" || name.starts_with("src/"))
            .flat_map(|(name, text)| [*name, *text]),
    )
}

/// `<data dir>/runtimes/cas`.
pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("runtimes").join("cas")
}

/// Whether the user said yes to the setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Approval {
    Approved,
    Declined,
}

/// `managed.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub approval: Approval,
    #[serde(default)]
    pub env_digest: String,
    #[serde(default)]
    pub source_digest: String,
    #[serde(default)]
    pub uv_version: String,
    /// The base interpreter, relative to the environment folder.
    #[serde(default)]
    pub python: String,
}

/// An environment that can run the calculator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    /// `<root>/<env digest>`, the folder a confinement profile covers.
    pub dir: PathBuf,
    /// The base interpreter inside it (never the venv's).
    pub python: PathBuf,
}

/// Where the setup stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    NotSetUp,
    Declined,
    /// Set up, but for other pins or other code than this build carries.
    Outdated,
    Ready(Ready),
}

impl Status {
    /// In one sentence, for a person.
    pub fn describe(&self) -> String {
        match self {
            Status::NotSetUp => "not set up; run `imperium cas setup`".into(),
            Status::Declined => "not set up: the setup was declined".into(),
            Status::Outdated => "out of date; run `imperium cas setup`".into(),
            Status::Ready(ready) => format!("ready in {}", ready.dir.display()),
        }
    }
}

fn record_path(data_dir: &Path) -> PathBuf {
    root(data_dir).join("managed.json")
}

fn read_record(data_dir: &Path) -> Option<Record> {
    serde_json::from_slice(&std::fs::read(record_path(data_dir)).ok()?).ok()
}

fn write_record(data_dir: &Path, record: &Record) -> Result<(), String> {
    let path = record_path(data_dir);
    let partial = path.with_extension("json.partial");
    let text = serde_json::to_vec_pretty(record).map_err(|error| error.to_string())?;
    std::fs::write(&partial, text).map_err(|error| error.to_string())?;
    std::fs::rename(&partial, &path).map_err(|error| error.to_string())
}

/// The environment `record` names, if every file the setup made is there.
fn complete(data_dir: &Path, record: &Record) -> Option<Ready> {
    let hex_name =
        record.env_digest.len() == 16 && record.env_digest.bytes().all(|b| b.is_ascii_hexdigit());
    let inside = !record.python.is_empty()
        && Path::new(&record.python)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)));
    if record.approval != Approval::Approved || !hex_name || !inside {
        return None;
    }
    let dir = root(data_dir).join(&record.env_digest);
    let python = dir.join(&record.python);
    let prefix = prefix_of(python.parent()?);
    (python.is_file() && prefix.join(PROBE).is_file() && dir.join("venv").is_dir())
        .then_some(Ready { dir, python })
}

/// Where the setup stands. Reads only.
pub fn status(data_dir: &Path, pins: &Pins) -> Status {
    let Some(record) = read_record(data_dir) else {
        return Status::NotSetUp;
    };
    if record.approval == Approval::Declined {
        return Status::Declined;
    }
    match complete(data_dir, &record) {
        Some(ready)
            if record.env_digest == env_digest(pins) && record.source_digest == source_digest() =>
        {
            Status::Ready(ready)
        }
        Some(_) => Status::Outdated,
        None => Status::NotSetUp,
    }
}

/// The lock that keeps two setups and removals apart. Held while the file lives.
fn lock(data_dir: &Path) -> Result<std::fs::File, String> {
    let dir = root(data_dir);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("setup.lock"))
        .map_err(|error| error.to_string())?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => {
            Err("already running: another process is setting up or removing it".into())
        }
        Err(std::fs::TryLockError::Error(error)) => Err(error.to_string()),
    }
}

/// Removes the record and every environment folder; the lock file stays.
fn clear(data_dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(record_path(data_dir)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    for entry in std::fs::read_dir(root(data_dir))? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// What an interrupted setup leaves is removed. Only for the process that was running the setup,
/// on its way out.
pub fn discard_interrupted(data_dir: &Path) {
    let _ = clear(data_dir);
}

/// Removes the environment and the approval.
pub fn remove(data_dir: &Path) -> Result<(), String> {
    if !root(data_dir).is_dir() {
        return Ok(());
    }
    let _lock = lock(data_dir)?;
    clear(data_dir).map_err(|error| error.to_string())
}

/// Records that the user said no. An environment that is already there is left as it is.
pub fn decline(data_dir: &Path) -> Result<(), String> {
    let _lock = lock(data_dir)?;
    if read_record(data_dir).is_some_and(|record| record.approval == Approval::Approved) {
        return Ok(());
    }
    write_record(
        data_dir,
        &Record {
            approval: Approval::Declined,
            env_digest: String::new(),
            source_digest: String::new(),
            uv_version: String::new(),
            python: String::new(),
        },
    )
}

/// The environment of the uv run, built from `vars` by allow-list.
pub fn child_env(
    vars: impl IntoIterator<Item = (String, String)>,
    cache: &Path,
    dir: &Path,
) -> Vec<(String, String)> {
    let allowed = |name: &str| {
        if cfg!(windows) {
            ENV_ALLOW
                .iter()
                .chain(ENV_ALLOW_WINDOWS)
                .any(|allow| allow.eq_ignore_ascii_case(name))
        } else {
            ENV_ALLOW.contains(&name)
        }
    };
    let mut env: Vec<(String, String)> =
        vars.into_iter().filter(|(name, _)| allowed(name)).collect();
    let text = |path: &Path| path.to_string_lossy().into_owned();
    for (name, value) in [
        ("UV_CACHE_DIR", text(cache)),
        ("UV_PYTHON_INSTALL_DIR", text(&dir.join("python"))),
        ("UV_PROJECT_ENVIRONMENT", text(&dir.join("venv"))),
        ("UV_NO_CONFIG", "1".into()),
        ("UV_PYTHON_DOWNLOADS", "automatic".into()),
        ("UV_PYTHON_INSTALL_REGISTRY", "0".into()),
        ("UV_PYTHON_INSTALL_BIN", "0".into()),
    ] {
        env.push((name.into(), value));
    }
    env
}

/// The arguments of the one uv command.
pub fn sync_args(project: &Path) -> Vec<String> {
    [
        "sync",
        "--frozen",
        "--no-build",
        "--no-dev",
        "--python-preference",
        "only-managed",
        "--compile-bytecode",
        "--project",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain([project.to_string_lossy().into_owned()])
    .collect()
}

/// `3.12` of the pinned `3.12.14`.
fn python_minor() -> String {
    let version = embedded_file(".python-version").trim();
    version.splitn(3, '.').take(2).collect::<Vec<_>>().join(".")
}

/// The interpreter's prefix, from the folder its program is in.
fn prefix_of(home: &Path) -> PathBuf {
    match home.parent() {
        Some(parent) if !cfg!(windows) => parent.to_path_buf(),
        _ => home.to_path_buf(),
    }
}

fn site_packages(prefix: &Path) -> PathBuf {
    if cfg!(windows) {
        prefix.join("Lib").join("site-packages")
    } else {
        prefix
            .join("lib")
            .join(format!("python{}", python_minor()))
            .join("site-packages")
    }
}

/// The text of `imperium_cas.pth`.
pub fn pth_text(dir: &Path) -> String {
    format!(
        "{}\n{}\n",
        site_packages_of_venv(dir).display(),
        dir.join("project").join("src").display()
    )
}

fn site_packages_of_venv(dir: &Path) -> PathBuf {
    site_packages(&dir.join("venv"))
}

/// The base interpreter the venv was made from, which must lie inside the environment folder.
fn base_python(dir: &Path) -> Result<PathBuf, String> {
    let config = std::fs::read_to_string(dir.join("venv").join("pyvenv.cfg"))
        .map_err(|error| format!("the virtual environment has no pyvenv.cfg: {error}"))?;
    let home = config
        .lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == "home")
        .map(|(_, value)| PathBuf::from(value.trim()))
        .ok_or("pyvenv.cfg names no interpreter")?;
    // uv may write the path through a link or a junction: compare what they resolve to.
    let resolved = |path: &Path| dunce::canonicalize(path).map_err(|error| error.to_string());
    let home = resolved(&home)?
        .strip_prefix(resolved(dir)?)
        .map(|relative| dir.join(relative))
        .map_err(|_| "the interpreter is outside the environment folder; nothing was kept")?;
    let program = if cfg!(windows) {
        "python.exe".to_owned()
    } else {
        format!("python{}", python_minor())
    };
    let python = home.join(program);
    if !python.is_file() {
        return Err(format!("{} is missing", python.display()));
    }
    Ok(python)
}

fn write_project(dir: &Path) -> Result<(), String> {
    let project = dir.join("project");
    if project.exists() {
        std::fs::remove_dir_all(&project).map_err(|error| error.to_string())?;
    }
    for (name, text) in FILES {
        let path = project.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(path, text).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// What the setup works with.
pub struct Tools<'a> {
    pub fetch: &'a dyn Fetch,
    pub runner: &'a dyn Runner,
    /// The variables the child environment is picked from.
    pub vars: Vec<(String, String)>,
    /// Gives the confinement read and execute on the environment folder ([`grant`]).
    pub grant: &'a dyn Fn(&Path) -> Result<(), String>,
}

/// On Windows the calculator's AppContainer gets read and execute on the environment folder and
/// nothing else; the other systems' sandboxes are told the folder at each launch.
#[cfg(windows)]
pub fn grant(dir: &Path) -> Result<(), String> {
    use imperium_ipc::confine::{AppContainer, CAS_CONTAINER, grant_read_execute};
    let container = AppContainer::open_or_create(CAS_CONTAINER)
        .map_err(|error| format!("the calculator's container cannot be opened: {error}"))?;
    grant_read_execute(&container, dir)
        .map_err(|error| format!("the calculator's container cannot be given access: {error}"))
}

/// See the Windows version.
#[cfg(not(windows))]
pub fn grant(_dir: &Path) -> Result<(), String> {
    Ok(())
}

/// What a setup did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Unchanged,
    /// Only the calculator's code was rewritten.
    Updated,
    Built,
}

/// Sets up the environment. The caller has the user's yes. A failure leaves no record and no
/// environment folder.
pub fn setup(
    data_dir: &Path,
    pins: &Pins,
    tools: &Tools<'_>,
    on_line: &mut dyn FnMut(&str),
) -> Result<Outcome, String> {
    let _lock = lock(data_dir)?;
    let digest = env_digest(pins);
    let dir = root(data_dir).join(&digest);
    let record = read_record(data_dir);
    let kept = record
        .as_ref()
        .filter(|record| record.env_digest == digest)
        .and_then(|record| complete(data_dir, record).map(|ready| (record.clone(), ready)));
    if let Some((record, _)) = &kept
        && record.source_digest == source_digest()
    {
        return Ok(Outcome::Unchanged);
    }
    if kept.is_none() && pins.uv_sha256.is_empty() {
        return Err(format!(
            "no digest is pinned for uv {} on {}; nothing was downloaded",
            pins.uv_version, pins.target
        ));
    }
    // Dropped on every way out but success, a panic included.
    let guard = Cleanup {
        data_dir,
        armed: true,
    };
    let (python, outcome) = match kept {
        Some((record, _)) => {
            std::fs::remove_file(record_path(data_dir)).map_err(|error| error.to_string())?;
            write_project(&dir)?;
            (record.python, Outcome::Updated)
        }
        None => {
            clear(data_dir).map_err(|error| error.to_string())?;
            (build(&dir, pins, tools, on_line)?, Outcome::Built)
        }
    };
    write_record(
        data_dir,
        &Record {
            approval: Approval::Approved,
            env_digest: digest,
            source_digest: source_digest(),
            uv_version: pins.uv_version.clone(),
            python,
        },
    )?;
    guard.disarm();
    Ok(outcome)
}

struct Cleanup<'a> {
    data_dir: &'a Path,
    armed: bool,
}

impl Cleanup<'_> {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if self.armed {
            discard_interrupted(self.data_dir);
        }
    }
}

/// Builds the environment in `dir` and returns the base interpreter's path inside it.
fn build(
    dir: &Path,
    pins: &Pins,
    tools: &Tools<'_>,
    on_line: &mut dyn FnMut(&str),
) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    write_project(dir)?;
    // uv and its cache live only as long as the build.
    let download = dir.join("uv");
    let cache = dir.join("cache");
    for folder in [&download, &cache] {
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    on_line(&format!("Downloading uv {}", pins.uv_version));
    let uv = fetch_uv(
        &download,
        &pins.uv_version,
        &pins.asset(),
        &pins.uv_sha256,
        tools.fetch,
    )?;
    on_line("Installing Python and the packages");
    let env = child_env(tools.vars.iter().cloned(), &cache, dir);
    let project = dir.join("project");
    let result = tools.runner.run(
        &uv.to_string_lossy(),
        &sync_args(&project),
        &env,
        dir,
        &mut |line| on_line(&redact(line)),
    );
    match result {
        RunResult::Ok => {}
        RunResult::Missing => return Err("uv could not be started".into()),
        RunResult::Failed(why) => return Err(format!("uv failed: {}", redact(&why))),
    }
    for folder in [&download, &cache] {
        std::fs::remove_dir_all(folder).map_err(|error| error.to_string())?;
    }
    let python = base_python(dir)?;
    let prefix = prefix_of(python.parent().ok_or("the interpreter has no folder")?);
    let site = site_packages(&prefix);
    std::fs::create_dir_all(&site).map_err(|error| error.to_string())?;
    std::fs::write(site.join(PTH), pth_text(dir)).map_err(|error| error.to_string())?;
    std::fs::write(prefix.join(PROBE), b"imperium-cas lock probe\n")
        .map_err(|error| error.to_string())?;
    (tools.grant)(dir)?;
    python
        .strip_prefix(dir)
        .map(|relative| relative.to_string_lossy().into_owned())
        .map_err(|_| "the interpreter is outside the environment folder".into())
}

#[cfg(test)]
mod tests;
