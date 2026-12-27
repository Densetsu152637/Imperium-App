//! The managed media sidecar (`sidecars/media`): its files are embedded in the binary, set up
//! into `<data dir>/runtimes/media/<hash>` with `uv` only when the user consents, and run as a
//! child that speaks line-delimited JSON-RPC (see `sidecars/media/PROTOCOL.md`).
//!
//! The process starts on the first job, holds its pipeline's memory as the `media` side load of
//! the [`Supervisor`], and stops when it has been idle, or when a language model needs the room
//! and no job holds it. A crash is restarted by the next job, after a capped backoff.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::caps::Setup;
use crate::planner::Budget;
use crate::searxng_env::{Runner, SystemRunner, install_env};
use crate::supervisor::{SideLoad, Supervisor};
use crate::vllm_env::RunResult;

/// The real speech pipeline and its default voice (`sidecars/media/PROTOCOL.md`).
pub const KOKORO_PIPELINE: &str = "kokoro-speech";
pub const KOKORO_VOICE: &str = "af_heart";
/// The English voices setup downloads; the sidecar refuses any other.
pub const KOKORO_VOICES: &[&str] = &[
    "af_alloy",
    "af_aoede",
    "af_bella",
    "af_heart",
    "af_jessica",
    "af_kore",
    "af_nicole",
    "af_nova",
    "af_river",
    "af_sarah",
    "af_sky",
    "am_adam",
    "am_echo",
    "am_eric",
    "am_fenrir",
    "am_liam",
    "am_michael",
    "am_onyx",
    "am_puck",
    "am_santa",
    "bf_alice",
    "bf_emma",
    "bf_isabella",
    "bf_lily",
    "bm_daniel",
    "bm_fable",
    "bm_george",
    "bm_lewis",
];

/// The PyTorch build setup installs for `[media.sidecar] device`, asking the hardware when it
/// says `auto` (or anything unknown).
pub fn torch_extra(device: &str) -> &'static str {
    let linux = cfg!(target_os = "linux");
    let vendor = match device {
        "cpu" => return "torch-cpu",
        "cuda" => "nvidia".to_string(),
        "rocm" => "amd".to_string(),
        _ => crate::hardware::probe(&Default::default())
            .planned_gpus()
            .next()
            .map(|gpu| gpu.vendor.clone())
            .unwrap_or_default(),
    };
    match vendor.as_str() {
        "nvidia" if !cfg!(target_os = "macos") => "torch-cuda",
        "amd" if linux => "torch-rocm",
        _ => "torch-cpu",
    }
}

/// About what setup downloads with `extra`: the locked wheels (measured from `uv.lock`), a Python
/// runtime and the Kokoro weights with the English voices (342 MB). Named before anything runs.
pub fn download_bytes(extra: &str) -> u64 {
    let windows = cfg!(windows);
    let mib: u64 = match extra {
        "torch-cuda" if windows => 3_100,
        "torch-cuda" => 4_300,
        "torch-rocm" => 4_800,
        _ if cfg!(target_os = "linux") => 700,
        _ => 600,
    };
    mib << 20
}
/// Where the sidecar and its requirements are described.
pub const DOCS_PAGE: &str = "docs/09-media-generation.md";
/// What its process is expected to use, for the cap unit it starts in.
const PROCESS_ESTIMATE: u64 = 4 << 30;
const MARKER: &str = "ready.json";
/// The longest wait before a sidecar that keeps failing is started again.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

macro_rules! embed {
    ($($name:literal),*) => {
        &[$(($name, include_str!(concat!("../../../sidecars/media/", $name)))),*]
    };
}

const FILES: &[(&str, &str)] = embed!(
    "pyproject.toml",
    "uv.lock",
    ".python-version",
    "src/imperium_media/__init__.py",
    "src/imperium_media/__main__.py",
    "src/imperium_media/errors.py",
    "src/imperium_media/framing.py",
    "src/imperium_media/server.py",
    "src/imperium_media/pipelines/__init__.py",
    "src/imperium_media/pipelines/fake.py",
    "src/imperium_media/pipelines/kokoro.py",
    "src/imperium_media/download.py"
);

/// The names a launched sidecar may inherit; no proxy (it may carry a password) and no key.
const LAUNCH_ENV: &[&str] = &[
    "PATH",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];

/// The folder this build's sidecar is installed in: named by the hash of its embedded files, so
/// a new build sets up beside the old one.
pub fn runtime_dir(data_dir: &Path) -> PathBuf {
    let mut hash = Sha256::new();
    for (name, content) in FILES {
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(content.as_bytes());
        hash.update([0]);
    }
    let hex: String = hash
        .finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    data_dir.join("runtimes").join("media").join(hex)
}

/// Whether setup finished for this build.
pub fn is_ready(data_dir: &Path) -> bool {
    runtime_dir(data_dir).join(MARKER).is_file()
}

/// Writes the embedded files and has `uv` make the environment. The marker is written last, so
/// an interrupted setup counts as none. Call only with the user's consent: this downloads.
pub fn setup(data_dir: &Path, extra: &str) -> Result<(), String> {
    setup_with(
        data_dir,
        extra,
        &SystemRunner::default(),
        std::env::vars().collect(),
    )
}

/// [`setup`] through `runner`, from the environment `vars`.
pub fn setup_with(
    data_dir: &Path,
    extra: &str,
    runner: &dyn Runner,
    vars: Vec<(String, String)>,
) -> Result<(), String> {
    let dir = runtime_dir(data_dir);
    let _ = std::fs::remove_file(dir.join(MARKER));
    for (name, content) in FILES {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(&path, content).map_err(|error| error.to_string())?;
    }
    let shared = data_dir.join("runtimes").join("media");
    let mut env = install_env(vars, &shared.join("uv-cache"), &shared.join("python"));
    env.push((
        "UV_PROJECT_ENVIRONMENT".into(),
        dir.join("venv").to_string_lossy().into_owned(),
    ));
    env.push((
        "IMPERIUM_MEDIA_MODELS".into(),
        dir.join("models").to_string_lossy().into_owned(),
    ));
    env.push((
        "PYTHONPATH".into(),
        dir.join("src").to_string_lossy().into_owned(),
    ));
    env.push((
        "HF_HOME".into(),
        dir.join("hf").to_string_lossy().into_owned(),
    ));
    env.push(("HF_HUB_DISABLE_IMPLICIT_TOKEN".into(), "1".into()));
    env.push(("HF_HUB_DISABLE_TELEMETRY".into(), "1".into()));
    let sync = ["sync", "--frozen", "--no-dev", "--extra", extra];
    let download = [
        "run",
        "--no-sync",
        "python",
        "-m",
        "imperium_media.download",
    ];
    for args in [&sync[..], &download[..]] {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut last = String::new();
        let result = runner.run("uv", &args, &env, &dir, &mut |line| last = line.to_string());
        match result {
            RunResult::Ok => {}
            RunResult::Missing => {
                return Err(format!(
                    "uv was not found on PATH; install it first (see {DOCS_PAGE})"
                ));
            }
            RunResult::Failed(why) => {
                return Err(format!(
                    "uv could not set up the media sidecar: {why}: {last}"
                ));
            }
        }
    }
    std::fs::write(dir.join(MARKER), "{\"ready\":true}\n").map_err(|error| error.to_string())
}

/// The environment the sidecar runs in: the allowed names of `vars`, offline for model hubs.
pub fn launch_env(
    dir: &Path,
    vars: impl IntoIterator<Item = (String, String)>,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = vars
        .into_iter()
        .filter(|(name, _)| {
            LAUNCH_ENV.iter().any(|allowed| {
                if cfg!(windows) {
                    allowed.eq_ignore_ascii_case(name)
                } else {
                    *allowed == name
                }
            })
        })
        .collect();
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    env.push(("HF_HUB_OFFLINE".into(), "1".into()));
    env.push(("HF_HOME".into(), path("hf")));
    env.push(("IMPERIUM_MEDIA_MODELS".into(), path("models")));
    env.push(("PYTHONPATH".into(), path("src")));
    env.push(("PYTHONNOUSERSITE".into(), "1".into()));
    env.push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
    env
}

/// A running sidecar: lines go in through `requests` and come out of `replies`, whose end means
/// the process is gone.
pub struct Link {
    pub requests: mpsc::UnboundedSender<String>,
    pub replies: mpsc::UnboundedReceiver<String>,
    /// Ends the process.
    pub stop: Box<dyn FnOnce() + Send>,
}

/// Starts a sidecar that may write only into `output_dir`.
pub trait Launcher: Send + Sync + fmt::Debug {
    fn launch(&self, output_dir: &Path) -> Result<Link, String>;
}

/// The real [`Launcher`]: the set-up environment's Python, in a cap unit.
#[derive(Debug)]
pub struct ProcessLauncher {
    pub data_dir: PathBuf,
}

impl Launcher for ProcessLauncher {
    fn launch(&self, output_dir: &Path) -> Result<Link, String> {
        use std::io::{BufRead, Write};

        let dir = runtime_dir(&self.data_dir);
        let python = if cfg!(windows) {
            dir.join("venv").join("Scripts").join("python.exe")
        } else {
            dir.join("venv").join("bin").join("python")
        };
        let mut setup = Setup::new(&python, "media-sidecar", PROCESS_ESTIMATE)?;
        let failed = |error: std::io::Error| format!("could not start the media sidecar: {error}");
        let (child_in, mut to_child) = std::io::pipe().map_err(failed)?;
        let (from_child, child_out) = std::io::pipe().map_err(failed)?;
        let command = setup.command();
        command
            .args(["-m", "imperium_media", "--output-dir"])
            .arg(output_dir)
            .current_dir(&dir)
            .env_clear()
            .envs(launch_env(&dir, std::env::vars()))
            .stdin(std::process::Stdio::from(child_in))
            .stdout(std::process::Stdio::from(child_out))
            // Library logs are untrusted and unneeded.
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let process = setup.spawn().map_err(failed)?;
        let (requests, mut outgoing) = mpsc::unbounded_channel::<String>();
        std::thread::spawn(move || {
            while let Some(line) = outgoing.blocking_recv() {
                if writeln!(to_child, "{line}").is_err() {
                    break;
                }
            }
        });
        let (incoming, replies) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(from_child).lines() {
                let Ok(line) = line else { break };
                if incoming.send(line).is_err() {
                    break;
                }
            }
        });
        let runtime = tokio::runtime::Handle::current();
        Ok(Link {
            requests,
            replies,
            stop: Box::new(move || {
                runtime.spawn(async move {
                    let mut process = process;
                    process.kill().await;
                });
            }),
        })
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum SidecarError {
    #[error("the media sidecar could not start: {0}")]
    Start(String),
    #[error("the media sidecar stopped unexpectedly; the next request starts it again")]
    Stopped,
    #[error("the media sidecar keeps failing; try again in {0} s")]
    BackingOff(u64),
    #[error("the media sidecar refused: {0}")]
    Refused(String),
}

struct Running {
    link: Link,
    next_id: u64,
    pipeline: Option<String>,
}

#[derive(Debug, Default)]
struct Failures {
    count: u32,
    until: Option<Instant>,
}

/// Keeps one sidecar, one job at a time.
pub struct MediaSidecar {
    launcher: Box<dyn Launcher>,
    output_dir: PathBuf,
    idle: Duration,
    running: tokio::sync::Mutex<Option<Running>>,
    supervisor: Mutex<Weak<Supervisor>>,
    failures: Mutex<Failures>,
    leases: AtomicUsize,
    /// Counts jobs, so an idle timer only stops a sidecar nothing used since.
    used: AtomicU64,
    yielding: AtomicBool,
    held: Mutex<(u64, u64)>,
    me: Weak<MediaSidecar>,
}

impl fmt::Debug for MediaSidecar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaSidecar").finish_non_exhaustive()
    }
}

/// Keeps the sidecar from being stopped as idle while held.
#[derive(Debug)]
pub struct Lease(Arc<MediaSidecar>);

impl Drop for Lease {
    fn drop(&mut self) {
        if self.0.leases.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.stop_when_idle();
        }
    }
}

/// Tells the sidecar to cancel a job whose caller went away.
struct CancelOnDrop {
    requests: mpsc::UnboundedSender<String>,
    job_id: String,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            let cancel = json!({"jsonrpc": "2.0", "id": 0, "method": "job.cancel",
                "params": {"job_id": self.job_id}});
            let _ = self.requests.send(cancel.to_string());
        }
    }
}

/// Sends one request and waits for its response; notifications and late answers are skipped.
async fn call(running: &mut Running, method: &str, params: Value) -> Result<Value, SidecarError> {
    running.next_id += 1;
    let id = running.next_id;
    let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    running
        .link
        .requests
        .send(request.to_string())
        .map_err(|_| SidecarError::Stopped)?;
    loop {
        let line = running
            .link
            .replies
            .recv()
            .await
            .ok_or(SidecarError::Stopped)?;
        let Ok(mut reply) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if reply["id"].as_u64() != Some(id) {
            continue;
        }
        if let Some(error) = reply.get("error") {
            let message = error["message"].as_str().unwrap_or("unknown error");
            return Err(SidecarError::Refused(message.chars().take(300).collect()));
        }
        return Ok(reply["result"].take());
    }
}

impl MediaSidecar {
    /// A sidecar that writes its output into `output_dir` and stops after `idle` without a job.
    pub fn new(launcher: Box<dyn Launcher>, output_dir: PathBuf, idle: Duration) -> Arc<Self> {
        Arc::new_cyclic(|me| MediaSidecar {
            launcher,
            output_dir,
            idle,
            running: tokio::sync::Mutex::new(None),
            supervisor: Mutex::new(Weak::new()),
            failures: Mutex::default(),
            leases: AtomicUsize::new(0),
            used: AtomicU64::new(0),
            yielding: AtomicBool::new(false),
            held: Mutex::default(),
            me: Weak::clone(me),
        })
    }

    /// The folder job outputs are written to, to be saved from there by the caller.
    pub fn output_dir(&self) -> &Path {
        &self.output_dir
    }

    /// Accounts the sidecar's memory beside `supervisor`'s language models, and lets it ask for
    /// the memory back.
    pub fn attach(self: &Arc<Self>, supervisor: &Arc<Supervisor>) {
        *lock(&self.supervisor) = Arc::downgrade(supervisor);
        let yielder: Arc<dyn SideLoad> = self.clone();
        supervisor.set_side_yielder_for("media", Arc::downgrade(&yielder));
    }

    pub fn lease(self: &Arc<Self>) -> Lease {
        self.leases.fetch_add(1, Ordering::SeqCst);
        Lease(self.clone())
    }

    /// Whether a process is up (or a job holds it).
    pub fn is_running(&self) -> bool {
        self.running
            .try_lock()
            .map_or(true, |running| running.is_some())
    }

    /// What the loaded pipeline holds: `(vram, ram)` bytes.
    pub fn held(&self) -> (u64, u64) {
        *lock(&self.held)
    }

    fn reserve(&self, vram_bytes: u64, ram_bytes: u64) {
        *lock(&self.held) = (vram_bytes, ram_bytes);
        if let Some(supervisor) = lock(&self.supervisor).upgrade() {
            supervisor.set_side_load_for("media", vram_bytes, ram_bytes);
        }
    }

    fn end(&self, running: &mut Option<Running>) {
        if let Some(running) = running.take() {
            (running.link.stop)();
        }
        self.reserve(0, 0);
    }

    /// Stops the process unless a lease or a job holds it; whether it is stopped now.
    pub fn stop_if_unused(&self) -> bool {
        if self.leases.load(Ordering::SeqCst) > 0 {
            return false;
        }
        let Ok(mut running) = self.running.try_lock() else {
            return false;
        };
        self.end(&mut running);
        true
    }

    fn stop_when_idle(&self) {
        let used = self.used.load(Ordering::SeqCst);
        let me = Weak::clone(&self.me);
        let idle = self.idle;
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                tokio::time::sleep(idle).await;
                if let Some(me) = me.upgrade()
                    && me.used.load(Ordering::SeqCst) == used
                {
                    me.stop_if_unused();
                }
            });
        }
    }

    fn failed(&self) {
        let mut failures = lock(&self.failures);
        failures.count = failures.count.saturating_add(1);
        let delay = Duration::from_secs(1u64 << failures.count.min(6)).min(MAX_BACKOFF);
        failures.until = Some(Instant::now() + delay);
    }

    /// Runs one job on `pipeline`, returning the file it wrote in [`MediaSidecar::output_dir`].
    /// Dropping the future cancels the job.
    pub async fn run(
        self: &Arc<Self>,
        pipeline: &str,
        output: &str,
        params: Value,
    ) -> Result<PathBuf, SidecarError> {
        let _lease = self.lease();
        self.used.fetch_add(1, Ordering::SeqCst);
        let mut running = self.running.lock().await;
        let result = self.run_on(&mut running, pipeline, output, params).await;
        match &result {
            Ok(_) => *lock(&self.failures) = Failures::default(),
            Err(SidecarError::Stopped | SidecarError::Start(_)) => {
                self.failed();
                self.end(&mut running);
            }
            Err(_) => {}
        }
        result
    }

    async fn run_on(
        &self,
        slot: &mut Option<Running>,
        pipeline: &str,
        output: &str,
        params: Value,
    ) -> Result<PathBuf, SidecarError> {
        if slot.is_none() {
            if let Some(until) = lock(&self.failures).until
                && let Some(left) = until.checked_duration_since(Instant::now())
                && !left.is_zero()
            {
                return Err(SidecarError::BackingOff(left.as_secs().max(1)));
            }
            std::fs::create_dir_all(&self.output_dir)
                .map_err(|error| SidecarError::Start(error.to_string()))?;
            let link = self
                .launcher
                .launch(&self.output_dir)
                .map_err(SidecarError::Start)?;
            *slot = Some(Running {
                link,
                next_id: 0,
                pipeline: None,
            });
        }
        let Some(running) = slot.as_mut() else {
            return Err(SidecarError::Stopped);
        };
        if running.pipeline.as_deref() != Some(pipeline) {
            if let Some(previous) = running.pipeline.take() {
                call(running, "pipeline.unload", json!({"pipeline": previous})).await?;
                self.reserve(0, 0);
            }
            let list = call(running, "pipelines.list", json!({})).await?;
            let size = list["pipelines"]
                .as_array()
                .and_then(|all| all.iter().find(|found| found["id"] == pipeline))
                .map(|found| {
                    (
                        found["vram_bytes"].as_u64().unwrap_or(0),
                        found["ram_bytes"].as_u64().unwrap_or(0),
                    )
                })
                .ok_or_else(|| SidecarError::Refused(format!("it has no pipeline {pipeline:?}")))?;
            // Never a language model's memory: without room the job is refused.
            if let Some(supervisor) = lock(&self.supervisor).upgrade() {
                fits_room(size, crate::speech::Room::room(&*supervisor))?;
            }
            self.reserve(size.0, size.1);
            call(running, "pipeline.load", json!({"pipeline": pipeline})).await?;
            running.pipeline = Some(pipeline.to_string());
        }
        let job_id = format!("job-{}", self.used.load(Ordering::SeqCst));
        let mut cancel = CancelOnDrop {
            requests: running.link.requests.clone(),
            job_id: job_id.clone(),
            armed: true,
        };
        let done = call(
            running,
            "job.run",
            json!({"pipeline": pipeline, "job_id": job_id, "output": output, "params": params}),
        )
        .await;
        cancel.armed = false;
        done?;
        // The name is ours, never the sidecar's.
        Ok(self.output_dir.join(output))
    }
}

/// Refuses a pipeline needing `vram` and `ram` bytes when `room` is all there is. Unified memory
/// has no video memory of its own to run out of.
fn fits_room((vram, ram): (u64, u64), room: Budget) -> Result<(), SidecarError> {
    fits("memory", ram, room.ram_bytes)?;
    if room.unified {
        return Ok(());
    }
    fits("video memory", vram, room.vram_bytes)
}

fn fits(what: &str, need: u64, free: u64) -> Result<(), SidecarError> {
    if need <= free {
        return Ok(());
    }
    Err(SidecarError::Refused(format!(
        "not enough {what} for local speech: it needs about {} MiB and {} MiB is free beside \
         the loaded models",
        need >> 20,
        free >> 20
    )))
}

impl SideLoad for MediaSidecar {
    /// A language model needs the memory: stop as soon as no job holds the sidecar.
    fn yield_now(&self) {
        if self.stop_if_unused() || self.yielding.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Weak::clone(&self.me);
        tokio::spawn(async move {
            for _ in 0..600 {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let Some(sidecar) = me.upgrade() else {
                    return;
                };
                if sidecar.stop_if_unused() {
                    sidecar.yielding.store(false, Ordering::SeqCst);
                    return;
                }
            }
            if let Some(sidecar) = me.upgrade() {
                sidecar.yielding.store(false, Ordering::SeqCst);
            }
        });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod room_tests {
    use super::*;

    #[test]
    fn a_pipeline_without_room_is_refused_with_the_missing_amount() {
        let room = |vram_bytes, ram_bytes| Budget {
            vram_bytes,
            ram_bytes,
            unified: false,
        };
        fits_room((1 << 30, 2 << 30), room(1 << 30, 2 << 30)).unwrap();
        // A GPU the models have filled, with RAM to spare.
        let full = fits_room((1 << 30, 0), room(0, 64 << 30)).unwrap_err();
        assert!(full.to_string().contains("video memory"), "{full}");
        let why = fits_room((0, 2 << 30), room(0, 1 << 30))
            .unwrap_err()
            .to_string();
        assert!(
            why.contains("2048 MiB") && why.contains("1024 MiB"),
            "{why}"
        );
    }
}
